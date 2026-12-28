//! A diff's files and the chosen file's change, in one column or side by side, as the changes pane and a pull request's
//! pane show one in every app: what is read and when, which file is chosen and stays chosen, the lines marked for a
//! comment, what each of its keys does, and every word it says. How it is laid out on screen, and how far it scrolls,
//! are each app's.
//!
//! What the daemon sends is from outside, so the app cleans it once, where it enters: each path and a reason as one
//! line, through the `clean` it hands [`DiffState::answered`], and each line of a change as it draws it.

mod hunks;
mod layout;

pub use hunks::{HunkLine, Kind, Number, NumberedLine, digits, hunked, lines, numbered, selected, side};
pub use layout::{Half, Layout, Row, comment_said, lay_out, said};

use crate::comments::{Comment, Rows};
use crate::data::{Change, Contents, Cut, Diff, FileDiff, Since};
use crate::keys::{Hint, Key, Press};
use hunks::{place, quoted};
use std::cell::RefCell;
use std::ops::RangeInclusive;

/// The fewest columns two sides are shown in.
pub const SIDE_BY_SIDE_LEAST: u16 = 80;

/// How many files from the last one read the chosen file is when those that follow are wanted, so that they are read
/// before the user steps to them.
const AHEAD: usize = 10;

enum State {
    Reading,
    Read(Diff),
    Refused(String),
}

#[derive(Default)]
struct ChosenCache {
    line_count: Option<usize>,
    placed: Option<Vec<(RangeInclusive<usize>, usize)>>,
}

pub struct DiffState {
    state: State,
    /// As the daemon sent it, since two paths may show alike once cleaned.
    keep: Option<String>,
    sent: Vec<String>,
    chosen: usize,
    side_by_side: bool,
    /// Offered only where a comment can be sent with a message, which a pull request's pane is not.
    marks: bool,
    /// Where marking lines for a comment began and where it is now, as places among the chosen file's lines.
    marking: Option<(usize, usize)>,
    /// Those waiting on this diff's changes, shown under their lines.
    comments: Vec<Comment>,
    /// Why the files after those read are not, for a diff that comes a part at a time.
    unread: Option<String>,
    cache: RefCell<ChosenCache>,
}

/// How a thing said in place of the change is meant, which its color shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Quiet,
    Fault,
}

/// How the change moves for a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scrolled {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    /// Back to its first row, as a file newly chosen shows.
    ToFirst,
    /// The change and the list of files both back to their start, as other changes are read.
    Afresh,
}

/// What a key did to the diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    /// Not one of its keys.
    Not,
    Took,
    Scroll(Scrolled),
}

/// What marking lines asks of the pane.
#[derive(Debug, PartialEq, Eq)]
pub enum MarkRequest {
    /// To write a comment on the lines marked.
    Write,
    Remove(Comment),
}

/// The view's own keys that do something as it shows now, for its pane to name among the pane's.
pub struct Hints {
    pub file: Option<Hint>,
    pub way: Option<Hint>,
    pub scroll: Option<Hint>,
    /// Marking lines for a comment, or beginning to.
    pub marking: Vec<Hint>,
}

/// One of the keys named, which the keybindings file does not rebind: they are the view's own, as in the terminal.
pub fn pressed(press: &Press, name: &str) -> bool {
    Key::parse(name).is_some_and(|key| press.is(key))
}

impl Default for DiffState {
    fn default() -> Self {
        Self {
            state: State::Reading,
            keep: None,
            sent: Vec::new(),
            chosen: 0,
            side_by_side: false,
            marks: false,
            marking: None,
            comments: Vec::new(),
            unread: None,
            cache: RefCell::new(ChosenCache::default()),
        }
    }
}

impl DiffState {
    fn invalidate_chosen(&mut self) {
        let cache = self.cache.get_mut();
        cache.line_count = None;
        cache.placed = None;
    }

    fn invalidate_placed(&mut self) {
        self.cache.get_mut().placed = None;
    }

    /// Lets the user mark lines to comment on.
    pub fn marks_lines(mut self) -> Self {
        self.marks = true;
        self
    }

