//! One of the thread's pull requests beside it, read through the user's own `gh` and read again as often as T3 Code
//! reads it. It has two faces, as T3 Code's pull request panel has its summary and its code tabs: the pull request
//! summarized, and its changes as GitHub gives them, drawn as the changes pane draws a thread's. It takes no key that
//! changes the pull request.

use crate::click::{Clicked, Clicks, Pointed};
use crate::conversation::said_colors;
use crate::diff_view::DiffView;
use crate::fit::{columns, cut_end, one_line, shown_reason};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::limits::duration;
use crate::list::standing_word;
use crate::theme;
use lithium_protocol::{
    CheckStatus, ChecksStanding, Diff, Discussion, PullRequestCheck, PullRequestDetail, PullRequestLink,
    PullRequestSnapshot, PullRequestStanding, PullRequestState, Remark, Reviewer, Thread, Verdict, checks_standing,
};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cell::RefCell;

/// As T3 Code reads an open pull request's checks again: sooner while any runs, or before any has shown.
const RUNNING_EVERY: u64 = 45;
const SETTLED_EVERY: u64 = 60;
/// As T3 Code reads the rest of a pull request again by itself, and all of one no longer open.
const ENDED_EVERY: u64 = 5 * 60;

/// As T3 Code, nothing is read by itself while the user has been away this long, and on return what was read longer
/// ago than [`AGAIN_AFTER`] is read again.
pub const IDLE_AFTER: u64 = 6 * 60;
const AGAIN_AFTER: u64 = 10;

const NO_DESCRIPTION: &str = "_No description provided._";

/// A pull request by what names it: its host, repository, and number, since two repositories may each have one of the
/// same number. It is passed as cheaply as the other panes' names, by a handle to the name, and saved as the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PullRequestId(usize);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Name {
    host: String,
    repository: String,
    number: u64,
}

thread_local! {
    /// Each name met, once, at its handle's place.
    static NAMES: RefCell<Vec<Name>> = const { RefCell::new(Vec::new()) };
}

impl PullRequestId {
    pub fn of(link: &PullRequestLink) -> Self {
        Self::named(&link.host, &link.repository, link.number)
    }

    pub fn named(host: &str, repository: &str, number: u64) -> Self {
        Self::of_name(Name { host: host.to_owned(), repository: repository.to_owned(), number })
    }

    fn of_name(name: Name) -> Self {
        NAMES.with_borrow_mut(|names| match names.iter().position(|met| *met == name) {
            Some(at) => Self(at),
            None => {
                names.push(name);
                Self(names.len() - 1)
            }
        })
    }

    fn name<T>(self, read: impl FnOnce(&Name) -> T) -> T {
        NAMES.with_borrow(|names| read(&names[self.0]))
    }

    pub fn number(self) -> u64 {
        self.name(|name| name.number)
    }

    /// Its host and repository.
    pub fn place(self) -> (String, String) {
        self.name(|name| (name.host.clone(), name.repository.clone()))
    }

    pub fn names(self, link: &PullRequestLink) -> bool {
        self.name(|name| link.names(&name.host, &name.repository, name.number))
    }

    /// Of those the thread shows.
    pub fn in_thread(self, thread: &Thread) -> Option<&PullRequestLink> {
        thread.shown_pull_requests().iter().find(|link| self.names(link))
    }
}

impl Serialize for PullRequestId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.name(|name| name.serialize(serializer))
    }
}

impl<'de> Deserialize<'de> for PullRequestId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Name::deserialize(deserializer).map(Self::of_name)
    }
}

