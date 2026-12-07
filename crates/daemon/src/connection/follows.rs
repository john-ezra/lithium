use super::streams::Source;
use super::{Connection, Replying};
use crate::daemon::{Daemon, no_such_thread};
use crate::terminal::{Feed, TerminalFollower, TerminalOpening};
use crate::thread::ListChange;
use lithium_protocol::machines::ReachableBy;
use lithium_protocol::{
    DaemonLine, DaemonMessage, Ended, Failure, Project, Replied, RequestId, ScheduleList, Streamed, Subscription,
    TerminalEvent, TerminalNumber, ThreadId, ThreadSummary,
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
}

impl<W> Connection<'_, W> {
    /// Ends this connection's earlier following of the terminal as left.
    pub(super) fn follow_terminal<S: Subscription<Item = TerminalEvent, Outcome = ()>>(
        &mut self,
        request: RequestId,
        asked: &S,
        at: (ThreadId, TerminalNumber),
        opened: Option<TerminalOpening>,
    ) -> Replying {
        if let Some(&(_, earlier)) = self.terminals.get(&at) {
            self.leave_stream(earlier);
        }
        let source = match opened {
            Some(TerminalOpening::Terminal(terminal, feed)) => {
                self.terminals.insert(at, (terminal, request));
                Ok(Some(feed))
            }
            Some(TerminalOpening::Ended) => Ok(None),
            Some(TerminalOpening::Failed(reason)) => Err(Failure::failed(reason)),
            None => Err(Failure::not_found(no_such_thread(at.0))),
        };
        Replying::Now(self.open_stream(asked.replier(request), asked.streamer(request), source))
    }

    pub(super) fn followed_terminal(&self, at: (ThreadId, TerminalNumber)) -> Result<&TerminalFollower, Failure> {
        let unfollowed = || Failure::not_found("this connection does not follow that terminal");
        self.terminals.get(&at).map(|(terminal, _)| terminal).ok_or_else(unfollowed)
    }
}

/// A terminal followed, or `None` for one that had already ended, whose stream completes at once.
impl Source<TerminalEvent, ()> for Option<Feed> {
    async fn next(&mut self) -> Streamed<TerminalEvent, ()> {
        let event = match self {
            Some(feed) => feed.next().await,
            None => None,
        };
        event.map_or(Streamed::End(Ended::Completed(())), Streamed::Item)
    }
}

async fn follow_list(
    daemon: Arc<Daemon>,
    mut changes: broadcast::Receiver<ListChange>,
    outbox: mpsc::Sender<DaemonLine>,
) -> Option<()> {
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
) -> Option<()> {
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
) -> Option<()> {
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
) -> Option<()> {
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
