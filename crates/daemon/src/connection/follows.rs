use super::Connection;
use crate::daemon::{Daemon, no_such_thread};
use crate::terminal::{Feed, TerminalFollower, TerminalOpening};
use crate::thread::ListChange;
use lithium_protocol::machines::ReachableBy;
use lithium_protocol::{
    DaemonLine, DaemonMessage, Failure, Project, Replied, RequestId, ScheduleList, TerminalEvent, TerminalNumber,
    ThreadId, ThreadSummary,
};
use std::io;
use std::sync::Arc;
use tokio::io::AsyncWrite;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{mpsc, watch};

impl<W: AsyncWrite + Unpin> Connection<'_, W> {
    /// Answered with the list and what comes with it; its changes after that are told.
    pub(super) async fn list(&mut self, request: RequestId) -> io::Result<()> {
        let daemon = self.daemon;
        if self.listing {
            let refused = Failure::refused("this connection already follows the list");
            return self.writer.send(&DaemonLine::Reply(Replied { request, result: Err(refused) })).await;
        }
        self.listing = true;
        let (threads, changes, projects) = daemon.list();
        self.follow(follow_list(daemon.clone(), changes, self.outbox.clone()));
        daemon.read_heads();
        daemon.accounts().asking().look();
        self.answer(request, whole_list(daemon, projects, threads)).await?;
        self.answer(request, new_threads(daemon)).await?;
        self.answer(request, writer(daemon, daemon.remembered().writer())).await?;
        let scratch = daemon.scratch().folder(daemon.git()).await.ok();
        self.answer(request, DaemonMessage::Scratch { folder: scratch }).await?;
        self.answer(request, DaemonMessage::NotLoaded { threads: daemon.not_loaded() }).await?;
        // Another machine's client has no say in this machine's group.
        if !self.linked {
            let changes = daemon.machines.follow();
            if let Ok(told) = daemon.machines.told() {
                self.answer(request, told).await?;
            }
            self.follow(follow_machines(daemon.clone(), changes, self.outbox.clone()));
            let changes = daemon.machines.follow_reachability();
            let (by, listening) = daemon.machines.reachability();
            self.answer(request, DaemonMessage::Reachability { by, listening }).await?;
            self.follow(follow_reachability(daemon.clone(), changes, self.outbox.clone()));
        }
        Ok(())
    }

    pub(super) async fn take_terminal(
        &mut self,
        (thread, number): (ThreadId, TerminalNumber),
        following: RequestId,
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
        self.answer(following, DaemonMessage::Terminal { thread, event }).await
    }
}

impl<W> Connection<'_, W> {
    pub(super) fn followed_terminal(&self, at: (ThreadId, TerminalNumber)) -> Result<&TerminalFollower, Failure> {
        let unfollowed = || Failure::not_found("this connection does not follow that terminal");
        self.terminals.get(&at).map(|(terminal, _)| terminal).ok_or_else(unfollowed)
    }

    pub(super) fn leave_terminal(&mut self, at: (ThreadId, TerminalNumber)) {
        if let Some((_, task)) = self.terminals.remove(&at) {
            task.abort();
        }
    }
}

/// Every message of the terminal answers the request that followed it, which tells it from an earlier following's.
async fn follow_terminal(
    thread: ThreadId,
    following: RequestId,
    mut feed: Feed,
    outbox: mpsc::Sender<DaemonLine>,
) -> Option<ThreadId> {
    while let Some(event) = feed.next().await {
        if outbox.send(DaemonLine::answer(following, DaemonMessage::Terminal { thread, event })).await.is_err() {
            break;
        }
    }
    None
}