    /// Until answered. Where `kept`, the file chosen stays chosen by its path if the answer still has it; else the
    /// first file is.
    pub fn read(&mut self, kept: bool) {
        if !kept {
            self.forget();
        } else if let State::Read(_) = &self.state {
            self.keep = self.sent.get(self.chosen).cloned();
        }
        self.state = State::Reading;
        self.marking = None;
        self.unread = None;
        self.invalidate_chosen();
    }

    /// Whether it is being read, so that what it showed last may yet show again.
    pub fn reading(&self) -> bool {
        matches!(self.state, State::Reading)
    }

    /// Which file was chosen. The app takes the change and the list back to their starts.
    pub fn forget(&mut self) {
        (self.chosen, self.keep, self.marking) = (0, None, None);
        self.invalidate_chosen();
    }

    /// Whether lines can be marked to comment on.
    pub fn marks(&self) -> bool {
        self.marks
    }

    pub fn marking(&self) -> bool {
        self.marking.is_some()
    }

    /// The line marking is at now.
    pub fn marked_at(&self) -> Option<usize> {
        self.marking.map(|(_, at)| at)
    }

    pub fn stop_marking(&mut self) {
        self.marking = None;
    }

    /// Those that `comments` holds of this diff's files are shown under their lines.
    pub fn show_comments(&mut self, comments: Vec<Comment>) {
        self.comments = comments;
        self.invalidate_placed();
    }

    /// The comments on the chosen file.
    pub fn chosen_comments(&self) -> Vec<Comment> {
        let Some(file) = self.chosen_file() else { return Vec::new() };
        self.comments.iter().filter(|comment| comment.path == file.path).cloned().collect()
    }

    /// The lines marked, with `text` said of them in `section`.
    pub fn comment(&self, section: &str, text: &str) -> Option<Comment> {
        let (file, marked) = (self.chosen_file()?, self.marked()?);
        let Contents::Hunks(hunks) = &file.contents else { return None };
        let (first, last) = (*marked.start(), *marked.end());
        let mut quoted_lines = Vec::with_capacity(last - first + 1);
        let (mut old, mut new, mut index) = (0, 0, 0);
        for (_, line) in lines(hunks) {
            match line {
                HunkLine::Header { old: from, new: to, .. } => (old, new) = (from, to),
                HunkLine::Line(Kind::Note, _) => {}
                HunkLine::Line(kind, text) => {
                    let (on_old, on_new) = (kind != Kind::Added, kind != Kind::Removed);
                    if index >= first {
                        quoted_lines.push(quoted(&NumberedLine {
                            kind,
                            old: on_old.then_some(old),
                            new: on_new.then_some(new),
                            text,
                        }));
                        if index == last {
                            break;
                        }
                    }
                    old += Number::from(on_old);
                    new += Number::from(on_new);
                    index += 1;
                }
            }
        }
        if quoted_lines.len() != last - first + 1 {
            return None;
        }
        let rows = Rows { first: first as u64, last: last as u64 };
        Comment::new(&file.path, section, rows, &quoted_lines, text)
    }

    /// Where it is about lines this diff no longer shows, `None`.
    pub fn marked_label(&self) -> Option<String> {
        self.comment("", "").map(|comment| comment.label())
    }

    /// The places of the lines marked, among the chosen file's.
    pub fn marked(&self) -> Option<RangeInclusive<usize>> {
        self.marking.map(|(from, at)| from.min(at)..=from.max(at))
    }

    pub fn chosen(&self) -> usize {
        self.chosen
    }

    /// The files read, once they are.
    pub fn files(&self) -> &[FileDiff] {
        match &self.state {
            State::Read(diff) => &diff.files,
            _ => &[],
        }
    }

    pub fn chosen_file(&self) -> Option<&FileDiff> {
        self.files().get(self.chosen)
    }

