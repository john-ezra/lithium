//! The pages every app draws alike, made from what Settings holds as it draws: their settings, in order, each with
//! its values, the one in force told from the rest.

use super::{AGENTS, Choice, INTERFACE, Line, MEMBERSHIP, Mark, SHARED, SYSTEM, Section, SignIns, proxies};
use crate::chooser::mode_name;
use crate::daemons::WriterOffer;
use crate::data::{Account, Preference, Profile, ProxyConnection, ProxyReading, RuntimeMode, ToolCalls, Values};
use crate::family::Family;
use crate::group::Group;
use crate::keys::{Command, entry_of};
use crate::listing::{self, Beside, By, Listing, Row};
use crate::machine::{Machine, Roster, ThreadAt};
use crate::models::provider_name;
use crate::theme::ThemeChoice;
use crate::thread_list::ThreadList;
use crate::writer::{SAME_AS_CONVERSATION, writer_name};
use std::collections::HashMap;

/// How the app sets text it did not write in a row: a name, on one line, or a reason, over as many as it takes.
pub trait Fit {
    fn one_line(&self, text: &str) -> String;
    fn wrapped(&self, text: &str) -> Vec<String>;

    /// A reason as given, on one line, or words that say nothing of it shows.
    fn reason(&self, text: &str) -> String {
        crate::message_box::not_taken::reason(self.one_line(text))
    }

    /// As [`Fit::wrapped`], with every space kept, as a path or a file's line reads.
    fn pre_wrapped(&self, text: &str) -> Vec<String> {
        self.wrapped(text)
    }

    /// A row's name where what is said beside it must keep its room, cut where the app's rows do not cut it.
    fn cut_name(&self, name: &str) -> String {
        name.to_owned()
    }
}

/// Keep the same project groups and newest-first order as the thread list. The menu and shortcuts both
/// name the thread, since a new listing can move a row while its menu is open.
pub fn archive<'a, A: From<Choice>>(
    list: &'a ThreadList,
    family: &Family,
    groups: Vec<Group<'a>>,
    machines: &Roster,
    fit: &dyn Fit,
) -> Vec<Line<A>> {
    let rows = listing::ordered(list, family, groups, Listing::Archive, Beside::default());
    if rows.is_empty() {
        return listing::NO_ARCHIVED.iter().flat_map(|text| fit.wrapped(text)).map(Line::Said).collect();
    }
    rows.into_iter()
        .map(|row| match row {
            Row::Project(group) => {
                let place = group.placed(machines);
                let title =
                    if place.is_empty() { group.title().to_owned() } else { format!("{}  {place}", group.title()) };
                Line::Heading(fit.one_line(&title))
            }
            Row::Thread { machine, thread, .. } => {
                let at = ThreadAt::new(machine, thread.id);
                let options = [Command::Archive, Command::Delete]
                    .into_iter()
                    .filter(|&command| archive_allows(list, at, command))
                    .map(|command| (Mark::Act(Choice::Archived(at, command).into()), archive_title(command).to_owned()))
                    .collect();
                let name = fit.one_line(&thread.title);
                let name = if name.is_empty() { "New thread".to_owned() } else { name };
                Line::Select { name, options, in_force: None, placeholder: "Actions", source: None }
            }
            Row::Draft { .. } | Row::Status(_) | Row::Shelf { .. } => {
                unreachable!("the archive only lists projects and threads")
            }
        })
        .collect()
}

pub fn archive_allows(list: &ThreadList, at: ThreadAt, command: Command) -> bool {
    let Some(thread) = list.threads.get(&at) else { return false };
    thread.place.archived.is_some()
        && match command {
            Command::Archive => thread.allows(crate::data::Action::Unarchive),
            Command::Delete => true,
            _ => false,
        }
}

pub fn archive_title(command: Command) -> &'static str {
    if command == Command::Archive { listing::UNARCHIVE } else { entry_of(command).title }
}

