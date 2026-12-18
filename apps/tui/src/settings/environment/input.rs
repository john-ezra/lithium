use super::{Act, Edit, Environment, EnvironmentAction, Line, ProjectEnvironment};
use crate::fit::{cut_start, one_line, wrapped};
use crate::private_prompt::SecretInput;
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::prelude::App;

pub(super) enum Input {
    Path(String),
    Name(String),
    File { name: String, file: String },
    Value { name: String, file: String, value: SecretInput },
}

impl Input {
    pub(super) fn enter(&self) -> &'static str {
        match self {
            Self::Path(_) => "add",
            Self::Value { .. } => "save",
            _ => "next",
        }
    }

    pub(super) fn key(&mut self, key: &KeyEvent) {
        let text = match self {
            Self::Path(s) | Self::Name(s) | Self::File { file: s, .. } => s,
            Self::Value { value, .. } => return value.key(key),
        };
        match key.code {
            _ if key.matches("ctrl+u") => text.clear(),
            KeyCode::Backspace => drop(text.pop()),
            KeyCode::Char(c) if !c.is_control() && (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => {
                text.push(c)
            }
            _ => {}
        }
    }

    pub(super) fn paste(&mut self, text: &str) {
        match self {
            Self::Path(s) | Self::Name(s) | Self::File { file: s, .. } => {
                let text = text.trim_end_matches(['\n', '\r']);
                if !text.contains(char::is_control) {
                    s.push_str(text);
                }
            }
            Self::Value { value, .. } => value.paste(text),
        }
    }

    pub(super) fn lines(&self, app: &App, width: usize, status: &ProjectEnvironment, machine: &str) -> Vec<Line> {
        let mut lines = Vec::new();
        let field = |text: &str| Line::Said(cut_start(app, &format!("{}▏", one_line(app, text)), width));
        let help = |text: &str| wrapped(app, text, width).into_iter().map(Line::Said);
        match self {
            Self::Path(path) => {
                lines.extend(help(if status.grouped {
                    "Add an ignored file to the shared set. Review the participants before saving."
                } else {
                    "Add an ignored file to new worktrees on this machine."
                }));
                lines.push(Line::Heading("Path relative to the project".into()));
                lines.push(field(path));
            }
            Self::Name(name) => {
                lines.push(Line::Heading("Variable name".into()));
                lines.push(field(name));
                lines.extend(help("Enter the name first. The value goes in a separate masked field."));
            }
            Self::File { name, file } => {
                lines.push(Line::Said(one_line(app, name)));
                lines.push(Line::Heading("Environment file".into()));
                lines.push(if file.is_empty() { Line::Said("▏.env".into()) } else { field(file) });
                lines.extend(help("Press Enter for .env or choose an ignored .env.* or .dev.vars file."));
            }
            Self::Value { name, file, value } => {
                lines.push(Line::Heading(one_line(app, name)));
                let target = format!("{}/{}", status.folder.trim_end_matches('/'), file);
                lines.push(Line::Said(cut_start(app, &one_line(app, &target), width)));
                lines.push(Line::Said(format!("Value   {}▏", value.masked(width.saturating_sub(9)))));
                if let Some(issue) = value.issue() {
                    lines.extend(help(issue));
                }
                lines.push(Line::Said(String::new()));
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
                } else if machine == crate::machines::THIS_MACHINE {
                    "Only on this machine, including new worktrees.".to_owned()
                } else {
                    format!("Only on {machine}, including new worktrees.")
                };
                lines.extend(help(&one_line(app, &scope)));
                lines.extend(help("Commands that read this file can see the value."));
            }
        }
        lines
    }
}

impl Environment {
    pub(super) fn submit(&mut self, cursor: &mut Option<Act>) -> Result<Option<EnvironmentAction>, &'static str> {
        let Some(status) = &self.status else { return Ok(None) };
        let Some(input) = &mut self.input else { return Ok(None) };
        match input {
            Input::Path(path) => {
                if path.trim().is_empty() {
                    return Err("Enter a relative file path.");
                }
                let files = if status.grouped { &mut self.choices.shared.files } else { &mut self.choices.local };
                files.insert(path.clone());
                let index = self.paths.iter().position(|p| p == path).unwrap_or_else(|| {
                    self.paths.push(std::mem::take(path));
                    self.paths.len() - 1
                });
                *cursor = Some(Act::Environment(Edit::File(index)));
                self.input = None;
            }
            Input::Name(name) => {
                if name.trim().is_empty() {
                    return Err("Enter a variable name.");
                }
                self.input = Some(Input::File { name: std::mem::take(name), file: String::new() });
            }
            Input::File { name, file } => {
                self.input = Some(Input::Value {
                    name: std::mem::take(name),
                    file: if file.is_empty() { ".env".into() } else { std::mem::take(file) },
                    value: SecretInput::default(),
                });
            }
            Input::Value { name, file, value } => {
                if value.is_empty() || value.issue().is_some() {
                    return Err("Enter a single line for the value.");
                }
                let action = EnvironmentAction::Secret {
                    expected: status.choices.clone(),
                    file: std::mem::take(file),
                    name: std::mem::take(name),
                    value: value.take(),
                };
                self.input = None;
                return Ok(Some(action));
            }
        }
        Ok(None)
    }
}