    fn chosen_lines(&self) -> Option<Vec<NumberedLine<'_>>> {
        match &self.chosen_file()?.contents {
            Contents::Hunks(hunks) => Some(numbered(&hunked(hunks))),
            _ => None,
        }
    }

    /// Whether the chosen file has any line that can be marked, inspected lazily without parsing the full diff.
    pub fn has_lines(&self) -> bool {
        if let Some(count) = self.cache.borrow().line_count {
            return count > 0;
        }
        let Some(Contents::Hunks(hunks)) = self.chosen_file().map(|file| &file.contents) else {
            return false;
        };
        lines(hunks).any(|(_, line)| matches!(line, HunkLine::Line(kind, _) if kind != Kind::Note))
    }

    fn line_count(&self) -> usize {
        if let Some(count) = self.cache.borrow().line_count {
            return count;
        }
        let count = match self.chosen_file().map(|file| &file.contents) {
            Some(Contents::Hunks(hunks)) => {
                lines(hunks).filter(|(_, line)| matches!(line, HunkLine::Line(kind, _) if *kind != Kind::Note)).count()
            }
            _ => 0,
        };
        self.cache.borrow_mut().line_count = Some(count);
        count
    }

    fn ensure_placed(&self) {
        if self.cache.borrow().placed.is_some() {
            return;
        }
        let Some(file) = self.chosen_file() else {
            self.cache.borrow_mut().placed = Some(Vec::new());
            return;
        };
        if !self.comments.iter().any(|comment| comment.path == file.path) {
            self.cache.borrow_mut().placed = Some(Vec::new());
            return;
        }
        let Some(numbered_lines) = self.chosen_lines() else {
            self.cache.borrow_mut().placed = Some(Vec::new());
            return;
        };
        let count = numbered_lines.len();
        let placed = self
            .comments
            .iter()
            .enumerate()
            .filter(|(_, comment)| comment.path == file.path)
            .filter_map(|(at, comment)| {
                Some((place(&numbered_lines, comment.first)?..=place(&numbered_lines, comment.last)?, at))
            })
            .collect();
        let mut cache = self.cache.borrow_mut();
        cache.line_count = Some(count);
        cache.placed = Some(placed);
    }

    fn has_comment_at(&self, at: usize) -> bool {
        self.ensure_placed();
        self.cache.borrow().placed.as_ref().is_some_and(|placed| placed.iter().any(|(lines, _)| lines.contains(&at)))
    }

    /// The latest comment on lines that hold the place `at`.
    fn comment_at(&self, at: usize) -> Option<Comment> {
        self.ensure_placed();
        let cache = self.cache.borrow();
        let placed = cache.placed.as_deref()?;
        placed.iter().rev().find(|(lines, _)| lines.contains(&at)).map(|(_, index)| self.comments[*index].clone())
    }

    /// While lines are marked, the keys that move the mark a line or `page` lines, Enter, and X; else C, which begins
    /// marking at `top`, the line at the top of the change as it shows, or else the file's first. `None` for any other
    /// key, which [`Self::key`] takes.
    pub fn mark_key(&mut self, press: &Press, page: usize, top: Option<usize>) -> Option<Option<MarkRequest>> {
        if let Some(marked) = self.mark(press, page) {
            return Some(marked);
        }
        if !(self.marks && self.marking.is_none() && pressed(press, "c")) {
            return None;
        }
        if let Some(at) = top.or_else(|| self.has_lines().then_some(0)) {
            self.marking = Some((at, at));
        }
        Some(None)
    }

    fn mark(&mut self, press: &Press, page: usize) -> Option<Option<MarkRequest>> {
        let (from, at) = self.marking?;
        let last = self.line_count().checked_sub(1)?;
        if pressed(press, "enter") {
            return Some(Some(MarkRequest::Write));
        }
        if pressed(press, "x") {
            return Some(self.comment_at(at).map(MarkRequest::Remove));
        }
        let page = page.max(1).cast_signed();
        let to = |by: isize| at.saturating_add_signed(by).min(last);
        let is = |name| pressed(press, name);
        let (from, at) = match () {
            () if is("shift+up") => (from, to(-1)),
            () if is("shift+down") => (from, to(1)),
            () if is("up") => (to(-1), to(-1)),
            () if is("down") => (to(1), to(1)),
            () if is("pageup") => (to(-page), to(-page)),
            () if is("pagedown") => (to(page), to(page)),
            () if is("home") => (0, 0),
            () if is("end") => (last, last),
            () => return None,
        };
        self.marking = Some((from, at));
        Some(None)
    }

    /// Its keys that choose a file, change the way it shows, and scroll the change. `wide` where the pane has room for
    /// two sides: too narrow, S would change nothing, so it keeps what was chosen for a wider pane.
    pub fn key(&mut self, press: &Press, wide: bool) -> Moved {
        let is = |name| pressed(press, name);
        if is("s") {
            if !wide {
                return Moved::Took;
            }
            self.side_by_side = !self.side_by_side;
            return Moved::Scroll(Scrolled::ToFirst);
        }
        if is("tab") || is("shift+tab") {
            let last = self.files_read().saturating_sub(1);
            let next = self.chosen.saturating_add_signed(if is("tab") { 1 } else { -1 }).min(last);
            if next != self.chosen {
                self.chosen = next;
                self.invalidate_chosen();
            }
            self.marking = None;
            return Moved::Scroll(Scrolled::ToFirst);
        }
        let scrolled = match () {
            () if is("up") => Scrolled::Up,
            () if is("down") => Scrolled::Down,
            () if is("pageup") => Scrolled::PageUp,
            () if is("pagedown") => Scrolled::PageDown,
            () if is("home") => Scrolled::Home,
            () if is("end") => Scrolled::End,
            () => return Moved::Not,
        };
        Moved::Scroll(scrolled)
    }

    /// A line clicked is marked, as C marks the line at the top, or, while lines are marked, the marking reaches it.
    /// Says whether it was taken.
    pub fn point_line(&mut self, line: usize) -> bool {
        if !self.marks {
            return false;
        }
        self.marking = Some(self.marking.map_or((line, line), |(from, _)| (from, line)));
        true
    }

    /// A file clicked is chosen, its change from its start.
    pub fn point_file(&mut self, file: usize) {
        if file != self.chosen {
            self.marking = None;
        }
        let next = file.min(self.files_read().saturating_sub(1));
        if next != self.chosen {
            self.chosen = next;
            self.invalidate_chosen();
        }
    }

    /// Returns whether it was taken: only the first answer to a read is. `clean` makes a path or a reason one line.
    pub fn answered(&mut self, said: Result<&Diff, &str>, clean: impl Fn(&str) -> String) -> bool {
        if !matches!(self.state, State::Reading) {
            return false;
        }
        self.state = match said {
            Ok(diff) => {
                self.sent = diff.files.iter().map(|file| file.path.clone()).collect();
                let kept = self.keep.take().and_then(|path| self.sent.iter().position(|sent| *sent == path));
                self.chosen = kept.unwrap_or(self.chosen).min(diff.files.len().saturating_sub(1));
                State::Read(cleaned(diff, &clean))
            }
            Err(reason) => refused(&clean(reason)),
        };
        self.invalidate_chosen();
        true
    }

    /// `why` as a reason, made one line.
    pub fn unanswered(&mut self, why: &str) {
        if matches!(self.state, State::Reading) {
            self.state = refused(why);
            self.invalidate_chosen();
        }
    }

    /// The files after those read, for a diff that comes a part at a time, or why they could not be read.
    pub fn more(&mut self, said: Result<&Diff, &str>, clean: impl Fn(&str) -> String) {
        let State::Read(diff) = &mut self.state else { return };
        match said {
            Ok(more) => {
                self.sent.extend(more.files.iter().map(|file| file.path.clone()));
                diff.files.extend(cleaned(more, &clean).files);
                self.invalidate_chosen();
            }
            Err(reason) => self.unread = Some(reason_shown(&clean(reason))),
        }
    }

    /// Whether the chosen file is near enough the last one read for those that follow to be wanted.
    pub fn nears_last(&self) -> bool {
        self.chosen + AHEAD >= self.files_read()
    }

    /// What it is of, once read.
    pub fn since(&self) -> Option<&Since> {
        match &self.state {
            State::Read(diff) => Some(&diff.since),
            _ => None,
        }
    }

    /// For its pane's bar.
    pub fn status(&self) -> String {
        match &self.state {
            State::Reading => "reading".to_owned(),
            State::Refused(_) => String::new(),
            State::Read(diff) if diff.files.len() == 1 => "1 file".to_owned(),
            State::Read(diff) => format!("{} files", diff.files.len()),
        }
    }

    pub fn files_read(&self) -> usize {
        self.files().len()
    }

    /// Whether it shows two sides, as chosen, where the pane is `wide` enough for them.
    pub fn shows_side_by_side(&self, wide: bool) -> bool {
        self.side_by_side && wide
    }

    /// The chosen file's change laid out, as it shows in a pane `wide` or not.
    pub fn laid_out(&self, wide: bool) -> Option<Layout> {
        let file = self.chosen_file()?;
        Some(lay_out(file, self.shows_side_by_side(wide), &self.comments))
    }

    /// What shows in place of the files and the change: that they are being read, why they cannot be, or that nothing
    /// changed.
    pub fn instead(&self) -> Option<(String, Tone)> {
        match &self.state {
            State::Reading => Some(("Reading the changes…".to_owned(), Tone::Quiet)),
            State::Refused(why) => Some((why.clone(), Tone::Fault)),
            State::Read(diff) if diff.files.is_empty() => {
                let since = match diff.since {
                    Since::Started(_) => "Nothing has changed since the thread started.",
                    Since::Now(_) => "Nothing has changed since that commit.",
                    Since::Turn(_) => "Nothing changed in this turn.",
                    Since::PullRequest => "This pull request changes no file.",
                };
                Some((since.to_owned(), Tone::Quiet))
            }
            State::Read(_) => None,
        }
    }

    /// Notes that say the changes shown are not all of them, which never give way: on a short pane each keeps a line.
    pub fn partial(&self) -> Vec<String> {
        let mut partial = Vec::new();
        let State::Read(diff) = &self.state else { return partial };
        if let Since::Now(_) = diff.since {
            partial.push("This thread has no record of the commit it started at, so these are the changes since the commit its folder is at now.".to_owned());
        }
        for cut in &diff.cut {
            partial.push(match cut {
                Cut::Long { bytes, every_file: true } => format!(
                    "The changes are longer than the {} the daemon reads or sends, so those it did not reach show no lines.",
                    size(*bytes)
                ),
                Cut::Long { bytes, every_file: false } => format!(
                    "The changes are longer than the {} the daemon reads or sends, so some files are not listed and those it did not reach show no lines.",
                    size(*bytes)
                ),
                Cut::Untracked { listed } => format!("Only the first {listed} files Git does not track are listed."),
            });
        }
        if let Some(why) = &self.unread {
            partial.push(format!("The files after these could not be read: {why}"));
        }
        partial
    }

    /// Said where two sides are chosen and the pane is not `wide` enough for them.
    pub fn narrow(&self, wide: bool) -> Option<String> {
        (self.side_by_side && !wide)
            .then(|| format!("Side by side needs {SIDE_BY_SIDE_LEAST} columns, so this shows one column."))
    }

    /// Its own keys, as it shows in a pane `wide` or not, `scrolls` where the change runs past the room it has.
    pub fn hints(&self, wide: bool, scrolls: bool) -> Hints {
        let files = self.files_read();
        let other_way = if self.side_by_side { Hint::own("s", "one column") } else { Hint::own("s", "side by side") };
        let marking = match self.marking {
            Some((_, at)) => {
                let on_comment = self.has_comment_at(at);
                let hints = [
                    Some(Hint::own("↑↓", "line")),
                    Some(Hint::own("shift+↑↓", "more lines")),
                    Some(Hint::own("enter", "comment")),
                    on_comment.then_some(Hint::own("x", "remove comment")),
                ];
                hints.into_iter().flatten().collect()
            }
            None if self.marks && self.has_lines() => vec![Hint::own("c", "comment")],
            None => Vec::new(),
        };
        Hints {
            file: (files > 1).then_some(Hint::own("tab", "file")),
            way: (files > 0 && wide).then_some(other_way),
            scroll: (scrolls && self.marking.is_none()).then_some(Hint::own("↑↓", "scroll")),
            marking,
        }
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        bytes if bytes >= 1024 * 1024 && bytes % (1024 * 1024) == 0 => format!("{} MiB", bytes / (1024 * 1024)),
        bytes if bytes >= 1024 && bytes % 1024 == 0 => format!("{} KiB", bytes / 1024),
        bytes => format!("{bytes} bytes"),
    }
}

