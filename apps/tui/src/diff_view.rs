//! A diff's files and the chosen file's change, in one column or side by side, as the changes pane and a pull request's
//! pane both draw one. What it shows, which file is chosen, the lines marked and what its keys do are the client
//! library's [`DiffState`], which the pane holds and hands to each call; this lays it out in rows of the terminal and
//! scrolls them. Each line goes through [`printable`] as it is laid out. Only rows in view need widgets, along with
//! those kept for a drag selection.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::fit::{broken, columns, cut_end, cut_start, one_line, printable, wrapped};
use crate::frame::Room;
use crate::highlight;
use crate::keys::press;
use crate::keys_line::KeysLine;
use crate::theme;
use crate::window::Window;
use lithium_client::comments::Comment;
use lithium_client::data::{Contents, FileDiff};
use lithium_client::diff::{
    self, DiffState, HunkLine, Kind, Marked, Moved, Number, SIDE_BY_SIDE_LEAST, Scrolled, Tone as Said,
};
use lithium_client::keys::Hint;
use opentui::app::AppProxy;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::syntax::{SyntaxTheme, filetype_for_path};
use opentui::widget::DiffColors;
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::{Range, RangeInclusive};
use std::sync::{Arc, Condvar, Mutex, mpsc};

/// Sent when a background diff syntax highlight finishes, so the screen refreshes the diff pane.
pub struct Colored;

/// Bounded LRU size for cached file syntax highlights.
const COLOR_CACHE_LIMIT: usize = 32;

/// Reclaim click-target storage on long non-drag scroll runs without rebuilding rows on every step.
const CLICK_RESET_LIMIT: usize = 4096;

#[derive(PartialEq)]
struct DrawnStyle {
    theme: Theme,
    marked: Option<RangeInclusive<usize>>,
    marks: bool,
    layout_rev: u64,
}

/// It fills a pane of `room` under the pane's bar of one row and above the keys line `named`, whose rows it leaves.
pub struct DiffView {
    pub view: View,
    notes: Text,
    files: View,
    rule: Text,
    rows: View,
    selection: crate::selecting::Rows<usize>,
    /// Rows with widgets. A drag can take this beyond the rows in sight in either direction.
    mounted: Range<usize>,
    /// The mounted row widgets, matching `mounted` one-to-one so scrolling detaches only off-screen rows.
    mounted_views: VecDeque<View>,
    /// Theme, marked range, markability, and layout revision used to build `mounted_views`.
    drawn_style: Option<DrawnStyle>,
    named: KeysLine,
    /// Each row of the change drawn is marked by the place of the line it shows, so that a click marks that line.
    change: Window<usize>,
    listed: Window<usize>,
    laid: Option<FileLayout>,
    /// Bumped whenever `laid` or `laid.colored` changes, so `rows` is rebuilt lazily inside `draw_change`.
    layout_rev: u64,
    colors: ColorCache,
    room: Room,
    /// Rows its pane keeps below the change.
    below: usize,
    /// The change's rows drawn last.
    shown: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ColorKey {
    path: String,
    len: usize,
    hash: u64,
}

impl ColorKey {
    fn of(path: &str, hunks: &str) -> Self {
        let mut hasher = DefaultHasher::new();
        hunks.hash(&mut hasher);
        Self { path: path.to_owned(), len: hunks.len(), hash: hasher.finish() }
    }
}

struct ColorJob {
    key: ColorKey,
    hunks: String,
    syntax: Arc<SyntaxTheme>,
    proxy: AppProxy,
}

struct CompletedColors {
    key: ColorKey,
    syntax: Arc<SyntaxTheme>,
    colored: Arc<Vec<LineColors>>,
}

struct WorkerState {
    /// Latest requested highlight job; replaces any unstarted earlier job so rapid file switches never build a backlog.
    next: Option<ColorJob>,
    /// Key and theme currently being highlighted by the worker thread, if any.
    running: Option<(ColorKey, Arc<SyntaxTheme>)>,
    closed: bool,
}

struct ColorCache {
    syntax: Arc<SyntaxTheme>,
    /// Most-recently-used entry at the back, bounded by [`COLOR_CACHE_LIMIT`].
    entries: Vec<(ColorKey, Arc<Vec<LineColors>>)>,
    worker: Arc<(Mutex<WorkerState>, Condvar)>,
    worker_started: bool,
    done_tx: mpsc::Sender<CompletedColors>,
    done_rx: mpsc::Receiver<CompletedColors>,
}

impl ColorCache {
    fn new() -> Self {
        let (done_tx, done_rx) = mpsc::channel();
        let worker = Arc::new((Mutex::new(WorkerState { next: None, running: None, closed: false }), Condvar::new()));
        Self { syntax: theme::syntax(), entries: Vec::new(), worker, worker_started: false, done_tx, done_rx }
    }

