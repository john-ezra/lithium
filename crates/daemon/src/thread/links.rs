//! What a thread links to outside it: pull requests, which it may watch, and issues.

use super::Thread;
use super::log::Log;
use super::turn::WakeOf;
use crate::watch::{self, WatchRead};
use lithium_protocol::{
    Action, At, Attachment, Input, IssueLink, Item, ItemId, ItemKind, ItemState, LinkSource, PullRequestLink,
    PullRequestSnapshot, PullRequestWatch, ThreadEvent,
};

/// The thread as the pull requests it links reach it.
pub(crate) struct PullRequests<'a>(pub(super) &'a Thread);

impl PullRequests<'_> {
    pub(crate) fn links(&self) -> Vec<PullRequestLink> {
        self.0.record.peek().log.thread().pull_requests.clone()
    }

    pub(crate) fn link(&self, link: PullRequestLink) -> Result<bool, &'static str> {
        let mut state = self.0.record.peek();
        if state.log.thread().pull_requests.iter().any(|held| held.names(&link.host, &link.repository, link.number)) {
            return Ok(true);
        }
        let link = PullRequestLink { linked: Some(crate::projects::now()), ..link };
        match state.log.publish(ThreadEvent::PullRequestLinked { link: Box::new(link) }) {
            true => Ok(false),
            false => Err("Lithium is stopping, so the link was not kept."),
        }
    }

    pub(crate) fn unlink(&self, host: &str, repository: &str, number: u64) -> Result<bool, &'static str> {
        let mut state = self.0.record.peek();
        if !state.log.thread().pull_requests.iter().any(|held| held.names(host, repository, number)) {
            return Ok(false);
        }
        let unlinked =
            ThreadEvent::PullRequestUnlinked { host: host.to_owned(), repository: repository.to_owned(), number };
        match state.log.publish(unlinked) {
            true => Ok(true),
            false => Err("Lithium is stopping, so the link was not taken away."),
        }
    }

    /// A fresh read also reaches a pull request shown from the branch before it has been linked.
    pub(crate) fn read(&self, host: &str, repository: &str, number: u64, snapshot: &PullRequestSnapshot) -> Option<At> {
        let mut state = self.0.record.peek();
        let link = state.log.thread().shown_pull_requests().iter().find(|link| link.names(host, repository, number))?;
        if link.snapshot.as_ref() == Some(snapshot) {
            return None;
        }
        let event = if link.source == LinkSource::Branch {
            let found = PullRequestLink { snapshot: Some(snapshot.clone()), ..link.clone() };
            ThreadEvent::PullRequestFound { found: Some(Box::new(found)) }
        } else {
            ThreadEvent::PullRequestSynced {
                host: host.to_owned(),
                repository: repository.to_owned(),
                number,
                snapshot: snapshot.clone(),
            }
        };
        state.log.publish(event).then(|| state.log.at())
    }

    pub(crate) fn find(&self, found: Option<PullRequestLink>) {
        let mut state = self.0.record.peek();
        if state.log.thread().branch_pull_request != found {
            state.log.publish(ThreadEvent::PullRequestFound { found: found.map(Box::new) });
        }
    }

    pub(crate) fn watch(
        &self,
        link: PullRequestLink,
        watch: PullRequestWatch,
        snapshot: Option<PullRequestSnapshot>,
    ) -> Result<(), &'static str> {
        let mut state = self.0.record.peek();
        if let Some(refused) = state.log.thread().refuses(Action::Watch) {
            return Err(refused);
        }
        let (host, repository, number) = (link.host.clone(), link.repository.clone(), link.number);
        let linked = state.log.thread().pull_requests.iter().any(|held| held.names(&host, &repository, number));
        let link = PullRequestLink { linked: Some(crate::projects::now()), ..link };
        let synced = |snapshot| ThreadEvent::PullRequestSynced {
            host: host.clone(),
            repository: repository.clone(),
            number,
            snapshot,
        };
        let watched = ThreadEvent::PullRequestWatched {
            host: host.clone(),
            repository: repository.clone(),
            number,
            watch: Box::new(watch),
        };
        let kept = (linked || state.log.publish(ThreadEvent::PullRequestLinked { link: Box::new(link) }))
            && snapshot.is_none_or(|snapshot| state.log.publish(synced(snapshot)))
            && state.log.publish(watched);
        kept.then_some(()).ok_or("Lithium is stopping, so the watch was not kept.")
    }

    pub(crate) fn change_watch(
        &self,
        host: &str,
        repository: &str,
        number: u64,
        change: impl FnOnce(&mut PullRequestWatch),
    ) -> Result<bool, &'static str> {
        let mut state = self.0.record.peek();
        let link = state.log.thread().pull_requests.iter().find(|link| link.names(host, repository, number));
        let Some(watch) = link.and_then(PullRequestLink::watching) else { return Ok(false) };
        let mut changed = watch.clone();
        change(&mut changed);
        if changed == *watch {
            return Ok(true);
        }
        let (host, repository) = (host.to_owned(), repository.to_owned());
        let watched = ThreadEvent::PullRequestWatched { host, repository, number, watch: Box::new(changed) };
        match state.log.publish(watched) {
            true => Ok(true),
            false => Err("Lithium is stopping, so the change to the watch was not kept."),
        }
    }

    pub(crate) fn end_watches(&self) {
        end_watches(&mut self.0.record.peek().log);
    }

    pub(crate) fn unreachable(&self, url: &str) {
        self.0.record.peek().checking.remove(url);
    }

    /// News is not told while a turn runs or a message is about to open one, since the turn may overtake it or learn it
    /// by itself. Its watch is left as it was, for a read once the turn has ended to tell the news, as a task that ends
    /// meanwhile is told of then. Returns the pull requests that wait for such a read.
    pub(crate) fn read_watches(&self, reads: Vec<WatchRead>) -> Vec<(String, String, u64)> {
        let mut state = self.0.record.peek();
        let hears = !state.turn.running() && state.log.thread().next_waiting().is_none();
        let (mut news, mut owed) = (Vec::new(), Vec::new());
        for read in reads {
            let WatchRead { host, repository, number, started, watch, snapshot, news: found } = read;
            let Some(link) =
                state.log.thread().pull_requests.iter().find(|link| link.names(&host, &repository, number))
            else {
                continue;
            };
            if link.watching().is_none_or(|on| on.started != started) {
                continue;
            }
            let url = link.url.clone();
            let watched = link.watch.as_deref() != Some(&watch);
            if let Some(snapshot) = snapshot.filter(|snapshot| link.snapshot.as_ref() != Some(snapshot)) {
                let (host, repository) = (host.clone(), repository.clone());
                state.log.publish(ThreadEvent::PullRequestSynced { host, repository, number, snapshot });
            }
            if !watch.ended && watch.checks_pending == Some(true) {
                state.checking.insert(url);
            } else {
                state.checking.remove(&url);
            }
            if found.is_some() && !hears {
                owed.push((host, repository, number));
                continue;
            }
            if watched {
                let watch = Box::new(watch);
                state.log.publish(ThreadEvent::PullRequestWatched { host, repository, number, watch });
            }
            news.extend(found);
        }
        let Some((text, summary)) = watch::wake(news) else { return owed };
        let queued = {
            let state = &mut *state;
            state.turn.queue_wake(&mut state.log, text, WakeOf::News(summary)).is_some()
        };
        drop(state);
        if queued {
            self.0.wake_answering();
        }
        owed
    }

    pub(crate) fn commands_since(&self, since: Option<ItemId>) -> Vec<(ItemId, String)> {
        let state = self.0.record.lock();
        let items = &state.log.thread().items;
        let from = since.and_then(|since| items.iter().position(|item| item.id == since)).map_or(0, |at| at + 1);
        let completed = |item: &&Item| item.kind == ItemKind::ToolCall && item.state == ItemState::Complete;
        items[from..]
            .iter()
            .filter(completed)
            .filter_map(|item| Some((item.id, command_of(item)?.to_owned())))
            .collect()
    }
}