pub struct PullRequestPane {
    pub view: View,
    bar: View,
    title: Text,
    status: Text,
    scroll: ScrollBox,
    column: View,
    changes: DiffView,
    keys: Text,
    pub named: KeysLine,
    room: Room,
    face: Face,
    read: Option<PullRequestDetail>,
    /// Why the last read gave nothing, in words for the user.
    failed: Option<String>,
    asked: Option<u64>,
    /// In seconds since the Unix epoch.
    asked_at: u64,
    /// What the body was last built from, so that it is built again only when that changes.
    built: Option<Built>,
    /// The latest request for its changes; none until they first show.
    changes_asked: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Face {
    Summary,
    Changes,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Asked {
    /// The pull request, and its changes if they have been read.
    Read,
    /// Its changes, shown for the first time.
    Changes,
}

#[derive(Clone, PartialEq)]
struct Built {
    read: Option<PullRequestDetail>,
    failed: Option<String>,
    width: u16,
    theme: Theme,
    /// Its ages are counted from it, in minutes.
    minute: u64,
}

impl PullRequestPane {
    pub fn new(app: &App, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let column = View::new(app).column().gap(1).padding_x(1);
        let scroll = ScrollBox::new(app).grow(1.0).focusable(false);
        scroll.add(&column);
        let room = Room::new(0, 0);
        let changes = DiffView::new(app, &room, &named, clicks);
        changes.view.visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&keys);
        let view = View::new(app).column().child(&bar).child(&scroll).child(&changes.view).child(&keys).visible(false);
        let (read, failed, asked, built, changes_asked) = (None, None, None, None, None);
        let face = Face::Summary;
        Self {
            view,
            bar,
            title,
            status,
            scroll,
            column,
            changes,
            keys,
            named,
            room,
            face,
            read,
            failed,
            asked,
            asked_at: 0,
            built,
            changes_asked,
        }
    }

    pub fn room(&self) -> &Room {
        &self.room
    }

    pub fn ask(&mut self, request: u64, now: u64) {
        (self.asked, self.asked_at) = (Some(request), now);
    }

    /// Only the latest request's answer is taken, which then says whether to read the changes again: they have been
    /// read, and the pull request has changed since it was last read, as T3 Code reads its code tab again when the pull
    /// request's time of change moves. One that failed leaves an earlier read in place.
    pub fn answered(&mut self, app: &App, request: u64, said: Result<&PullRequestDetail, &str>) -> Option<bool> {
        if self.asked != Some(request) {
            return None;
        }
        self.asked = None;
        match said {
            Ok(read) => {
                let moved = self.read.as_ref().is_some_and(|was| was.updated != read.updated);
                (self.read, self.failed) = (Some(read.clone()), None);
                Some(moved && self.reads_changes())
            }
            Err(why) => {
                self.failed = Some(format!("Cannot read it: {}", shown_reason(app, why)));
                Some(false)
            }
        }
    }

    /// Once its changes have first shown.
    pub fn reads_changes(&self) -> bool {
        self.changes_asked.is_some()
    }

    /// The file chosen stays chosen by its path if the answer still has it.
    pub fn ask_changes(&mut self, request: u64) {
        self.changes_asked = Some(request);
        self.changes.read(true);
    }

    /// Only the latest request's first answer is taken.
    pub fn changes_answered(&mut self, app: &App, request: u64, said: Result<&Diff, &str>) -> bool {
        self.changes_asked == Some(request) && self.changes.answered(app, said)
    }

    pub fn changes_unanswered(&mut self, app: &App, why: &str) {
        if self.reads_changes() {
            self.changes.unanswered(app, why);
        }
    }

    pub fn unanswered(&mut self, app: &App, why: &str) {
        self.asked = None;
        self.failed = Some(format!("Cannot read it: {}", shown_reason(app, why)));
    }

    /// Whether it is time to read it again by itself.
    pub fn due(&self, now: u64) -> bool {
        let every = match &self.read {
            Some(read) if read.state == PullRequestState::Open => match checks_standing(&read.checks) {
                Some(standing) if !standing.running() => SETTLED_EVERY,
                _ => RUNNING_EVERY,
            },
            Some(_) => ENDED_EVERY,
            None => RUNNING_EVERY,
        };
        now.saturating_sub(self.asked_at) >= every
    }

    /// Whether it was read too long ago to be left as it is when the user comes back.
    pub fn stale(&self, now: u64) -> bool {
        now.saturating_sub(self.asked_at) >= AGAIN_AFTER
    }

    /// Whether the daemon's own reading of it says what the pane does not.
    pub fn differs(&self, snapshot: &PullRequestSnapshot) -> bool {
        self.read.as_ref().is_some_and(|read| {
            (read.state, read.is_draft, read.title.as_str()) != (snapshot.state, snapshot.is_draft, &snapshot.title)
        })
    }

    pub fn standing(&self) -> Option<PullRequestStanding> {
        self.read.as_ref().map(PullRequestDetail::standing)
    }

    pub fn title(&self) -> Option<&str> {
        self.read.as_ref().map(|read| read.title.as_str())
    }

    /// Its own keys: the rest, the screen's.
    pub fn key(&mut self, app: &App, key: &KeyEvent) -> Option<Asked> {
        if key.matches("r") {
            return Some(Asked::Read);
        }
        if key.matches("c") {
            self.face = match self.face {
                Face::Summary => Face::Changes,
                Face::Changes => Face::Summary,
            };
            return (self.face == Face::Changes && !self.reads_changes()).then_some(Asked::Changes);
        }
        match self.face {
            Face::Summary => self.scroll_key(key),
            Face::Changes => self.changes.key(app, key),
        }
        None
    }

    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        match self.face {
            Face::Summary => None,
            Face::Changes => self.changes.point(row),
        }
    }

