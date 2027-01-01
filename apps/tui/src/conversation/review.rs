//! A review belongs to one request. Leaving it keeps only the user's work, never a highlighted action. Which request
//! asks, what answering it sends, and the answers kept while the user looks elsewhere are the client library's
//! [`lithium_client::review`], as every app has them; this draws the request and takes the terminal's keys and clicks.
mod panel;

use super::*;
use crate::confirm;
use lithium_client::daemons::Daemons;
use lithium_client::review::{
    self as asked, Answering, Approval, Decision, LOADING, Open, PREVIEW_ONLY, Reviewed, load_failed, paging_hints,
};
pub(crate) use lithium_client::review::{Answers, DelegatedPrivate, DelegatedRequest, ReviewTarget};
use opentui::input::KeyEventKind;
use panel::Panel;

/// The threads with an answer kept for a request they still ask unchanged.
pub(crate) fn answer_owners(answers: &Answers, daemons: &Daemons) -> Vec<ThreadAt> {
    answers.owners(|at, item| daemons.asked(at, item))
}

impl Did {
    fn of(reviewed: Reviewed) -> Self {
        match reviewed {
            Reviewed::Passed => Did::Passed,
            Reviewed::Taken | Reviewed::Writes(_) | Reviewed::Pages { .. } => Did::Taken,
            Reviewed::Answers { thread, item, answer } => Did::Answers { thread, item, answer },
            Reviewed::Replies { thread, item, first, replies } => Did::Replies { thread, item, first, replies },
            Reviewed::Interrupts { thread, turn } => Did::Interrupts { thread, turn },
        }
    }
}

impl Conversation {
    fn requests(&self) -> Requests {
        Requests { thread: self.thread.read(), reachable: self.reachable }
    }

    pub(crate) fn pending(&self) -> Option<ReviewTarget> {
        self.review.core.target(&self.thread.read())
    }

    pub(super) fn can_review(&self) -> bool {
        self.reachable && self.pending().is_some() && !self.holds_keys()
    }

    pub(super) fn start_review(&mut self, app: &App, cx: &mut dyn Context) {
        if self.can_review() {
            if let Some(ReviewTarget::Private(thread, id)) = self.pending() {
                cx.queue(Ask::OpenDialog(DialogOpen::Private(thread, id)));
            } else {
                self.review.start(app);
            }
        }
    }

    pub fn leave_review(&mut self) {
        self.review.leave();
    }

    pub fn answering(&self) -> bool {
        self.review.core.answering(&self.review.panel.own_line.value())
    }

    /// Composer hints are drawn before this frame gives Review its rows.
    pub fn reviewing_approval(&self) -> bool {
        self.review.core.reviewing() && self.review.approval().is_some()
    }

    pub fn holds_keys(&self) -> bool {
        self.review.holds_keys(self.reachable)
    }

    pub fn keep_keyboard(&self) {
        if self.finding() {
            self.focus_find();
        } else {
            self.review.keep_keyboard(self.reachable);
        }
    }

    pub fn wants(&mut self, app: &App, drafting: bool) -> Option<page::RequestRows> {
        if self.review.showing
            && self.reachable
            && !self.finding()
            && self.ending().is_none()
            && self.review.too_small != Some(self.review.room.size())
        {
            self.review.core.open_question();
        }
        self.review.wants(app, &self.requests(), &self.contents, drafting)
    }

    pub fn answer_hints(&self) -> Vec<Hint> {
        self.review.answer_hints(&self.requests())
    }

    pub fn review_key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> bool {
        if !self.holds_keys() {
            return false;
        }
        if key.kind == KeyEventKind::Press && self.scroll_key(key) {
            return true;
        }
        self.review.key(app, &self.requests(), key, &mut self.contents).carried(cx)
    }

    pub(super) fn review_point(&mut self, app: &App, row: RowClick) -> Option<Did> {
        self.review.point(app, &self.requests(), row)
    }

    pub(super) fn follow_asking(&mut self, app: &App) {
        let changed = self.review.follow(&self.thread.read());
        for item in changed.into_iter().flatten() {
            self.draw(app, item);
        }
        self.draw_panel(app);
    }

    pub(super) fn fit_review(&mut self, app: &App, rows: page::Rows) {
        self.review.fit(rows);
        self.draw_panel(app);
    }

    pub(super) fn draw_panel(&self, app: &App) {
        self.review.draw_panel(app, &self.requests());
    }

    pub(super) fn review_content(&mut self, app: &App, sha256: ContentHash) {
        if matches!(self.review.glance.preview, Some((hash, _)) if hash == sha256) {
            self.review.wrap_approval(app, &self.contents);
            self.draw_panel(app);
        }
    }