    fn sync_theme(&mut self, syntax: &Arc<SyntaxTheme>) {
        if !Arc::ptr_eq(&self.syntax, syntax) {
            self.syntax = Arc::clone(syntax);
            self.entries.clear();
            let mut state = self.worker.0.lock().unwrap_or_else(|e| e.into_inner());
            if state.next.as_ref().is_some_and(|job| !Arc::ptr_eq(&job.syntax, syntax)) {
                state.next = None;
            }
        }
    }

    fn get(&mut self, key: &ColorKey) -> Option<Arc<Vec<LineColors>>> {
        let pos = self.entries.iter().position(|(cached, _)| cached == key)?;
        let entry = self.entries.remove(pos);
        let colored = Arc::clone(&entry.1);
        self.entries.push(entry);
        Some(colored)
    }

    fn insert(&mut self, key: ColorKey, colored: Arc<Vec<LineColors>>) {
        if let Some(pos) = self.entries.iter().position(|(cached, _)| *cached == key) {
            self.entries.remove(pos);
        } else if self.entries.len() >= COLOR_CACHE_LIMIT {
            self.entries.remove(0);
        }
        self.entries.push((key, colored));
    }

    /// Drains finished worker results into the bounded LRU cache. If `wanted` completed in this batch, returns it
    /// directly and promotes it to MRU so a burst of completions cannot evict the currently visible file.
    fn take_completed(&mut self, wanted: Option<&ColorKey>) -> Option<Arc<Vec<LineColors>>> {
        let mut matched: Option<Arc<Vec<LineColors>>> = None;
        while let Ok(done) = self.done_rx.try_recv() {
            if !Arc::ptr_eq(&done.syntax, &self.syntax) {
                continue;
            }
            if wanted.is_some_and(|key| *key == done.key) {
                matched = Some(Arc::clone(&done.colored));
            }
            self.insert(done.key, done.colored);
        }
        if let (Some(key), Some(colored)) = (wanted, &matched) {
            self.insert(key.clone(), Arc::clone(colored));
        }
        matched
    }