    fn scroll_key(&self, key: &KeyEvent) {
        let rows = f64::from(self.scroll.rect().height.max(1.0));
        let page = (rows - 2.0).max(1.0);
        match () {
            () if key.matches("pageup") => drop(self.scroll.scroll_by(0.0, -page)),
            () if key.matches("pagedown") || key.matches("space") => drop(self.scroll.scroll_by(0.0, page)),
            () if key.matches("up") || key.matches("ctrl+up") => drop(self.scroll.scroll_by(0.0, -1.0)),
            () if key.matches("down") || key.matches("ctrl+down") => drop(self.scroll.scroll_by(0.0, 1.0)),
            () if key.matches("home") || key.matches("ctrl+home") => drop(self.scroll.scroll_to(0.0, 0.0)),
            () if key.matches("end") || key.matches("ctrl+end") => drop(self.scroll.scroll_to_bottom()),
            () => {}
        }
    }

    fn scrolls(&self) -> bool {
        self.scroll.content_view().rect().height > self.scroll.rect().height
    }

    /// What its bar says on the changes face, which shows them, rather than how the pull request stands.
    pub fn changes_status(&self) -> Option<String> {
        (self.face == Face::Changes).then(|| self.changes.status())
    }

    /// `others` are the screen's keys for the projects and the next pane. `now` is in seconds since the Unix epoch.
    pub fn draw(&mut self, app: &App, title: &str, status: &str, lit: bool, others: [Option<Hint>; 2], now: u64) {
        let [threads, next] = others;
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        let (width, _) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.bar.bg(fill);
        let status = cut_end(app, status, inside);
        let room = inside.saturating_sub(columns(app, &status) + usize::from(!status.is_empty()));
        self.title.fg(words).set_text(cut_end(app, title, room));
        self.status.fg(words).set_text(status);
        self.scroll.visible(self.face == Face::Summary);
        self.changes.view.visible(self.face == Face::Changes);
        let keys = match self.face {
            Face::Summary => {
                let hints = [
                    Some(Hint::own("esc", "close")),
                    Some(Hint::own("c", "changes")),
                    Some(Hint::own("r", "read again")),
                    self.scrolls().then(|| Hint::own("pgup pgdn", "scroll")),
                    threads,
                    Some(Hint::own("ctrl+c", "quit")),
                    next,
                ];
                self.named.row(app, hints.into_iter().flatten().collect(), usize::from(width))
            }
            Face::Changes => self.changes.keys_line(app, |own| {
                let hints = [
                    Some(Hint::own("esc", "close")),
                    Some(Hint::own("c", "summary")),
                    own.file,
                    own.way,
                    own.scroll,
                    Some(Hint::own("r", "read again")),
                    threads.clone(),
                    Some(Hint::own("ctrl+c", "quit")),
                    next.clone(),
                ];
                hints.into_iter().flatten().collect()
            }),
        };
        self.keys.fg(theme.muted).set_text(keys);
        self.keys.height(u16::try_from(self.named.rows()).unwrap_or(u16::MAX));
        if self.face == Face::Changes {
            self.changes.draw(app);
            return;
        }
        theme::scrollbars(&self.scroll, &theme);
        let built = Built { read: self.read.clone(), failed: self.failed.clone(), width, theme, minute: now / 60 };
        if self.built.as_ref() != Some(&built) {
            let pen = Pen { app, theme: &theme, inside: usize::from(width).saturating_sub(3), now };
            self.column.clear();
            for widget in pen.body(&built) {
                self.column.add(&widget);
            }
            self.built = Some(built);
        }
    }
}

