//! The selected machine belongs to Settings, independently of the thread under it.
use super::*;
use std::cell::Cell;
use std::rc::Rc;

impl Settings {
    pub fn target(&self) -> Machine {
        self.remote().unwrap_or(Machine::HERE)
    }

    pub fn remote(&self) -> Option<Machine> {
        self.remote.as_ref().map(|(machine, _)| *machine)
    }

    pub fn connection(&self) -> Option<Option<String>> {
        matches!(self.cursor, Some(Act::Chose(Choice::Open(Section::Connection))))
            .then(|| self.remote.as_ref().map(|(_, name)| name.clone()))
    }

    pub fn enter(&mut self, section: Section) -> Option<SettingsChoice> {
        self.at = Some(Mark::Section(section.root(self.remote())));
        self.visit(section)
    }

    pub(super) fn visit(&mut self, section: Section) -> Option<SettingsChoice> {
        let root = section.root(self.remote());
        if let Some(apart) = section.apart() {
            self.page = (root != section && self.searched != Some(section)).then_some(root);
            self.cursor = Some(Act::Chose(Choice::Open(section)));
            return Some(SettingsChoice::Show(apart));
        }
        self.reset_page();
        self.page = Some(section);
        if section.is_accounts() {
            self.logins.set_machine((section == Section::Accounts).then(|| self.target()));
        }
        if matches!(section, Section::Accounts | Section::Threads | Section::Providers) {
            return Some(SettingsChoice::Act(Act::Chose(Choice::Connect(self.target()))));
        }
        if section.is_configuration() {
            let action = if section == Section::Configuration {
                ConfigAction::OpenOn(self.target())
            } else {
                ConfigAction::Open
            };
            return Some(SettingsChoice::Act(Act::Configure(action)));
        }
        if section.is_updates() {
            let target = match (section, &self.remote) {
                (Section::GroupUpdates, _) => UpdateTarget::Group,
                (_, Some((_, name))) => UpdateTarget::Remote(name.clone()),
                (_, None) => UpdateTarget::Local,
            };
            self.cursor = self.updates.review(target).map(Act::Manage);
            return Some(SettingsChoice::Act(Act::Manage(Manage::Enter)));
        }
        None
    }

    pub(super) fn activate(&mut self, mark: Mark, model: &Model) -> Option<SettingsChoice> {
        self.remote = None;
        self.at = Some(mark);
        let mut page = match mark {
            Mark::Setting(section, _) | Mark::Section(section) => section,
            Mark::Act(_) => return None,
        };
        if let Mark::Setting(_, Act::Chose(choice)) = mark {
            match choice {
                Choice::Remote(machine) | Choice::On(machine, _) | Choice::Proxies(machine) => {
                    self.select(machine, model);
                    if let Choice::On(_, section) = choice {
                        page = section;
                    } else if let Choice::Proxies(_) = choice {
                        self.page = None;
                        self.cursor = Some(Act::Chose(choice));
                        return Some(SettingsChoice::Act(Act::Chose(choice)));
                    }
                }
                Choice::Open(section) => page = section,
                _ => {}
            }
        }
        self.searched = (!self.navigation.input.value().is_empty()).then_some(page);
        self.visit(page)
    }

    pub fn navigate(&mut self, target: Option<Mark>, model: &Model) -> DialogOutcome {
        self.said = None;
        self.pending_project = None;
        self.remote = None;
        self.from_accounts = None;
        self.searched = None;
        self.open = None;
        self.switching = None;
        let Some(mark) = target else {
            self.reset_page();
            return DialogOutcome::Took;
        };
        if self.page.is_some() {
            self.navigation.input.set_value("");
        }
        let choice = self.activate(mark, model);
        self.chose(choice)
    }

    pub(super) fn select(&mut self, machine: Machine, model: &Model) {
        self.remote = (machine != Machine::HERE).then(|| (machine, model.machine_name(machine)));
    }

    pub(super) fn change_machine(&mut self, machine: Machine, model: &Model) -> Option<SettingsChoice> {
        self.select(machine, model);
        if self.switching.is_some() {
            return self.resume_editor();
        }
        self.visit(self.page.unwrap_or(Section::Remote))
    }

    pub fn switch_editor(&mut self, kind: DialogKind) -> bool {
        let Some(machine) = self.remote() else { return false };
        let choice = match kind {
            DialogKind::Machines if self.connection().is_some() => Choice::Open(Section::Connection),
            DialogKind::Proxies => Choice::Proxies(machine),
            DialogKind::Accounts => Choice::Accounts(machine),
            DialogKind::Writer => Choice::Writer,
            _ => return false,
        };
        self.switching = Some(choice);
        self.page.get_or_insert(Section::Remote);
        self.open_switcher(machine);
        true
    }