/// How many lines a file's change adds and removes, or that it is binary.
pub fn counts(file: &FileDiff) -> String {
    match (&file.lines, &file.contents) {
        (Some(lines), _) => format!("+{} -{}", lines.added, lines.removed),
        (None, Contents::Binary) => "binary".to_owned(),
        (None, _) => String::new(),
    }
}

/// A file's path as listed, with the path it was renamed or copied from.
pub fn path_shown(file: &FileDiff) -> String {
    match &file.from {
        Some(from) => format!("{from} → {}", file.path),
        None => file.path.clone(),
    }
}

/// How a change is meant, which its letter's color shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marked {
    Added,
    Removed,
    Changed,
    Moved,
    Conflict,
}

/// The letter a file's change is listed by, as `git status` writes it.
pub fn letter(change: Change) -> (&'static str, Marked) {
    match change {
        Change::Added => ("A", Marked::Added),
        Change::Deleted => ("D", Marked::Removed),
        Change::Modified => ("M", Marked::Changed),
        Change::Renamed => ("R", Marked::Moved),
        Change::Copied => ("C", Marked::Moved),
        Change::TypeChanged => ("T", Marked::Changed),
        Change::Unmerged => ("U", Marked::Conflict),
        Change::Untracked => ("?", Marked::Added),
    }
}