struct Pen<'a> {
    app: &'a App,
    theme: &'a Theme,
    /// Columns the body has inside its margins.
    inside: usize,
    now: u64,
}

type Line = Vec<Span<'static>>;

impl Pen<'_> {
    fn body(&self, built: &Built) -> Vec<View> {
        let failed =
            built.failed.as_deref().map(|failed| self.lines(vec![vec![failed.to_owned().fg(self.theme.error)]]));
        let Some(read) = &built.read else {
            let reading = vec![vec!["Reading the pull request…".fg(self.theme.muted)]];
            return vec![failed.unwrap_or_else(|| self.lines(reading))];
        };
        let mut body: Vec<View> = failed.into_iter().collect();
        body.push(self.lines(self.head(read)));
        body.push(self.lines(self.facts(read)));
        body.push(self.section("Description", None, vec![self.markdown(&read.body, NO_DESCRIPTION)]));
        body.push(self.section("Checks", None, vec![self.lines(self.checks(&read.checks))]));
        body.push(self.comments(read));
        body
    }

    /// Its standing, who opened it, when it last changed, where it merges, and how much it changes.
    fn head(&self, read: &PullRequestDetail) -> Vec<Line> {
        let theme = self.theme;
        let (word, color) = standing_word(read.standing(), theme);
        let mut first: Line = vec![capitalized(word).fg(color).bold()];
        if let Some(author) = &read.author {
            first.extend([" · ".fg(theme.muted), one_line(self.app, author).fg(theme.foreground)]);
        }
        if let Some(updated) = read.updated {
            first.push(format!(" · updated {}", self.ago(updated)).fg(theme.muted));
        }
        let branches = format!("{} ← {}", one_line(self.app, &read.base_branch), one_line(self.app, &read.head_branch));
        let files = if read.changed_files == 1 { "1 file".to_owned() } else { format!("{} files", read.changed_files) };
        let colors = theme::diff(theme);
        let size = vec![
            format!("{files}  ").fg(theme.muted),
            format!("+{}", read.additions).fg(colors.added_sign),
            " ".into(),
            format!("−{}", read.deletions).fg(colors.removed_sign),
        ];
        vec![first, vec![cut_end(self.app, &branches, self.inside).fg(theme.muted)], size]
    }

    /// The checks as one, the reviewers, and the labels, as T3 Code's summary lists them under its head.
    fn facts(&self, read: &PullRequestDetail) -> Vec<Line> {
        let theme = self.theme;
        let (checks, color) = checks_said(&read.checks, theme);
        let mut facts = vec![self.fact("Checks", vec![checks.fg(color)])];
        let reviewers: Vec<Span<'static>> = match read.reviewers.as_slice() {
            [] => vec!["None".fg(theme.muted)],
            reviewers => {
                let parted = reviewers.iter().map(|reviewer| self.reviewer(reviewer));
                parted
                    .enumerate()
                    .flat_map(|(at, said)| (at > 0).then(|| " · ".fg(theme.muted)).into_iter().chain(said))
                    .collect()
            }
        };
        facts.push(self.fact("Reviewers", reviewers));
        if !read.labels.is_empty() {
            let labels = read.labels.iter().map(|label| one_line(self.app, label)).collect::<Vec<_>>().join(" · ");
            facts.push(self.fact("Labels", vec![labels.fg(theme.foreground)]));
        }
        facts
    }

    fn fact(&self, name: &'static str, said: Vec<Span<'static>>) -> Line {
        [format!("{name:<10} ").fg(self.theme.muted)].into_iter().chain(said).collect()
    }

    fn reviewer(&self, reviewer: &Reviewer) -> Vec<Span<'static>> {
        let theme = self.theme;
        let name = one_line(self.app, &reviewer.name).fg(theme.foreground);
        let verdict = match (reviewer.verdict, reviewer.stale) {
            (None, _) => return vec![name],
            (Some(Verdict::Approved), false) => "approved".fg(theme.success),
            (Some(Verdict::Approved), true) => "approved earlier changes".fg(theme.muted),
            (Some(Verdict::ChangesRequested), false) => "requested changes".fg(theme.error),
            (Some(Verdict::ChangesRequested), true) => "requested changes earlier".fg(theme.muted),
        };
        vec![name, " ".into(), verdict]
    }

    fn checks(&self, checks: &[PullRequestCheck]) -> Vec<Line> {
        let theme = self.theme;
        if checks.is_empty() {
            return vec![vec!["No checks reported.".fg(theme.muted)]];
        }
        let row = |check: &PullRequestCheck| {
            let (mark, said, color) = check_said(check.status, theme);
            let room = self.inside.saturating_sub(columns(self.app, said) + 3);
            let name = cut_end(self.app, &one_line(self.app, &check.name), room);
            let gap = self.inside.saturating_sub(columns(self.app, &name) + columns(self.app, said) + 2);
            vec![format!("{mark} ").fg(color), name.fg(theme.foreground), " ".repeat(gap).into(), said.fg(color)]
        };
        checks.iter().map(row).collect()
    }

    /// Newest first, leaving out what T3 Code's filter leaves out until asked: bots' remarks that give no verdict, and
    /// resolved threads and dismissed reviews.
    fn comments(&self, read: &PullRequestDetail) -> View {
        let theme = self.theme;
        let shown: Vec<&Discussion> = read.discussions.iter().filter(|discussion| kept(discussion)).collect();
        let count: usize = read.discussions.iter().map(|discussion| discussion.remarks.len()).sum();
        let hidden: usize = count - shown.iter().map(|discussion| discussion.remarks.len()).sum::<usize>();
        let hidden = (hidden > 0).then(|| format!("{hidden} hidden").fg(theme.muted));
        let mut parts = Vec::new();
        if read.discussions_cut {
            let cut = "Only part of this conversation was read; the rest is on GitHub.";
            parts.push(self.lines(vec![vec![cut.fg(theme.warning)]]));
        }
        if shown.is_empty() {
            let none = if count == 0 { "No comments yet." } else { "Every comment is a bot's or finished." };
            parts.push(self.lines(vec![vec![none.fg(theme.muted)]]));
        }
        for discussion in shown.into_iter().rev() {
            parts.push(self.discussion(discussion));
        }
        self.section(&format!("Comments ({count})"), hidden, parts)
    }

    fn discussion(&self, discussion: &Discussion) -> View {
        let app = self.app;
        let view = View::new(app).column();
        for (at, remark) in discussion.remarks.iter().enumerate() {
            let on = (at == 0).then_some(discussion).and_then(|discussion| {
                discussion.path.as_deref().map(|path| match discussion.line {
                    Some(line) => format!("{path}:{line}"),
                    None => path.to_owned(),
                })
            });
            let remark_view = View::new(app).column().padding_edge(Edge::Left, if at == 0 { 0 } else { 2 });
            remark_view.add(&self.lines(vec![self.remark_head(remark, on.as_deref())]));
            if !remark.body.trim().is_empty() {
                remark_view.add(&View::new(app).padding_edge(Edge::Left, 2).child(&self.markdown(&remark.body, "")));
            }
            view.add(&remark_view);
        }
        if discussion.more {
            let more = vec![vec!["  More replies are on GitHub.".fg(self.theme.muted)]];
            view.add(&self.lines(more));
        }
        view
    }

    fn remark_head(&self, remark: &Remark, on: Option<&str>) -> Line {
        let theme = self.theme;
        let author = remark.author.as_deref().map_or("ghost".to_owned(), |author| one_line(self.app, author));
        let mut head: Line = vec![author.fg(theme.foreground).bold()];
        let review = match remark.review.as_deref() {
            Some("APPROVED") => Some("approved".fg(theme.success)),
            Some("CHANGES_REQUESTED") => Some("requested changes".fg(theme.error)),
            Some("DISMISSED") => Some("dismissed".fg(theme.muted)),
            Some("COMMENTED") => Some("reviewed".fg(theme.muted)),
            _ => None,
        };
        head.extend(review.into_iter().flat_map(|review| [" ".into(), review]));
        if let Some(on) = on {
            head.push(format!(" on {}", one_line(self.app, on)).fg(theme.muted));
        }
        if let Some(at) = remark.at {
            head.push(format!(" · {}", self.ago(at)).fg(theme.muted));
        }
        head
    }

    fn section(&self, name: &str, right: Option<Span<'static>>, parts: Vec<View>) -> View {
        let theme = self.theme;
        let view = View::new(self.app).column().gap(1);
        let beside = right.as_ref().map_or(0, |right| columns(self.app, &right.content) + 1);
        let name = cut_end(self.app, name, self.inside.saturating_sub(beside));
        let gap = self.inside.saturating_sub(columns(self.app, &name) + beside);
        let mut heading: Line = vec![name.fg(theme.foreground).bold()];
        heading.extend(right.into_iter().flat_map(|right| [" ".repeat(gap + 1).into(), right]));
        view.add(&self.lines(vec![heading]));
        for part in parts {
            view.add(&part);
        }
        view
    }

    fn markdown(&self, text: &str, empty: &str) -> View {
        let markdown = Markdown::new(self.app);
        markdown.colors(said_colors(self.theme));
        markdown.set_markdown(if text.trim().is_empty() { empty } else { text });
        View::new(self.app).child(&markdown)
    }

    fn lines(&self, lines: Vec<Line>) -> View {
        let parted: Span<'static> = "\n".into();
        let text = Text::new(self.app, "").wrap(WrapMode::Word).set_text(lines.join(&parted));
        View::new(self.app).child(&text)
    }

    /// `at` in milliseconds since the Unix epoch.
    fn ago(&self, at: u64) -> String {
        match self.now.saturating_sub(at / 1000) {
            ..60 => "just now".to_owned(),
            seconds => format!("{} ago", duration(seconds)),
        }
    }
}

