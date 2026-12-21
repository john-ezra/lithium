//! A listing is taken, shown, and acted on only as the answer to the folder asked for last, of the machine asked, and
//! only while that is the folder typed, so that Enter never adds a folder another's listing made it seem to name.

use crate::chooser::ChooserLine;
use crate::fit::one_line;
use crate::menu::matching;
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::data::{Folder, FolderListing};
use lithium_client::keys::Hint;
use lithium_client::machine::Machine;
use opentui::input::KeyEvent;
use opentui::prelude::App;
use unicode_normalization::UnicodeNormalization;

pub const NEEDS_PROJECT: &str = "Relative paths require an open project.";

const LOADING: &str = "Loading folders...";
const CREATES: &str = "Press Enter to create this folder and add it as a project.";
const HEADING: &str = "Directories";

/// Tiers of a name's rank by the part typed: whole, at its start, at a word's start, and inside it, with `APART` for
/// the part's characters in order but apart. No tier overlaps the next.
const BASES: [u32; 4] = [0, 1000, 2000, 3000];
const APART: u32 = 4000;
const WORD_MARKS: &[char] = &[' ', '-', '_', '.'];

pub struct Browser {
    machine: Machine,
    /// The folder a path from `.` starts from: the project open on the machine, if one is.
    from: Option<String>,
    asked: Option<(Ticket, String)>,
    listed: Option<FolderListing>,
    /// Counts `..` where it shows.
    highlighted: Option<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Stays,
    Types(String),
    Adds(String),
}

enum Row<'a> {
    Up(String),
    Folder(&'a Folder),
}

/// `folder` ends in the slash that parts it.
struct Typed<'a> {
    folder: &'a str,
    part: &'a str,
}

impl Browser {
    pub fn new(machine: Machine, from: Option<String>) -> Self {
        Self { machine, from, asked: None, listed: None, highlighted: None }
    }

    pub fn machine(&self) -> Machine {
        self.machine
    }

    pub fn takes(key: &KeyEvent) -> bool {
        ["up", "down", "tab", "alt+enter"].into_iter().any(|named| key.matches(named))
    }

    /// The ticket it asked under, where it asked.
    pub fn ask(&mut self, value: &str, daemons: &Daemons) -> Option<Ticket> {
        let typed = typed(value).filter(|_| self.can_list(value))?;
        if self.asked.as_ref().is_some_and(|(_, folder)| folder == typed.folder) {
            return None;
        }
        let from = relative(value).then(|| self.from.clone()).flatten();
        let path = typed.folder.to_owned();
        let ticket = daemons.up(self.machine).then(|| daemons.browse_folders(self.machine, path, from).ok()).flatten();
        self.asked = ticket.map(|ticket| (ticket, typed.folder.to_owned()));
        self.listed = None;
        self.highlighted = None;
        ticket
    }

    pub fn unasked(&mut self) {
        self.asked = None;
        self.listed = None;
        self.highlighted = None;
    }

    pub fn listed(&mut self, machine: Machine, ticket: Ticket, listed: FolderListing) -> bool {
        if machine != self.machine || self.asked.as_ref().is_none_or(|(asked, _)| *asked != ticket) {
            return false;
        }
        self.listed = Some(listed);
        self.highlighted = None;
        true
    }

    pub fn highlight(&mut self, row: usize) {
        self.highlighted = Some(row);
    }

    pub fn typed_anew(&mut self) {
        self.highlighted = None;
    }

    pub fn key(&mut self, key: &KeyEvent, value: &str) -> Step {
        let rows = self.rows(value).len();
        let moved = match () {
            () if key.matches("up") => Some(self.highlighted.map_or(rows.checked_sub(1), |at| at.checked_sub(1))),
            () if key.matches("down") => {
                Some(self.highlighted.map_or(Some(0), |at| Some(at + 1)).filter(|at| *at < rows))
            }
            () => None,
        };
        if let Some(moved) = moved {
            self.highlighted = moved;
            return Step::Stays;
        }
        if key.matches("alt+enter") || (key.matches("enter") && self.highlighted.is_none()) {
            return Step::Adds(self.adds(value));
        }
        let Some(typed) = typed(value).filter(|_| self.can_list(value)) else { return Step::Stays };
        let into = |name: &str| format!("{}{name}{}", typed.folder, &typed.folder[typed.folder.len() - 1..]);
        let highlighted = self.highlighted.take().and_then(|at| self.rows(value).into_iter().nth(at));
        let step = match highlighted {
            Some(Row::Up(parent)) => Some(parent),
            Some(Row::Folder(folder)) => Some(into(&folder.name)),
            None if key.matches("tab") => {
                let (visible, _) = visible(self.folders(value), typed.part);
                completion(&visible, typed.part).map(|(name, whole)| match whole {
                    true => into(&name),
                    false => format!("{}{name}", typed.folder),
                })
            }
            None => None,
        };
        step.map_or(Step::Stays, Step::Types)
    }