/// What the general page shows.
pub struct General<'a, A> {
    pub theme: ThemeChoice,
    /// The themes offered, as [`crate::theme::Look::offered`] says.
    pub themes: &'a [ThemeChoice],
    /// The app's own setting of how it tells of a thread, under the theme.
    pub notifications: Vec<Line<A>>,
    pub threads_by: By,
    /// The group's preferences as this machine's daemon lists them, where it does.
    pub profile: Option<&'a Profile>,
    /// The group's presets, by name.
    pub presets: &'a [String],
    /// Whether the shared preferences show the group's defaults, rather than this machine's.
    pub group_defaults: bool,
    /// The value of each shared preference in force here, as [`super::in_force`] says.
    pub in_force: Values,
}

pub(super) fn choice<A: From<Choice>>(act: Choice, name: &str, said: impl Into<String>, chosen: bool) -> Line<A> {
    Line::Choice { mark: Mark::Act(act.into()), name: name.to_owned(), said: said.into(), chosen }
}

/// Only the saved option is visible until the user opens the row.
fn select<A: From<Choice>>(name: &str, values: impl IntoIterator<Item = (Choice, impl Into<String>, bool)>) -> Line<A> {
    let mut selected = None;
    let options = values
        .into_iter()
        .enumerate()
        .map(|(i, (action, label, current))| {
            if current {
                selected = Some(i)
            }
            (Mark::Act(action.into()), label.into())
        })
        .collect();
    Line::values(name, options, selected)
}

fn switch<A: From<Choice>>(name: &str, on: bool, action: fn(bool) -> Choice) -> Line<A> {
    Line::Switch {
        mark: Mark::Act(action(!on).into()),
        other: Mark::Act(action(on).into()),
        name: name.into(),
        on,
        source: None,
    }
}

pub fn general<A: From<Choice>>(page: General<'_, A>, fit: &dyn Fit) -> Vec<Line<A>> {
    let mut lines = Vec::new();
    let shown = if page.group_defaults {
        let Some(profile) = page.profile else { return vec![Line::Said("Group defaults are unavailable.".into())] };
        profile.group.over(Values::initial())
    } else {
        lines.push(Line::Heading("Appearance".into()));
        lines.push(select(
            "Theme",
            page.themes.iter().map(|&choice| (Choice::Theme(choice), choice.label(), page.theme == choice)),
        ));
        lines.extend(page.notifications);
        if let Some(profile) = page.profile.filter(|_| !page.presets.is_empty()) {
            let none = (Choice::FollowPreset(None), "No preset".to_owned(), profile.preset.is_none());
            let presets = page.presets.iter().enumerate().map(|(index, name)| {
                let followed = profile.preset.as_ref().is_some_and(|(current, _)| current == name);
                (Choice::FollowPreset(Some(index)), fit.one_line(name), followed)
            });
            lines.push(select("Preset", [none].into_iter().chain(presets)));
        }
        page.in_force
    };
    let machine = page.profile.filter(|_| !page.group_defaults);
    let shared = |lines: &mut Vec<Line<A>>, key, mut control| {
        if let Line::Select { source, .. } | Line::Switch { source, .. } = &mut control {
            *source = machine.map(|profile| fit.one_line(&profile.source(key)));
        }
        lines.push(control);
        if let Some(profile) = machine.filter(|profile| profile.overrides.get(key).is_some()) {
            let inherited = profile.preset.as_ref().filter(|(_, values)| values.get(key).is_some()).map_or_else(
                || "Use group default".to_owned(),
                |(name, _)| format!("Use preset {}", fit.one_line(name)),
            );
            lines.push(choice(Choice::ResetPreference(key), &inherited, "", false));
        }
    };
    lines.push(Line::Heading("Conversation".into()));
    let tool_calls = ToolCalls::ALL.map(|shown_as| {
        let name = match shown_as {
            ToolCalls::ShowAll => "Show all",
            ToolCalls::HideSuccessful => "Hide successful",
            ToolCalls::HideAll => "Hide all",
            ToolCalls::Zen => "Zen",
        };
        (Choice::ToolCalls(shown_as), name, shown.tool_calls == Some(shown_as))
    });
    shared(&mut lines, Preference::ToolCalls, select("Tool calls in chat", tool_calls));
    shared(
        &mut lines,
        Preference::LoadedSkills,
        switch("Show skills in thread details", shown.loaded_skills.unwrap_or(true), Choice::LoadedSkills),
    );
    let widths = [(true, "Readable line length"), (false, "Full width")]
        .map(|(readable, name)| (Choice::Readable(readable), name, shown.readable_line_length == Some(readable)));
    shared(&mut lines, Preference::ThreadWidth, select("Thread width", widths));
    lines.push(Line::Heading("Sidebar".into()));
    if !page.group_defaults {
        let groupings = [(By::Project, "By project"), (By::Status, "By status")]
            .map(|(by, name)| (Choice::ThreadsBy(by), name, page.threads_by == by));
        lines.push(select("Thread grouping", groupings));
    }
    let listings = [(false, "With active threads"), (true, "Every project")]
        .map(|(every, name)| (Choice::EveryProject(every), name, shown.every_project == Some(every)));
    shared(&mut lines, Preference::Projects, select("Projects in the list", listings));
    lines
}

