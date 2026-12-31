//! The folder browser of a project being added, or of one whose folder moved being located: the path typed lists the
//! folders of the project's machine, as its daemon reads them, ranked by the part typed, completed with Tab, and
//! chosen with the arrows. The app never reads a disk for it. What it asks for, lists, says and adds is written here
//! once, and every app draws it.
//!
//! The field opens with a folder already typed, so a whole path typed or pasted after it starts the path over, as
//! `~//tmp` becomes `/tmp`: read as written it would name, and Enter would make, a folder under the one it opened with.
//!
//! A listing is taken, shown, and acted on only as the answer to the folder asked for last, of the machine asked, and
//! only while that is the folder typed, so that Enter never adds a folder another's listing made it seem to name.

use crate::asking::NEEDS_PROJECT;
use crate::keys::Hint;
use crate::machine::{Machine, ProjectAt};
use crate::message_box::menu::matching;
use lithium_protocol::{Folder, FolderListing};
use unicode_normalization::UnicodeNormalization;

const LOADING: &str = "Loading folders...";
const CREATES: &str = "Adding this project will create the folder.";
const NOT_THERE: &str = "No folder is there.";
const HEADING: &str = "Directories";

/// Tiers of a name's rank by the part typed: whole, at its start, at a word's start, and inside it, with `APART` for
/// the part's characters in order but apart. No tier overlaps the next.
const BASES: [u32; 4] = [0, 1000, 2000, 3000];
const APART: u32 = 4000;
const WORD_MARKS: &[char] = &[' ', '-', '_', '.'];

/// A key the browser takes, as the app reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Tab,
    Enter,
    /// Alt+Enter, which adds the path typed whatever row is chosen.
    AltEnter,
}

/// A line under the path typed, top down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Said(String),
    Heading(String),
    /// A folder, or `..` for the one above.
    Folder {
        name: String,
        on_cursor: bool,
    },
}

/// What the folder chosen is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sought {
    /// A project to add, whose folder is made where it is not there.
    New,
    /// Where the folder of that project went, which must be there.
    Moved(ProjectAt),
}

/// The browser, keyed by the tickets of the app's own commands.
pub struct Browser<T> {
    machine: Machine,
    sought: Sought,
    /// The folder a path from `.` starts from: the project open on the machine, if one is.
    from: Option<String>,
    asked: Option<(T, String)>,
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

impl<T: Copy + PartialEq> Browser<T> {
    pub fn new(machine: Machine, from: Option<String>) -> Self {
        Self { machine, sought: Sought::New, from, asked: None, listed: None, highlighted: None }
    }

    /// For where the folder of `project` went, on the project's machine.
    pub fn locating(project: ProjectAt, from: Option<String>) -> Self {
        Self { sought: Sought::Moved(project), ..Self::new(project.machine, from) }
    }

    pub fn machine(&self) -> Machine {
        self.machine
    }

    pub fn sought(&self) -> Sought {
        self.sought
    }

    /// Asks for the folder `value` names, where it has not yet: `send` asks the machine's daemon to list the path, from
    /// the folder named where it is relative, and returns its ticket, or nothing where it could not be sent. The ticket
    /// it asked under, where it asked.
    pub fn ask(
        &mut self,
        value: &str,
        up: bool,
        send: impl FnOnce(Machine, String, Option<String>) -> Option<T>,
    ) -> Option<T> {
        let typed = typed(value).filter(|_| self.can_list(value))?;
        if self.asked.as_ref().is_some_and(|(_, folder)| folder == typed.folder) {
            return None;
        }
        let from = relative(value).then(|| self.from.clone()).flatten();
        let path = typed.folder.to_owned();
        let ticket = up.then(|| send(self.machine, path, from)).flatten();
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

    /// The listing, where it answers what it asked last.
    pub fn listed(&mut self, machine: Machine, ticket: T, listed: FolderListing) -> bool {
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

    /// As what is typed changes: no row is chosen any longer, and the field takes the path given, where one is.
    pub fn typed_anew<'a>(&mut self, value: &'a str) -> Option<&'a str> {
        self.highlighted = None;
        restarted(value)
    }

