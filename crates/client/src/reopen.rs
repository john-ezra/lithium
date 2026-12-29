//! An update replaces an app with the one it installed. The new program opens on the page the user was on, with what
//! was typed and no daemon has taken. That passes through a file of the leaving program's own in the state directory,
//! which the new program removes once it has it, so that a program that cannot open loses nothing. Every app writes and
//! reads the same file, so either can take up what the other left.

use crate::daemons::{Daemons, Page, Untaken};
use crate::files::write_whole;
use crate::handoff;
use crate::link::{Disconnected, Outage};
use crate::machine::Machine;
use crate::new_thread::NewThread;
use crate::unsent::{Draft, DraftOf, Parked};
use lithium_protocol::ThreadId;
use lithium_protocol::machines::PackageVersion;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

/// The program is named by the archive, even when started through a launcher or a link.
pub(crate) fn program() -> &'static str {
    static NAME: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        if std::env::current_exe().is_ok_and(|p| p.file_stem().is_some_and(|n| n == "lithium-gui")) {
            "lithium-gui"
        } else {
            "lithium"
        }
    })
}

pub(crate) fn interface() -> &'static str {
    if cfg!(target_os = "ios") {
        "app"
    } else if program() == "lithium-gui" {
        "desktop app"
    } else {
        "terminal interface"
    }
}

/// Whether another version of this app is installed. Never on a phone, whose app is no package of the machine it is
/// paired with.
pub(crate) fn changed(installed: &[PackageVersion]) -> bool {
    !cfg!(target_os = "ios") && installed.iter().any(|p| p.name == program() && p.version != crate::VERSION)
}

/// Read by a newer Lithium than the one that wrote it, so a field added to it needs a default.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Left {
    /// Of the app that left it.
    pub version: String,
    /// The page's, by this machine's daemon's name for it, and `None` for this machine.
    pub machine: Option<String>,
    /// `None` where the page showed a new thread.
    pub thread: Option<ThreadId>,
    /// Whether the new thread the page showed lists though nothing is typed in it.
    pub explicit_draft: bool,
    /// For the page to say.
    pub notes: Vec<String>,
    #[serde(flatten)]
    pub typed: Typed,
    /// Where this was read from, to be removed once the app holds it.
    #[serde(skip)]
    pub file: Option<PathBuf>,
}

/// What the user typed and no daemon took, with each new thread put aside and what its box held: the part of what an
/// app leaves that the library takes up as it starts, before the app can place, type or send anything.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Typed {
    /// New threads written and left for another page.
    parked: Vec<LeftDraft>,
    untaken: Untaken,
    /// A fresh connection, even with the same name, cannot take over a retired link's drafts.
    #[serde(skip)]
    unlinked_draft: bool,
}

/// A new thread written and left for another page, on the machine this machine's daemon names so, `None` for this one.
#[derive(Clone, Serialize, Deserialize)]
struct LeftDraft {
    machine: Option<String>,
    new: NewThread,
    input: Draft,
}

impl Left {
    pub fn write(&self, state: &Path) -> io::Result<PathBuf> {
        if self.typed.unlinked_draft {
            return Err(io::Error::other(
                "a draft belongs to a switched-off or removed machine. Copy unsent work before closing the app",
            ));
        }
        let name = format!("left-{}.json", std::process::id());
        let (incoming, file) = (state.join(format!(".incoming-{name}")), state.join(name));
        let written = write_whole(state, &incoming, &file, &serde_json::to_string(self)?);
        if written.is_err() {
            let _ = std::fs::remove_file(&incoming);
        }
        written.map(|()| file)
    }

    /// Where what is in the file makes no sense, the app opens without it and says where it is.
    pub fn read(file: PathBuf) -> io::Result<Self> {
        Ok(match serde_json::from_str(&std::fs::read_to_string(&file)?) {
            Ok(left) => Self { file: Some(file), ..left },
            Err(error) => {
                let note = format!("What you had typed cannot be read: {error}. It is kept in {}.", file.display());
                Self { notes: vec![note], ..Self::default() }
            }
        })
    }