pub fn threads<A: From<Choice>>(
    mode: RuntimeMode,
    agents_start_fast: bool,
    keep_awake: Option<bool>,
    remove_worktrees_on_archive: Option<bool>,
    fit: &dyn Fit,
) -> Vec<Line<A>> {
    let modes = RuntimeMode::ALL.map(|each| (Choice::Mode(each), mode_name(each), mode == each));
    let mut lines = vec![
        Line::Heading("New threads".into()),
        select("Permissions", modes),
        Line::Heading("Delegation".into()),
        switch("Fast mode for subagents", agents_start_fast, Choice::AgentsStartFast),
    ];
    if let Some(enabled) = remove_worktrees_on_archive {
        lines.push(Line::Heading("Archiving".into()));
        lines.push(switch("Remove clean worktrees on archive", enabled, Choice::RemoveWorktreesOnArchive));
        let warning = "Keeps the branch but deletes ignored files, including .env and installed dependencies. \
                       To resume a thread, restore its worktree at the original path.";
        lines.extend(fit.wrapped(warning).into_iter().map(Line::Said));
    }
    if let Some(enabled) = keep_awake {
        lines.push(Line::Heading("Background activity".into()));
        lines.push(switch("Keep awake while agents work", enabled, Choice::KeepAwake));
    }
    lines
}

/// A machine of the group, and what it offers of providers.
pub struct Host {
    pub machine: Machine,
    /// "This machine" for this one.
    pub name: String,
    /// With both work switches off it runs no agents.
    pub runs_no_work: bool,
    /// Whether nothing has asked its daemon for what it offers yet.
    pub dormant: bool,
    pub up: bool,
    /// Its accounts, once its daemon has offered them and while it is up.
    pub accounts: Option<Vec<Account>>,
    /// Its proxy connections, as its daemon offers them with the accounts.
    pub proxies: Vec<ProxyConnection>,
}

impl Host {
    fn unavailable(&self) -> Option<&'static str> {
        if self.runs_no_work {
            Some("Both work switches are off, so no agents run here.")
        } else if self.accounts.is_some() || self.dormant {
            None
        } else if self.up {
            Some("Connecting…")
        } else {
            Some("Machine unavailable")
        }
    }

    fn provider_summary(&self) -> String {
        if let Some(reason) = self.unavailable() {
            return reason.to_owned();
        }
        let Some(accounts) = &self.accounts else { return String::new() };
        let providers = accounts
            .iter()
            .filter(|account| account.is_first() && account.enabled)
            .map(|account| provider_name(&account.provider))
            .collect::<Vec<_>>();
        if providers.is_empty() { "None enabled".into() } else { providers.join(", ") }
    }
}

pub fn unavailable<A: From<Choice>>(machine: Machine, hosts: &[Host]) -> Option<Vec<Line<A>>> {
    let Some(host) = hosts.iter().find(|host| host.machine == machine) else {
        return Some(vec![Line::Said("Machine unavailable.".into())]);
    };
    if let Some(reason) = host.unavailable() {
        return Some(vec![Line::Said(reason.into())]);
    }
    host.accounts.is_none().then(|| vec![choice(Choice::Connect(machine), "Connect to machine", "", false)])
}