fn cleaned(diff: &Diff, clean: &impl Fn(&str) -> String) -> Diff {
    let since = match &diff.since {
        Since::Started(commit) => Since::Started(clean(commit)),
        Since::Now(commit) => Since::Now(clean(commit)),
        Since::Turn(turn) => Since::Turn(*turn),
        Since::PullRequest => Since::PullRequest,
    };
    let files = diff
        .files
        .iter()
        .map(|file| FileDiff { path: clean(&file.path), from: file.from.as_deref().map(clean), ..file.clone() })
        .collect();
    Diff { since, files, cut: diff.cut.clone() }
}

/// If nothing of it shows, words that say so, so that the words around it still say something true.
fn reason_shown(reason: &str) -> String {
    match reason {
        "" => "the reason given shows as nothing".to_owned(),
        reason => reason.to_owned(),
    }
}

fn refused(reason: &str) -> State {
    State::Refused(format!("Cannot show the changes: {}", reason_shown(reason)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, contents: Contents) -> FileDiff {
        FileDiff { path: path.to_owned(), from: None, change: Change::Modified, lines: None, contents }
    }

    #[test]
    fn cached_line_counts_and_placed_comments_invalidate_across_file_and_comment_changes() {
        let diff = Diff {
            since: Since::Started("abc".into()),
            files: vec![
                file("a.rs", Contents::Hunks("@@ -1,2 +1,2 @@\n one\n+two\n".into())),
                file("b.rs", Contents::Hunks("@@ -1,0 +1,0 @@\n\\ No newline at end of file\n".into())),
            ],
            cut: Vec::new(),
        };
        let mut state = DiffState::default().marks_lines();
        assert!(!state.has_lines());
        assert!(state.answered(Ok(&diff), str::to_owned));
        assert!(state.has_lines());

        let press = |name| Press::of(Key::parse(name).unwrap());
        assert_eq!(state.mark_key(&press("c"), 10, None), Some(None));
        assert_eq!(state.marked(), Some(0..=0));
        assert_eq!(state.mark_key(&press("end"), 10, None), Some(None));
        assert_eq!(state.marked(), Some(1..=1));

        let comment = state.comment("Changes", "note").expect("marked line produces comment");
        assert!(!state.hints(true, false).marking.iter().any(|h| h.key == "x"));
        state.show_comments(vec![comment.clone()]);
        assert!(state.hints(true, false).marking.iter().any(|h| h.key == "x"));
        assert_eq!(state.mark_key(&press("x"), 10, None), Some(Some(MarkRequest::Remove(comment))));

        // Switching to a file with only a header and a note must invalidate cached counts.
        assert_eq!(state.key(&press("tab"), true), Moved::Scroll(Scrolled::ToFirst));
        assert!(!state.has_lines());
        assert!(state.hints(true, false).marking.is_empty());
    }
}