    /// What the page says of the update, where the app that left this was of another version.
    pub fn updated(&self) -> Option<String> {
        (!self.version.is_empty() && self.version != crate::VERSION)
            .then(|| format!("Updated the {} to {}.", interface(), crate::VERSION))
    }
}

impl Typed {
    /// What `daemons` holds that the app taking this one's place is to take up.
    pub fn of(daemons: &Daemons) -> Self {
        let machines = daemons.machines();
        let roster = machines.read();
        let unsent = daemons.unsent();
        let aside = unsent.aside();
        let unlinked_draft = unsent.threads().any(|at| !roster.has(at.machine))
            || aside.parked.iter().any(|(_, draft)| !roster.has(draft.machine) && !draft.input.is_empty())
            || matches!(daemons.shows().page, Page::New(on) if !roster.has(on) && !unsent.draft(DraftOf::New).is_empty());
        let left = |parked: &Parked| LeftDraft {
            machine: roster.paired_name(parked.machine),
            new: NewThread::clone(&parked.new),
            input: Draft::clone(&parked.input),
        };
        let parked = aside.parked.iter().map(|(_, parked)| left(parked)).collect();
        Self { parked, untaken: daemons.untaken(), unlinked_draft }
    }

    /// Taken up by a library that has typed and sent nothing yet: each message that was one of Lithium's own commands
    /// is known as one again, a handoff, a compaction or a goal, and the new threads are put aside again, oldest first.
    /// What was typed on a machine that has left the group goes, as it does when one leaves.
    pub fn take_up(self, daemons: &mut Daemons) {
        let Self { parked, mut untaken, .. } = self;
        untaken.identify_commands(|text| text == handoff::REQUEST || text == "/compact" || text.starts_with("/goal "));
        daemons.take_up(untaken);
        let machines = daemons.machines();
        for LeftDraft { machine, new, input } in parked {
            if let Some(machine) = machines.of_paired(machine.as_deref()) {
                daemons.park(Parked { machine, new: Arc::new(new), input: Arc::new(input) });
            }
        }
    }

    /// Of the new thread the page showed, where it showed one.
    pub fn new_folder(&self) -> Option<&str> {
        self.untaken.new_folder()
    }
}

/// The `program` the installer now selects, where it is another version than this one, in the folder of the version
/// it installed. `running` is this program as it started, since an update can remove its folder. It is asked for its
/// help first, which every version answers, so that one that cannot start is found while the app it is to replace is
/// still open to say so and keeps everything: once that app has ended, a launcher-started one has nowhere to say it,
/// and a terminal shows only the loader's error. Run away from the app's thread, as asking mise starts it.
pub fn installed_since(running: &Path, program: &str) -> Result<PathBuf, String> {
    let installer = lithium_update::Installer::of(Path::new("mise"), running)?;
    let version = match installer.components()? {
        Some(packages) => packages.version(program).ok_or_else(|| format!("{program} is not installed"))?.to_owned(),
        None => installer.selected()?,
    };
    if version == crate::VERSION {
        return Err(format!("the Lithium installed here is still {version}"));
    }
    let found = installer.program(program)?;
    // Not the terminal's input, which a terminal interface holds in raw mode.
    let answered = Command::new(&found).arg("--help").stdin(Stdio::null()).output();
    let answered = answered.map_err(|error| format!("cannot run {}: {error}", found.display()))?;
    if !answered.status.success() {
        let why = String::from_utf8_lossy(&answered.stderr);
        let why = why.lines().find(|line| !line.trim().is_empty()).map_or(answered.status.to_string(), str::to_owned);
        return Err(format!("{} {version} does not start: {why}", found.display()));
    }
    Ok(found)
}

