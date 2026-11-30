//! The folders the list shows under its question of which folder to add as a project, as T3 Code's Add project
//! browses them: what is typed reads as the folder listed and the part of a name typed in it; the daemon of the
//! machine the project goes on lists that folder's folders, which the part typed narrows, ranked as T3 Code ranks
//! them; and the keys go into a folder, up out of one, complete a name, and add the path.
//!
//! A listing is the answer to the folder asked for last, of the machine asked, and shows, and is acted on, only while
//! that is the folder typed: one for a path typed earlier, or of another machine, is never taken, so that Enter never
//! adds a folder the listing of another made it seem to name.

use crate::chooser::Drawn;
use crate::fit::one_line;
use crate::keys::Hint;
use crate::machine::Machine;
use crate::menu::matching;
use lithium_protocol::{ClientMessage, Folder, Listed};
use opentui::input::KeyEvent;
use opentui::prelude::App;
use unicode_normalization::UnicodeNormalization;

/// Why a path from `.` lists nothing and adds nothing, as T3 Code says it, with no project open to start from.
pub const NEEDS_PROJECT: &str = "Relative paths require an open project.";

/// What the listing says while the daemon has yet to list the folder, and of a path that is not there, as T3 Code's
/// palette says them, and its heading.
const LOADING: &str = "Loading folders...";
const CREATES: &str = "Press Enter to create this folder and add it as a project.";
const HEADING: &str = "Directories";

/// The bases of T3 Code's ranking of a folder's name by the part typed: whole, at its start, at a word's start, and
/// inside it, and last with the part's characters in order but apart, so that no tier overlaps the next.
const BASES: [u32; 4] = [0, 1000, 2000, 3000];
const APART: u32 = 4000;
const WORD_MARKS: &[char] = &[' ', '-', '_', '.'];

/// The folder the user browses to, on `machine`, while the list asks for it.
pub struct Browser {
    machine: Machine,
    /// The folder of the project open on the machine, which a path from `.` starts from, if one is.
    from: Option<String>,
    /// The folder asked for last, and the number of the request.
    asked: Option<(u64, String)>,
    /// What the daemon said of the folder asked for last, once it has.
    listed: Option<Listed>,
    /// The row highlighted, counting `..` where it shows, if one is, as none is until Up or Down is pressed.
    highlighted: Option<usize>,
    /// The first line of the listing drawn, which keeps the row highlighted in view.
    pub top: usize,
}

/// What a key does to what is typed.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing more than the browser shows.
    Stays,
    /// What is typed becomes this.
    Types(String),
    /// The path to add.
    Adds(String),
}

/// A row of the listing.
enum Row<'a> {
    Up(String),
    Folder(&'a Folder),
}

/// What is typed as browsing reads it: the folder listed, which ends in `/`, and the part of a name typed in it.
struct Typed<'a> {
    folder: &'a str,
    part: &'a str,
}

impl Browser {
    pub fn new(machine: Machine, from: Option<String>) -> Self {
        Self { machine, from, asked: None, listed: None, highlighted: None, top: 0 }
    }

    pub fn machine(&self) -> Machine {
        self.machine
    }

    /// Whether `key` is the browser's, rather than what is typed.
    pub fn takes(key: &KeyEvent) -> bool {
        ["up", "down", "tab", "ctrl+enter"].into_iter().any(|named| key.matches(named))
    }

    /// What to ask the daemon for `value`, typed now, numbered by `request`: its folder, where it is not the one
    /// asked for last, which then is, the listing of the one before going.
    pub fn asks(&mut self, value: &str, request: impl FnOnce() -> u64) -> Option<ClientMessage> {
        let typed = typed(value).filter(|_| self.can_list(value))?;
        if self.asked.as_ref().is_some_and(|(_, folder)| folder == typed.folder) {
            return None;
        }
        let request = request();
        let from = relative(value).then(|| self.from.clone()).flatten();
        self.asked = Some((request, typed.folder.to_owned()));
        self.listed = None;
        self.highlighted = None;
        Some(ClientMessage::Browse { path: typed.folder.to_owned(), from, request })
    }

    /// Takes it that the folder asked for last will not be listed, as the request did not reach the daemon or its
    /// connection ended, so that it is asked for again.
    pub fn unasked(&mut self) {
        self.asked = None;
        self.listed = None;
        self.highlighted = None;
    }

    /// Takes what the daemon of `machine` said of the folder the request numbered `request` asked for, and says whether
    /// it shows: only an answer to the last request of this machine does.
    pub fn listed(&mut self, machine: Machine, request: u64, listed: Listed) -> bool {
        if machine != self.machine || self.asked.as_ref().is_none_or(|(asked, _)| *asked != request) {
            return false;
        }
        self.listed = Some(listed);
        self.highlighted = None;
        true
    }

    /// Takes it that what is typed changed, which leaves no row highlighted, as T3 Code clears it as the user types.
    pub fn typed_anew(&mut self) {
        self.highlighted = None;
    }