    pub fn adds(&self, value: &str) -> String {
        let as_typed = value.trim().to_owned();
        let Some(typed) = typed(value).filter(|_| self.can_list(value)) else { return as_typed };
        match (typed.part, self.listing(value)) {
            ("", Some(FolderListing::Folders { parent, .. })) => parent.clone(),
            ("", _) => as_typed,
            (part, _) => visible(self.folders(value), part).1.map_or(as_typed, |folder| folder.path.clone()),
        }
    }

    /// Whether adding `value` makes its folder, whether or not a row is highlighted, since the path typed is the one
    /// added.
    fn creates(&self, value: &str) -> bool {
        let Some(typed) = typed(value).filter(|_| self.can_list(value)) else { return false };
        let Some(listing) = self.listing(value) else { return false };
        match typed.part {
            "" => matches!(listing, FolderListing::Unread { .. }),
            part => visible(self.folders(value), part).1.is_none(),
        }
    }

    pub fn keys(&self, value: &str) -> Vec<Hint> {
        let adds = if self.creates(value) { "create & add" } else { "add" };
        let browses = typed(value).is_some() && self.can_list(value);
        let keys = match (browses, self.highlighted.is_some()) {
            (false, _) => vec![Hint::own("enter", adds)],
            (true, false) => vec![Hint::own("enter", adds), Hint::own("tab", "complete"), Hint::own("↑↓", "choose")],
            (true, true) => {
                vec![Hint::own("enter", "select"), Hint::own("alt+enter", adds), Hint::own("↑↓", "choose")]
            }
        };
        keys.into_iter().chain([Hint::own("esc", "cancel")]).collect()
    }

    pub fn lines(&self, app: &App, value: &str) -> Vec<ChooserLine> {
        if typed(value).is_none() {
            return Vec::new();
        }
        if !self.can_list(value) {
            return vec![ChooserLine::Said(NEEDS_PROJECT.to_owned())];
        }
        let mut lines = Vec::new();
        if self.listing(value).is_none() && self.asked.is_some() {
            lines.push(ChooserLine::Said(LOADING.to_owned()));
        }
        let rows = self.rows(value);
        if !rows.is_empty() {
            lines.push(ChooserLine::Heading(HEADING.to_owned()));
        }
        for (at, row) in rows.into_iter().enumerate() {
            let name = match row {
                Row::Up(_) => "..".to_owned(),
                Row::Folder(folder) => one_line(app, &folder.name),
            };
            let on_cursor = self.highlighted == Some(at);
            lines.push(ChooserLine::Choice { name, description: String::new(), chosen: false, on_cursor });
        }
        if lines.is_empty() && self.creates(value) {
            lines.push(ChooserLine::Said(CREATES.to_owned()));
        }
        lines
    }

    fn can_list(&self, value: &str) -> bool {
        self.from.is_some() || !relative(value)
    }

    fn listing(&self, value: &str) -> Option<&FolderListing> {
        let typed = typed(value)?;
        self.asked.as_ref().filter(|(_, folder)| folder == typed.folder)?;
        self.listed.as_ref()
    }

    fn folders(&self, value: &str) -> &[Folder] {
        match self.listing(value) {
            Some(FolderListing::Folders { folders, .. }) => folders,
            _ => &[],
        }
    }

    fn rows(&self, value: &str) -> Vec<Row<'_>> {
        let Some(typed) = typed(value).filter(|_| self.can_list(value)) else { return Vec::new() };
        let up = parent(typed.folder).map(Row::Up);
        let (visible, _) = visible(self.folders(value), typed.part);
        up.into_iter().chain(visible.into_iter().map(Row::Folder)).collect()
    }
}