    fn schedule(&mut self, job: ColorJob) {
        if !self.worker_started {
            let shared = Arc::clone(&self.worker);
            let tx = self.done_tx.clone();
            std::thread::spawn(move || {
                loop {
                    let job = {
                        let mut state = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                        state.running = None;
                        loop {
                            if state.closed {
                                return;
                            }
                            if let Some(job) = state.next.take() {
                                state.running = Some((job.key.clone(), Arc::clone(&job.syntax)));
                                break job;
                            }
                            state = shared.1.wait(state).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let hunked = diff::hunked(&job.hunks);
                    let colored = Arc::new(color_with_theme(&hunked, &job.key.path, &job.syntax));
                    if tx.send(CompletedColors { key: job.key, syntax: job.syntax, colored }).is_err() {
                        return;
                    }
                    let _ = job.proxy.send(Colored);
                }
            });
            self.worker_started = true;
        }
        let mut state = self.worker.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.running.as_ref().is_some_and(|(key, syntax)| *key == job.key && Arc::ptr_eq(syntax, &job.syntax)) {
            state.next = None;
            return;
        }
        if state.next.as_ref().is_some_and(|queued| queued.key == job.key && Arc::ptr_eq(&queued.syntax, &job.syntax)) {
            return;
        }
        state.next = Some(job);
        self.worker.1.notify_one();
    }
}

impl Drop for ColorCache {
    fn drop(&mut self) {
        let mut state = self.worker.0.lock().unwrap_or_else(|e| e.into_inner());
        state.next = None;
        state.closed = true;
        self.worker.1.notify_one();
    }
}

struct Parts {
    listed: usize,
    rule: bool,
    change: usize,
}

struct FileLayout {
    file: usize,
    width: u16,
    side_by_side: bool,
    /// Key of the file's syntax highlights (`None` when the file needs no syntax highlighting).
    color_key: Option<ColorKey>,
    /// What its code was colored in, and each of its lines' colors once ready from the worker.
    syntax: Arc<SyntaxTheme>,
    colored: Option<Arc<Vec<LineColors>>>,
    digits: usize,
    rows: Vec<Row>,
    comments: Vec<Comment>,
}

enum Row {
    Whole(String, Tone),
    /// Numbers only on a line's first piece; the line's place on every piece.
    Line {
        old: Option<Number>,
        new: Option<Number>,
        kind: Kind,
        text: String,
        at: usize,
        bytes: Range<usize>,
        line: Option<usize>,
    },
    Pair(Option<Half>, Option<Half>),
}

impl Row {
    fn lines(&self) -> impl Iterator<Item = usize> {
        let (one, other) = match self {
            Row::Whole(..) => (None, None),
            Row::Line { line, .. } => (*line, None),
            Row::Pair(left, right) => {
                (left.as_ref().and_then(|half| half.line), right.as_ref().and_then(|half| half.line))
            }
        };
        one.into_iter().chain(other)
    }
}

struct Half {
    number: Option<Number>,
    kind: Kind,
    text: String,
    at: usize,
    bytes: Range<usize>,
    line: Option<usize>,
}

#[derive(Clone, Copy)]
enum Tone {
    Hunk,
    Said,
    /// A comment, indented by this many columns to stand under the lines' text.
    Comment(usize),
}

impl DiffView {
    pub fn new(app: &App, room: &Room, named: &KeysLine, clicks: &Clicks) -> Self {
        let notes = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let files = View::new(app).column().overflow(Overflow::Hidden);
        let rule = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().shrink(0.0);
        let viewport = View::new(app).column().grow(1.0).overflow(Overflow::Hidden).child(&rows);
        let view = View::new(app).column().grow(1.0).child(&notes).child(&files).child(&rule).child(&viewport);
        let (change, listed) = (Window::over(clicks, &view), Window::over(clicks, &files));
        Self {
            view,
            notes,
            files,
            rule,
            rows,
            selection: clicks.selecting.rows(&viewport, 0),
            mounted: 0..0,
            mounted_views: VecDeque::new(),
            drawn_style: None,
            named: named.clone(),
            change,
            listed,
            laid: None,
            layout_rev: 0,
            colors: ColorCache::new(),
            room: room.clone(),
            below: 0,
            shown: 0..0,
        }
    }

    /// Takes any background syntax highlights that finished since the last draw. Returns whether the currently laid-out
    /// file just received its colors and needs a redraw.
    pub fn take_colored(&mut self) -> bool {
        let syntax = theme::syntax();
        self.colors.sync_theme(&syntax);
        let wanted = self
            .laid
            .as_ref()
            .filter(|laid| laid.colored.is_none() && Arc::ptr_eq(&laid.syntax, &syntax))
            .and_then(|laid| laid.color_key.as_ref())
            .cloned();
        let Some(colored) = self.colors.take_completed(wanted.as_ref()) else {
            return false;
        };
        if let Some(laid) = &mut self.laid {
            laid.colored = Some(colored);
            self.layout_rev += 1;
            return true;
        }
        false
    }

    /// Which file was chosen, and where it was scrolled to.
    pub fn forget(&mut self, diff: &mut DiffState) {
        diff.forget();
        self.change.to_first();
        self.listed.to_first();
    }

    /// What it has laid out is laid out again as it next draws, as the diff it was laid out from may have changed.
    pub fn laid_again(&mut self) {
        self.laid = None;
        self.layout_rev += 1;
    }

    pub fn leave_below(&mut self, rows: usize) {
        self.below = rows;
    }

    pub fn unanswered(app: &App, diff: &mut DiffState, why: &str) {
        diff.unanswered(&one_line(app, why));
    }

    fn wide(&self) -> bool {
        self.room.width() >= SIDE_BY_SIDE_LEAST
    }

    /// How many lines a page of marking moves, and the line at the top of the change as it shows, at which marking
    /// begins.
    pub fn marking_room(&mut self, app: &App, diff: &DiffState) -> (usize, Option<usize>) {
        let top = match diff.marking() {
            true => None,
            false => {
                self.chosen_rows(app, diff);
                let rows = self.laid.as_ref().and_then(|laid| laid.rows.get(self.shown.clone()));
                rows.and_then(|rows| rows.iter().find_map(|row| row.lines().next()))
            }
        };
        (self.shown.len(), top)
    }

    pub fn key(&mut self, app: &App, diff: &mut DiffState, key: &KeyEvent) -> bool {
        match diff.key(&press(key), self.wide()) {
            Moved::Not => false,
            Moved::Took => true,
            Moved::Scroll(scrolled) => {
                self.scroll(app, diff, scrolled);
                true
            }
        }
    }

    pub fn scroll(&mut self, app: &App, diff: &DiffState, scrolled: Scrolled) {
        let page = isize::try_from(self.parts(app, diff).change).unwrap_or(1).max(1);
        let by = match scrolled {
            Scrolled::ToFirst => return self.change.to_first(),
            Scrolled::Afresh => {
                self.change.to_first();
                return self.listed.to_first();
            }
            Scrolled::Up => -1,
            Scrolled::Down => 1,
            Scrolled::PageUp => -page,
            Scrolled::PageDown => page,
            Scrolled::Home => isize::MIN,
            Scrolled::End => isize::MAX,
        };
        self.change.scroll(by);
    }

    /// A line clicked is marked, as C marks the line at the top, or, while lines are marked, the marking reaches it.
    pub fn point(&mut self, diff: &mut DiffState, row: RowClick) -> Option<PointerAction> {
        if self.change.pointed(row).is_some_and(|line| diff.point_line(line)) {
            return Some(PointerAction::Marked);
        }
        let chosen = self.listed.pointed(row)?;
        diff.point_file(chosen);
        self.change.to_first();
        Some(PointerAction::Marked)
    }

    /// The keys line, naming the keys `keys` gives from the view's own, as it shows `wide` or not and `scrolls` where
    /// the change runs past its rows. Its keys name scrolling only where the change scrolls in the rows the keys leave
    /// it, so they are named again if their rows changed.
    pub fn keys_line(
        &mut self,
        app: &App,
        diff: &DiffState,
        keys: impl Fn(bool, bool) -> Vec<Hint>,
    ) -> Vec<Span<'static>> {
        let (width, rows) = (usize::from(self.room.width()), self.keys_rows());
        let named = keys(self.wide(), self.scrolls(app, diff));
        let line = self.named.row(app, named, width);
        if self.keys_rows() == rows {
            return line;
        }
        let named = keys(self.wide(), self.scrolls(app, diff));
        self.named.row(app, named, width)
    }

    fn scrolls(&mut self, app: &App, diff: &DiffState) -> bool {
        let parts = self.parts(app, diff);
        parts.change > 0 && self.chosen_rows(app, diff) > parts.change
    }

    fn parts(&self, app: &App, diff: &DiffState) -> Parts {
        let (width, height) = self.room.size();
        let notes = self.notes(app, diff, width).len();
        let files = diff.files_read();
        let rest = usize::from(height).saturating_sub(1 + self.keys_rows() + notes + self.below);
        if files == 0 {
            return Parts { listed: 0, rule: false, change: rest };
        }
        let listed = files.min((rest.saturating_sub(1) / 3).max(1)).min(rest);
        match rest - listed {
            left if left >= 2 => Parts { listed, rule: true, change: left - 1 },
            _ => Parts { listed: files.min(rest), rule: false, change: 0 },
        }
    }

    /// Notes that say the changes shown are not all of them never give way: on a short page each keeps one line, cut to
    /// fit, and the change gives way instead.
    fn notes(&self, app: &App, diff: &DiffState, width: u16) -> Vec<String> {
        let partial = diff.partial();
        let narrow = diff.narrow(width >= SIDE_BY_SIDE_LEAST);
        let room = usize::from(width).saturating_sub(2);
        let lines: Vec<String> = partial.iter().chain(&narrow).flat_map(|note| wrapped(app, note, room)).collect();
        // No more than leaves the change some rows.
        let most = usize::from(self.room.height()).saturating_sub(6) / 2;
        if lines.len() <= most {
            return lines;
        }
        let fits = usize::from(self.room.height()).saturating_sub(1 + self.keys_rows());
        partial.iter().take(fits).map(|note| cut_end(app, note, room)).collect()
    }

    /// One before they are first drawn.
    fn keys_rows(&self) -> usize {
        self.named.rows().max(1)
    }

    pub fn draw(&mut self, app: &App, diff: &DiffState) {
        let theme = app.theme();
        self.notes.fg(theme.warning);
        self.rule.fg(theme.border);
        let width = self.room.width();
        let inside = usize::from(width).saturating_sub(2);
        let notes = self.notes(app, diff, width);
        self.notes
            .set_text(notes.join("\n"))
            .height(u16::try_from(notes.len()).unwrap_or(0))
            .visible(!notes.is_empty());
        let parts = self.parts(app, diff);
        self.files.clear();
        if let Some((said, tone)) = diff.instead() {
            self.clear_rows();
            let color = match tone {
                Said::Quiet => theme.muted,
                Said::Fault => theme.error,
            };
            self.rule.visible(false);
            self.files.height(0);
            for line in wrapped(app, &said, inside).into_iter().take(parts.change) {
                self.rows.add(&Text::new(app, line).fg(color).padding_x(1).wrap(WrapMode::None));
            }
            return;
        }
        self.draw_files(app, diff, parts.listed);
        self.rule.visible(parts.rule).set_text("─".repeat(usize::from(width)));
        self.draw_change(app, diff, parts.change);
    }

    fn draw_files(&mut self, app: &App, diff: &DiffState, room: usize) {
        let theme = app.theme();
        let files = diff.files();
        let inside = usize::from(self.room.width()).saturating_sub(2);
        let shown = self.listed.show_with(files.len(), room, diff.chosen());
        self.files.height(u16::try_from(room).unwrap_or(u16::MAX));
        for (number, file) in files.iter().enumerate().skip(shown.start).take(shown.len()) {
            let chosen = number == diff.chosen();
            let row = View::new(app).row().padding_x(1).overflow(Overflow::Hidden).height(1);
            self.listed.row(&row, number);
            if chosen {
                row.bg(theme.surface);
            }
            let counted = diff::counts(file);
            // The mark, the letter and the gap after it, and a gap before the counts.
            let room = inside.saturating_sub(4 + columns(app, &counted) + usize::from(!counted.is_empty()));
            let path = cut_start(app, &diff::path_shown(file), room);
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            let (letter, color) = letter(file, &theme, &crate::theme::diff(&theme));
            row.add(&mark);
            row.add(&Text::new(app, format!("{letter} ")).fg(color).shrink(0.0).wrap(WrapMode::None));
            row.add(&Text::new(app, path).grow(1.0).wrap(WrapMode::None));
            if !counted.is_empty() {
                row.add(&Text::new(app, format!(" {counted}")).fg(theme.muted).shrink(0.0).wrap(WrapMode::None));
            }
            self.files.add(&row);
        }
    }

    /// Lays the change out first if it has not been for this width and way, and these comments.
    fn chosen_rows(&mut self, app: &App, diff: &DiffState) -> usize {
        let Some(file) = diff.chosen_file() else {
            if self.laid.take().is_some() {
                self.layout_rev += 1;
            }
            return 0;
        };
        let chosen = diff.chosen();
        let width = self.room.width();
        let side_by_side = diff.shows_side_by_side(width >= SIDE_BY_SIDE_LEAST);
        let comments = diff.chosen_comments();
        let syntax = theme::syntax();
        self.colors.sync_theme(&syntax);
        let layout_matches = self.laid.as_ref().is_some_and(|laid| {
            laid.file == chosen && (laid.width, laid.side_by_side, &laid.comments) == (width, side_by_side, &comments)
        });
        if layout_matches {
            let needs_retheme = self.laid.as_ref().is_some_and(|laid| !Arc::ptr_eq(&laid.syntax, &syntax));
            if needs_retheme {
                let (color_key, colored) = self.resolve_colors(app, file, &syntax);
                if let Some(laid) = &mut self.laid {
                    laid.color_key = color_key;
                    laid.syntax = syntax;
                    laid.colored = colored;
                }
                self.layout_rev += 1;
            }
            return self.laid.as_ref().map_or(0, |laid| laid.rows.len());
        }
        // Reuse already-resolved colors when only layout inputs changed for the same file and theme, so an LRU
        // eviction cannot drop colors during resize, side-by-side toggle, or comment edits.
        let reused = self
            .laid
            .take()
            .filter(|laid| laid.file == chosen && Arc::ptr_eq(&laid.syntax, &syntax) && laid.colored.is_some())
            .map(|laid| (laid.color_key, laid.colored));
        let (color_key, colored) = reused.unwrap_or_else(|| self.resolve_colors(app, file, &syntax));
        self.laid = Some(lay_out(app, file, chosen, (width, side_by_side), color_key, syntax, colored, comments));
        self.layout_rev += 1;
        self.laid.as_ref().map_or(0, |laid| laid.rows.len())
    }

    fn resolve_colors(
        &mut self,
        app: &App,
        file: &FileDiff,
        syntax: &Arc<SyntaxTheme>,
    ) -> (Option<ColorKey>, Option<Arc<Vec<LineColors>>>) {
        let Contents::Hunks(hunks) = &file.contents else {
            return (None, Some(Arc::new(Vec::new())));
        };
        if diff::said(file).is_some() || !may_have_grammar(&file.path) {
            return (None, Some(Arc::new(Vec::new())));
        }
        let key = ColorKey::of(&file.path, hunks);
        if let Some(arrived) = self.colors.take_completed(Some(&key)) {
            return (Some(key), Some(arrived));
        }
        if let Some(cached) = self.colors.get(&key) {
            return (Some(key), Some(cached));
        }
        self.colors.schedule(ColorJob {
            key: key.clone(),
            hunks: hunks.clone(),
            syntax: Arc::clone(syntax),
            proxy: app.proxy(),
        });
        (Some(key), None)
    }

    fn clear_rows(&mut self) {
        self.rows.clear().translate(0.0, 0.0);
        self.change.afresh();
        self.mounted = 0..0;
        self.mounted_views.clear();
        self.drawn_style = None;
    }

    fn draw_change(&mut self, app: &App, diff: &DiffState, room: usize) {
        self.take_colored();
        if self.chosen_rows(app, diff) == 0 {
            self.clear_rows();
            return;
        }
        let laid = self.laid.as_ref().expect("laid out above");
        let marked = diff.marked();
        let at = diff.marked_at();
        let showing = |row: &Row| at.is_some_and(|at| row.lines().any(|line| line == at));
        let first = laid.rows.iter().position(showing);
        let last = laid.rows.iter().rposition(showing);
        let mark = at.zip(first.zip(last)).map(|(at, (first, last))| (at, first..last + 1));
        self.shown = self.change.range(laid.rows.len(), room, mark);
        let style =
            DrawnStyle { theme: app.theme(), marked: marked.clone(), marks: diff.marks(), layout_rev: self.layout_rev };
        if self.drawn_style.as_ref() != Some(&style) {
            self.clear_rows();
            self.drawn_style = Some(style);
        }
        let selecting = self.selection.show(app, self.shown.start).is_some();
        if !selecting {
            let disjoint = self.mounted.is_empty()
                || self.shown.is_empty()
                || self.shown.end <= self.mounted.start
                || self.shown.start >= self.mounted.end
                || self.change.count() > CLICK_RESET_LIMIT;
            if disjoint {
                let style = self.drawn_style.take();
                self.clear_rows();
                self.drawn_style = style;
                self.mounted = self.shown.start..self.shown.start;
            } else {
                while self.mounted.start < self.shown.start {
                    if let Some(view) = self.mounted_views.pop_front() {
                        view.detach();
                    }
                    self.mounted.start += 1;
                }
                while self.mounted.end > self.shown.end {
                    if let Some(view) = self.mounted_views.pop_back() {
                        view.detach();
                    }
                    self.mounted.end -= 1;
                }
            }
        } else if self.mounted.is_empty() {
            self.mounted = self.shown.start..self.shown.start;
        }
        let laid = self.laid.as_ref().expect("laid out above");
        let width = self.room.width();
        let change = &self.change;
        for index in (self.shown.start..self.mounted.start).rev() {
            let view = draw_row(app, change, width, laid, &laid.rows[index], marked.as_ref(), diff.marks());
            self.rows.insert(0, &view);
            self.mounted_views.push_front(view);
        }
        for index in self.mounted.end..self.shown.end {
            let view = draw_row(app, change, width, laid, &laid.rows[index], marked.as_ref(), diff.marks());
            self.rows.add(&view);
            self.mounted_views.push_back(view);
        }
        self.mounted.start = self.mounted.start.min(self.shown.start);
        self.mounted.end = self.mounted.end.max(self.shown.end);
        self.rows.translate(0.0, -((self.shown.start - self.mounted.start) as f64));
    }
}

fn draw_row(
    app: &App,
    change: &Window<usize>,
    width: u16,
    laid: &FileLayout,
    row: &Row,
    marked: Option<&RangeInclusive<usize>>,
    marks: bool,
) -> View {
    let theme = app.theme();
    let colors = &crate::theme::diff(&theme);
    let theme = &theme;
    let line = View::new(app).row().padding_x(1).overflow(Overflow::Hidden).height(1);
    match row {
        Row::Whole(text, tone) => {
            let (color, indent) = match tone {
                Tone::Hunk => (theme.accent, 0),
                Tone::Said => (theme.muted, 0),
                Tone::Comment(indent) => (theme.accent, *indent),
            };
            line.add(&Text::new(app, format!("{}{text}", " ".repeat(indent))).fg(color).wrap(WrapMode::None));
        }
        Row::Line { old, new, kind, text, at, bytes, line: line_at } => {
            line.bg(background(*kind, colors));
            let number = |number: &Option<Number>| match number {
                Some(number) => format!("{number:>digits$}", digits = laid.digits),
                None => " ".repeat(laid.digits),
            };
            let gutter = format!("{} {} ", number(old), number(new));
            let colored = laid
                .colored
                .as_deref()
                .and_then(|all| all.get(*at))
                .map_or(&[][..], |colors| colors.side(*kind == Kind::Removed));
            let spans: Vec<Span<'static>> = vec![
                gutter_span(gutter, is_marked(*line_at, marked), colors),
                sign(*kind, old.is_some() || new.is_some(), colors),
            ]
            .into_iter()
            .chain(row_spans(text, bytes.clone(), colored, *kind, theme))
            .collect();
            line.add(&Text::new(app, spans).wrap(WrapMode::None));
            if let Some(line_at) = line_at.filter(|_| marks) {
                change.row(&line, line_at);
            }
        }
        Row::Pair(left, right) => {
            let (left_width, right_width) = halves(width);
            line.add(&draw_pane(app, change, laid, left.as_ref(), true, left_width, marked, marks));
            line.add(&Text::new(app, " │ ").fg(theme.border).shrink(0.0).wrap(WrapMode::None));
            line.add(&draw_pane(app, change, laid, right.as_ref(), false, right_width, marked, marks));
        }
    }
    line
}

#[allow(clippy::too_many_arguments)]
fn draw_pane(
    app: &App,
    change: &Window<usize>,
    laid: &FileLayout,
    half: Option<&Half>,
    old: bool,
    width: usize,
    marked: Option<&RangeInclusive<usize>>,
    marks: bool,
) -> View {
    let theme = app.theme();
    let colors = &crate::theme::diff(&theme);
    let pane = View::new(app).row().width(u16::try_from(width).unwrap_or(u16::MAX)).overflow(Overflow::Hidden);
    if let Some(Half { number, kind, text, at, bytes, line }) = half {
        pane.bg(background(*kind, colors));
        let shown = match number {
            Some(number) => format!("{number:>digits$} ", digits = laid.digits),
            None => " ".repeat(laid.digits + 1),
        };
        let colored = laid.colored.as_deref().and_then(|all| all.get(*at)).map_or(&[][..], |colors| colors.side(old));
        let spans: Vec<Span<'static>> =
            vec![gutter_span(shown, is_marked(*line, marked), colors), sign(*kind, number.is_some(), colors)]
                .into_iter()
                .chain(row_spans(text, bytes.clone(), colored, *kind, &theme))
                .collect();
        pane.add(&Text::new(app, spans).wrap(WrapMode::None));
        if let Some(line) = line.filter(|_| marks) {
            change.row(&pane, line);
        }
    }
    pane
}

/// The 5 is the two margins and the three columns that part the sides.
fn halves(width: u16) -> (usize, usize) {
    let inside = usize::from(width).saturating_sub(5);
    (inside / 2, inside - inside / 2)
}

fn letter(file: &FileDiff, theme: &Theme, colors: &DiffColors) -> (&'static str, Color) {
    let (letter, marked) = diff::letter(file.change);
    let color = match marked {
        Marked::Added => colors.added_sign,
        Marked::Removed => colors.removed_sign,
        Marked::Changed => theme.warning,
        Marked::Moved => theme.accent,
        Marked::Conflict => theme.error,
    };
    (letter, color)
}

fn is_marked(line: Option<usize>, marked: Option<&RangeInclusive<usize>>) -> bool {
    line.zip(marked).is_some_and(|(line, marked)| marked.contains(&line))
}

/// A line marked for a comment shows its numbers the other way round.
fn gutter_span(gutter: String, marked: bool, colors: &DiffColors) -> Span<'static> {
    match marked {
        true => gutter.fg(theme::fill().ink).bg(theme::fill().ground),
        false => gutter.fg(colors.line_number),
    }
}

