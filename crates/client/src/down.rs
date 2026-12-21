//! What every app says of a daemon it cannot use: one that is not running, one whose Lithium speaks another protocol,
//! one whose link dropped, and one the app has yet to catch up with; and of the threads a daemon keeps and does not
//! list. Each app draws the words in the color their [`Tone`] names.

use crate::data::{NotLoadedReason, ThreadNotLoaded};
use crate::link::{Disconnected, Outage};
use crate::local::folder_as_shown;
use crate::machine::Machine;
use std::path::Path;

/// How what is said is meant, which its color shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    News,
    /// Something is the user's to do.
    Wanting,
    Fault,
}

/// What a view of what the machine's daemon has says of it while the link is down: a word, as a list of machines or a
/// bar says it. `updating` where an update asked from here is being installed on it.
pub fn word(machine: Machine, outage: Outage, updating: bool) -> (&'static str, Tone) {
    match outage {
        _ if updating => ("updating", Tone::News),
        Outage::Newer if machine == Machine::HERE => ("reopening", Tone::News),
        Outage::Older | Outage::Newer => ("needs update", Tone::Wanting),
        Outage::Untried | Outage::Retrying => ("reconnecting", Tone::Fault),
        Outage::Refused => ("disconnected", Tone::Fault),
    }
}

/// What parts this machine from one whose Lithium speaks another protocol, and what brings the two level.
pub fn apart(name: &str, outage: Outage) -> Option<String> {
    match outage {
        Outage::Older => Some(format!("{name} is on an older Lithium. Update it to continue")),
        Outage::Newer => Some(format!("{name} is on a newer Lithium. Update this machine to continue")),
        Outage::Untried | Outage::Retrying | Outage::Refused => None,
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
    /// The key that checks for updates, where one does.
    pub updates_key: Option<&'a str>,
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
            let key = self.updates_key.map(|key| format!(" ({key})")).unwrap_or_default();
            return format!("{apart}{key}. What you type stays in the box.");
        }
        let reason = self.reason;
        match outage {
            Outage::Newer if self.reopens => "Lithium was updated. Reopening…".to_owned(),
            Outage::Untried | Outage::Retrying | Outage::Older => format!(
                "No link to the daemon: {reason}. Reconnecting; until then nothing is sent, and what you type stays in \
                 the box."
            ),
            Outage::Newer | Outage::Refused => format!(
                "No link to the daemon, and lithium will not reconnect: {reason}. Nothing is sent, and what you type \
                 stays in the box."
            ),
        }
    }

    pub fn tone(&self) -> Tone {
        word(self.machine, self.disconnected.outage, self.updating).1
    }
}

/// Said on the page while the link is up and the daemon has yet to tell the thread shown.
pub const CATCHING_UP: &str = "Catching up with the daemon; nothing is sent until then.";

/// Said on the page where no provider is enabled to start a conversation, with the key that chooses one.
pub fn choose_provider(key: Option<&str>) -> String {
    let key = key.map(|key| format!(" ({key})")).unwrap_or_default();
    format!("Choose a provider{key} to start a conversation.")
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
            NotLoadedReason::NoAgent => format!("{threads} of an account since removed"),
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