/// A missing member remains the selected destination. Neither a removal nor a new list can select another machine.
pub fn switcher<A: From<Choice>>(machine: Machine, hosts: &[Host], fit: &dyn Fit) -> Line<A> {
    let members = hosts.iter().filter(|host| host.machine != Machine::HERE);
    let missing = !members.clone().any(|host| host.machine == machine);
    let options = members.map(|host| (Choice::Remote(host.machine), fit.one_line(&host.name), host.machine == machine));
    let unavailable = missing.then(|| (Choice::Remote(machine), "Unavailable machine".into(), true));
    select("Remote machine", options.chain(unavailable))
}

fn open<A: From<Choice>>(section: Section) -> Line<A> {
    let detail = if section == Section::Environments { section.holds() } else { "" };
    choice(Choice::Open(section), section.name(), detail, false)
}

/// Both apps construct the same machine page. Opening it does not start a provider or contact another machine.
pub fn overview<A: From<Choice>>(
    page: Section,
    remote: Option<Machine>,
    hosts: &[Host],
    fit: &dyn Fit,
) -> Vec<Line<A>> {
    let mut lines = Vec::new();
    let machine = match page {
        Section::Local => {
            lines.extend(INTERFACE.iter().copied().map(open));
            Machine::HERE
        }
        Section::Group => {
            lines.push(Line::Heading("Machines".into()));
            lines.extend(MEMBERSHIP.iter().copied().map(open));
            lines.push(Line::Heading("Shared settings".into()));
            lines.extend(SHARED.iter().copied().map(open));
            return lines;
        }
        Section::Remote => {
            let Some(machine) = remote else {
                for host in hosts.iter().filter(|host| host.machine != Machine::HERE) {
                    let state = if host.dormant {
                        ""
                    } else if host.up {
                        "Connected"
                    } else {
                        "No direct connection"
                    };
                    lines.push(choice(Choice::Remote(host.machine), &fit.one_line(&host.name), state, false));
                }
                if lines.is_empty() {
                    lines.push(Line::Said(
                        "No remote machines are enabled. Open Group › Members & access to add or enable one.".into(),
                    ));
                }
                return lines;
            };
            lines.push(switcher(machine, hosts, fit));
            machine
        }
        _ => return lines,
    };
    let Some(host) = hosts.iter().find(|host| host.machine == machine) else {
        lines.push(Line::Said("Machine unavailable.".into()));
        return lines;
    };
    lines.push(Line::Heading("Agents".into()));
    if !host.runs_no_work {
        for &section in AGENTS {
            if section == Section::Providers {
                let summary = host.provider_summary();
                lines.push(choice(Choice::Open(section), section.name(), fit.one_line(&summary), false));
            } else {
                lines.push(open(section));
            }
            if section == Section::Accounts {
                let state = if host.accounts.is_some() {
                    fit.one_line(&proxies::summary(&host.proxies))
                } else {
                    String::new()
                };
                lines.push(choice(Choice::Proxies(machine), "Proxies", state, false));
            }
        }
    }
    lines.push(open(Section::Configuration));
    lines.push(Line::Heading("System".into()));
    lines.extend(SYSTEM.iter().copied().map(open));
    lines
}

/// What the providers page shows.
pub struct Providers<'a, T> {
    pub hosts: &'a [Host],
    pub sign_ins: &'a SignIns<T>,
    /// The machine named in Settings, independent of the conversation.
    pub on: Machine,
    /// The model that writes titles and commit messages on `on`, once its daemon has said.
    pub writer: Option<&'a WriterOffer>,
    /// What the last refresh of each machine's providers came to: done, or why not all of it.
    pub refreshed: &'a HashMap<Machine, Result<(), String>>,
    /// Whether the daemon is yet to answer the choice.
    pub pending: &'a dyn Fn(Choice) -> bool,
    /// The model's name, as the agent on `on` lists it.
    pub model_name: &'a dyn Fn(&str, &str) -> String,
}

pub fn providers<A: From<Choice>, T>(page: &Providers<'_, T>, fit: &dyn Fit) -> Vec<Line<A>> {
    let Some(host) = page.hosts.iter().find(|host| host.machine == page.on) else {
        return vec![Line::Said("Machine unavailable.".to_owned())];
    };
    let mut lines = page.switches(host, fit);
    lines.extend(page.options(host, fit));
    lines
}