    /// What `key`, which [`Self::takes`] or is Enter, does with `value` typed: Up and Down move the highlight through
    /// the rows and back to none; Enter on a row, or Tab, goes into its folder, or up from `..`; Tab with none
    /// highlighted completes the part typed as far as the folders it matches agree, and goes into the one left; and
    /// Enter with none highlighted, or Ctrl+Enter, adds the path [`Self::adds`] gives.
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
        if key.matches("ctrl+enter") || (key.matches("enter") && self.highlighted.is_none()) {
            return Step::Adds(self.adds(value));
        }
        let Some(typed) = typed(value).filter(|_| self.can_list(value)) else { return Step::Stays };
        let into = |name: &str| format!("{}{name}/", typed.folder);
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

    /// The path Enter adds for `value`, as T3 Code's does: the folder listed, as the daemon read it, where the path
    /// ends in `/`; the folder listed whose name is what was typed, where one is; and else the path as typed.
    pub fn adds(&self, value: &str) -> String {
        let as_typed = value.trim().to_owned();
        let Some(typed) = typed(value).filter(|_| self.can_list(value)) else { return as_typed };
        match (typed.part, self.listing(value)) {
            ("", Some(Listed::Folders { parent, .. })) => parent.clone(),
            ("", _) => as_typed,
            (part, _) => visible(self.folders(value), part).1.map_or(as_typed, |folder| folder.path.clone()),
        }
    }

    /// Whether adding `value` makes its folder, as T3 Code's button says it before it is pressed: where the daemon has
    /// listed the folder typed, no row is highlighted, and the path names nothing listed.
    fn creates(&self, value: &str) -> bool {
        let Some(typed) = typed(value).filter(|_| self.can_list(value)) else { return false };
        let Some(listing) = self.listing(value) else { return false };
        if self.highlighted.is_some() {
            return false;
        }
        match typed.part {
            "" => matches!(listing, Listed::Unread { .. }),
            part => visible(self.folders(value), part).1.is_none(),
        }
    }

    /// The keys that work with `value` typed, the most important first, and what Enter does named as T3 Code's button
    /// names it.
    pub fn keys(&self, value: &str) -> Vec<Hint> {
        let adds = if self.creates(value) { "create & add" } else { "add" };
        let browses = typed(value).is_some() && self.can_list(value);
        let keys = match (browses, self.highlighted.is_some()) {
            (false, _) => vec![Hint::own("enter", adds)],
            (true, false) => vec![Hint::own("enter", adds), Hint::own("tab", "complete"), Hint::own("↑↓", "choose")],
            (true, true) => {
                vec![Hint::own("enter", "select"), Hint::own("ctrl+enter", adds), Hint::own("↑↓", "choose")]
            }
        };
        keys.into_iter().chain([Hint::own("esc", "cancel")]).collect()
    }

    /// The lines of the listing for `value` typed, as [`crate::chooser::draw_choices`] draws them: why there is none,
    /// that the daemon has yet to list the folder, the folders under their heading, `..` first where there is a folder
    /// above, and that Enter makes the folder where nothing is listed.
    pub fn lines(&self, app: &App, value: &str) -> Vec<Drawn> {
        if typed(value).is_none() {
            return Vec::new();
        }
        if !self.can_list(value) {
            return vec![Drawn::Said(NEEDS_PROJECT.to_owned())];
        }
        let mut lines = Vec::new();
        if self.listing(value).is_none() && self.asked.is_some() {
            lines.push(Drawn::Said(LOADING.to_owned()));
        }
        let rows = self.rows(value);
        if !rows.is_empty() {
            lines.push(Drawn::Heading(HEADING.to_owned()));
        }
        for (at, row) in rows.into_iter().enumerate() {
            let name = match row {
                Row::Up(_) => "..".to_owned(),
                Row::Folder(folder) => one_line(app, &folder.name),
            };
            let on_cursor = self.highlighted == Some(at);
            lines.push(Drawn::Choice { name, description: String::new(), chosen: false, on_cursor });
        }
        if lines.is_empty() && self.creates(value) {
            lines.push(Drawn::Said(CREATES.to_owned()));
        }
        lines
    }

    /// Whether `value` can be listed: all but a path from `.` with no project open to start from.
    fn can_list(&self, value: &str) -> bool {
        self.from.is_some() || !relative(value)
    }

    /// What the daemon said of the folder of `value`, where it is the folder asked for last and the daemon has said.
    fn listing(&self, value: &str) -> Option<&Listed> {
        let typed = typed(value)?;
        self.asked.as_ref().filter(|(_, folder)| folder == typed.folder)?;
        self.listed.as_ref()
    }

    /// The folders listed of the folder of `value`, if it has been.
    fn folders(&self, value: &str) -> &[Folder] {
        match self.listing(value) {
            Some(Listed::Folders { folders, .. }) => folders,
            _ => &[],
        }
    }

