use super::{Action, AgentSettings, Configures, Fit, Line, Question, choice, shown_reason, status};
use crate::data::{
    Availability, Configuration, Configure, DistributionChange, LibraryReport, MemberId, SkillDistribution,
};
use crate::local::{folder_as_shown, home};
use crate::machine::Machine;
use crate::models::provider_name;
use crate::response::Response;
use crate::response::machines::MachinesResponse;
use crate::revision::Revision;
use crate::skills::Destination;

#[derive(Default)]
pub(super) enum Target<T> {
    #[default]
    Local,
    Unavailable(&'static str),
    Group(Box<Group<T>>),
    Selected(Destination),
}

pub(super) struct Group<T> {
    revision: Revision,
    configuration: Revision,
    rows: Vec<Row<T>>,
    page: Page,
    saving: Option<T>,
}

struct Row<T> {
    target: Destination,
    pending: Option<T>,
    status: Option<Box<Configuration>>,
    error: Option<String>,
}

enum Page {
    Overview,
    Folders,
    Status(Machine),
    Review(DistributionChange),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Folders,
    Status(Machine),
    Review(Machine),
    Enabled,
    Toggle(usize),
    Stop,
    Save,
    Back,
}

fn row<A: From<Action>>(edit: Edit, name: &str, detail: &str, chosen: bool) -> Line<A> {
    choice(Action::Group(edit), name, detail, chosen)
}

impl<T> Target<T> {
    pub(super) fn path(&self, path: &str) -> String {
        match self.remote() {
            Some(_) => path.to_owned(),
            None => folder_as_shown(path, home().as_deref().and_then(|home| home.to_str())),
        }
    }

    pub(super) fn name(&self) -> Option<&str> {
        match self {
            Self::Selected(destination) => Some(&destination.name),
            _ => None,
        }
    }

    pub(super) fn remote(&self) -> Option<&str> {
        match self {
            Self::Selected(destination) if destination.machine != Some(Machine::HERE) => Some(&destination.name),
            _ => None,
        }
    }
}

impl<T: Copy + Eq> AgentSettings<T> {
    /// The machine whose library the page shows.
    pub fn machine(&self) -> Machine {
        match &self.target {
            Target::Selected(destination) => destination.machine.unwrap_or(Machine::HERE),
            _ => Machine::HERE,
        }
    }

    pub fn title(&self, fit: &dyn Fit) -> String {
        let name = match &self.target {
            Target::Group(group) if let Page::Status(machine) = group.page => {
                group.find(machine).map(|r| r.target.name.as_str())
            }
            _ => self.target.name(),
        };
        let title = crate::settings::Section::Library.name();
        match name {
            Some(name) => format!("{title} / {}", fit.one_line(name)),
            None => title.to_owned(),
        }
    }

    pub(super) fn choosing_directory(&self) -> bool {
        self.previous.as_ref().is_some_and(|group| matches!(group.page, Page::Folders))
    }

    /// Whether the page shows the library of a machine chosen among the group's.
    pub fn selected(&self) -> bool {
        matches!(self.target, Target::Selected(..))
    }

    pub(super) fn group_back(&mut self) -> Option<Action> {
        let Target::Group(group) = &mut self.target else { return None };
        let focus = match &group.page {
            Page::Overview => return None,
            Page::Status(machine) => Edit::Status(*machine),
            Page::Review(d) if d.expected.source.is_some() => Edit::Enabled,
            Page::Folders | Page::Review(_) => Edit::Folders,
        };
        group.page = Page::Overview;
        self.error = None;
        Some(Action::Group(focus))
    }

    pub(super) fn reading_status(&self) -> bool {
        matches!(&self.target, Target::Group(g) if matches!(g.page, Page::Status(_)))
    }

    /// The library page can also open this question. Review the group’s selection there too, so a change of
    /// membership withdraws the question and a later edit cannot replace the selection under review.
    pub(super) fn review_stop(&mut self) {
        if self.selected()
            && let Some(group) = self.edit_group()
        {
            group.review_enabled();
        }
    }

