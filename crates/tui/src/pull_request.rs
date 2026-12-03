//! One of the thread's pull requests beside it, as T3 Code's pull request tab summarizes one, read through the user's
//! own `gh` and read again as often as T3 Code reads it. It takes no key that changes the pull request.

use crate::conversation::said_colors;
use crate::fit::{columns, cut_end, one_line, shown_reason};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::limits::duration;
use crate::list::standing_word;
use crate::theme;
use lithium_protocol::{
    CheckStatus, ChecksStanding, Discussion, PullRequestCheck, PullRequestDetail, PullRequestLink, PullRequestSnapshot,
    PullRequestStanding, PullRequestState, Remark, Reviewer, Thread, Verdict, checks_standing,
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
    keys: Text,
    pub named: KeysLine,
    room: Room,
    read: Option<PullRequestDetail>,
    /// Why the last read gave nothing, in words for the user.
    failed: Option<String>,
    asked: Option<u64>,
    /// In seconds since the Unix epoch.
    asked_at: u64,
    /// What the body was last built from, so that it is built again only when that changes.
    built: Option<Built>,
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
    pub fn new(app: &App, named: KeysLine) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let column = View::new(app).column().gap(1).padding_x(1);
        let scroll = ScrollBox::new(app).grow(1.0).focusable(false);
        scroll.add(&column);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&keys);
        let view = View::new(app).column().child(&bar).child(&scroll).child(&keys).visible(false);
        let room = Room::new(0, 0);
        let (read, failed, asked, built) = (None, None, None, None);
        Self { view, bar, title, status, scroll, column, keys, named, room, read, failed, asked, asked_at: 0, built }
    }

    pub fn room(&self) -> &Room {
        &self.room
    }

    pub fn ask(&mut self, request: u64, now: u64) {
        (self.asked, self.asked_at) = (Some(request), now);
    }

    /// Only the latest request's answer is taken. One that failed leaves an earlier read in place.
    pub fn answered(&mut self, app: &App, request: u64, said: Result<&PullRequestDetail, &str>) -> bool {
        if self.asked != Some(request) {
            return false;
        }
        self.asked = None;
        match said {
            Ok(read) => (self.read, self.failed) = (Some(read.clone()), None),
            Err(why) => self.failed = Some(format!("Cannot read it: {}", shown_reason(app, why))),
        }
        true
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

    pub fn scroll_key(&self, key: &KeyEvent) -> bool {
        let rows = f64::from(self.scroll.rect().height.max(1.0));
        let page = (rows - 2.0).max(1.0);
        match () {
            () if key.matches("pageup") => drop(self.scroll.scroll_by(0.0, -page)),
            () if key.matches("pagedown") || key.matches("space") => drop(self.scroll.scroll_by(0.0, page)),
            () if key.matches("up") || key.matches("ctrl+up") => drop(self.scroll.scroll_by(0.0, -1.0)),
            () if key.matches("down") || key.matches("ctrl+down") => drop(self.scroll.scroll_by(0.0, 1.0)),
            () if key.matches("home") || key.matches("ctrl+home") => drop(self.scroll.scroll_to(0.0, 0.0)),
            () if key.matches("end") || key.matches("ctrl+end") => drop(self.scroll.scroll_to_bottom()),
            () => return false,
        }
        true
    }

    pub fn scrolls(&self) -> bool {
        self.scroll.content_view().rect().height > self.scroll.rect().height
    }

    /// `now` is in seconds since the Unix epoch.
    pub fn draw(&mut self, app: &App, title: &str, status: &str, lit: bool, hints: Vec<Hint>, now: u64) {
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        let (width, _) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.bar.bg(fill);
        let status = cut_end(app, status, inside);
        let room = inside.saturating_sub(columns(app, &status) + usize::from(!status.is_empty()));
        self.title.fg(words).set_text(cut_end(app, title, room));
        self.status.fg(words).set_text(status);
        self.keys.fg(theme.muted).set_text(self.named.row(app, hints, usize::from(width)));
        self.keys.height(u16::try_from(self.named.rows()).unwrap_or(u16::MAX));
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
