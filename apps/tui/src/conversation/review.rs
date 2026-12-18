//! A review belongs to one request. Leaving it keeps only the user's work, never a highlighted action.
mod panel;

use super::*;
use crate::question::{Act, Call, Outcome};
use lithium_client::daemons::Daemons;
use lithium_client::data::SendId;
use opentui::input::KeyEventKind;
use panel::Panel;

#[derive(Clone, Default)]
pub(crate) struct Answers(Rc<RefCell<HashMap<(ThreadAt, ItemId), Saved>>>);

struct Saved {
    request: Item,
    answer: Partial,
}

enum Partial {
    Questions(Call),
    Feedback(String),
}

impl Answers {
    pub(crate) fn pending(&self) -> bool {
        !self.0.borrow().is_empty()
    }

    pub(crate) fn owners(&self, daemons: &Daemons) -> Vec<ThreadAt> {
        let mut saved = self.0.borrow_mut();
        saved.retain(|(at, id), draft| {
            daemons.thread(*at).is_some_and(|thread| item(&thread, *id) == Some(&draft.request))
        });
        saved.keys().map(|(at, _)| *at).collect()
    }
}

/// What asks in a thread under the one shown, at any depth.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegatedRequest {
    pub thread: ThreadId,
    pub title: String,
    /// The first that asks in it.
    pub item: Item,
    /// The turn it asks in, which dismissing a question interrupts.
    pub turn: Option<ItemId>,
}

#[derive(PartialEq, Eq)]
pub(crate) enum ReviewTarget {
    Item(ThreadId, ItemId),
    Private(ThreadAt, SendId),
}

#[derive(PartialEq, Eq)]
pub(crate) struct DelegatedPrivate {
    pub thread: ThreadId,
    pub id: SendId,
    pub title: String,
}

/// The oldest still open; the others wait their turn.
pub(crate) fn asking(thread: &Thread) -> Option<&Item> {
    thread.items.iter().find(|item| item.kind.asks_the_user() && item.state == ItemState::Open)
}

struct OpenRequest {
    /// The one shown, or one under it.
    thread: ThreadId,
    item: ItemId,
    shown: Item,
    reviewing: bool,
    too_small: Option<(u16, u16)>,
    answering: RequestKind,
}

enum RequestKind {
    Request(Approval),
    /// Made anew whenever another call asks, or the thread takes a reply to one of its questions.
    Question(Call),
}

/// The questions without a reply, with where the first of them is among the call's.
fn unanswered(item: &Item) -> Option<(u32, &[Question])> {
    let questions = item.questions.as_ref()?;
    let (first, _) = questions.next()?;
    Some((first, &questions.asked[first as usize..]))
}

impl Conversation {
    fn requests(&self) -> Requests {
        Requests { thread: self.thread.read(), reachable: self.reachable }
    }

    pub(crate) fn pending(&self) -> Option<ReviewTarget> {
        if let Some((thread, item)) = self.review.pending() {
            return Some(ReviewTarget::Item(thread, item));
        }
        let thread = self.thread.read();
        let (owner, id, _) = self.review.private(&thread)?;
        Some(ReviewTarget::Private(ThreadAt::new(self.review.machine, owner), id))
    }

    pub(super) fn can_review(&self) -> bool {
        self.reachable && self.pending().is_some() && !self.review.reviewing() && self.ending().is_none()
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
        self.review.answering()
    }

    pub fn holds_keys(&self) -> bool {
        self.review.holds_keys(self.reachable)
    }

    pub fn keep_keyboard(&self) {
        self.review.keep_keyboard(self.reachable);
    }

    pub fn wants(&mut self, app: &App, hint: Option<Hint>) -> Option<page::RequestRows> {
        self.review.wants(app, &self.requests(), &self.contents, hint)
    }

    pub fn answer_hints(&self, app: &App) -> Vec<Hint> {
        self.review.answer_hints(app, &self.requests())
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
        if let Some(OpenRequest { answering: RequestKind::Request(approval), .. }) = &self.review.asking
            && matches!(approval.preview, Some((hash, _)) if hash == sha256)
        {
            self.review.wrap_approval(app, &self.contents);
            self.draw_panel(app);
        }
    }