    pub(super) fn stop_question(&self, fit: &dyn Fit) -> Option<Question> {
        let Target::Group(group) = &self.target else { return None };
        let Page::Review(change) = &group.page else { return None };
        let source = group.source(change.expected.source.as_ref())?;
        let name = fit.one_line(&source.target.name);
        Some(Question {
            question: format!("Stop sharing skills from {name}?"),
            says: "Every machine keeps its files and links. Automatic updates stop.".to_owned(),
        })
    }

    /// Follows the group while the page shows: each machine is read again as the configuration moves, and the rows
    /// again as the machines do.
    pub fn follow_group(&mut self, cx: &mut dyn Configures<Ticket = T>) {
        if let Target::Group(group) = &mut self.target {
            let revision = cx.group_told();
            if group.saving.is_none()
                && !matches!(group.page, Page::Review(_))
                && group.configuration != cx.configuration_revision()
                && !group.rows.iter().any(|r| r.pending.is_some())
            {
                group.configuration = cx.configuration_revision();
                for row in &mut group.rows {
                    row.inspect(cx);
                }
            }
            if group.revision != revision && group.saving.is_none() {
                group.revision = revision;
                let current = cx.skill_destinations();
                if !group.rows.iter().map(|r| &r.target).eq(&current) {
                    let reviewing = matches!(group.page, Page::Review(_));
                    **group = Group::open(cx);
                    if reviewing {
                        self.error = Some("Machines changed. Review the selection again.".into());
                    }
                }
            }
        }
    }

    pub(super) fn enter(&mut self, machine: Machine, cx: &mut dyn Configures<Ticket = T>) -> bool {
        let Target::Group(group) = &self.target else { return false };
        let Some(row) = group.find(machine) else { return false };
        if !cx.skill_destinations().contains(&row.target) {
            self.error = Some("Machine changed. Refresh and try again.".into());
            return false;
        }
        let target = Target::Selected(row.target.clone());
        let Target::Group(previous) = std::mem::take(&mut self.target) else { return false };
        *self = Self { target, previous: Some(previous), ..Self::default() };
        true
    }

    fn edit_group(&mut self) -> Option<&mut Group<T>> {
        if self.selected() {
            let machine = self.machine();
            let status = self.status.take()?;
            let mut group = self.previous.take()?;
            if let Some(row) = group.rows.iter_mut().find(|r| r.target.machine == Some(machine)) {
                row.status = Some(Box::new(status));
            }
            *self = Self { target: Target::Group(group), ..Self::default() };
        }
        let Target::Group(group) = &mut self.target else { return None };
        self.error = None;
        Some(group)
    }

    pub(super) fn group_action(&mut self, edit: Edit, cx: &mut dyn Configures<Ticket = T>) {
        let Some(group) = self.edit_group() else { return };
        if group.saving.is_some() {
            return;
        }
        match edit {
            Edit::Back => group.page = Page::Overview,
            Edit::Folders => group.page = Page::Folders,
            Edit::Status(machine) => group.page = Page::Status(machine),
            Edit::Review(_) if group.rows.iter().any(|r| r.pending.is_some() && r.status.is_none()) => {
                self.error = Some("Checking machines. Try again when they finish.".into());
            }
            Edit::Review(machine) => {
                if !group.review(machine) {
                    self.error = Some("Refresh to check the library and group membership.".into());
                }
            }
            Edit::Enabled => group.review_enabled(),
            Edit::Toggle(index) => {
                if let Page::Review(change) = &mut group.page
                    && let Some(row) = group.rows.get(index)
                {
                    row.target.toggle(change);
                }
            }
            Edit::Stop | Edit::Save => {
                let Page::Review(change) = &mut group.page else { return };
                if edit == Edit::Stop {
                    change.desired = SkillDistribution::default();
                }
                if change.desired == change.expected {
                    return;
                }
                let ticket = cx.configure_agents(None, Configure::Distribute(Box::new(change.clone())));
                group.saving = Some(ticket);
            }
        }
    }