/// As T3 Code's filter keeps a discussion by default: any remark in it that is a person's or gives a verdict, while the
/// discussion is not finished.
fn kept(discussion: &Discussion) -> bool {
    let verdict = |remark: &Remark| matches!(remark.review.as_deref(), Some("APPROVED" | "CHANGES_REQUESTED"));
    !discussion.finished && discussion.remarks.iter().any(|remark| !remark.bot || verdict(remark))
}

/// As T3 Code words them.
fn checks_said(checks: &[PullRequestCheck], theme: &Theme) -> (String, Color) {
    let total = checks.len();
    match checks_standing(checks) {
        None => ("No checks reported".to_owned(), theme.muted),
        Some(ChecksStanding::Failing(failed)) => (format!("{failed} of {total} failing"), theme.error),
        Some(ChecksStanding::AwaitingAction(waiting)) => {
            (format!("{waiting} {} awaiting action", plural(waiting, "check")), theme.warning)
        }
        Some(ChecksStanding::Running(running)) => (format!("{running} of {total} running"), theme.warning),
        Some(ChecksStanding::Passing(passed)) if passed == total => ("All checks passed".to_owned(), theme.success),
        Some(ChecksStanding::Passing(passed)) => (format!("{passed} of {total} passing"), theme.success),
    }
}

