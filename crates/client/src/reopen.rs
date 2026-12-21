//! An update replaces an app with the one it installed, as T3 Code's desktop app opens itself again after one. The new
//! program opens on the page the user was on, with what was typed and no daemon has taken. That passes through a file
//! of the leaving program's own in the state directory, which the new program removes once it has it, so that a
//! program that cannot open loses nothing. Every app writes and reads the same file, so either can take up what the
//! other left.

use crate::daemons::Untaken;
use crate::files::write_whole;
use crate::handoff;
use crate::new_thread::NewThread;
use crate::unsent::Draft;
use lithium_protocol::ThreadId;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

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
    /// New threads written and left for another page.
    pub parked: Vec<LeftDraft>,
    /// For the page to say.
    pub notes: Vec<String>,
    pub untaken: Untaken,
    /// Where this was read from, to be removed once the app holds it.
    #[serde(skip)]
    pub file: Option<PathBuf>,
}

/// A new thread written and left for another page, on the machine this machine's daemon names so, `None` for this one.
#[derive(Serialize, Deserialize)]
pub struct LeftDraft {
    pub machine: Option<String>,
    pub new: NewThread,
    pub input: Draft,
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

    /// What the user typed and no daemon took, to be taken up, each message that was one of Lithium's own commands
    /// known as one again: a handoff, a compaction or a goal.
    pub fn take_untaken(&mut self) -> Untaken {
        let mut untaken = std::mem::take(&mut self.untaken);
        untaken.identify_commands(|text| text == handoff::REQUEST || text == "/compact" || text.starts_with("/goal "));
        untaken
    }

    /// What the page says of the update, where the app that left this was of another version.
    pub fn updated(&self) -> Option<String> {
        (!self.version.is_empty() && self.version != crate::VERSION)
            .then(|| format!("Lithium is updated to {}.", crate::VERSION))
    }
}

/// Said where the new program did not open: `program` is the command that opens the app.
pub fn kept_in(program: &str, left: &Path) -> String {
    format!("What you had typed is kept: {program} --resume {} brings it back.", left.display())
}

/// Said where the thread the page showed did not open in the new app, for the reason given.
pub fn not_opened(why: impl std::fmt::Display) -> String {
    format!("The thread you were in did not open: {why}.")
}

/// Said where the app could not be replaced, for the reason given.
pub fn not_reopened(why: &str) -> String {
    format!("Lithium did not reopen: {why}.")
}

/// Why this machine's daemon cannot be used, where it runs a newer Lithium and the app could not be replaced, for the
/// reason given: `program` is the command that opens the app.
pub fn not_taken_over(program: &str, why: &str) -> String {
    format!(
        "its daemon runs a newer Lithium, which could not take over here ({why}); copy anything unsent, then quit and \
         open {program} again"
    )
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
