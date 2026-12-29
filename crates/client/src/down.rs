//! What every app says of a daemon it cannot use: one that is not running, one whose Lithium speaks another protocol,
//! one whose link dropped, and one the app has yet to catch up with; and of the threads a daemon keeps and does not
//! list. Each app draws the words in the color their [`Tone`] names.

use crate::chooser::{self, Facts};
use crate::data::{Action, NotLoadedReason, ThreadNotLoaded};
use crate::link::{Disconnected, Outage};
use crate::local::folder_as_shown;
use crate::machine::Machine;
use crate::palette::Tone;
use std::path::Path;

/// What a view of what the machine's daemon has says of it while the link is down: a word, as a list of machines or a
/// bar says it. `updating` where an update asked from here is being installed on it, and `reopens` as [`Down`] has it.
pub fn word(machine: Machine, outage: Outage, updating: bool, reopens: bool) -> (&'static str, Tone) {
    match outage {
        _ if updating => ("updating", Tone::Muted),
        Outage::Newer if reopens && machine == Machine::HERE => ("reopening", Tone::Muted),
        Outage::Older | Outage::Newer => ("needs update", Tone::Warning),
        Outage::Untried | Outage::Retrying => ("reconnecting", Tone::Error),
        Outage::Refused => ("disconnected", Tone::Error),
        Outage::Removed => ("removed", Tone::Error),
    }
}

/// What a view says while it waits for the daemon's first answer: of the machine a phone is paired with, by `name`.
pub fn linking(name: Option<&str>) -> String {
    match name {
        Some(name) => format!("Linking to {name}"),
        None => "Linking to the daemon".to_owned(),
    }
}

/// What parts this machine from one whose Lithium speaks another protocol, and what brings the two level.
pub fn apart(name: &str, outage: Outage) -> Option<String> {
    match outage {
        Outage::Older => Some(format!("Update the daemon on {name} to continue")),
        Outage::Newer => Some(format!("Update the {} here to connect to {name}", crate::reopen::interface())),
        Outage::Untried | Outage::Retrying | Outage::Refused | Outage::Removed => None,
    }
}

/// The daemon the page's thread or new thread is on, which the app cannot reach, as the page says it.
pub struct Down<'a> {
    pub machine: Machine,
    /// Its name, as the app shows it.
    pub name: &'a str,
    pub disconnected: &'a Disconnected,
    /// The reason, as the app shows it; never empty.
    pub reason: &'a str,
    pub updating: bool,
    /// Whether the app replaces itself once this machine's daemon is updated, so that a newer daemon here means it is
    /// about to.
    pub reopens: bool,
}

impl Down<'_> {
    /// What the page says, under its bar, while the link is down.
    pub fn said(&self) -> String {
        let name = self.name;
        if self.updating {
            return format!("Updating {name}… Nothing is sent until it is back, and what you type stays in the box.");
        }
        let outage = self.disconnected.outage;
        if self.machine != Machine::HERE
            && let Some(apart) = apart(name, outage)
        {
            return format!("{apart}. What you type stays in the box.");
        }
        let reason = self.reason;
        match outage {
            Outage::Newer if self.reopens => "Lithium was updated. Reopening…".to_owned(),
            Outage::Untried | Outage::Retrying | Outage::Older => format!(
                "No link to the daemon: {reason}. Reconnecting; until then nothing is sent, and what you type stays in \
                 the box."
            ),
            Outage::Removed => format!("{reason}. What you type stays in the box."),
            Outage::Newer | Outage::Refused => format!(
                "No link to the daemon, and lithium will not reconnect: {reason}. Nothing is sent, and what you type \
                 stays in the box."
            ),
        }
    }

    pub fn tone(&self) -> Tone {
        word(self.machine, self.disconnected.outage, self.updating, self.reopens).1
    }
}

/// Said on the page while the link is up and the daemon has yet to tell the thread shown.
pub const CATCHING_UP: &str = "Catching up with the daemon; nothing is sent until then.";

/// What to choose before the next message can run. The page bar alone can lose its agent on a narrow screen.
pub fn provider_notice(facts: &impl Facts) -> Option<String> {
    if chooser::needs_provider(facts) {
        return Some("Choose an agent to start a conversation.".to_owned());
    }
    let chooser::RemovedAgent { name, can_choose } = chooser::removed_agent(facts)?;
    if !facts.thread_shown()?.allows(Action::Send) {
        return Some(format!("The {name} was removed."));
    }
    let next = if can_choose {
        "Choose another agent.".to_owned()
    } else {
        "Enable a provider in the machine’s settings, then choose another agent.".to_owned()
    };
    Some(format!("The {name} was removed. {next}"))
}

/// What is said of the threads a daemon has on disk and does not list, so that none goes missing unsaid. `home` is the
/// one folders are shown from, and `machine` the name of the daemon's machine where it is not this one.
pub fn not_loaded(not_loaded: &[ThreadNotLoaded], home: Option<&str>, machine: Option<&str>) -> Option<String> {
    let first = not_loaded.first()?;
    let count = |why| not_loaded.iter().filter(|not| not.why == why).count();
    let reasons =
        [NotLoadedReason::Newer, NotLoadedReason::Older, NotLoadedReason::Unreadable, NotLoadedReason::NoAgent];
    let mut parts = Vec::new();
    for (count, why) in reasons.map(|why| (count(why), why)).into_iter().filter(|(count, _)| *count > 0) {
        let threads = match (parts.is_empty(), count) {
            (true, 1) => "1 thread".to_owned(),
            (true, count) => format!("{count} threads"),
            (false, count) => count.to_string(),
        };
        parts.push(match why {
            NotLoadedReason::Newer => format!("{threads} written by a newer Lithium"),
            NotLoadedReason::Older => format!("{threads} written by an older Lithium"),
            NotLoadedReason::Unreadable if count == 1 => format!("{threads} whose file cannot be read"),
            NotLoadedReason::Unreadable => format!("{threads} whose files cannot be read"),
            NotLoadedReason::NoAgent => format!("{threads} with an unknown agent"),
        });
    }
    let listed = match parts.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => return None,
    };
    let folder = Path::new(&first.file).parent().map_or_else(String::new, |folder| folder.display().to_string());
    let mut folder = folder_as_shown(&folder, home);
    if let Some(machine) = machine {
        folder = format!("{folder} on {machine}");
    }
    let left = if not_loaded.len() == 1 { "Its file is left as it is" } else { "Their files are left as they are" };
    Some(format!("Not listed: {listed}. {left} in {folder}."))
}
