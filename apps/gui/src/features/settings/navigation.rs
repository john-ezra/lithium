//! A sidebar selection leads to a page. Its rows carry the actions to run, including the machine when a search result points to one.

use super::{
    Act, Ask, Choice, ConfigAction, Daemons, DialogKind, Line, Machine, Mark, Menus, Opening, Section, Settings,
    SigningIn, settings,
};
use gpui::{App, Context, Focusable, Window};
use lithium_client::settings::Apart;

impl Settings {
    pub(super) fn searching(&self, cx: &App) -> bool {
        !self.search.read(cx).value().trim().is_empty()
    }

    pub(super) fn editing(&self, cx: &App) -> bool {
        self.logins.showing()
            || self.within.as_ref().is_some_and(|page| page.asks())
            || self.configuration.typing()
            || self.projects.field_focus(cx).is_some()
            || self.projects.has_input(cx)
    }

    pub(super) fn marked(&self, lines: &[Line]) -> Option<Mark> {
        let stops = Line::stops(lines);
        let Some(_) = self.page else {
            return self.at.and_then(|mark| settings::landing(&stops, mark)).or_else(|| settings::first(&stops));
        };
        let kept = self.cursor.map(Mark::Act).and_then(|mark| settings::landing(&stops, mark));
        let found = || self.at.and_then(|found| settings::opens_at(found, lines)).map(Mark::Act);
        let chosen = || {
            lines.iter().find_map(|line| match line {
                Line::Choice { mark: mark @ Mark::Act(Act::Configure(action)), .. } if action.marked_first() => {
                    Some(*mark)
                }
                Line::Choice { mark, chosen: true, .. } => Some(*mark),
                _ => None,
            })
        };
        kept.or_else(found).or_else(chosen).or_else(|| settings::first(&stops))
    }

    pub(super) fn mark_archive(&mut self, lines: &[Line], cx: &App) -> Option<Mark> {
        let stops = Line::stops(lines);
        let before = self.cursor.map(Mark::Act);
        let kept = before.and_then(|mark| settings::landing(&stops, mark));
        let nearby = || settings::neighbor(&self.archive_stops, &stops, before?);
        let marked = kept.or_else(nearby).or_else(|| settings::first(&stops));
        self.archive_stops = stops;
        if marked != before {
            self.menu = None;
            self.cursor = match marked {
                Some(Mark::Act(act)) => {
                    self.reveal(lines, Mark::Act(act), true, cx);
                    Some(act)
                }
                _ => None,
            };
        }
        marked
    }

    /// The wide dialog previews the highlighted section until its rows have the keys.
    pub(super) fn section(&self) -> Section {
        self.page.unwrap_or(match self.at {
            Some(Mark::Section(section)) => section,
            _ => Section::Local,
        })
    }

    /// What shows has changed whole: it shows from its top, or as little below it as brings the marked row into view.
    pub(super) fn show_from_top(&self, cx: &App) {
        self.scroll.set_offset(Default::default());
        if let Some(act) = self.cursor {
            self.reveal(&self.lines(cx), Mark::Act(act), false, cx);
        }
    }

    fn reveal(&self, lines: &[Line], mark: Mark, leading: bool, cx: &App) {
        let scroll = if self.page.is_none() && !self.searching(cx) { &self.sidebar } else { &self.scroll };
        let mut first = 0;
        for (row, group) in super::layout::rows(lines).enumerate() {
            if group.iter().any(|line| line.holds(mark)) {
                scroll.scroll_to_item(if leading { first } else { row });
                return;
            }
            if group[0].stop().is_some() {
                first = row + 1;
            }
        }
    }

    pub(super) fn step(&mut self, lines: &[Line], down: isize, cx: &App) {
        let Some(mark) = settings::stepped(&Line::stops(lines), self.marked(lines), down) else { return };
        match mark {
            Mark::Section(_) | Mark::Setting(..) => {
                self.at = Some(mark);
                if !self.searching(cx) {
                    self.scroll.scroll_to_item(0);
                }
            }
            Mark::Act(act) => self.cursor = Some(act),
        }
        self.reveal(lines, mark, down < 0, cx);
    }

    /// Leave Left to the page's Back action at the start of a row.
    pub(super) fn step_across(&mut self, by: isize, cx: &App) -> bool {
        if self.page != Some(Section::Updates) {
            return false;
        }
        let lines = self.lines(cx);
        let marked = self.marked(&lines);
        let Some(row) = super::layout::button_row(&lines, marked) else { return false };
        let Some(mark @ Mark::Act(act)) = settings::stepped(&Line::stops(row), marked, by) else { return false };
        self.cursor = Some(act);
        self.reveal(&lines, mark, false, cx);
        true
    }

    pub(super) fn leave_page(&mut self, cx: &App) {
        self.asked.sign_ins.hide();
        self.logins.close(&mut SigningIn::new(cx));
        self.projects.put_away(cx);
        self.configuration.put_away();
        self.page = None;
        self.cursor = None;
        self.archive_stops.clear();
        self.menu = None;
        self.within = None;
        self.said = None;
    }

