//! What the environment asks to be typed: a file's path, or a secret's name, its file, and then its value, which only
//! [`SecretInput`] holds.

use crate::data::ProjectEnvironment;
use crate::keys::{Key, KeyCode, Modifiers, Press};
use crate::pairing::THIS_MACHINE;
use crate::review::secret::SecretInput;

pub enum Input {
    Path(String),
    Name(String),
    File { name: String, file: String },
    Value { name: String, file: String, value: SecretInput },
}

/// Which of [`Input`] is asked, for an app that types the first three in a field of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asks {
    Path,
    Name,
    File,
    Value,
}

/// A row of what is asked, top down.
pub enum InputRow<'a> {
    Heading(String),
    /// A name or a path, on one line: where it is too long, its end shows.
    Named(String),
    /// Said of it, over as many lines as it takes.
    Help(String),
    /// What is typed, and what shows while nothing is.
    Field {
        typed: &'a str,
        placeholder: Option<&'static str>,
    },
    /// The value, which shows only masked.
    Value(&'a SecretInput),
    Gap,
}

impl Input {
    /// What Enter does.
    pub fn enter(&self) -> &'static str {
        match self {
            Self::Path(_) => "add",
            Self::Value { .. } => "save",
            _ => "next",
        }
    }

    pub(super) fn asks(&self) -> Asks {
        match self {
            Self::Path(_) => Asks::Path,
            Self::Name(_) => Asks::Name,
            Self::File { .. } => Asks::File,
            Self::Value { .. } => Asks::Value,
        }
    }

    fn typed(&mut self) -> Option<&mut String> {
        match self {
            Self::Path(text) | Self::Name(text) | Self::File { file: text, .. } => Some(text),
            Self::Value { .. } => None,
        }
    }

    pub(in crate::settings) fn set_typed(&mut self, text: &str) {
        if let Some(typed) = self.typed() {
            *typed = text.to_owned();
        }
    }

    /// Ctrl+U clears it, Backspace takes off the last character, and a character typed is added.
    pub(in crate::settings) fn key(&mut self, press: &Press) {
        let text = match self {
            Self::Value { value, .. } => return value.key(press),
            other => other.typed().expect("only the value is not typed as text"),
        };
        if press.matches("ctrl+u") {
            return text.clear();
        }
        if press.code == KeyCode::Backspace {
            text.pop();
            return;
        }
        let key = Key::new(press.code, press.modifiers);
        if let KeyCode::Char(typed) = key.code()
            && !typed.is_control()
            && key.modifiers() == Modifiers::NONE
        {
            text.push(typed);
        }
    }

    /// Pasted as one line, the line break a copy often ends with left off; the value as [`SecretInput::paste`] takes
    /// it.
    pub(in crate::settings) fn paste(&mut self, text: &str) {
        match self {
            Self::Value { value, .. } => value.paste(text),
            other => {
                let text = text.trim_end_matches(['\n', '\r']);
                if !text.contains(char::is_control)
                    && let Some(typed) = other.typed()
                {
                    typed.push_str(text);
                }
            }
        }
    }

    /// Where the value goes and who it is shared with, said before it is saved, of the environment `status` on the
    /// machine named.
    pub(super) fn rows<'a>(&'a self, status: &ProjectEnvironment, machine: &str) -> Vec<InputRow<'a>> {
        let mut rows = Vec::new();
        let help = |text: &str| InputRow::Help(text.to_owned());
        match self {
            Self::Path(path) => {
                rows.push(help(if status.grouped {
                    "Add a private file to the shared set. Review the participants before saving."
                } else {
                    "Add a private file to new worktrees on this machine."
                }));
                rows.push(InputRow::Heading("Path relative to the project".into()));
                rows.push(InputRow::Field { typed: path, placeholder: None });
            }
            Self::Name(name) => {
                rows.push(InputRow::Heading("Variable name".into()));
                rows.push(InputRow::Field { typed: name, placeholder: None });
                rows.push(help("Enter the name first. The value goes in a separate masked field."));
            }
            Self::File { name, file } => {
                rows.push(InputRow::Named(name.clone()));
                rows.push(InputRow::Heading("Environment file".into()));
                rows.push(InputRow::Field { typed: file, placeholder: Some(".env") });
                rows.push(help(
                    "The default is .env. You can also use .env.* or .dev.vars. In a repository, Git must ignore it.",
                ));
            }
            Self::Value { name, file, value } => {
                rows.push(InputRow::Heading(name.clone()));
                rows.push(InputRow::Named(format!("{}/{}", status.folder.trim_end_matches('/'), file)));
                rows.push(InputRow::Value(value));
                if let Some(issue) = value.issue() {
                    rows.push(help(issue));
                }
                rows.push(InputRow::Gap);
                let scope = if status.choices.shares(&status.here, file) {
                    let names: Vec<_> = status
                        .checkouts
                        .iter()
                        .filter(|checkout| status.choices.shared.participants.contains(&checkout.id))
                        .map(|checkout| checkout.machine.as_deref().unwrap_or(machine))
                        .collect();
                    let missing = status.choices.shared.participants.len().saturating_sub(names.len());
                    let others = match missing {
                        0 => String::new(),
                        1 => " and one other checkout".to_owned(),
                        count => format!(" and {count} other checkouts"),
                    };
                    format!("Shared file · {}{others}", names.join(", "))
                } else if machine == THIS_MACHINE {
                    "Only on this machine, including new worktrees.".to_owned()
                } else {
                    format!("Only on {machine}, including new worktrees.")
                };
                rows.push(help(&scope));
                rows.push(help("Commands that read this file can see the value."));
            }
        }
        rows
    }
}