fn typed(value: &str) -> Option<Typed<'_>> {
    let browses = windows(value) || ["/", "~/", "./", "../"].into_iter().any(|start| value.starts_with(start));
    let cut = value.rfind(slashes(value)).filter(|_| browses)? + 1;
    Some(Typed { folder: &value[..cut], part: &value[cut..] })
}

fn relative(value: &str) -> bool {
    let value = value.trim();
    matches!(value, "." | "..") || ["./", "../", ".\\", "..\\"].into_iter().any(|start| value.starts_with(start))
}

/// A path on Windows, as `C:\Users` or `~\`, which either slash parts, whichever system the interface runs on.
fn windows(value: &str) -> bool {
    let drive = value.get(1..3).is_some_and(|after| after == ":\\" || after == ":/");
    drive || ["~\\", ".\\", "..\\"].into_iter().any(|start| value.starts_with(start))
}

fn slashes(value: &str) -> &'static [char] {
    if windows(value) { &['/', '\\'] } else { &['/'] }
}

fn parent(folder: &str) -> Option<String> {
    let trimmed = folder.trim();
    let slashes = slashes(trimmed);
    let trimmed = match trimmed.trim_end_matches(slashes) {
        "" => trimmed,
        bare => bare,
    };
    if trimmed.starts_with('/') {
        let parts: Vec<&str> = trimmed.split('/').filter(|part| !part.is_empty()).collect();
        return match parts.len() {
            0 => None,
            1 => Some("/".to_owned()),
            count => Some(format!("/{}/", parts[..count - 1].join("/"))),
        };
    }
    trimmed.rfind(slashes).map(|at| trimmed[..=at].to_owned())
}

/// A name stored decomposed, as macOS stores it, matches as typed composed.
fn visible<'a>(folders: &'a [Folder], part: &str) -> (Vec<&'a Folder>, Option<&'a Folder>) {
    let composed: String = part.nfc().collect();
    let (lower, lower_composed) = (part.to_lowercase(), composed.to_lowercase());
    let shown = folders.iter().filter(|folder| part.starts_with('.') || !folder.name.starts_with('.'));
    let visible: Vec<&Folder> = match part.is_empty() {
        true => shown.collect(),
        false => {
            let mut ranked: Vec<(u32, &Folder)> = shown
                .filter_map(|folder| {
                    let name: String = folder.name.nfc().collect();
                    let raw = matching(&folder.name.to_lowercase(), &lower, BASES, Some(APART), WORD_MARKS);
                    let normal = matching(&name.to_lowercase(), &lower_composed, BASES, Some(APART), WORD_MARKS);
                    Some((raw.into_iter().chain(normal).min()?, folder))
                })
                .collect();
            ranked.sort_by_key(|(score, _)| *score);
            ranked.into_iter().map(|(_, folder)| folder).collect()
        }
    };
    let alike: Vec<&Folder> = visible.iter().copied().filter(|folder| folder.name.nfc().eq(composed.chars())).collect();
    let exact = match part.is_empty() {
        true => None,
        false => visible.iter().copied().find(|folder| folder.name == part).or(match alike[..] {
            [only] => Some(only),
            _ => None,
        }),
    };
    (visible, exact)
}

/// `true` when it is one name, whole.
fn completion(visible: &[&Folder], part: &str) -> Option<(String, bool)> {
    let lower = part.to_lowercase();
    let lower_composed: String = part.nfc().collect::<String>().to_lowercase();
    let begins = |folder: &&&Folder| {
        let name = folder.name.to_lowercase();
        name.starts_with(&lower) || folder.name.nfc().collect::<String>().to_lowercase().starts_with(&lower_composed)
    };
    let beginning: Vec<&Folder> = visible.iter().filter(begins).copied().collect();
    let (first, rest) = beginning.split_first()?;
    if rest.is_empty() {
        return Some((first.name.clone(), true));
    }
    let mut shared: Vec<char> = first.name.chars().collect();
    for folder in rest {
        let same = shared
            .iter()
            .zip(folder.name.chars())
            .take_while(|(one, other)| one.to_lowercase().eq(other.to_lowercase()));
        let length = same.count();
        shared.truncate(length);
    }
    let shared: String = shared.into_iter().collect();
    let lower_shared = shared.to_lowercase();
    let longer = lower_shared.chars().count() > lower.chars().count();
    (longer && beginning.iter().all(|folder| folder.name.to_lowercase().starts_with(&lower_shared)))
        .then_some((shared, false))
}