    pub(super) fn sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.searching(cx) {
            self.at = Some(Mark::Section(self.section().root(self.remote)));
        }
        self.leave_page(cx);
        self.remote = None;
        self.from_accounts = false;
        self.scroll.scroll_to_item(0);
        if let Some(mark) = self.at {
            self.reveal(&self.lines(cx), mark, true, cx);
        }
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn enter(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_page(cx);
        self.page = Some(section);
        self.scroll.scroll_to_item(0);
        window.focus(&self.focus, cx);
        let machine = self.machine();
        if matches!(section, Section::Providers | Section::Accounts | Section::Threads) {
            super::load_agent_settings(machine, cx);
        }
        if section.is_accounts() {
            self.logins.set_machine((section == Section::Accounts).then_some(machine));
            self.follow_logins(cx);
        }
        let name = self.remote.map(|machine| Daemons::global(cx).snapshot().roster().name(machine));
        if name.as_deref() == Some("") {
            return;
        }
        match section {
            Section::Projects => self.projects.entered(cx),
            Section::Configuration => self.configuration.open(ConfigAction::OpenOn(machine), cx),
            Section::Library => self.configuration.open(ConfigAction::Open, cx),
            Section::Updates => self.cursor = self.updates.open(false, cx).map(Act::from),
            _ => {}
        }
        if let Some(apart) = section.apart() {
            let opening = match apart {
                Apart::Keys => {
                    self.back(window, cx);
                    Opening::Plain(DialogKind::Keys)
                }
                Apart::Schedules => Opening::Plain(DialogKind::Schedules),
                Apart::Linear => Opening::LinearKey,
                Apart::Machines if section == Section::Connection => Opening::Connection(machine),
                Apart::Machines => Opening::Plain(DialogKind::Machines),
            };
            cx.emit(Ask::PutUp(opening));
        }
    }

    /// Rebuild the same topic for the new target. No edit, sign-in or confirmation travels with it.
    pub(super) fn switch_to(&mut self, machine: Machine, window: &mut Window, cx: &mut Context<Self>) {
        if self.remote == Some(machine) || machine == Machine::HERE {
            return;
        }
        let page = self.section();
        let within = self.within.as_ref().map(|page| page.opened_by());
        self.remote = Some(machine);
        self.enter(page, window, cx);
        let choice = match within {
            Some(Choice::Proxies(_)) => Choice::Proxies(machine),
            Some(Choice::Accounts(_)) => Choice::Accounts(machine),
            _ => return,
        };
        self.act(choice.into(), window, cx);
    }

    pub(super) fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.page else { return };
        let root = page.root(self.remote);
        self.asked.sign_ins.hide();
        if let Some(within) = self.within.take() {
            if self.searching(cx)
                && matches!(self.at, Some(Mark::Setting(_, Act::Chose(Choice::Proxies(_) | Choice::Accounts(_)))))
            {
                self.sidebar(window, cx);
                return;
            }
            self.follow_logins(cx);
            self.cursor = Some(within.opened_by().into());
        } else if self.from_accounts && page == Section::Accounts {
            let machine = self.machine();
            self.remote = None;
            self.from_accounts = false;
            self.enter(Section::AllAccounts, window, cx);
            self.cursor = Some(Choice::On(machine, Section::Accounts).into());
        } else if self.searching(cx) {
            self.sidebar(window, cx);
            return;
        } else if page != root {
            self.enter(root, window, cx);
            self.cursor = Some(Choice::Open(page).into());
        } else if let Some(machine) = self.remote.take() {
            self.enter(Section::Remote, window, cx);
            self.cursor = Some(Choice::Remote(machine).into());
        } else {
            self.sidebar(window, cx);
            return;
        }
        if let Some(act) = self.cursor {
            self.reveal(&self.lines(cx), Mark::Act(act), true, cx);
        }
    }

    pub(super) fn choose(&mut self, mark: Mark, window: &mut Window, cx: &mut Context<Self>) {
        self.said = None;
        self.menu = None;
        match mark {
            Mark::Section(section) => {
                self.at = Some(mark);
                self.enter(section, window, cx);
            }
            Mark::Setting(section, act) => {
                self.at = Some(mark);
                match act {
                    Act::Chose(Choice::Remote(machine)) => {
                        self.remote = Some(machine);
                        self.enter(Section::Remote, window, cx);
                    }
                    Act::Chose(Choice::Proxies(machine) | Choice::Accounts(machine)) => {
                        self.remote = (machine != Machine::HERE).then_some(machine);
                        self.enter(section, window, cx);
                        self.act(act, window, cx);
                    }
                    Act::Chose(Choice::On(..) | Choice::Open(_)) => self.act(act, window, cx),
                    _ => {
                        self.enter(section, window, cx);
                        let lines = self.lines(cx);
                        if let Some(mark) = self.marked(&lines) {
                            self.reveal(&lines, mark, true, cx);
                        }
                    }
                }
            }
            Mark::Act(act) => {
                if self.page.is_none() {
                    self.enter(self.section(), window, cx);
                }
                let menu = self.within.as_ref().and_then(|page| page.opens_menu(act, cx));
                let act = menu.unwrap_or(act);
                let mark = Mark::Act(act);
                self.cursor = Some(act);
                let lines = self.lines(cx);
                if menu.is_some() || matches!(act, Act::Chose(Choice::Archived(..))) {
                    self.reveal(&lines, mark, false, cx);
                }
                let stops = Line::stops(&lines);
                if matches!(act, Act::Chose(Choice::ResetPreference(_)))
                    && let Some(Mark::Act(control)) = settings::stepped(&stops, Some(mark), -1)
                {
                    self.cursor = Some(control);
                }
                if let Some(highlighted) = settings::dropdown(&stops, mark) {
                    self.open_menu(highlighted, &lines);
                } else {
                    self.act(act, window, cx);
                }
            }
        }
        cx.notify();
    }
}
