//! The pages every app draws alike, made from what Settings holds as it draws: their settings, in order, each with
//! its values, the one in force told from the rest.

use super::{Choice, Line, Mark, SignIns, proxies};
use crate::chooser::mode_name;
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

/// What the general page shows.
pub struct General<'a, A> {
    pub theme: ThemeChoice,
    /// The themes offered, as [`crate::theme::Look::offered`] says.
    pub themes: &'a [ThemeChoice],
    /// What the app calls the colors of where it runs, [`ThemeChoice::Terminal`]: a terminal's own, or the desktop's.
    pub own_colors: &'a str,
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

/// The values of a setting as buttons: what choosing each does and what it is named, the one in force told by `true`.
fn values<A: From<Choice>>(values: impl IntoIterator<Item = (Choice, impl Into<String>, bool)>) -> Line<A> {
    let (buttons, in_force): (Vec<_>, Vec<_>) =
        values.into_iter().map(|(act, name, in_force)| ((Mark::Act(act.into()), name.into()), in_force)).unzip();
    Line::values("", buttons, in_force.iter().position(|in_force| *in_force))
}

pub fn general<A: From<Choice>>(page: General<'_, A>, fit: &dyn Fit) -> Vec<Line<A>> {
    let profile = page.profile;
    let group_defaults = page.group_defaults && profile.is_some();
    let mut lines = Vec::new();
    if !group_defaults {
        lines.extend([Line::Heading("Appearance".into()), Line::setting("Theme")]);
        lines.push(values(page.themes.iter().map(|look| {
            let name = match look {
                ThemeChoice::Terminal => page.own_colors,
                ThemeChoice::Omarchy => look.label(),
            };
            (Choice::Theme(*look), name, page.theme == *look)
        })));
        lines.extend(page.notifications);
    }
    if let Some(profile) = profile {
        lines.push(Line::Heading("Shared preferences".into()));
        lines.push(Line::setting("Editing"));
        let edited = [(false, "This machine"), (true, "Group defaults")];
        lines.push(values(edited.map(|(group, name)| (Choice::EditGroup(group), name, group_defaults == group))));
        if !group_defaults && !page.presets.is_empty() {
            lines.push(Line::setting("Preset for this machine"));
            let none = (Choice::FollowPreset(None), "No preset".to_owned(), profile.preset.is_none());
            let presets = page.presets.iter().enumerate().map(|(index, name)| {
                let followed = profile.preset.as_ref().is_some_and(|(current, _)| current == name);
                (Choice::FollowPreset(Some(index)), fit.one_line(name), followed)
            });
            lines.push(values([none].into_iter().chain(presets)));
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
    // A shared preference says where its value comes from, and a machine's override of it has a button that removes it.
    let shared = |lines: &mut Vec<Line<A>>, name: &str, key, offered: Vec<(Choice, &'static str, bool)>| {
        let source = machine.map(|profile| fit.one_line(&profile.source(key)));
        lines.push(Line::Setting { name: name.into(), source });
        let overridden = machine.is_some_and(|profile| profile.overrides.get(key).is_some());
        let reset = overridden.then_some((Choice::ResetPreference(key), "Use inherited value", false));
        lines.push(values(offered.into_iter().chain(reset)));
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
    shared(&mut lines, "Tool calls in chat", Preference::ToolCalls, tool_calls.into());
    let skills = [(true, "Show"), (false, "Hide")]
        .map(|(show, name)| (Choice::LoadedSkills(show), name, shown.loaded_skills == Some(show)));
    shared(&mut lines, "Skills in thread details", Preference::LoadedSkills, skills.into());
    let widths = [(true, "Readable line length"), (false, "Full width")]
        .map(|(readable, name)| (Choice::Readable(readable), name, shown.readable_line_length == Some(readable)));
    shared(&mut lines, "Thread width", Preference::ThreadWidth, widths.into());
    lines.push(Line::Heading("Sidebar".into()));
    let listings = [(false, "With active threads"), (true, "Every project")]
        .map(|(every, name)| (Choice::EveryProject(every), name, shown.every_project == Some(every)));
    shared(&mut lines, "Projects in the list", Preference::Projects, listings.into());
    lines
}

/// The machine's defaults for new threads: `mode` and whether agents may start others in fast mode.
pub fn threads<A: From<Choice>>(mode: RuntimeMode, agents_start_fast: bool) -> Vec<Line<A>> {
    let modes = RuntimeMode::ALL.map(|each| (Choice::Mode(each), mode_name(each), mode == each));
    let speeds =
        [(false, "Off"), (true, "On")].map(|(on, name)| (Choice::AgentsStartFast(on), name, agents_start_fast == on));
    vec![
        Line::Heading("New threads".into()),
        Line::setting("Permissions"),
        values(modes),
        Line::Heading("Delegation".into()),
        Line::setting("Fast mode for subagents"),
        values(speeds),
    ]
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
    /// Its proxy connections, as its daemon offers them with the accounts.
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

    pub fn options<A: From<Choice>>(&self, host: &Host, fit: &dyn Fit) -> Vec<Line<A>> {
        let mut lines = Vec::new();
        if host.controller {
            return lines;
        }
        let Some(accounts) = &host.accounts else { return lines };
        lines.push(choice(Choice::Accounts(host.machine), "Launch options", "Accounts, presets and arguments", false));
        let found = fit.one_line(&proxies::summary(&host.proxies));
        lines.push(choice(Choice::Proxies(host.machine), "Proxies", found, false));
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