async fn follow_list(
    daemon: Arc<Daemon>,
    mut changes: broadcast::Receiver<ListChange>,
    outbox: mpsc::Sender<DaemonLine>,
) -> Option<ThreadId> {
    loop {
        let message = match changes.recv().await {
            Ok(ListChange::Listed(thread)) => DaemonMessage::Listed { thread },
            Ok(ListChange::Unlisted(thread)) => DaemonMessage::Unlisted { thread },
            Ok(ListChange::Project(project)) => DaemonMessage::ProjectListed { project },
            Ok(ListChange::ProjectGone(project)) => DaemonMessage::ProjectUnlisted { project },
            Ok(ListChange::Remembered(agent, remembered)) => DaemonMessage::Remembered { agent, remembered },
            Ok(ListChange::Accounts) => DaemonMessage::Accounts {
                agents: daemon.agents().names(),
                choosing: daemon.agents().choosing(),
                accounts: daemon.accounts().listed(daemon.agents()),
            },
            Ok(ListChange::Commands(agent, folder, commands)) => DaemonMessage::Commands { agent, folder, commands },
            Ok(ListChange::NewThreads(mode, agent)) => DaemonMessage::NewThreads { mode, agent },
            Ok(ListChange::Writer(chosen)) => writer(&daemon, chosen),
            Err(RecvError::Lagged(_)) => {
                let (threads, projects);
                (threads, changes, projects) = daemon.list();
                let list = whole_list(&daemon, projects, threads);
                let told = |message| outbox.send(DaemonLine::told(message));
                if told(list).await.is_err() || told(new_threads(&daemon)).await.is_err() {
                    return None;
                }
                writer(&daemon, daemon.remembered().writer())
            }
            Err(RecvError::Closed) => return None,
        };
        if outbox.send(DaemonLine::told(message)).await.is_err() {
            return None;
        }
    }
}

/// A roster that cannot be read is not sent; the next change sends it.
async fn follow_machines(
    daemon: Arc<Daemon>,
    mut changes: watch::Receiver<()>,
    outbox: mpsc::Sender<DaemonLine>,
) -> Option<ThreadId> {
    loop {
        changes.changed().await.ok()?;
        if let Ok(told) = daemon.machines.told()
            && outbox.send(DaemonLine::told(told)).await.is_err()
        {
            return None;
        }
    }
}

async fn follow_reachability(
    daemon: Arc<Daemon>,
    mut changes: watch::Receiver<ReachableBy>,
    outbox: mpsc::Sender<DaemonLine>,
) -> Option<ThreadId> {
    loop {
        changes.changed().await.ok()?;
        let (by, listening) = daemon.machines.reachability();
        outbox.send(DaemonLine::told(DaemonMessage::Reachability { by, listening })).await.ok()?;
    }
}

/// Each change after `changed` was last seen.
pub(super) async fn follow_schedules(
    daemon: Arc<Daemon>,
    mut changed: watch::Receiver<()>,
    outbox: mpsc::Sender<DaemonLine>,
) -> Option<ThreadId> {
    loop {
        changed.changed().await.ok()?;
        let ScheduleList { tasks, time_zone } = schedule_list(&daemon);
        outbox.send(DaemonLine::told(DaemonMessage::Schedules { tasks, time_zone })).await.ok()?;
    }
}

pub(super) fn schedule_list(daemon: &Daemon) -> ScheduleList {
    ScheduleList { tasks: daemon.schedules().list(), time_zone: crate::schedules::time::zone_name() }
}

fn whole_list(daemon: &Daemon, projects: Vec<Project>, threads: Vec<ThreadSummary>) -> DaemonMessage {
    let (agents, choosing) = (daemon.agents().names(), daemon.agents().choosing());
    let (accounts, remembered) = (daemon.accounts().listed(daemon.agents()), daemon.remembered().choices());
    DaemonMessage::List { agents, choosing, accounts, remembered, projects, threads }
}

fn new_threads(daemon: &Daemon) -> DaemonMessage {
    let remembered = daemon.remembered();
    DaemonMessage::NewThreads { mode: remembered.default_mode(), agent: remembered.last_agent() }
}

fn writer(daemon: &Daemon, writer: lithium_protocol::Writer) -> DaemonMessage {
    DaemonMessage::Writer { writer, writers: daemon.agents().writers() }
}