    /// The rows for `value`: `..` where there is a folder above the one listed, then the folders that show.
    fn rows(&self, value: &str) -> Vec<Row<'_>> {
        let Some(typed) = typed(value).filter(|_| self.can_list(value)) else { return Vec::new() };
        let up = parent(typed.folder).map(Row::Up);
        let (visible, _) = visible(self.folders(value), typed.part);
        up.into_iter().chain(visible.into_iter().map(Row::Folder)).collect()
    }
}

/// `value` as browsing reads it, where it is a path to browse, from `/`, `~/`, `./`, or `../`, as T3 Code's are.
fn typed(value: &str) -> Option<Typed<'_>> {
    let browses = ["/", "~/", "./", "../"].into_iter().any(|start| value.starts_with(start));
    let cut = value.rfind('/').filter(|_| browses)? + 1;
    Some(Typed { folder: &value[..cut], part: &value[cut..] })
}

/// Whether `value` is a path from `.` or `..`.
fn relative(value: &str) -> bool {
    let value = value.trim();
    matches!(value, "." | "..") || value.starts_with("./") || value.starts_with("../")
}

/// The folder above `folder`, as typed, ending in `/`, as T3 Code finds it: none above `/`, `~/`, `./`, or `../`.
fn parent(folder: &str) -> Option<String> {
    let trimmed = folder.trim();
    let trimmed = match trimmed.trim_end_matches('/') {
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
    trimmed.rfind('/').map(|at| trimmed[..=at].to_owned())
}

/// The folders of `folders` that the part typed, `part`, matches, best first, as T3 Code ranks them, and the one
/// whose name it is, if one is. Names that begin with a dot show only once the part does, and a name stored
/// decomposed, as macOS stores it, matches as typed composed.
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

/// What Tab completes `part` to among `visible`, as a shell does and T3 Code's Tab does: the one name that begins
/// with it, whole, or the longest beginning the names that do all share, whatever its case, where that is longer.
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
    use crate::link::On;
    use crate::machine::Machine;
    use crate::screen::Start;
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, DaemonMessage, Folder, Listed};

    /// A listing of `folders` in `parent`.
    fn listed(parent: &str, folders: &[&str]) -> Listed {
        let folders = folders.iter().map(|name| Folder { name: (*name).to_owned(), path: format!("{parent}/{name}") });
        Listed::Folders { parent: parent.to_owned(), folders: folders.collect() }
    }

    /// A listing shows, and Enter adds by it, only while it answers the folder typed now on the machine asked: one for
    /// a path typed before, or one from another machine under the number asked of this one, neither shows nor names
    /// the folder Enter adds, which the daemon would make and keep as a project.
    #[test]
    fn only_the_listing_of_the_folder_typed_on_the_machine_asked_shows_or_is_added() {
        let start = Start::Projects { agent: Some("test".to_owned()) };
        let (app, machines, sent) = among(100, 30, start, &["Mac mini"], |_| Machine::HERE);
        let mini = machines.named("Mac mini").unwrap();
        let empty = || {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let (projects, threads) = (Vec::new(), Vec::new());
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(empty()).unwrap();
        app.proxy().send(On { machine: mini, said: empty() }).unwrap();
        let asked = |path: &str| {
            let asked = sent.borrow().iter().rev().find_map(|(machine, sent)| match sent {
                ClientMessage::Browse { path: asked, request, .. } if asked == path => Some((*machine, *request)),
                _ => None,
            });
            asked.unwrap_or_else(|| panic!("{path} was not asked for"))
        };
        app.press("a");
        app.press("down");
        app.press("enter");
        let (_, home) = asked("~/");
        app.type_text("work/");
        let (on, work) = asked("~/work/");
        app.proxy()
            .send(On {
                machine: mini,
                said: DaemonMessage::Browsed { request: home, listed: listed("/Users/me", &["late"]) },
            })
            .unwrap();
        let here = DaemonMessage::Browsed { request: work, listed: listed("/home/someone/work", &["elsewhere"]) };
        app.proxy().send(here).unwrap();
        let before = settled(&app);
        let answer = DaemonMessage::Browsed { request: work, listed: listed("/Users/me/work", &["app"]) };
        app.proxy().send(On { machine: mini, said: answer }).unwrap();
        let answered = settled(&app);
        app.type_text("app/");
        app.press("enter");

        assert_eq!(on, mini);
        assert!(!before.contains("late") && !before.contains("elsewhere"), "{before}");
        assert!(rows(&answered).contains(&"app".to_owned()), "{answered}");
        let added: Vec<_> =
            sent.take().into_iter().filter(|(_, sent)| matches!(sent, ClientMessage::AddProject { .. })).collect();
        assert_eq!(added, [(mini, ClientMessage::AddProject { folder: "~/work/app/".to_owned() })]);
    }
}
