use super::{Action, AgentSettings, Line, choice, local_path};
use crate::fit::{one_line, wrapped};
use lithium_client::data::{Conflict, ResolutionChoice as Pick, Resolve};
use opentui::prelude::App;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Open(usize),
    File(usize),
    Prepare,
    Edit,
    Preview(Pick),
    Accept,
    Refresh,
    Defer,
}

fn row(page: Page, label: &str, detail: &str) -> Line {
    choice(Action::Conflict(page), label, detail, false)
}

pub(super) fn start(app: &App, index: usize, path: &str) -> Line {
    row(Page::Open(index), &one_line(app, path), "Compare versions")
}

impl AgentSettings {
    pub(in crate::settings) fn conflict_back(&mut self) -> Option<Action> {
        let status = self.status.as_mut()?;
        let conflict = status.conflict.take()?;
        self.conflict_file = None;
        let index = status.peers.as_ref()?.conflicts.iter().position(|unit| unit == &conflict.key.unit)?;
        Some(Action::Conflict(Page::Open(index)))
    }

    pub(super) fn resolve(&mut self, app: &App, page: Page) -> Option<Resolve> {
        let status = self.status.as_ref()?;
        if let Page::Open(index) = page {
            self.conflict_file = None;
            return Some(Resolve::Review(status.peers.as_ref()?.conflicts.get(index)?.clone()));
        }
        let conflict = status.conflict.as_ref()?;
        let key = conflict.key.clone();
        if let Page::File(i) = page {
            self.conflict_file = (self.conflict_file != Some(i)).then_some(i);
            return None;
        }
        self.conflict_file = None;
        match page {
            Page::Prepare => Some(Resolve::Prepare(key)),
            Page::Preview(choice) => Some(Resolve::Preview { key, choice }),
            Page::Accept => Some(Resolve::Accept(conflict.preview.clone()?)),
            Page::Refresh => Some(Resolve::Review(key.unit)),
            Page::Edit => {
                let path = Path::new(conflict.workspace.as_ref()?).join("merged").join(&conflict.name);
                if path.canonicalize().is_ok_and(|p| p == path) {
                    crate::opener::edit(app, path, 1);
                } else {
                    self.error = Some("Check the merge folder before editing.".into());
                }
                None
            }
            Page::Defer => {
                self.conflict_back();
                None
            }
            Page::Open(_) | Page::File(_) => None,
        }
    }
}

pub(super) fn lines(app: &App, lines: &mut Vec<Line>, width: usize, conflict: &Conflict, detail: Option<usize>) {
    let say = |lines: &mut Vec<Line>, text: &str| {
        lines.extend(wrapped(app, &one_line(app, text), width).into_iter().map(Line::Said));
    };
    let name = one_line(app, &conflict.name);
    let preview = conflict.preview.as_ref();
    if let Some(result) = preview {
        lines.push(Line::Heading(format!("Review resolution · {name}")));
        lines.push(row(Page::Refresh, "Back", "Compare versions"));
        let choice = match result.choice {
            Pick::Delete => "Delete the entire item on participating machines?".to_owned(),
            Pick::Local => "Share this machine’s current copy with participating machines?".into(),
            Pick::Version(i) => {
                format!("Share the complete version from {} with participating machines?", conflict.versions[i])
            }
            Pick::Merged => "Share your edited copy with participating machines?".into(),
        };
        say(lines, &choice);
    } else {
        lines.push(Line::Heading(format!("Conflict · {name}")));
        lines.push(row(Page::Defer, "Decide later", "Keep using current files"));
        for i in &conflict.deletions {
            say(
                lines,
                &format!(
                    "Version {} · {} confirmed deletion. Its review folder is empty.",
                    i + 1,
                    conflict.versions[*i]
                ),
            );
        }
    }
    lines.push(Line::Heading(format!("File differences · {}", conflict.files.len())));
    if conflict.files.is_empty() {
        say(lines, "The result matches the current local files.");
    }
    for (i, file) in conflict.files.iter().enumerate() {
        let path = if file.path.is_empty() { &name } else { &file.path };
        lines.push(row(
            Page::File(i),
            &one_line(app, path),
            if detail == Some(i) { "Hide details" } else { "Details" },
        ));
        if detail == Some(i) {
            for (j, text) in file.values.iter().enumerate() {
                if preview.is_none() && conflict.local_version.is_some_and(|i| j == i + 1) {
                    continue;
                }
                let version = if j == 0 {
                    "Local"
                } else if preview.is_some() {
                    "Result"
                } else {
                    &conflict.versions[j - 1]
                };
                say(lines, &format!("{version} · {text}"));
            }
        }
    }
    if let Some(result) = preview {
        if result.choice == Pick::Delete {
            lines.push(choice(Action::Delete(None), "Delete from group", "Confirm deletion", false));
        } else {
            lines.push(row(Page::Accept, "Accept resolution", "Share this version"));
        }
        return;
    }
    if !conflict.editable {
        say(lines, "Receive only. Choose a version on an editable machine.");
        return;
    }
    lines.push(Line::Heading("Review a choice".into()));
    if conflict.local && conflict.local_version.is_none() {
        lines.push(row(Page::Preview(Pick::Local), "Keep local", "Current files"));
    }
    for (i, author) in conflict.versions.iter().enumerate() {
        if conflict.deletions.contains(&i) {
            continue;
        }
        let label = format!("Version {}", i + 1);
        let machine = one_line(app, author);
        if conflict.local_version == Some(i) {
            lines.push(row(Page::Preview(Pick::Local), "Keep local", &format!("{label} · {machine}")));
        } else {
            lines.push(row(Page::Preview(Pick::Version(i)), &label, &machine));
        }
    }
    if !conflict.deletions.is_empty() {
        lines.push(row(Page::Preview(Pick::Delete), "Keep deletion", "Review group deletion"));
    }
    if let Some(folder) = &conflict.workspace {
        lines.push(Line::Heading("Manual merge".into()));
        say(lines, &local_path(folder));
        say(lines, "Compare version-1, version-2 and any other copies. Edit only the copy in merged/.");
        lines.push(row(Page::Edit, "Edit merge", "Open in editor"));
        lines.push(row(Page::Preview(Pick::Merged), "Review merge", "Check edited files"));
    } else {
        lines.push(row(Page::Prepare, "Merge manually", "Prepare separate copies"));
    }
    lines.push(row(Page::Refresh, "Refresh", "Check for changes"));
}