fn background(kind: Kind, colors: &DiffColors) -> Color {
    match kind {
        Kind::Added => colors.added_bg,
        Kind::Removed => colors.removed_bg,
        Kind::Context | Kind::Note => colors.context_bg,
    }
}

fn sign(kind: Kind, first: bool, colors: &DiffColors) -> Span<'static> {
    match (kind, first) {
        (Kind::Added, true) => "+ ".fg(colors.added_sign),
        (Kind::Removed, true) => "- ".fg(colors.removed_sign),
        _ => "  ".into(),
    }
}

/// Whether `path` can match a syntax grammar, so files like `.txt` do not spawn a worker thread.
fn may_have_grammar(path: &str) -> bool {
    filetype_for_path(path).is_some() || !path.contains(['/', '.'])
}

/// The client library's rows of the change, each broken into the rows of the terminal it takes at `width`.
#[allow(clippy::too_many_arguments)]
fn lay_out(
    app: &App,
    file: &FileDiff,
    number: usize,
    (width, side_by_side): (u16, bool),
    color_key: Option<ColorKey>,
    syntax: Arc<SyntaxTheme>,
    colored: Option<Arc<Vec<LineColors>>>,
    comments: Vec<Comment>,
) -> FileLayout {
    let inside = usize::from(width).saturating_sub(2);
    let laid_out = diff::lay_out(file, side_by_side, &comments);
    let digits = laid_out.digits;
    let (left, right) = halves(width);
    // Where a comment's lines' text begins: the number, a space, the sign, and a space, for each side shown.
    let indent = if side_by_side { digits + 3 } else { 2 * digits + 4 };
    let mut rows = Vec::with_capacity(laid_out.rows.len());
    for row in laid_out.rows {
        match row {
            diff::Row::Said(said) => {
                rows.extend(wrapped(app, &said, inside).into_iter().map(|line| Row::Whole(line, Tone::Said)));
            }
            diff::Row::Hunk(text) => {
                rows.extend(
                    broken(app, &printable(&text), inside).into_iter().map(|piece| Row::Whole(piece, Tone::Hunk)),
                );
            }
            diff::Row::Line { old, new, kind, text, at, line } => {
                let room = inside.saturating_sub(2 * digits + 4);
                for (piece, (text, bytes)) in broken_pieces(app, &text, room).into_iter().enumerate() {
                    let (old, new) = if piece == 0 { (old, new) } else { (None, None) };
                    rows.push(Row::Line { old, new, kind, text, at, bytes, line });
                }
            }
            diff::Row::Pair(one, other) => {
                let text = |side: usize| side.saturating_sub(digits + 3);
                let halves = |half: Option<diff::Half>, room: usize| -> Vec<Half> {
                    let Some(diff::Half { number, kind, text, at, line }) = half else { return Vec::new() };
                    broken_pieces(app, &text, room)
                        .into_iter()
                        .enumerate()
                        .map(|(piece, (text, bytes))| Half {
                            number: number.filter(|_| piece == 0),
                            kind,
                            text,
                            at,
                            bytes,
                            line,
                        })
                        .collect()
                };
                let (mut one, mut other) =
                    (halves(one, text(left)).into_iter(), halves(other, text(right)).into_iter());
                loop {
                    match (one.next(), other.next()) {
                        (None, None) => break,
                        (one, other) => rows.push(Row::Pair(one, other)),
                    }
                }
            }
            diff::Row::Comment(comment) => {
                let said = wrapped(app, &diff::comment_said(&comment), inside.saturating_sub(indent + 2));
                rows.extend(said.into_iter().enumerate().map(|(at, piece)| {
                    let bar = if at == 0 { "┃" } else { " " };
                    Row::Whole(format!("{bar} {piece}"), Tone::Comment(indent))
                }));
            }
        }
    }
    FileLayout { file: number, width, side_by_side, color_key, syntax, colored, digits, rows, comments }
}