/// Once the app has ended, `program` takes its place with the file `left` to it. What is returned is why it could not:
/// `name` is the command that opens the app.
pub fn take_place(program: &Path, left: &Path, name: &str) -> String {
    let mut command = Command::new(program);
    command.arg("--resume").arg(left);
    #[cfg(unix)]
    let failed = std::os::unix::process::CommandExt::exec(&mut command);
    // Windows replaces no running program, so this one waits for the new one and ends as it does.
    #[cfg(windows)]
    let failed = match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    };
    format!("cannot run {}: {failed}. {}", program.display(), kept_in(name, left))
}

/// macOS ends an app from inside the app's own loop, so nothing of the app's runs once it has ended, and it opens an
/// app itself where a program would be run. So the app starts a waiter before it ends, which outlives it: once this
/// program is gone, the waiter has macOS open the app that holds `program`, as one more of it, with the file `left`
/// to it. A program in no app is run as it is.
#[cfg(target_os = "macos")]
pub fn take_place_once_ended(program: &Path, left: &Path) -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    let held = crate::local::canonical(program)?;
    let app = held.ancestors().find(|folder| folder.extension().is_some_and(|kind| kind == "app"));
    let mut waiter = Command::new("sh");
    waiter.args(["-c", r#"while kill -0 "$1" 2>/dev/null; do sleep 0.1; done; shift; exec "$@""#, "sh"]);
    waiter.arg(std::process::id().to_string());
    match app {
        Some(app) => waiter.args(["open", "-n"]).arg(app).arg("--args"),
        None => waiter.arg(program),
    };
    waiter.arg("--resume").arg(left);
    // In a group of its own, so that what ends the app, a terminal's Ctrl+C included, does not end the waiter.
    waiter.process_group(0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    waiter.spawn().map(drop)
}

/// What becomes of an app that could not be replaced, for the reason given.
pub struct NotReplaced {
    /// Why this machine's daemon is given up on, where it runs a newer Lithium, which this app cannot use: the user
    /// is to quit and open the app again.
    pub give_up: Option<String>,
    pub said: String,
}

impl NotReplaced {
    /// `name` is the command that opens the app, and `here` how this machine's daemon is down, where it is.
    pub fn new(name: &str, why: &str, here: Option<&Disconnected>) -> Self {
        let lost = here.is_some_and(|down| down.outage == Outage::Newer);
        let give_up = lost.then(|| {
            format!(
                "its daemon runs a newer Lithium, which could not take over here ({why}); copy anything unsent, then \
                 quit and open {name} again"
            )
        });
        Self { give_up, said: format!("Lithium did not reopen: {why}.") }
    }

    /// Whether the page says it, where Settings is not up to: unless its daemon is given up on on the machine the page
    /// is of, as what the page says of that daemon says so already.
    pub fn page_says(&self, on: Machine) -> bool {
        self.give_up.is_none() || on != Machine::HERE
    }
}

/// Said where the new program did not open: `name` is the command that opens the app.
pub fn kept_in(name: &str, left: &Path) -> String {
    format!("What you had typed is kept: {name} --resume {} brings it back.", left.display())
}

/// Said where the thread the page showed did not open in the new app, for the reason given.
pub fn not_opened(why: impl std::fmt::Display) -> String {
    format!("The thread you were in did not open: {why}.")
}

#[cfg(test)]
mod tests {
    use super::Left;
    use serde_json::{Value, json};

    /// As protocol 113's interface writes it. What a later one adds may be missing from it, and is none of this one's.
    fn left() -> Value {
        let file = json!({ "name": "a.txt", "media_type": "text/plain", "bytes": "aGk=" });
        let comment = json!({ "Comment": {
            "path": "a.rs", "section": "Changes", "first": { "side": "Old", "number": 3 },
            "last": { "side": "New", "number": 4 }, "rows": { "first": 1, "last": 2 }, "range": "-3 to +4",
            "text": "Why?", "diff": "@@ -3,1 +4,1 @@\n-a\n+b",
        }});
        let contexts = json!([comment, { "Thread": { "thread": 5, "title": "An aside" } }]);
        let selection = json!({ "model": "m", "mode": "auto", "plan": true });
        let draft = json!({
            "text": "Typed", "files": [file], "contexts": contexts,
            "edit": { "message": 7, "original": "Sent", "typed": "Sent better" },
        });
        let new = json!({
            "folder": "/work", "handoff": { "source": 5, "folder": "/work" }, "named": "test",
            "carried": { "agent": "test", "selection": selection }, "choice": selection, "mode": "approval-required",
            "plan": false, "base": "main", "worktree": true, "branch": "task",
        });
        let send_id = "00112233445566778899aabbccddeeff";
        json!({
            "version": "0.0.1", "machine": "Studio", "thread": 5, "explicit_draft": true,
            "parked": [{ "machine": null, "new": new, "input": draft }], "notes": ["Said"],
            "untaken": {
                "threads": [{
                    "machine": "Studio", "thread": 5, "draft": draft, "chosen": selection,
                    "sent": [{
                        "send_id": send_id, "text": "Sent", "files": [file], "contexts": contexts,
                        "selection": selection, "steer": 6,
                    }],
                }],
                "new": [new, draft],
                "starting": { "machine": null, "start": {
                    "send_id": send_id, "first_id": send_id, "first": "Sent", "files": [file], "contexts": contexts,
                    "defaults": {},
                    "choice": {
                        "handoff": 5, "folder": "/work", "agent": "test", "selection": selection,
                        "worktree": { "branch": "task", "base": "main" }, "alone": true,
                    },
                }},
            },
        })
    }

    fn keeps(read: &Value, left: &Value) -> bool {
        match (read, left) {
            (Value::Object(read), Value::Object(left)) => {
                left.iter().all(|(name, left)| read.get(name).is_some_and(|read| keeps(read, left)))
            }
            (Value::Array(read), Value::Array(left)) => {
                read.len() == left.len() && read.iter().zip(left).all(|(read, left)| keeps(read, left))
            }
            _ => read == left,
        }
    }

    #[test]
    fn an_update_cannot_replace_the_app_with_a_draft_on_a_retired_link() {
        use super::Typed;
        use crate::daemons::Daemons;
        use crate::inbox::{Inbox, Waker};
        use crate::link::Links;
        use crate::machine::{Linked, Machines, ThreadAt};
        use crate::unsent::DraftOf;
        use lithium_protocol::ThreadId;
        use std::sync::Arc;

        struct Idle;
        impl Waker for Idle {
            fn wake(&self) -> bool {
                true
            }
        }
        let folder = lithium_testing::TestFolder::new("retired-link", 0);
        let inbox = Inbox::new(Arc::new(Idle));
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let links = Links::new(runtime, folder.path().into(), Arc::new(inbox.clone()));
        let machines = Machines::new(vec![Linked::both("Laptop")]);
        let laptop = machines.member("Laptop").unwrap();
        let mut daemons = Daemons::new(Box::new(links), inbox, machines);
        let draft = DraftOf::Thread(ThreadAt::new(laptop, ThreadId(7)));
        daemons.type_into(draft, "unsent".to_owned());
        let leave = |daemons: &Daemons| Left { typed: Typed::of(daemons), ..Default::default() }.write(folder.path());
        leave(&daemons).unwrap();
        daemons.retire(laptop);
        assert!(leave(&daemons).is_err());
        assert_eq!(daemons.unsent().draft(draft).text, "unsent");
        daemons.clear_draft(draft);
        leave(&daemons).unwrap();
    }

    #[test]
    fn all_that_an_older_interface_left_is_read() {
        let read: Left = serde_json::from_value(left()).unwrap();
        let read = serde_json::to_value(&read).unwrap();
        assert!(keeps(&read, &left()), "{read:#}");
    }
}