    pub(super) fn group_answer(
        &mut self,
        fit: &dyn Fit,
        ticket: T,
        answer: Option<&Response>,
        cx: &mut dyn Configures<Ticket = T>,
    ) -> bool {
        let group = match &mut self.target {
            Target::Group(group) => group,
            _ => match &mut self.previous {
                Some(group) => group,
                None => return false,
            },
        };
        let result = match answer {
            Some(Response::Machines(MachinesResponse::Configuration(status))) => Ok(status),
            Some(Response::Refused(why) | Response::Machines(MachinesResponse::Unanswered(why))) => {
                Err(shown_reason(fit, why))
            }
            _ => Err("Connection lost. Refresh to check.".to_owned()),
        };
        if group.saving == Some(ticket) {
            **group = Group::open(cx);
            self.error = result.err();
            return true;
        }
        let Some(row) = group.rows.iter_mut().find(|r| r.pending == Some(ticket)) else { return false };
        row.pending = None;
        row.status = None;
        row.error = None;
        match result {
            Ok(status) if row.target.accepts(status) => row.status = Some(status.clone()),
            Ok(_) => row.error = Some("Machine changed. Refresh to check.".into()),
            Err(reason) => row.error = Some(reason),
        }
        true
    }
}

impl<T: Copy + Eq> Group<T> {
    pub(super) fn open(cx: &mut dyn Configures<Ticket = T>) -> Self {
        let rows = cx
            .skill_destinations()
            .into_iter()
            .map(|target| {
                let mut row = Row { target, pending: None, status: None, error: None };
                row.inspect(cx);
                row
            })
            .collect();
        Self {
            revision: cx.group_told(),
            configuration: cx.configuration_revision(),
            rows,
            page: Page::Overview,
            saving: None,
        }
    }

    fn find(&self, machine: Machine) -> Option<&Row<T>> {
        self.rows.iter().find(|r| r.target.machine == Some(machine))
    }

    fn report(&self) -> Option<&LibraryReport> {
        self.find(Machine::HERE)?.status.as_ref()?.report.as_deref()
    }

    fn review_enabled(&mut self) {
        if let Some(change) = self.report().and_then(LibraryReport::review_distribution) {
            self.page = Page::Review(change);
        }
    }

    fn review(&mut self, machine: Machine) -> bool {
        let Some(mut change) = self.report().and_then(LibraryReport::review_distribution) else { return false };
        let Some(source) = self.find(machine) else { return false };
        let Some(id) = source.target.id.clone() else { return false };
        if source.target.worker || source.folder().is_none() {
            return false;
        }
        if change.expected.source.is_none() {
            for row in &self.rows {
                if row.status.as_ref().and_then(|s| s.report.as_ref()).is_some_and(|r| !r.providers.is_empty())
                    && let Some(id) = &row.target.id
                {
                    change.desired.enabled.insert(id.clone());
                }
            }
        }
        change.desired.enabled.insert(id.clone());
        change.desired.source = Some(id);
        self.page = Page::Review(change);
        true
    }

    fn source(&self, id: Option<&MemberId>) -> Option<&Row<T>> {
        self.rows.iter().find(|r| id.is_some() && r.target.id.as_ref() == id)
    }