    /// Showing is being on screen with the keyboard; not while something covers it or has the keyboard beside it.
    pub fn set_showing(&mut self, app: &App, showing: bool) {
        if !showing {
            self.review.suspend();
        }
        self.review.showing = showing;
        self.draw_panel(app);
    }

    /// Each is the first that asks in its thread. Says whether that changed anything.
    pub(crate) fn set_delegated(
        &mut self,
        app: &App,
        delegated: Vec<DelegatedRequest>,
        private: Option<DelegatedPrivate>,
    ) -> bool {
        let changed = self.review.core.set_delegated(delegated, private);
        if changed {
            self.follow_asking(app);
        }
        changed
    }
}

impl Drop for Review {
    fn drop(&mut self) {
        self.leave();
    }
}

// Read the current copy for each action. A later revision can change the request without changing its id.
struct Requests {
    thread: Arc<Thread>,
    reachable: bool,
}

pub(super) struct Review {
    core: asked::Review,
    panel: Panel,
    room: Room,
    given: page::Rows,
    showing: bool,
    /// The room the request asked in while it was too small to review there, until it is reviewed again or another asks.
    too_small: Option<(u16, u16)>,
    /// An approval's text as it is broken into the panel's rows and pages; empty for a question.
    glance: Glance,
}

impl Review {
    pub(super) fn new(app: &App, room: &Room, clicks: &Clicks, machine: Machine, answers: Answers) -> Self {
        Self {
            core: asked::Review::new(machine, answers),
            panel: Panel::new(app, clicks),
            room: room.clone(),
            showing: false,
            given: page::Rows::default(),
            too_small: None,
            glance: Glance::default(),
        }
    }

    pub(super) fn view(&self) -> &View {
        &self.panel.view
    }

    pub(super) fn disconnected(&mut self, app: &App, contents: &HashMap<ContentHash, FetchState>) {
        self.suspend();
        self.wrap_approval(app, contents);
    }

    fn fit(&mut self, rows: page::Rows) {
        // A menu or a draft can temporarily take the space an unmarked question needs.
        if rows.keys == 0 && self.core.reviewing() && !self.core.offered() {
            self.suspend();
            if self.core.asking().is_some() {
                self.too_small = Some(self.room.size());
            }
        }
        self.given = rows;
        self.panel.view.padding_edge(Edge::Top, rows.gap);
    }

    /// The approval that asks, as the user answers it.
    fn approval(&self) -> Option<&Approval> {
        match self.core.asking() {
            Some(Open { answering: Answering::Approval(approval), .. }) => Some(approval),
            _ => None,
        }
    }

    fn follow(&mut self, thread: &Thread) -> [Option<ItemId>; 2] {
        let followed = self.core.follow(thread, &self.panel.own_line.value());
        if followed.renewed {
            self.too_small = None;
            self.glance = Glance::default();
            self.panel.own_line.set_value("");
        }
        followed.rows
    }

    fn start(&mut self, app: &App) {
        if !self.showing {
            return;
        }
        let Some(line) = self.core.start() else { return };
        self.panel.own_line.set_value(line);
        self.too_small = None;
        app.blur();
    }

    fn leave(&mut self) {
        self.core.leave(&self.panel.own_line.value());
    }

    fn suspend(&mut self) {
        self.core.suspend(&self.panel.own_line.value());
    }

    fn holds_keys(&self, reachable: bool) -> bool {
        reachable && self.core.reviewing() && self.given.keys > 0 && !self.drafting()
    }

    fn drafting(&self) -> bool {
        self.given.message > 0 && self.core.offered()
    }

    fn keep_keyboard(&self, reachable: bool) {
        if self.core.writing() && self.holds_keys(reachable) && !self.panel.own_line.is_focused() {
            self.panel.own_line.focus();
        }
    }

    fn key(
        &mut self,
        app: &App,
        requests: &Requests,
        key: &KeyEvent,
        contents: &mut HashMap<ContentHash, FetchState>,
    ) -> Did {
        if key.kind == KeyEventKind::Release {
            return if !self.core.writing() || key.matches("enter") || key.matches("escape") {
                Did::Taken
            } else {
                Did::Passed
            };
        }
        match self.core.key(&requests.thread, &crate::keys::press(key), &self.panel.own_line.value()) {
            Reviewed::Pages { on } => self.turn_page(app, requests, on, contents),
            reviewed => self.carry(app, requests, reviewed),
        }
    }

