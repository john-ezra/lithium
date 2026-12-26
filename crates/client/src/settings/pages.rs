//! The pages every app draws alike, made from what Settings holds as it draws: their settings, in order, with the
//! words of each and its choices, the one in force marked chosen.

use super::{Choice, Line, Mark, SignIns, proxies};
use crate::chooser::{mode_description, mode_name};
use crate::daemons::WriterOffer;
use crate::data::{Account, Preference, Profile, ProxyConnection, ProxyReading, RuntimeMode, ToolCalls, Values};
use crate::machine::Machine;
use crate::models::provider_name;
use crate::theme::ThemeChoice;
use crate::writer::{SAME_AS_CONVERSATION, writer_name};
use std::collections::HashMap;

/// How the app sets text it did not write in a row: a name, on one line, or a reason, over as many as it takes.
pub trait Fit {
    fn one_line(&self, text: &str) -> String;
    fn wrapped(&self, text: &str) -> Vec<String>;

    /// As [`Fit::wrapped`], with every space kept, as a path or a file's line reads.
    fn pre_wrapped(&self, text: &str) -> Vec<String> {
        self.wrapped(text)
    }

    /// A row's name where what is said beside it must keep its room, cut where the app's rows do not cut it.
    fn cut_name(&self, name: &str) -> String {
        name.to_owned()
    }
}

/// What the app calls the colors of where it runs, [`ThemeChoice::Terminal`]: a terminal's own, or the desktop's.
#[derive(Clone, Copy, Debug)]
pub struct OwnColors {
    pub label: &'static str,
    pub said: &'static str,
}

/// What the general page shows.
pub struct General<'a, A> {
    pub theme: ThemeChoice,
    /// The themes offered, as [`crate::theme::Look::offered`] says.
    pub themes: &'a [ThemeChoice],
    pub own_colors: OwnColors,
    /// What the app says of a readable line length, the default thread width.
    pub lane: &'a str,
    /// The app's own setting of how it tells of a thread, under the theme.
    pub notifications: Vec<Line<A>>,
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

pub fn general<A: From<Choice>>(page: General<'_, A>, fit: &dyn Fit) -> Vec<Line<A>> {
    let profile = page.profile;
    let group_defaults = page.group_defaults && profile.is_some();
    let mut lines = Vec::new();
    if !group_defaults {
        lines.extend([Line::Heading("Appearance".into()), Line::setting("Theme")]);
        lines.extend(page.themes.iter().map(|look| {
            let (name, said) = match look {
                ThemeChoice::Terminal => (page.own_colors.label, page.own_colors.said),
                ThemeChoice::Omarchy => (look.label(), "Omarchy's current theme, as it switches"),
            };
            choice(Choice::Theme(*look), name, said, page.theme == *look)
        }));
        lines.extend(page.notifications);
    }
    if let Some(profile) = profile {
        lines.push(Line::Heading("Shared preferences".into()));
        lines.push(Line::setting("Editing"));
        lines.push(Line::Said("Choose whose preferences to edit. Local overrides take priority.".into()));
        let preset = profile.preset.as_ref().map(|(name, _)| format!("Follows {}", fit.one_line(name)));
        lines.push(choice(
            Choice::EditGroup(false),
            "This machine",
            preset.unwrap_or_else(|| "Local overrides".into()),
            !group_defaults,
        ));
        lines.push(choice(Choice::EditGroup(true), "Group defaults", "Applies wherever inherited", group_defaults));
        if !group_defaults && !page.presets.is_empty() {
            lines.push(Line::setting("Preset for this machine"));
            lines.push(Line::Said("Follow preset changes and keep this machine's overrides.".into()));
            lines.push(choice(Choice::FollowPreset(None), "No preset", "Use group defaults", profile.preset.is_none()));
            lines.extend(page.presets.iter().enumerate().map(|(index, name)| {
                let chosen = profile.preset.as_ref().is_some_and(|(current, _)| current == name);
                choice(Choice::FollowPreset(Some(index)), &fit.one_line(name), String::new(), chosen)
            }));
        }
        if !group_defaults {
            lines.push(Line::Said("Manage presets with lithium preferences --help".into()));
        }
    }
    // Editing the group's defaults shows them, and else what is in force here.
    let shown = match profile.filter(|_| group_defaults) {
        Some(profile) => profile.group.over(page.in_force),
        None => page.in_force,
    };
    let machine = profile.filter(|_| !group_defaults);
    let heading = |lines: &mut Vec<Line<A>>, title: &str, key| {
        let source = machine.map(|profile| fit.one_line(&profile.source(key)));
        lines.push(Line::Setting { name: title.into(), source });
    };
    let reset = |lines: &mut Vec<Line<A>>, key| {
        if machine.is_some_and(|profile| profile.overrides.get(key).is_some()) {
            lines.push(choice(Choice::ResetPreference(key), "Use inherited value", "Remove override", false));
        }
    };
    lines.push(Line::Heading("Conversation".into()));
    heading(&mut lines, "Tool calls in chat", Preference::ToolCalls);
    lines.push(Line::Said("Hide the commands, edits, and searches agents run.".to_owned()));
    lines.push(Line::Said("Approvals, questions, and errors always show.".to_owned()));
    lines.extend(ToolCalls::ALL.into_iter().map(|shown_as| {
        let (name, said) = match shown_as {
            ToolCalls::ShowAll => ("Show all", "The default"),
            ToolCalls::HideSuccessful => ("Hide successful", "Keeps failures"),
            ToolCalls::HideAll => ("Hide all", ""),
            ToolCalls::Zen => ("Zen", "Shows only final answers"),
        };
        choice(Choice::ToolCalls(shown_as), name, said, shown.tool_calls == Some(shown_as))
    }));
    reset(&mut lines, Preference::ToolCalls);
    heading(&mut lines, "Skills in thread details", Preference::LoadedSkills);
    lines.push(Line::Said("Lists skills the agent opened through tool calls.".to_owned()));
    let skills = [(true, "Show loaded skills", "The default"), (false, "Hide loaded skills", "")];
    lines.extend(
        skills.map(|(show, name, said)| {
            choice(Choice::LoadedSkills(show), name, said, shown.loaded_skills == Some(show))
        }),
    );
    reset(&mut lines, Preference::LoadedSkills);
    heading(&mut lines, "Thread width", Preference::ThreadWidth);
    lines.push(Line::Said("Limit the width of each message or let it fill the thread pane.".into()));
    let widths = [(true, "Readable line length", page.lane), (false, "Full width", "The whole pane")];
    lines.extend(widths.map(|(readable, name, said)| {
        choice(Choice::Readable(readable), name, said, shown.readable_line_length == Some(readable))
    }));
    reset(&mut lines, Preference::ThreadWidth);
    lines.push(Line::Heading("Sidebar".into()));
    heading(&mut lines, "Projects in the list", Preference::Projects);
    lines.push(Line::Said("Choose which projects appear in the sidebar.".into()));
    let listings = [(false, "With active threads", "The default"), (true, "Every project", "")];
    lines.extend(listings.map(|(every, name, said)| {
        choice(Choice::EveryProject(every), name, said, shown.every_project == Some(every))
    }));
    reset(&mut lines, Preference::Projects);
    lines
}