    pub(super) fn lines<A: From<Action>>(&self, fit: &dyn Fit, lines: &mut Vec<Line<A>>) {
        let plan = self.report().and_then(|report| report.distribution.as_ref());
        let source = self.source(plan.and_then(|p| p.source.as_ref()));
        let catalogue = source
            .or_else(|| self.rows.iter().find(|r| r.folder().is_some() && !r.target.worker))
            .and_then(Row::folder)
            .map_or(&[][..], |f| f.skills.as_slice());
        match &self.page {
            Page::Overview => {
                lines.push(Line::Heading("Library".into()));
                if plan.is_none() && self.find(Machine::HERE).is_some_and(|r| r.pending.is_some()) {
                    say(fit, lines, "Checking group settings…");
                    return;
                }
                if let Some(source) = source {
                    let name = fit.one_line(&source.target.name);
                    if source.folder().is_some()
                        && let Some(machine) = source.target.machine
                    {
                        lines.push(choice(Action::Select(machine), "Open library", &name, false));
                    } else {
                        lines.push(Line::Status { name: "Source".into(), said: name });
                    }
                    if let Some(folder) = source.folder() {
                        lines.push(Line::Status { name: "Folder".into(), said: fit.one_line(&folder.path) });
                    }
                    lines.push(row(
                        Edit::Enabled,
                        "Skills enabled",
                        &match plan.unwrap().enabled.len() {
                            1 => "1 machine".into(),
                            n => format!("{n} machines"),
                        },
                        false,
                    ));
                    lines.push(row(Edit::Folders, "Change source", "Choose a folder", false));
                } else if plan.is_none() {
                    say(fit, lines, "Group settings unavailable. Refresh to try again.");
                } else {
                    lines.push(row(Edit::Folders, "Set skill directory", "Choose a folder", false));
                    for r in &self.rows {
                        if !r.target.worker
                            && r.folder().is_some()
                            && let Some(machine) = r.target.machine
                        {
                            let title = format!("Use {}’s library", fit.one_line(&r.target.name));
                            lines.push(row(Edit::Review(machine), &title, "Review setup", false));
                        }
                    }
                }
                lines.push(Line::Heading("Machines".into()));
                for r in &self.rows {
                    let name = fit.one_line(&r.target.name);
                    let enabled = plan.is_some_and(|p| r.target.enabled(p));
                    let description = r.description(catalogue, enabled);
                    if let Some(machine) = r.configurable() {
                        lines.push(row(Edit::Status(machine), &name, &fit.one_line(&description), false));
                    } else {
                        lines.push(Line::Status { name, said: fit.one_line(&description) });
                    }
                }
                lines.push(Line::Heading("Actions".into()));
                lines.push(choice(Action::Open, "Refresh", "Check all machines", false));
            }
            Page::Folders => {
                lines.push(Line::Heading("Where is your skill directory?".into()));
                for r in &self.rows {
                    if r.target.worker {
                        continue;
                    }
                    let name = fit.one_line(&r.target.name);
                    if let Some(machine) = r.configurable() {
                        lines.push(choice(
                            Action::Select(machine),
                            &name,
                            if r.folder().is_some() { "Open library" } else { "Choose folder" },
                            false,
                        ));
                    } else {
                        lines.push(Line::Status { name, said: fit.one_line(&r.description(catalogue, false)) });
                    }
                }
                lines.push(row(Edit::Back, "Back", "", false));
            }
            Page::Status(machine) => {
                if let Some(r) = self.find(*machine)
                    && let Some(status) = &r.status
                {
                    lines.push(choice(Action::Select(*machine), "Open library", "Settings and imports", false));
                    status::lines(fit, lines, status, catalogue);
                }
            }
            Page::Review(change) => self.review_lines(fit, lines, change),
        }
    }

