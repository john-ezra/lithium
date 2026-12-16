//! An update replaces this interface with the one it installed, as T3 Code's desktop app opens itself again after one.
//! The new program takes over the process and its terminal, on the page the user was on, with what was typed and no
//! daemon has taken. That passes through a file of this process's own in the state directory, which the new program
//! removes once it has it, so that a program that cannot open loses nothing.

use crate::list::Parked;
use lithium_client::daemons::Untaken;
use lithium_client::data::ThreadId;
use lithium_client::files::write_whole;
use lithium_client::machine::Machines;
use lithium_client::new_thread::NewThread;
use lithium_client::unsent::Draft;
use lithium_update::Installer;
use opentui::app::AppProxy;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Read by a newer Lithium than the one that wrote it, so a field added to it needs a default.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Left {
    /// Of the interface that left it.
    pub version: String,
    /// The page's, by this machine's daemon's name for it, and `None` for this machine.
    pub machine: Option<String>,
    /// `None` where the page showed a new thread.
    pub thread: Option<ThreadId>,
    /// Whether the new thread the page showed lists though nothing is typed in it.
    pub explicit_draft: bool,
    pub parked: Vec<LeftDraft>,
    /// For the page to say.
    pub notes: Vec<String>,
    pub untaken: Untaken,
    /// Where this was read from, to be removed once the interface holds it.
    #[serde(skip)]
    pub file: Option<PathBuf>,
}

/// A new thread written and left for another page.
#[derive(Serialize, Deserialize)]
pub struct LeftDraft {
    machine: Option<String>,
    new: NewThread,
    input: Draft,
}

impl LeftDraft {
    pub fn of(parked: &Parked, machines: &Machines) -> Self {
        Self {
            machine: machines.paired_name(parked.machine),
            new: (*parked.new).clone(),
            input: (*parked.input).clone(),
        }
    }

    /// `None` where its machine has left the group.
    pub fn parked(self, machines: &Machines) -> Option<Parked> {
        let machine = machines.of_paired(self.machine.as_deref())?;
        Some(Parked { machine, new: Arc::new(self.new), input: Arc::new(self.input) })
    }
}

impl Left {
    pub fn write(&self, state: &Path) -> io::Result<PathBuf> {
        let name = format!("left-{}.json", std::process::id());
        let (incoming, file) = (state.join(format!(".incoming-{name}")), state.join(name));
        let written = write_whole(state, &incoming, &file, &serde_json::to_string(self)?);
        if written.is_err() {
            let _ = std::fs::remove_file(&incoming);
        }
        written.map(|()| file)
    }

    /// Where what is in the file makes no sense, the interface opens without it and says where it is.
    pub fn read(file: PathBuf) -> io::Result<Self> {
        Ok(match serde_json::from_str(&std::fs::read_to_string(&file)?) {
            Ok(left) => Self { file: Some(file), ..left },
            Err(error) => {
                let note = format!("What you had typed cannot be read: {error}. It is kept in {}.", file.display());
                Self { notes: vec![note], ..Self::default() }
            }
        })
    }
}

/// Where the program the installer now has is, in answer to [`Wanted`], or why this one cannot be replaced.
pub struct Found(pub Result<PathBuf, String>);

pub struct Wanted;

/// The interface ends, and `program` takes its place with the file `left` to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replace {
    pub program: PathBuf,
    pub left: PathBuf,
}

/// `running` is this program as it started, since an update can remove its folder. Found on a thread of its own, as
/// asking mise starts it.
pub fn find(running: Result<PathBuf, String>, proxy: AppProxy) {
    std::thread::spawn(move || {
        let _ = proxy.send(Found(running.and_then(|running| installed_since(&running))));
    });
}

fn installed_since(running: &Path) -> Result<PathBuf, String> {
    let (version, folder) = Installer::of(Path::new("mise"), running)?.selected()?;
    match version == env!("CARGO_PKG_VERSION") {
        true => Err(format!("the Lithium installed here is still {version}")),
        false => Ok(folder.join("bin/lithium")),
    }
}

/// For the shell, where the new program did not open.
pub fn kept_in(left: &Path) -> String {
    format!("What you had typed is kept: lithium --resume {} brings it back.", left.display())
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
    fn all_that_an_older_interface_left_is_read() {
        let read: Left = serde_json::from_value(left()).unwrap();
        let read = serde_json::to_value(&read).unwrap();
        assert!(keeps(&read, &left()), "{read:#}");
    }
}