fn check_said(status: CheckStatus, theme: &Theme) -> (&'static str, &'static str, Color) {
    match status {
        CheckStatus::Pending => ("●", "Running", theme.warning),
        CheckStatus::ActionRequired => ("●", "Awaiting action", theme.warning),
        CheckStatus::Success => ("✓", "Passed", theme.success),
        CheckStatus::Failure => ("✗", "Failed", theme.error),
        CheckStatus::Cancelled => ("⊘", "Cancelled", theme.muted),
        CheckStatus::Skipped => ("−", "Skipped", theme.muted),
        CheckStatus::Neutral => ("○", "Neutral", theme.muted),
    }
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 { noun.to_owned() } else { format!("{noun}s") }
}

fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_protocol::{
        Change, ClientMessage, Contents, DaemonMessage, Diff, FileDiff, LinkSource, PullRequestDetail, PullRequestLink,
        PullRequestSnapshot, PullRequestState, Since, ThreadEvent,
    };
    use std::cell::RefCell;

    fn detail(updated: u64) -> PullRequestDetail {
        PullRequestDetail {
            url: "https://github.com/someone/project/pull/7".to_owned(),
            title: "Run the checks".to_owned(),
            state: PullRequestState::Open,
            is_draft: false,
            author: None,
            head_branch: "checks".to_owned(),
            base_branch: "main".to_owned(),
            updated: Some(updated),
            changed_files: 1,
            additions: 1,
            deletions: 0,
            labels: Vec::new(),
            body: String::new(),
            checks: Vec::new(),
            reviewers: Vec::new(),
            discussions: Vec::new(),
            discussions_cut: false,
        }
    }

    fn changed(path: &str) -> Diff {
        let hunks = Contents::Hunks("@@ -0,0 +1 @@\n+one\n".to_owned());
        let file = FileDiff { path: path.to_owned(), from: None, change: Change::Added, lines: None, contents: hunks };
        Diff { since: Since::PullRequest, files: vec![file], cut: Vec::new() }
    }

    fn asked(sent: &RefCell<Vec<ClientMessage>>, changes: bool) -> Vec<u64> {
        let sent = sent.borrow();
        let asked = sent.iter().filter_map(|message| match message {
            ClientMessage::PullRequest { request, .. } if !changes => Some(*request),
            ClientMessage::PullRequestDiff { request, .. } if changes => Some(*request),
            _ => None,
        });
        asked.collect()
    }

    #[test]
    fn its_changes_are_read_again_once_it_is_seen_to_have_changed_and_an_older_read_never_shows() {
        let mut thread = earlier();
        thread.pull_requests = vec![PullRequestLink {
            host: "github.com".to_owned(),
            repository: "someone/project".to_owned(),
            number: 7,
            url: "https://github.com/someone/project/pull/7".to_owned(),
            source: LinkSource::Agent,
            snapshot: None,
            watch: None,
            linked: None,
        }];
        let (app, sent) = showing(COVERED, 24, thread);
        let give = |message: DaemonMessage| {
            app.proxy().send(message).unwrap();
            settled(&app)
        };
        let read = |updated: u64| {
            let request = *asked(&sent, false).last().expect("the pull request was asked for");
            give(DaemonMessage::PullRequest { thread: THREAD, request, pull_request: Box::new(detail(updated)) })
        };
        let synced = |title: &str| {
            let snapshot = PullRequestSnapshot {
                state: PullRequestState::Open,
                title: title.to_owned(),
                head_branch: "checks".to_owned(),
                base_branch: "main".to_owned(),
                is_draft: false,
                ended: None,
            };
            let (host, repository) = ("github.com".to_owned(), "someone/project".to_owned());
            give(event(ThreadEvent::PullRequestSynced { host, repository, number: 7, snapshot }))
        };
        app.press("alt+p");
        read(1000);
        app.press("c");
        settled(&app);
        let first = asked(&sent, true)[0];
        give(DaemonMessage::PullRequestDiff { thread: THREAD, request: first, diff: changed("before.rs") });
        synced("Renamed");
        let unchanged = read(1000);
        synced("Renamed again");
        let moved = read(2000);
        let late = give(DaemonMessage::PullRequestDiff { thread: THREAD, request: first, diff: changed("before.rs") });
        let second = *asked(&sent, true).last().unwrap();
        let after = give(DaemonMessage::PullRequestDiff { thread: THREAD, request: second, diff: changed("after.rs") });

        assert!(unchanged.contains("before.rs"), "{unchanged}");
        assert_eq!(asked(&sent, true).len(), 2);
        assert!(!moved.contains("before.rs") && !late.contains("before.rs"), "{late}");
        assert!(after.contains("after.rs"), "{after}");
    }
}