/// The machine's defaults for new threads: `mode` and whether agents may start others in fast mode.
pub fn threads<A: From<Choice>>(mode: RuntimeMode, agents_start_fast: bool) -> Vec<Line<A>> {
    let mut lines = vec![
        Line::Heading("New threads".into()),
        Line::setting("Permissions"),
        Line::Said("Default permissions for new threads. Projects can override them.".to_owned()),
    ];
    lines.extend(
        RuntimeMode::ALL
            .into_iter()
            .map(|each| choice(Choice::Mode(each), mode_name(each), mode_description(each), mode == each)),
    );
    lines.push(Line::Heading("Delegation".into()));
    lines.push(Line::setting("Fast mode for subagents"));
    lines.push(Line::Said("Allow agents to start other agents in fast mode. This uses your limits sooner.".to_owned()));
    let speeds = [(false, "Off", "The default"), (true, "On", "Uses your limits sooner")];
    lines.extend(speeds.map(|(allowed, name, said)| {
        choice(Choice::AgentsStartFast(allowed), name, said, agents_start_fast == allowed)
    }));
    lines
}

/// A machine of the group, and what it offers of providers.
pub struct Host {
    pub machine: Machine,
    /// "This machine" for this one.
    pub name: String,
    /// A controller runs no agents.
    pub controller: bool,
    /// Whether nothing has asked its daemon for what it offers yet.
    pub dormant: bool,
    pub up: bool,
    /// Its accounts, once its daemon has offered them and while it is up.
    pub accounts: Option<Vec<Account>>,
    /// Its CLIProxyAPI connections, as its daemon offers them with the accounts.
    pub proxies: Vec<ProxyConnection>,
}

impl Host {
    fn unavailable(&self) -> Option<&'static str> {
        if self.controller {
            Some("Controllers run no agents.")
        } else if self.accounts.is_some() || self.dormant {
            None
        } else if self.up {
            Some("Connecting…")
        } else {
            Some("Machine unavailable")
        }
    }

    pub fn summary(&self) -> String {
        if let Some(reason) = self.unavailable() {
            return reason.to_owned();
        }
        let Some(accounts) = &self.accounts else { return "Not loaded".to_owned() };
        let providers = accounts.iter().filter(|account| account.is_first());
        let total = providers.clone().count();
        if total == 0 {
            return "No providers".to_owned();
        }
        let enabled = providers.filter(|account| account.enabled).count();
        format!("{enabled} of {total} enabled")
    }
}

/// What the providers page shows.
pub struct Providers<'a, T> {
    pub hosts: &'a [Host],
    pub sign_ins: &'a SignIns<T>,
    /// The conversation's machine, whose writer the picker changes.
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
    let mut lines = Vec::new();
    for host in page.hosts {
        lines.push(Line::Heading(host.name.clone()));
        lines.extend(page.switches(host, fit));
        lines.extend(page.options(host, fit));
    }
    lines
}

impl<T> Providers<'_, T> {
    pub fn switches<A: From<Choice>>(&self, host: &Host, fit: &dyn Fit) -> Vec<Line<A>> {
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
                    let name = format!("{} · {}", connection.name, crate::proxy::pooled_name(accounts, account));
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

    pub fn options<A: From<Choice>>(&self, host: &Host, fit: &dyn Fit) -> Vec<Line<A>> {
        let mut lines = Vec::new();
        if host.controller {
            return lines;
        }
        let Some(accounts) = &host.accounts else { return lines };
        lines.push(choice(Choice::Accounts(host.machine), "Launch options", "Accounts, presets and arguments", false));
        let found = fit.one_line(&proxies::summary(&host.proxies));
        lines.push(choice(Choice::Proxies(host.machine), "CLIProxyAPI", found, false));
        if host.machine == self.on {
            lines.push(choice(Choice::Writer, "Text generation model", writes(self, accounts, fit), false));
        }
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