    pub fn key(&mut self, key: Key, value: &str) -> Step {
        let rows = self.rows(value).len();
        let moved = match key {
            Key::Up => Some(self.highlighted.map_or(rows.checked_sub(1), |at| at.checked_sub(1))),
            Key::Down => Some(self.highlighted.map_or(Some(0), |at| Some(at + 1)).filter(|at| *at < rows)),
            _ => None,
        };
        if let Some(moved) = moved {
            self.highlighted = moved;
            return Step::Stays;
        }
        if key == Key::AltEnter || (key == Key::Enter && self.highlighted.is_none()) {
            return Step::Adds(self.adds(value));
        }
        let Some(typed) = typed(value).filter(|_| self.can_list(value)) else { return Step::Stays };
        let into = |name: &str| format!("{}{name}{}", typed.folder, &typed.folder[typed.folder.len() - 1..]);
        let highlighted = self.highlighted.take().and_then(|at| self.rows(value).into_iter().nth(at));
        let step = match highlighted {
            Some(Row::Up(parent)) => Some(parent),
            Some(Row::Folder(folder)) => Some(into(&folder.name)),
            None if key == Key::Tab => {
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
        let adds = match self.sought {
            Sought::Moved(_) => "locate",
            Sought::New if self.creates(value) => "create & add",
            Sought::New => "add",
        };
        let browses = typed(value).is_some() && self.can_list(value);
        let keys = match (browses, self.highlighted.is_some()) {
            (false, _) => vec![Hint::control("enter", adds)],
            (true, false) => {
                vec![Hint::control("enter", adds), Hint::control("tab", "complete"), Hint::own("↑↓", "choose")]
            }
            (true, true) => {
                vec![Hint::control("enter", "select"), Hint::local("alt+enter", "p n", adds), Hint::own("↑↓", "choose")]
            }
        };
        keys.into_iter().chain([Hint::own("esc", "cancel")]).collect()
    }

    pub fn lines(&self, value: &str) -> Vec<Line> {
        if typed(value).is_none() {
            return Vec::new();
        }
        if !self.can_list(value) {
            return vec![Line::Said(NEEDS_PROJECT.to_owned())];
        }
        let mut lines = Vec::new();
        if self.listing(value).is_none() && self.asked.is_some() {
            lines.push(Line::Said(LOADING.to_owned()));
        }
        let rows = self.rows(value);
        if !rows.is_empty() {
            lines.push(Line::Heading(HEADING.to_owned()));
        }
        for (at, row) in rows.into_iter().enumerate() {
            let name = match row {
                Row::Up(_) => "..".to_owned(),
                Row::Folder(folder) => folder.name.clone(),
            };
            lines.push(Line::Folder { name, on_cursor: self.highlighted == Some(at) });
        }
        if lines.is_empty() && self.creates(value) {
            let said = if self.sought == Sought::New { CREATES } else { NOT_THERE };
            lines.push(Line::Said(said.to_owned()));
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

/// The path that starts over in `value`, at the last `/` or `~/` to follow a slash, where one does.
fn restarted(value: &str) -> Option<&str> {
    typed(value)?;
    let at = ["//", "/~/"].into_iter().filter_map(|start| value.rfind(start)).max()?;
    Some(&value[at + 1..])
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_typed_after_another_starts_over() {
        let mut browser = Browser::<u8>::new(Machine::HERE, None);
        let typed = [
            ("~//tmp/x", Some("/tmp/x")),
            ("~/~/Projects", Some("~/Projects")),
            ("/home/someone/project//tmp//x", Some("/x")),
            ("~/Projects/x", None),
        ];
        for (typed, taken) in typed {
            assert_eq!(browser.typed_anew(typed), taken, "{typed}");
        }
    }
}