impl<T> Providers<'_, T> {
    fn switches<A: From<Choice>>(&self, host: &Host, fit: &dyn Fit) -> Vec<Line<A>> {
        if let Some(reason) = host.unavailable() {
            return vec![Line::Said(reason.to_owned())];
        }
        let Some(accounts) = &host.accounts else {
            return vec![choice(Choice::Connect(host.machine), "Load providers", String::new(), false)];
        };
        let mut lines = Vec::new();
        for (index, account) in accounts.iter().filter(|account| account.is_first()).enumerate() {
            let act = Choice::Provider(host.machine, index);
            let signs_in = |other: &&Account| other.provider == account.provider && other.through.is_none();
            let presets = accounts.iter().filter(signs_in);
            let showing = self.sign_ins.showing(host.machine) && account.active();
            let multiple = showing && presets.clone().nth(1).is_some();
            let said = if (self.pending)(act) {
                "Saving…".to_owned()
            } else if showing
                && !multiple
                && let Some(label) = self.sign_ins.label(host.machine, &account.id)
            {
                format!("On · {}", fit.one_line(label))
            } else {
                let state = if account.enabled { "On" } else { "Off" };
                match account.missing_programs.is_empty() {
                    true => format!("{state} · Detected"),
                    false => format!("{state} · Missing {}", fit.one_line(&account.missing_programs.join(", "))),
                }
            };
            lines.push(choice(act, provider_name(&account.provider), said, account.enabled));
            if multiple {
                for preset in presets {
                    if let Some(label) = self.sign_ins.label(host.machine, &preset.id) {
                        lines.push(Line::Status { name: fit.one_line(&preset.name), said: fit.one_line(label) });
                    }
                }
            }
        }
        // What a proxy calls each account it pools names its owner, as a sign-in does, and shows with those.
        let pooling = host.proxies.iter().filter(|connection| connection.enabled);
        if self.sign_ins.showing(host.machine) {
            for connection in pooling.clone() {
                let ProxyReading::Read { accounts } = &connection.reading else { continue };
                for account in accounts {
                    let name = format!("{} · {}", connection.name, crate::proxy::pooled_title(accounts, account));
                    if let Some(address) = self.sign_ins.pooled(host.machine, &connection.id, account) {
                        lines.push(Line::Status { name: fit.one_line(&name), said: fit.one_line(address) });
                    }
                }
            }
        }
        if accounts.iter().any(Account::active) || pooling.count() > 0 {
            let name = if self.sign_ins.showing(host.machine) { "Hide accounts" } else { "Show accounts" };
            lines.push(choice(Choice::ShowAccounts(host.machine, super::Reveal::All), name, "", false));
        }
        let refresh = Choice::RefreshProviders(host.machine);
        let result = self.refreshed.get(&host.machine);
        let status = match result {
            Some(Ok(())) => "Refreshed",
            Some(Err(_)) => "Incomplete",
            None if (self.pending)(refresh) => "Refreshing…",
            None => "Detection, models and usage",
        };
        lines.push(choice(refresh, "Refresh providers", status, false));
        if let Some(Err(reason)) = result {
            lines.extend(fit.wrapped(reason).into_iter().map(Line::Said));
        }
        lines
    }

    fn options<A: From<Choice>>(&self, host: &Host, fit: &dyn Fit) -> Vec<Line<A>> {
        let mut lines = Vec::new();
        if host.runs_no_work {
            return lines;
        }
        let Some(accounts) = &host.accounts else { return lines };
        lines.push(choice(Choice::Accounts(host.machine), "Launch options", "Accounts, presets and arguments", false));
        lines.push(choice(Choice::Writer, "Text generation model", writes(self, accounts, fit), false));
        lines
    }
}

fn writes<T>(page: &Providers<'_, T>, accounts: &[Account], fit: &dyn Fit) -> String {
    let Some(offer) = page.writer else { return "Asking the daemon".to_owned() };
    let Some(writer) = &offer.writer else { return SAME_AS_CONVERSATION.to_owned() };
    let name = fit.one_line(&writer_name(accounts, &writer.agent));
    if offer.agent().is_none() {
        return format!("{name} · Unavailable");
    }
    match &writer.model {
        Some(model) => format!("{name} · {}", fit.one_line(&(page.model_name)(&writer.agent, model))),
        None => name,
    }
}