/// A line's colors on the side before the change and the side after, each empty where the line is not on that side.
#[derive(Default)]
struct LineColors {
    old: Vec<Span<'static>>,
    new: Vec<Span<'static>>,
}

impl LineColors {
    fn side(&self, old: bool) -> &[Span<'static>] {
        if old { &self.old } else { &self.new }
    }
}

/// Each side's lines are read as one text, as the client library's [`diff::side`] gives them.
fn color_with_theme(hunked: &[HunkLine], path: &str, syntax: &SyntaxTheme) -> Vec<LineColors> {
    let mut colored: Vec<LineColors> = hunked.iter().map(|_| LineColors::default()).collect();
    let mut any = false;
    for old in [true, false] {
        let (at, lines): (Vec<usize>, Vec<String>) =
            diff::side(hunked, old).map(|(at, text)| (at, printable(text))).unzip();
        if at.is_empty() {
            continue;
        }
        let Some(highlighted) = highlight::lines_with_theme(&lines.join("\n"), path, syntax) else {
            return Vec::new();
        };
        any = true;
        for (at, spans) in at.into_iter().zip(highlighted) {
            *if old { &mut colored[at].old } else { &mut colored[at].new } = spans;
        }
    }
    if any { colored } else { Vec::new() }
}

fn broken_pieces(app: &App, text: &str, room: usize) -> Vec<(String, Range<usize>)> {
    let shown = printable(text);
    let parts = broken(app, &shown, room);
    let mut offset = 0;
    parts
        .into_iter()
        .map(|piece| {
            let end = offset + piece.len();
            let range = offset..end;
            offset = end;
            (piece, range)
        })
        .collect()
}

fn row_spans(
    piece: &str,
    bytes: Range<usize>,
    colored: &[Span<'static>],
    kind: Kind,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let mut spans = if colored.is_empty() { vec![Span::raw(piece.to_owned())] } else { spans_within(colored, bytes) };
    if kind == Kind::Note {
        for span in &mut spans {
            *span = span.clone().fg(theme.muted);
        }
    }
    spans
}

/// The part of `spans`, read together, in the byte `range`.
fn spans_within(spans: &[Span<'static>], range: Range<usize>) -> Vec<Span<'static>> {
    if range.is_empty() {
        return Vec::new();
    }
    let mut cut = Vec::new();
    let mut start = 0;
    for span in spans {
        let end = start + span.content.len();
        if end <= range.start {
            start = end;
            continue;
        }
        if start >= range.end {
            break;
        }
        let from = range.start.max(start) - start;
        let to = range.end.min(end) - start;
        if from < to {
            cut.push(Span::styled(span.content[from..to].to_owned(), span.style));
        }
        start = end;
    }
    cut
}