    /// Showing is being on screen with the keyboard; not while something covers it or has the keyboard beside it.
    pub fn set_showing(&mut self, app: &App, showing: bool) {
        if !showing {
            self.leave_review();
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
        let changed = self.review.delegated != delegated || self.review.delegated_private != private;
        if changed {
            self.review.delegated = delegated;
            self.review.delegated_private = private;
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
    panel: Panel,
    room: Room,
    given: page::Rows,
    showing: bool,
    asking: Option<OpenRequest>,
    /// Includes what asks in the tasks' own tasks, at any depth.
    delegated: Vec<DelegatedRequest>,
    delegated_private: Option<DelegatedPrivate>,
    machine: Machine,
    answers: Answers,
    review_hint: Option<Hint>,
}

impl Review {
    pub(super) fn new(app: &App, room: &Room, clicks: &Clicks, machine: Machine, answers: Answers) -> Self {
        Self {
            panel: Panel::new(app, clicks),
            room: room.clone(),
            showing: false,
            given: page::Rows::default(),
            asking: None,
            delegated: Vec::new(),
            delegated_private: None,
            machine,
            answers,
            review_hint: None,
        }
    }

    pub(super) fn view(&self) -> &View {
        &self.panel.view
    }

    pub(super) fn disconnected(&mut self, app: &App, contents: &HashMap<ContentHash, FetchState>) {
        self.leave();
        self.wrap_approval(app, contents);
    }

    fn fit(&mut self, rows: page::Rows) {
        if rows.keys == 0 && self.reviewing() {
            self.leave();
            if let Some(asking) = &mut self.asking {
                asking.too_small = Some(self.room.size());
            }
        }
        self.given = rows;
        self.panel.view.padding_edge(Edge::Top, rows.gap);
    }

    fn current<'a>(&'a self, requests: &'a Requests) -> Option<(&'a OpenRequest, &'a Item)> {
        let asking = self.asking.as_ref()?;
        let request = if asking.thread == requests.thread.id {
            item(&requests.thread, asking.item)?
        } else {
            &self.delegated.iter().find(|d| d.thread == asking.thread && d.item.id == asking.item)?.item
        };
        Some((asking, request))
    }

    fn validated<'a>(&'a self, requests: &'a Requests) -> Option<&'a OpenRequest> {
        let (asking, item) = self.current(requests)?;
        (&asking.shown == item).then_some(asking)
    }

    fn follow(&mut self, thread: &Thread) -> [Option<ItemId>; 2] {
        let own = asking(thread).map(|item| (thread.id, item));
        let now = own.or_else(|| self.delegated.first().map(|d| (d.thread, &d.item)));
        let before = self.pending();
        let after = now.map(|(id, item)| (id, item.id));
        if before != after || self.asking.as_ref().zip(now).is_some_and(|(asking, (_, item))| &asking.shown != item) {
            let now = now.map(|(id, item)| (id, item.clone()));
            self.leave();
            self.asking = now.map(|(thread, item)| {
                let answering = match unanswered(&item) {
                    Some((_, questions)) => RequestKind::Question(Call::new(questions.len())),
                    None => RequestKind::Request(Approval::default()),
                };
                OpenRequest { thread, item: item.id, shown: item, reviewing: false, too_small: None, answering }
            });
            self.panel.own_line.set_value("");
        }
        if before == after {
            return [None, None];
        }
        [before, after].map(|row| row.filter(|(id, _)| *id == thread.id).map(|(_, item)| item))
    }

    fn pending(&self) -> Option<(ThreadId, ItemId)> {
        self.asking.as_ref().map(|r| (r.thread, r.item))
    }

    fn private<'a>(&'a self, thread: &'a Thread) -> Option<(ThreadId, SendId, &'a str)> {
        if let Some(request) = &thread.private_request {
            return Some((thread.id, request.id, &request.prompt.title));
        }
        let delegated = self.delegated_private.as_ref()?;
        Some((delegated.thread, delegated.id, &delegated.title))
    }

    fn start(&mut self, app: &App) {
        if !self.showing {
            return;
        }
        let Some(request) = &mut self.asking else { return };
        let key = (ThreadAt::new(self.machine, request.thread), request.item);
        let saved = self.answers.0.borrow_mut().remove(&key);
        self.panel.own_line.set_value("");
        if let Some(saved) = saved.filter(|saved| saved.request == request.shown) {
            match saved.answer {
                Partial::Questions(call) => request.answering = RequestKind::Question(call),
                Partial::Feedback(words) => {
                    self.panel.own_line.set_value(words);
                }
            }
        }
        request.too_small = None;
        request.reviewing = true;
        app.blur();
    }

    fn reviewing(&self) -> bool {
        self.asking.as_ref().is_some_and(|asking| asking.reviewing)
    }

    fn leave(&mut self) {
        let Some(request) = self.asking.as_mut().filter(|request| request.reviewing) else { return };
        request.reviewing = false;
        let line = self.panel.own_line.value();
        let answer = match &mut request.answering {
            RequestKind::Question(call) => {
                call.pause(&line);
                call.begun().then(|| Partial::Questions(call.clone()))
            }
            RequestKind::Request(approval) => {
                approval.selected = None;
                approval.writing = false;
                (!line.is_empty()).then_some(Partial::Feedback(line))
            }
        };
        if let Some(answer) = answer {
            let key = (ThreadAt::new(self.machine, request.thread), request.item);
            self.answers.0.borrow_mut().insert(key, Saved { request: request.shown.clone(), answer });
        }
    }

    fn writing(&self) -> bool {
        self.asking.as_ref().is_some_and(|asking| match &asking.answering {
            RequestKind::Request(approval) => approval.writing,
            RequestKind::Question(call) => call.writing(),
        })
    }

    fn answering(&self) -> bool {
        self.reviewing()
            && (!self.panel.own_line.value().is_empty()
                || matches!(&self.asking, Some(OpenRequest { answering: RequestKind::Question(call), .. }) if call.begun()))
    }

    fn holds_keys(&self, reachable: bool) -> bool {
        reachable && self.reviewing() && self.given.keys > 0
    }

    fn keep_keyboard(&self, reachable: bool) {
        if self.writing() && self.holds_keys(reachable) && !self.panel.own_line.is_focused() {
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
        if key.kind != KeyEventKind::Press {
            return if !self.writing() || key.matches("enter") || key.matches("escape") {
                Did::Taken
            } else {
                Did::Passed
            };
        }
        if key.matches("escape") {
            self.leave();
            return Did::Taken;
        }
        let Some(request) = self.validated(requests) else { return Did::Taken };
        let did = match &request.answering {
            RequestKind::Request(approval) => {
                let whole = self.whole_approval(app, request, approval);
                self.request_key(app, requests, key, whole, contents)
            }
            RequestKind::Question(call) => {
                if !call.writing() && key.matches("ctrl+x") {
                    let thread = request.thread;
                    self.asking_turn(&requests.thread).map_or(Did::Taken, |turn| Did::Interrupts { thread, turn })
                } else {
                    let Some((_, questions)) = unanswered(&request.shown) else { return Did::Taken };
                    let Some(act) = call.act_of(key, questions) else {
                        return if call.writing() { Did::Passed } else { Did::Taken };
                    };
                    self.question_act(app, requests, act)
                }
            }
        };
        if matches!(did, Did::Answers { .. } | Did::Replies { .. } | Did::Interrupts { .. }) {
            self.leave();
        }
        did
    }

    fn request_key(
        &mut self,
        app: &App,
        requests: &Requests,
        key: &KeyEvent,
        whole: bool,
        contents: &mut HashMap<ContentHash, FetchState>,
    ) -> Did {
        if (key.matches("ctrl+pageup") || key.matches("ctrl+pagedown"))
            && let Some(OpenRequest { answering: RequestKind::Request(approval), .. }) = &mut self.asking
        {
            let forward = key.matches("ctrl+pagedown");
            if forward && let Some((hash, _)) = &approval.preview {
                let hash = *hash;
                if matches!(contents.get(&hash), Some(FetchState::Reading)) {
                    return Did::Taken;
                }
                contents.insert(hash, FetchState::Reading);
                self.wrap_approval(app, contents);
                self.draw_panel(app, requests);
                return Did::Reads(vec![hash]);
            }
            approval.turn(forward, self.given.glance);
            self.draw_panel(app, requests);
            return Did::Taken;
        }
        let Some(OpenRequest { thread, item, shown, answering: RequestKind::Request(approval), .. }) = &mut self.asking
        else {
            return Did::Taken;
        };
        let answer = if approval.writing {
            if !key.matches("enter") {
                return Did::Passed;
            }
            let words = self.panel.own_line.value();
            if words.trim().is_empty() {
                return Did::Taken;
            }
            Answer::DenyWith(words)
        } else {
            match approval.choose(key, shown, whole) {
                None => return Did::Taken,
                Some(Decision::Once) => Answer::Allow,
                Some(Decision::Deny) => Answer::Deny,
                Some(Decision::Session) => Answer::AllowForSession,
                Some(Decision::Feedback) => {
                    approval.writing = true;
                    return Did::Taken;
                }
            }
        };
        Did::Answers { thread: *thread, item: *item, answer }
    }

    fn question_act(&mut self, app: &App, requests: &Requests, act: Act) -> Did {
        let line = self.panel.own_line.value();
        let Some(OpenRequest { thread, item, shown, answering: RequestKind::Question(call), .. }) = &mut self.asking
        else {
            return Did::Taken;
        };
        let Some((first, questions)) = unanswered(shown) else { return Did::Taken };
        let outcome = call.act(questions, act, &line);
        let writing = call.writing();
        let did = match outcome {
            Outcome::Kept => Did::Taken,
            Outcome::Writes(words) => {
                self.panel.own_line.set_value(words);
                Did::Taken
            }
            Outcome::Sends(replies) => Did::Replies { thread: *thread, item: *item, first, replies },
        };
        self.draw_panel(app, requests);
        if writing {
            self.panel.own_line.focus();
        }
        did
    }

    /// The turn that asks what is shown asking.
    fn asking_turn(&self, thread: &Thread) -> Option<ItemId> {
        let asking = self.asking.as_ref()?;
        if asking.thread == thread.id {
            return thread.running_turn;
        }
        self.delegated.iter().find(|delegated| delegated.thread == asking.thread)?.turn
    }

    fn point(&mut self, app: &App, requests: &Requests, row: RowClick) -> Option<Did> {
        let at = self.panel.rows.pointed(row)?;
        if !self.holds_keys(requests.reachable) {
            return Some(Did::Taken);
        }
        let Some(OpenRequest { answering: RequestKind::Question(call), .. }) = self.validated(requests) else {
            return Some(Did::Taken);
        };
        let act = if call.mark() == Some(at) { Act::Select(at) } else { Act::Mark(at) };
        let did = self.question_act(app, requests, act);
        if matches!(did, Did::Replies { .. }) {
            self.leave();
        }
        Some(did)
    }
}

#[derive(Default)]
struct Approval {
    selected: Option<Decision>,
    writing: bool,
    width: usize,
    lines: Vec<String>,
    preview: Option<(ContentHash, String)>,
    page: usize,
}

impl Approval {
    fn new(app: &App, attachments: &[Attachment], contents: &HashMap<ContentHash, FetchState>, width: usize) -> Self {
        let room = width.saturating_sub(GLANCE_INDENT.into());
        let mut details = Self { width, ..Self::default() };
        for attachment in attachments {
            let text = match attachment {
                Attachment::Stored { sha256, preview: Some(preview), .. } => match contents.get(sha256) {
                    Some(FetchState::Read(text)) => printable(text),
                    state => {
                        let status = match state {
                            Some(FetchState::Reading) => "Loading details…".to_owned(),
                            Some(FetchState::Failed(why)) => {
                                cut_end(app, &format!("Load failed: {}", printable_line(why)), room)
                            }
                            _ => "… preview".to_owned(),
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
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Decision {
    Once,
    Session,
    Deny,
    Feedback,
}

impl Decision {
    fn choices(item: &Item) -> Vec<Self> {
        let takes = item.request.as_ref().map(|request| request.takes).unwrap_or_default();
        [
            Some(Self::Once),
            Some(Self::Deny),
            takes.session.then_some(Self::Session),
            takes.words.then_some(Self::Feedback),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn key(self) -> &'static str {
        match self {
            Self::Once => "a",
            Self::Session => "s",
            Self::Deny => "d",
            Self::Feedback => "f",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Once => "Allow once",
            Self::Session => "Allow for session",
            Self::Deny => "Deny",
            Self::Feedback => "Deny with feedback",
        }
    }

    fn shortcut(self) -> Option<&'static str> {
        match self {
            Self::Once => Some("ctrl+y"),
            Self::Session => Some("ctrl+s"),
            Self::Deny => Some("ctrl+n"),
            Self::Feedback => None,
        }
    }
}

impl Approval {
    fn hints(&self, item: &Item) -> Vec<Hint> {
        let mut hints = Vec::new();
        if self.writing {
            hints.push(Hint::own("enter", "deny with feedback"));
        } else {
            for choice in Decision::choices(item) {
                let selected = self.selected == Some(choice);
                let mut hint = Hint::own(choice.key(), choice.label());
                if selected {
                    hint.key = format!("› {}", choice.key()).into();
                    hint.click = Some("enter");
                }
                hints.push(hint);
            }
            hints.extend([Hint::own("←→", "select"), Hint::own("enter", "confirm")]);
        }
        hints.push(Hint::own("esc", "back"));
        if self.preview.is_some() {
            hints.push(Hint::own("ctrl+pagedown", "load"));
        } else if self.more() {
            hints.extend([Hint::own("ctrl+pageup", "back"), Hint::own("ctrl+pagedown", "more")]);
        }
        hints
    }

    fn choose(&mut self, key: &KeyEvent, item: &Item, whole: bool) -> Option<Decision> {
        let choices = Decision::choices(item);
        if key.matches("enter") {
            return self.selected;
        }
        if whole
            && let Some(choice) =
                choices.iter().find(|choice| choice.shortcut().is_some_and(|shortcut| key.matches(shortcut)))
        {
            return Some(*choice);
        }
        let index = choices.iter().position(|choice| Some(*choice) == self.selected);
        if key.matches("right") || key.matches("down") {
            self.selected = choices.get(index.map_or(0, |at| (at + 1) % choices.len())).copied();
        } else if key.matches("left") || key.matches("up") {
            self.selected = choices.get(index.unwrap_or(0).checked_sub(1).unwrap_or(choices.len() - 1)).copied();
        } else if let Some(choice) = choices.iter().find(|choice| key.matches(choice.key())) {
            self.selected = Some(*choice);
        }
        None
    }
}