pub(super) fn end_watches(log: &mut Log) {
    let ended: Vec<ThreadEvent> = (log.thread().pull_requests.iter())
        .filter_map(|link| {
            let watch = Box::new(PullRequestWatch { ended: true, ..link.watching()?.clone() });
            let (host, repository, number) = (link.host.clone(), link.repository.clone(), link.number);
            Some(ThreadEvent::PullRequestWatched { host, repository, number, watch })
        })
        .collect();
    for event in ended {
        log.publish(event);
    }
}

/// Whole where the conversation keeps it, else its opening; a call kept before calls' inputs were gives the call's
/// line.
pub(crate) fn command_of(item: &Item) -> Option<&str> {
    match &item.input {
        Some(Input::Command { command: Attachment::Inline { text, .. } }) => Some(text),
        Some(Input::Command { command: Attachment::Stored { preview: Some(opening), .. } }) => Some(opening),
        Some(Input::Command { .. }) | None => Some(&item.text),
        Some(Input::Edit { .. } | Input::Tool { .. }) => None,
    }
}

/// The thread as the issues it links reach it.
pub(crate) struct Issues<'a>(pub(super) &'a Thread);

impl Issues<'_> {
    pub(crate) fn links(&self) -> Vec<IssueLink> {
        self.0.record.peek().log.thread().issues.clone()
    }

    pub(crate) fn link(&self, link: IssueLink) -> Option<bool> {
        let mut state = self.0.record.peek();
        if state.log.thread().issues.iter().any(|held| held.names(&link.team, &link.key)) {
            return Some(true);
        }
        state.log.publish(ThreadEvent::IssueLinked { link }).then_some(false)
    }

    pub(crate) fn unlink(&self, team: &str, key: &str) -> Option<Option<IssueLink>> {
        let mut state = self.0.record.peek();
        let Some(held) = state.log.thread().issues.iter().find(|held| held.names(team, key)).cloned() else {
            return Some(None);
        };
        let event = ThreadEvent::IssueUnlinked { team: held.team.clone(), key: held.key.clone() };
        state.log.publish(event).then_some(Some(held))
    }
}
