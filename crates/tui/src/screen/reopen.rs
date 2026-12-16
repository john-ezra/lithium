//! Replacing this interface with the one an update installed, and taking up what the one before this left.
use super::*;
use crate::feature::Tone;
use crate::reopen::{Found, Left, LeftDraft, Replace, Wanted};

/// How far this interface is from being replaced.
#[derive(Default)]
pub(super) enum Reopening {
    #[default]
    No,
    /// It waits for what is typed where nothing carries it: a dialog, a question of the list's, or an answer to an
    /// agent's question.
    Due,
    /// The installed program is being found.
    Looking,
}

impl Screen {
    /// Asked by Settings once this machine is updated, and by the loss of a daemon that speaks only to a newer one.
    pub(super) fn reopen(&mut self) {
        if !matches!(self.reopening, Reopening::Looking) {
            self.reopening = Reopening::Due;
        }
    }

    pub(super) fn reopen_due(&mut self, app: &App) {
        if !matches!(self.reopening, Reopening::Due) {
            return;
        }
        let covered = match self.stack().dialog() {
            Some(DialogKind::Settings) => !self.dialogs.borrow().settings.shows_updates(),
            dialog => dialog.is_some(),
        };
        let answering = match &*self.page.shown {
            PageContents::Thread(conversation) => conversation.borrow().answering(),
            PageContents::New(_) => false,
        };
        let aside = || self.children_shown().any(|(_, conversation)| conversation.borrow().answering());
        if !covered && !self.list.asks_the_user() && !answering && !aside() {
            self.reopening = Reopening::Looking;
            let _ = app.proxy().send(Wanted);
        }
    }

    pub(super) fn found(&mut self, app: &App, Found(found): &Found) {
        let replace = found.clone().and_then(|program| {
            let state = self.interface.state().ok_or("there is no folder to keep what you typed in")?;
            let left = self.left().write(state).map_err(|error| format!("cannot keep what you typed: {error}"))?;
            Ok(Replace { program, left })
        });
        match replace {
            Ok(replace) => {
                let _ = app.proxy().send(replace);
            }
            Err(why) => {
                let why = one_line(app, &why);
                self.reopening = Reopening::No;
                let lost = self.daemons.down(Machine::HERE).is_some_and(|down| down.outage == Outage::Newer);
                if lost {
                    let reason = format!(
                        "its daemon runs a newer Lithium, which could not take over here ({why}); copy anything \
                         unsent, then quit and open lithium again"
                    );
                    self.daemons.give_up(Machine::HERE, reason);
                    self.hear(app);
                }
                let said = format!("Lithium did not reopen: {why}.");
                if self.stack().dialog() == Some(DialogKind::Settings) {
                    self.dialogs.borrow_mut().settings.tell(&said);
                    self.marks.over(app);
                } else if !lost || self.on != Machine::HERE {
                    self.note(said);
                }
                self.marks.page(app);
            }
        }
    }

    fn left(&self) -> Left {
        Left {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            machine: self.machines.paired_name(self.on),
            thread: self.shown_id().map(|id| id.id),
            explicit_draft: self.explicit_draft,
            parked: self.list.parked().map(|parked| LeftDraft::of(parked, &self.machines)).collect(),
            notes: self.dialogs.borrow().settings.updates.not_updated(),
            untaken: self.daemons.untaken(),
            file: None,
        }
    }

    /// As the screen is built, before anything is typed in it.
    pub(super) fn take_up(&mut self, app: &App, left: Left) {
        let Left { version, explicit_draft, parked, notes, mut untaken, .. } = left;
        untaken.identify_commands(|text| {
            text == crate::handoff::REQUEST || text == "/compact" || text.starts_with("/goal ")
        });
        self.daemons.take_up(untaken);
        for parked in parked.into_iter().filter_map(|draft| draft.parked(&self.machines)) {
            self.list.park(parked);
        }
        match self.shown_id() {
            Some(id) => self.take_up_edit(app, id),
            None => self.explicit_draft = explicit_draft,
        }
        if self.daemons.unsent().starting()
            && let Some(new) = self.page.shown.new_mut()
        {
            new.start(false);
        }
        if !version.is_empty() && version != env!("CARGO_PKG_VERSION") {
            self.note(Note { said: format!("Lithium is updated to {}.", env!("CARGO_PKG_VERSION")), tone: Tone::News });
        }
        for note in notes {
            self.note(note);
        }
        self.show_page_draft(app);
        self.see_new();
        self.redraw(app);
    }
}
