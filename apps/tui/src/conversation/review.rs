//! A review belongs to one request. Leaving it keeps only the user's work, never a highlighted action.
use super::*;
use lithium_client::daemons::Daemons;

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

impl Drop for Conversation {
    fn drop(&mut self) {
        self.leave_review();
    }
}

impl Conversation {
    pub fn pending(&self) -> Option<(ThreadId, ItemId)> {
        self.asking.as_ref().map(|r| (r.thread, r.item))
    }

    pub(super) fn review(&mut self, app: &App) {
        if !self.reachable || !self.showing || self.ending().is_some() || self.reviewing() {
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

    pub(super) fn reviewing(&self) -> bool {
        self.asking.as_ref().is_some_and(|asking| asking.reviewing)
    }

    pub fn leave_review(&mut self) {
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

    pub(super) fn writing(&self) -> bool {
        self.asking.as_ref().is_some_and(|asking| match &asking.answering {
            RequestKind::Request(approval) => approval.writing,
            RequestKind::Question(call) => call.writing(),
        })
    }

    pub(super) fn summary(&self, app: &App, request: &OpenRequest, room: usize) -> Vec<Span<'static>> {
        let theme = self.theme(app);
        let (kind, detail) = match &request.answering {
            RequestKind::Request(_) => ("Approval", request.shown.text.as_str()),
            RequestKind::Question(_) => (
                "Question",
                unanswered(&request.shown)
                    .and_then(|(_, questions)| questions.first())
                    .map_or("", |question| question.text.as_str()),
            ),
        };
        let who = self.asker(request).map(|who| format!("{} · ", one_line(app, &who))).unwrap_or_default();
        let title = format!("{who}{kind} waiting · {}", one_line(app, detail));
        let action = if !self.reachable {
            "offline".to_owned()
        } else if request.too_small == Some(self.room.size()) {
            "enlarge to review".to_owned()
        } else {
            self.review_hint.as_ref().map_or_else(|| "Review".to_owned(), ToString::to_string)
        };
        let action = cut_end(app, &action, room);
        let left = room.saturating_sub(columns(app, &action) + 3);
        let title = if left == 0 { String::new() } else { format!("{} · ", cut_end(app, &title, left)) };
        vec![title.fg(theme.foreground), action.fg(theme.warning).bold()]
    }

    fn whole_approval(&self, app: &App, asking: &OpenRequest, approval: &Approval) -> bool {
        !approval.writing
            && !approval.more()
            && approval.lines.len() <= usize::from(self.given.glance)
            && wrapped(app, &self.led(app, asking, request_line(&asking.shown)), self.panel_room()).len()
                <= usize::from(self.given.line)
    }

    pub fn answer_hints(&self, app: &App) -> Vec<Hint> {
        let Some((asking, item)) = self.asking_item() else { return Vec::new() };
        match &asking.answering {
            RequestKind::Request(approval) => {
                let mut hints = approval.hints(&item);
                if self.whole_approval(app, asking, approval) {
                    hints.extend(
                        Decision::choices(&item)
                            .into_iter()
                            .filter_map(|choice| Some(Hint::own(choice.shortcut()?, choice.label()))),
                    );
                }
                hints
            }
            RequestKind::Question(call) => {
                unanswered(&item).map(|(_, questions)| question_hints(call, questions)).unwrap_or_default()
            }
        }
    }

    pub fn review_key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> bool {
        if !self.holds_keys() {
            return false;
        }
        if key.kind != KeyEventKind::Press {
            return !self.writing() || key.matches("enter") || key.matches("escape");
        }
        if key.matches("escape") {
            self.leave_review();
            return true;
        }
        if self.scroll_key(key) {
            return true;
        }
        let Some((request, item)) = self.asking_item() else { return true };
        if request.shown != *item {
            return true;
        }
        let did = match &request.answering {
            RequestKind::Request(approval) => {
                let whole = self.whole_approval(app, request, approval);
                drop(item);
                self.request_key(app, key, whole)
            }
            RequestKind::Question(call) => {
                if !call.writing() && key.matches("ctrl+x") {
                    let thread = request.thread;
                    self.asking_turn().map_or(Did::Taken, |turn| Did::Interrupts { thread, turn })
                } else {
                    let Some((_, questions)) = unanswered(&item) else { return true };
                    let Some(act) = call.act_of(key, questions) else { return !call.writing() };
                    drop(item);
                    self.question_act(app, act)
                }
            }
        };
        if matches!(did, Did::Answers { .. } | Did::Replies { .. } | Did::Interrupts { .. }) {
            self.leave_review();
        }
        did.carried(cx)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Decision {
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
    pub(super) fn hints(&self, item: &Item) -> Vec<Hint> {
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

    pub(super) fn choose(&mut self, key: &KeyEvent, item: &Item, whole: bool) -> Option<Decision> {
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