    pub(super) fn resume_editor(&mut self) -> Option<SettingsChoice> {
        let choice = match self.switching.take()? {
            Choice::Accounts(_) => Choice::Accounts(self.target()),
            Choice::Proxies(_) => Choice::Proxies(self.target()),
            other => other,
        };
        self.cursor = Some(Act::Chose(choice));
        if let Choice::Open(section) = choice {
            return self.visit(section);
        }
        if matches!(self.at, Some(Mark::Setting(_, Act::Chose(Choice::Proxies(_))))) {
            self.page = None;
        }
        Some(SettingsChoice::Act(Act::Chose(choice)))
    }

    pub(super) fn open_switcher(&mut self, machine: Machine) {
        let mark = Mark::Act(Act::Chose(Choice::Remote(machine)));
        self.open = Some(mark);
        self.put(mark);
    }

    pub(super) fn back(&mut self) {
        let previous = self.page.take();
        self.reset_page();
        if let Some(machine) = self.from_accounts.take() {
            self.remote = None;
            self.page = Some(Section::AllAccounts);
            self.cursor = Some(Act::Chose(Choice::On(machine, Section::Accounts)));
            return;
        }
        if let Some(section) = previous.filter(|section| self.searched != Some(*section)) {
            let root = section.root(self.remote());
            if section != root {
                self.page = Some(root);
                self.cursor = Some(Act::Chose(Choice::Open(section)));
                return;
            }
            if let Some(machine) = self.remote() {
                self.page = Some(Section::Remote);
                self.cursor = Some(Act::Chose(Choice::Remote(machine)));
            }
        }
        self.remote = None;
        self.from_accounts = None;
        self.searched = None;
    }
}

/// The remote picker sits alongside the title in editors that draw their own pages.
/// While a prompt is up the name stays in view and the prompt owns every key.
pub(crate) struct MachinePicker {
    pub label: Text,
    enabled: Rc<Cell<bool>>,
    unavailable: Option<String>,
}

impl MachinePicker {
    pub fn new(app: &App, clicks: &Clicks) -> Self {
        let label = Text::new(app, "").wrap(WrapMode::None);
        let enabled = Rc::new(Cell::new(false));
        let active = enabled.clone();
        clicks.within(&label, move |_, _, _| {
            active.get().then(|| crate::keys::key_named("m").map(crate::click::Click::Key)).flatten()
        });
        Self { label, enabled, unavailable: None }
    }

    pub fn draw(&self, app: &App, machine: Option<&str>, enabled: bool, inside: usize) {
        self.enabled.set(machine.is_some() && enabled);
        let suffix = if self.enabled.get() { " ▾" } else { "" };
        let name =
            machine.map(|name| cut_end(app, &one_line(app, name), (inside / 2).saturating_sub(2))).unwrap_or_default();
        self.label.set_text(format!("{name}{suffix}"));
    }

    pub fn hints(&self, mut hints: Vec<Hint>) -> Vec<Hint> {
        if self.enabled.get() {
            hints.push(Hint::own("m", "switch machine"));
        }
        hints
    }

    pub(super) fn set(&self, text: impl Into<String>, enabled: bool) {
        self.enabled.set(enabled);
        self.label.set_text(text.into());
    }

    /// Agent editors require live offers. Merely viewing a machine's overview never opens its work link.
    pub fn connect(&mut self, app: &App, machine: Machine, cx: &mut dyn Context) {
        if !cx.daemons().machines().is_controller(machine) {
            cx.daemons().connect(machine);
        }
        self.follow(app, machine, cx);
    }

    pub fn follow(&mut self, app: &App, machine: Machine, cx: &mut dyn Context) -> bool {
        let hosts = hosts(app, cx.daemons(), machine);
        let reason = settings::unavailable::<Act>(machine, &hosts).map(|lines| match lines.first() {
            Some(Line::Said(reason)) => reason.clone(),
            _ => "Connecting…".to_owned(),
        });
        let changed = reason != self.unavailable;
        self.unavailable = reason;
        changed
    }

    pub fn waiting(&self, app: &App, rows: &View, keys: &Text, named: &KeysLine, width: u16) -> bool {
        let Some(reason) = &self.unavailable else { return false };
        rows.clear().add(&Text::new(app, reason).padding_x(1).fg(app.theme().muted));
        keys.set_text(named.row(app, self.hints(vec![Hint::own("esc", "back")]), usize::from(width)));
        true
    }

    pub fn key(&self, key: &KeyEvent, back: bool) -> Option<DialogOutcome> {
        if self.opens(key) {
            return Some(DialogOutcome::SwitchMachine);
        }
        self.unavailable.as_ref()?;
        Some(if key.kind == KeyEventKind::Press && (back || key.matches("escape")) {
            DialogOutcome::Settings(None)
        } else {
            DialogOutcome::Took
        })
    }

    pub fn opens(&self, key: &KeyEvent) -> bool {
        self.enabled.get() && key.kind == KeyEventKind::Press && key.matches("m")
    }
}
