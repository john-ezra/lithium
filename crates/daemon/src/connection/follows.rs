use super::Connection;
use crate::daemon::{Daemon, no_such_thread};
use crate::terminal::{Feed, TerminalOpening};
use crate::thread::ListChange;
use lithium_protocol::machines::ReachableBy;
use lithium_protocol::{DaemonMessage, TerminalEvent, TerminalNumber, ThreadId};
use std::io;
use std::sync::Arc;
use tokio::io::AsyncWrite;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{mpsc, watch};

impl<W: AsyncWrite + Unpin> Connection<'_, W> {
    pub(super) async fn list(&mut self) -> io::Result<()> {
        let daemon = self.daemon;
        if self.listing {
            let reason = "this connection already follows the list".to_owned();
            return self.writer.send(&DaemonMessage::Refused { reason }).await;
        }
        self.listing = true;
        let (threads, changes, projects) = daemon.list();
        self.follow(follow_list(daemon.clone(), changes, self.outbox.clone()));
        daemon.read_heads();
        daemon.asking().look();
        let list = DaemonMessage::List {
            agents: daemon.agents(),
            choosing: daemon.choosing(),
            accounts: daemon.accounts(),
            remembered: daemon.remembered(),
            projects,
            threads,
        };
        self.writer.send(&list).await?;
        self.writer.send(&daemon.new_threads()).await?;
        self.writer.send(&DaemonMessage::Writer { writer: daemon.writing(), writers: daemon.writers() }).await?;
        self.writer.send(&DaemonMessage::Scratch { folder: daemon.scratch().folder(daemon.git()).await.ok() }).await?;
        self.writer.send(&DaemonMessage::NotLoaded { threads: daemon.not_loaded() }).await?;
        // Another machine's client has no say in this machine's group.
        if !self.linked {
            let changes = daemon.machines.follow();
            if let Ok(told) = daemon.machines.told() {
                self.writer.send(&told).await?;
            }
            self.follow(follow_machines(daemon.clone(), changes, self.outbox.clone()));
            let changes = daemon.machines.follow_reachability();
            let (by, listening) = daemon.machines.reachability();
            self.writer.send(&DaemonMessage::Reachability { by, listening }).await?;
            self.follow(follow_reachability(daemon.clone(), changes, self.outbox.clone()));
        }
        Ok(())
    }

    pub(super) fn schedules(&mut self) {
        if !self.scheduling {
            self.scheduling = true;
            self.follow(follow_schedules(self.daemon.clone(), self.outbox.clone()));
        }
    }

    pub(super) async fn take_terminal(
        &mut self,
        (thread, number): (ThreadId, TerminalNumber),
        following: u64,
        opened: Option<TerminalOpening>,
    ) -> io::Result<()> {
        let event = match opened {
            Some(TerminalOpening::Terminal(terminal, feed)) => {
                let task = self.follow(follow_terminal(thread, following, feed, self.outbox.clone()));
                self.terminals.insert((thread, number), (terminal, task));
                return Ok(());
            }
            Some(TerminalOpening::Ended) => TerminalEvent::Ended,
            Some(TerminalOpening::Failed(reason)) => TerminalEvent::Failed { reason },
            None => TerminalEvent::Failed { reason: no_such_thread(thread) },
        };
        self.writer.send(&DaemonMessage::Terminal { thread, following, event }).await
    }
}

impl<W> Connection<'_, W> {
    pub(super) fn leave_terminal(&mut self, at: (ThreadId, TerminalNumber)) {
        if let Some((_, task)) = self.terminals.remove(&at) {
            task.abort();
        }
    }
}

async fn follow_terminal(
    thread: ThreadId,
    following: u64,
    mut feed: Feed,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    while let Some(event) = feed.next().await {
        if outbox.send(DaemonMessage::Terminal { thread, following, event }).await.is_err() {
            break;
        }
    }
    None
}

async fn follow_list(
    daemon: Arc<Daemon>,
    mut changes: broadcast::Receiver<ListChange>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    loop {
        let message = match changes.recv().await {
            Ok(ListChange::Listed(thread)) => DaemonMessage::Listed { thread },
            Ok(ListChange::Unlisted(thread)) => DaemonMessage::Unlisted { thread },
            Ok(ListChange::Project(project)) => DaemonMessage::ProjectListed { project },
            Ok(ListChange::ProjectGone(project)) => DaemonMessage::ProjectUnlisted { project },
            Ok(ListChange::Remembered(agent, remembered)) => DaemonMessage::Remembered { agent, remembered },
            Ok(ListChange::Accounts) => DaemonMessage::Accounts {
                agents: daemon.agents(),
                choosing: daemon.choosing(),
                accounts: daemon.accounts(),
            },
            Ok(ListChange::Commands(agent, folder, commands)) => DaemonMessage::Commands { agent, folder, commands },
            Ok(ListChange::NewThreads(mode, agent)) => DaemonMessage::NewThreads { mode, agent },
            Ok(ListChange::Writer(writer)) => DaemonMessage::Writer { writer, writers: daemon.writers() },
            Err(RecvError::Lagged(_)) => {
                let (threads, projects);
                (threads, changes, projects) = daemon.list();
                let (agents, choosing, remembered) = (daemon.agents(), daemon.choosing(), daemon.remembered());
                let accounts = daemon.accounts();
                let list = DaemonMessage::List { agents, choosing, accounts, remembered, projects, threads };
                if outbox.send(list).await.is_err() || outbox.send(daemon.new_threads()).await.is_err() {
                    return None;
                }
                DaemonMessage::Writer { writer: daemon.writing(), writers: daemon.writers() }
            }
            Err(RecvError::Closed) => return None,
        };
        if outbox.send(message).await.is_err() {
            return None;
        }
    }
}

/// A roster that cannot be read is not sent; the next change sends it.
async fn follow_machines(
    daemon: Arc<Daemon>,
    mut changes: watch::Receiver<()>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    loop {
        changes.changed().await.ok()?;
        if let Ok(told) = daemon.machines.told()
            && outbox.send(told).await.is_err()
        {
            return None;
        }
    }
}

async fn follow_reachability(
    daemon: Arc<Daemon>,
    mut changes: watch::Receiver<ReachableBy>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    loop {
        changes.changed().await.ok()?;
        let (by, listening) = daemon.machines.reachability();
        outbox.send(DaemonMessage::Reachability { by, listening }).await.ok()?;
    }
}

async fn follow_schedules(daemon: Arc<Daemon>, outbox: mpsc::Sender<DaemonMessage>) -> Option<ThreadId> {
    let mut changed = daemon.schedules().follow();
    loop {
        changed.borrow_and_update();
        let time_zone = crate::schedules::time::zone_name();
        if outbox.send(DaemonMessage::Schedules { tasks: daemon.schedules().list(), time_zone }).await.is_err() {
            return None;
        }
        changed.changed().await.ok()?;
    }
}