    fn review_lines<A: From<Action>>(&self, fit: &dyn Fit, lines: &mut Vec<Line<A>>, change: &DistributionChange) {
        if self.saving.is_some() {
            lines.push(Line::Said("Saving with the hub…".into()));
            return;
        }
        let plan = &change.desired;
        if let Some(source) = self.source(plan.source.as_ref()) {
            lines.push(Line::Heading("Skills enabled".into()));
            let name = fit.one_line(&source.target.name);
            say(fit, lines, &format!("Library on {name}"));
            if let Some(folder) = source.folder() {
                say(fit, lines, &folder.path);
                let global = folder.instructions.as_deref().unwrap_or("No global file");
                say(fit, lines, &format!("{} skills · {global} · docs/", folder.skills.len()));
            }
            if let Some(providers) = source.providers() {
                say(fit, lines, &providers);
            }
            for (index, r) in self.rows.iter().enumerate() {
                let name = fit.one_line(&r.target.name);
                if r.target.id.is_none() || r.target.source(plan) {
                    continue;
                }
                if !r.target.enabled(plan)
                    && let Some(reason) = r.unsupported()
                {
                    say(fit, lines, &format!("{name} · {reason}"));
                } else if !r.target.enabled(plan) && r.target.switched_off {
                    say(fit, lines, &format!("{name} · Switched off here"));
                } else {
                    lines.push(row(
                        Edit::Toggle(index),
                        &name,
                        if r.target.enabled(plan) { "On" } else { "Off" },
                        r.target.enabled(plan),
                    ));
                }
                if r.target.enabled(plan) {
                    if let Some(s) = &r.status
                        && let Some(providers) = r.providers()
                    {
                        let path = r.folder().map_or(&s.default_folder, |f| &f.path);
                        say(fit, lines, &format!("{providers} · {path}"));
                    } else {
                        say(fit, lines, "Applies when connected");
                    }
                }
            }
            say(
                fit,
                lines,
                "Edit skills, instructions and docs on the library machine. The hub keeps a copy even when its switch is off. Enabled machines get current and future skills and missing links. Existing files stay in place.",
            );
        }
        lines.push(row(Edit::Back, "Cancel", "", false));
        if plan != &change.expected {
            lines.push(row(Edit::Save, "Apply changes", "Save with hub", false));
        } else {
            lines.push(row(Edit::Stop, "Stop sharing", "Keep local files", false));
        }
    }
}

fn say<A>(fit: &dyn Fit, lines: &mut Vec<Line<A>>, text: &str) {
    lines.extend(fit.wrapped(&fit.one_line(text)).into_iter().map(Line::Said));
}

impl<T: Copy + Eq> Row<T> {
    fn unsupported(&self) -> Option<&str> {
        self.status.as_deref()?.unsupported()
    }

    fn configurable(&self) -> Option<Machine> {
        self.status.as_deref().filter(|status| status.unsupported().is_none())?;
        self.target.machine
    }

    fn inspect(&mut self, cx: &mut dyn Configures<Ticket = T>) {
        if self.target.can_inspect() {
            let remote = self.target.machine.filter(|m| *m != Machine::HERE).map(|_| self.target.name.clone());
            self.pending = Some(cx.configure_agents(remote, Configure::Inspect));
        }
    }

    fn folder(&self) -> Option<&crate::data::AgentFolder> {
        self.status.as_ref()?.source.as_ref().filter(|f| !f.unavailable)
    }

    fn providers(&self) -> Option<String> {
        let providers = &self.status.as_ref()?.report.as_ref()?.providers;
        Some(if providers.is_empty() {
            "No providers enabled".into()
        } else {
            providers.iter().map(|h| provider_name(h.id())).collect::<Vec<_>>().join(", ")
        })
    }

    fn description(&self, catalogue: &[String], enabled: bool) -> String {
        if let Some(error) = self.error.as_deref().or_else(|| self.unsupported()) {
            return error.to_owned();
        }
        if let Some(status) = &self.status {
            let detail = status::summary(status, catalogue);
            return match status.report.as_ref() {
                Some(report) if report.following != enabled => format!("Pending · {detail}"),
                Some(report) if report.following => format!("On · {detail}"),
                _ if status.peers.as_ref().is_some_and(|p| p.plan.is_some()) => format!("Local setup · {detail}"),
                _ => format!("Off · {detail}"),
            };
        }
        match self.target.availability {
            Err(reason) => reason.to_owned(),
            Ok(Availability::Offline) => "Offline".into(),
            _ => "Checking…".into(),
        }
    }
}