    /// What the review did, drawn: the words of the user's own answer put in its line, which takes the keyboard while
    /// it is written.
    fn carry(&mut self, app: &App, requests: &Requests, reviewed: Reviewed) -> Did {
        if let Reviewed::Writes(words) = &reviewed {
            self.panel.own_line.set_value(words.clone());
        }
        if !reviewed.sends() {
            self.draw_panel(app, requests);
            if self.core.writing() {
                self.panel.own_line.focus();
            }
        }
        Did::of(reviewed)
    }

    /// The approval's details a page on or back, or, at their end, read whole where they were cut short.
    fn turn_page(
        &mut self,
        app: &App,
        requests: &Requests,
        forward: bool,
        contents: &mut HashMap<ContentHash, FetchState>,
    ) -> Did {
        if forward && let Some((hash, _)) = &self.glance.preview {
            let hash = *hash;
            if matches!(contents.get(&hash), Some(FetchState::Reading)) {
                return Did::Taken;
            }
            contents.insert(hash, FetchState::Reading);
            self.wrap_approval(app, contents);
            self.draw_panel(app, requests);
            return Did::Reads(vec![hash]);
        }
        self.glance.turn(forward, self.given.glance);
        self.draw_panel(app, requests);
        Did::Taken
    }

    fn point(&mut self, app: &App, requests: &Requests, row: RowClick) -> Option<Did> {
        let (number, target) = self.panel.rows.pointed(row)?;
        if !requests.reachable || self.given.keys == 0 {
            return Some(Did::Taken);
        }
        if self.drafting() {
            app.blur();
        }
        let reviewed = self.core.point(&requests.thread, number, target, &self.panel.own_line.value());
        Some(self.carry(app, requests, reviewed))
    }
}

const LINE_ROWS: usize = 3;

/// An approval's title and details, broken into the panel's rows, the details paged.
#[derive(Default)]
struct Glance {
    width: usize,
    heading: Vec<String>,
    lines: Vec<String>,
    preview: Option<(ContentHash, String)>,
    page: usize,
}

impl Glance {
    fn new(app: &App, item: &Item, title: &str, contents: &HashMap<ContentHash, FetchState>, width: usize) -> Self {
        let room = width.saturating_sub(GLANCE_INDENT.into());
        // Keep the start in sight and page through the rest alongside the tool input.
        let mut heading = wrapped(app, title, room);
        let lines = heading.split_off(heading.len().min(LINE_ROWS));
        let mut details = Self { width, heading, lines, ..Self::default() };
        for attachment in &item.attachments {
            let text = match attachment {
                Attachment::Stored { sha256, preview: Some(preview), .. } => match contents.get(sha256) {
                    Some(FetchState::Read(text)) => printable(text),
                    state => {
                        let status = match state {
                            Some(FetchState::Reading) => LOADING.to_owned(),
                            Some(FetchState::Failed(why)) => cut_end(app, &load_failed(&printable_line(why)), room),
                            _ => PREVIEW_ONLY.to_owned(),
                        };
                        details.preview = Some((*sha256, status));
                        printable(preview)
                    }
                },
                _ => attachment_text(attachment),
            };
            details.lines.extend(text.lines().flat_map(|line| broken(app, line, room)));
        }
        details
    }

    fn more(&self) -> bool {
        self.preview.is_some() || self.lines.len() > GLANCE_LINES
    }

    // A short pane may have only one row for the text and one for the page number.
    fn pages(&self, rows: u16) -> std::slice::Chunks<'_, String> {
        let text = usize::from(rows).saturating_sub(usize::from(self.more()));
        self.lines.chunks(text.max(1))
    }

    fn turn(&mut self, forward: bool, rows: u16) {
        let last = self.pages(rows).len().saturating_sub(1);
        let page = self.page.min(last);
        self.page = if forward { (page + 1).min(last) } else { page.saturating_sub(1) };
    }

    fn shown(&self, rows: u16) -> String {
        let mut pages = self.pages(rows);
        let count = pages.len();
        let page = self.page.min(count.saturating_sub(1));
        let mut shown = pages.nth(page).unwrap_or_default().to_vec();
        if let Some((_, status)) = &self.preview {
            shown.push(status.clone());
        } else if self.more() {
            shown.push(format!("Page {} of {count}", page + 1));
        }
        shown.join("\n")
    }

    /// The approval's keys, and those that page its details.
    fn hints(&self, approval: &Approval) -> Vec<Hint> {
        let mut hints = approval.hints();
        hints.extend(paging_hints(self.preview.is_some(), self.more()));
        hints
    }
}

/// Its responses as buttons, none while feedback is written.
fn buttons(app: &App, approval: &Approval, room: usize) -> Vec<confirm::Row> {
    if approval.writing {
        return Vec::new();
    }
    let labels = approval.choices.iter().map(|choice| Decision::label(*choice));
    confirm::buttons(app, labels, approval.selected, room, 0, true)
}
