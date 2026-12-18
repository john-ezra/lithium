//! The same wrapping and choices determine the room requested, the visible rows and the shortcuts safe to offer.
use super::*;
use crate::keys_line::{self, Line, NamedKeys};
use crate::question::{self, Row};
use crate::theme::BLOCK_SIDES;
use opentui::widget::Input as Field;

pub(super) struct Panel {
    pub(super) view: View,
    block: View,
    lines: Lines,
    answers: View,
    choices: View,
    /// The row of a question's own answer, after its choices.
    own: View,
    /// Its number, and what was written while it is not being written.
    own_label: View,
    /// Where the user's own answer is written. Kept as other rows are drawn afresh, so that it keeps the keyboard.
    pub(super) own_line: Field,
    pub(super) rows: Window<usize>,
    keys: Text,
    named: NamedKeys,
}

const LINE_ROWS: usize = 3;

impl Panel {
    pub(super) fn new(app: &App, clicks: &Clicks) -> Self {
        let inside = View::new(app).column();
        let lines = Lines::new(app, &inside);
        clicks.on(&lines.line, crate::click::Click::Command(Command::Review));
        // Broken into the rows given it before it is shown.
        lines.line.wrap(WrapMode::None);
        lines.under.overflow(Overflow::Hidden);
        let choices = View::new(app).column().shrink(0.0);
        let own_label = View::new(app).row().shrink(0.0);
        let own_line = Field::new(app).placeholder(OWN_ANSWER).grow(1.0).visible(false);
        let own = View::new(app).row().height(1).child(&own_label).child(&own_line).visible(false);
        let keys = Text::new(app, "");
        let named = NamedKeys::new(clicks);
        named.clicked_in(&keys);
        let answers = View::new(app).column().overflow(Overflow::Hidden).child(&choices).child(&own).child(&keys);
        inside.add(&answers);
        let block = theme::block(app).child(&inside);
        let view = View::new(app).padding_edge(Edge::Left, BAR).padding_edge(Edge::Right, RIGHT).child(&block);
        view.visible(false);
        let rows = Window::new(clicks);
        Self { view, block, lines, answers, choices, own, own_label, own_line, rows, keys, named }
    }
}

fn request_line(request: &Item) -> String {
    format!("? {}", printable(&request.text))
}

impl Review {
    fn panel_room(&self) -> usize {
        usize::from(self.room.width().saturating_sub(BLOCK_SIDES))
    }

    fn summary_title(&self, app: &App, request: &OpenRequest) -> String {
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
        format!("{who}{kind} waiting · {}", one_line(app, detail))
    }

    fn summary(&self, app: &App, reachable: bool, title: &str, room: usize) -> Vec<Span<'static>> {
        let theme = theme::in_room(app.theme(), &self.room);
        let action = if !reachable {
            "offline".to_owned()
        } else if self.asking.as_ref().is_some_and(|request| request.too_small == Some(self.room.size())) {
            "enlarge to review".to_owned()
        } else {
            self.review_hint.as_ref().map_or_else(|| "Review".to_owned(), ToString::to_string)
        };
        let action = cut_end(app, &action, room);
        let left = room.saturating_sub(columns(app, &action) + 3);
        let title = if left == 0 { String::new() } else { format!("{} · ", cut_end(app, title, left)) };
        vec![title.fg(theme.foreground), action.fg(theme.warning).bold()]
    }

    pub(super) fn whole_approval(&self, app: &App, asking: &OpenRequest, approval: &Approval) -> bool {
        !approval.writing
            && !approval.more()
            && approval.lines.len() <= usize::from(self.given.glance)
            && wrapped(app, &self.led(app, asking, request_line(&asking.shown)), self.panel_room()).len()
                <= usize::from(self.given.line)
    }

    pub(super) fn answer_hints(&self, app: &App, requests: &Requests) -> Vec<Hint> {
        let Some((asking, item)) = self.current(requests) else { return Vec::new() };
        match &asking.answering {
            RequestKind::Request(approval) => {
                let mut hints = approval.hints(item);
                if self.whole_approval(app, asking, approval) {
                    hints.extend(
                        Decision::choices(item)
                            .into_iter()
                            .filter_map(|choice| Some(Hint::own(choice.shortcut()?, choice.label()))),
                    );
                }
                hints
            }
            RequestKind::Question(call) => {
                unanswered(item).map(|(_, questions)| question_hints(call, questions)).unwrap_or_default()
            }
        }
    }

    pub(super) fn wants(
        &mut self,
        app: &App,
        requests: &Requests,
        contents: &HashMap<ContentHash, FetchState>,
        hint: Option<Hint>,
    ) -> Option<page::RequestRows> {
        self.review_hint = hint;
        if !self.reviewing() {
            let pending = self.asking.is_some() || self.private(&requests.thread).is_some();
            return pending.then_some(page::RequestRows { line: 1, ..Default::default() });
        }
        if let Some(OpenRequest { answering: RequestKind::Request(approval), .. }) = &self.asking
            && approval.width != self.panel_room()
        {
            self.wrap_approval(app, contents);
        }
        let (asking, item) = self.current(requests)?;
        let room = self.panel_room();
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        let request = match &asking.answering {
            RequestKind::Request(approval) => {
                let glanced = approval.lines.len().min(GLANCE_LINES) + usize::from(approval.more());
                let line = wrapped(app, &self.led(app, asking, request_line(item)), room).len().min(LINE_ROWS);
                let named = approval.hints(item);
                let whole = named.iter().all(|hint| hint.to_string().chars().count() <= room);
                let keys = if requests.reachable && whole {
                    hint_rows(&named, room).len() + usize::from(approval.writing)
                } else {
                    0
                };
                page::RequestRows {
                    line: rows(line),
                    lead: rows(line),
                    glance: rows(glanced),
                    minimum_glance: if approval.more() { rows(glanced.min(2)) } else { rows(glanced) },
                    keys: rows(keys),
                }
            }
            RequestKind::Question(call) => {
                let (_, questions) = unanswered(item)?;
                let theme = theme::in_room(app.theme(), &self.room);
                let heading = question_heading(app, call, questions, self.asker(asking).as_deref(), room, &theme);
                let question = call.question(questions);
                let line = question_line_rows(app, room, heading.is_empty(), question);
                let lead = if heading.is_empty() || question.is_none() { 1 } else { 2 };
                let hints = question_hint_sets(questions);
                let whole = hints.iter().flatten().all(|hint| hint.to_string().chars().count() <= room);
                let keys = if requests.reachable && whole { answer_rows(call, questions, room) } else { 0 };
                page::RequestRows { line: rows(line), lead, keys: rows(keys), ..Default::default() }
            }
        };
        Some(request)
    }

    pub(super) fn wrap_approval(&mut self, app: &App, contents: &HashMap<ContentHash, FetchState>) {
        let room = self.panel_room();
        let Some(OpenRequest { answering: RequestKind::Request(approval), shown, .. }) = &mut self.asking else {
            return;
        };
        let mut details = Approval::new(app, &shown.attachments, contents, room);
        details.writing = approval.writing;
        *approval = details;
    }

    fn led(&self, app: &App, asking: &OpenRequest, line: String) -> String {
        match (self.asker(asking), line.strip_prefix("? ")) {
            (Some(asker), Some(rest)) => format!("? {}: {rest}", one_line(app, &asker)),
            _ => line,
        }
    }

    /// The task's title where what asks is a task's.
    fn asker(&self, asking: &OpenRequest) -> Option<String> {
        let delegated = self.delegated.iter().find(|delegated| delegated.thread == asking.thread);
        delegated.map(|delegated| delegated.title.clone())
    }

    pub(super) fn draw_panel(&self, app: &App, requests: &Requests) {
        let theme = theme::in_room(app.theme(), &self.room);
        let (panel, theme, rows) = (&self.panel, &theme, self.given);
        if rows.line == 0 {
            panel.view.visible(false);
            return;
        }
        let room = self.panel_room();
        panel.choices.clear();
        panel.own_label.clear();
        panel.rows.afresh();
        let current = self.current(requests);
        let Some((asking, item)) = current.filter(|(asking, _)| asking.reviewing && rows.keys > 0) else {
            panel.named.show(Vec::new());
            panel.answers.visible(false);
            panel.lines.under.visible(false);
            let title = match (current, self.private(&requests.thread)) {
                (Some((asking, _)), _) => self.summary_title(app, asking),
                (_, Some((_, _, title))) => format!("Private request · {}", one_line(app, title)),
                _ => {
                    panel.view.visible(false);
                    return;
                }
            };
            panel.lines.line.set_text(self.summary(app, requests.reachable, &title, room)).height(1);
            panel.block.border_color(theme.warning).bg(theme.surface).padding_y(0);
            panel.view.visible(true);
            return;
        };
        let (line, hints, padding) = match &asking.answering {
            RequestKind::Request(approval) => {
                let line = self.led(app, asking, request_line(item));
                let line = wrapped_within(app, &line, room, usize::from(rows.line)).join("\n");
                let rest = line.strip_prefix('?').unwrap_or(&line).to_owned();
                let line = vec!["?".fg(theme.warning).bold(), rest.fg(theme.foreground)];
                panel.own.visible(approval.writing);
                panel.own_line.in_theme(theme).placeholder("Why deny this request?").visible(approval.writing);
                let detail = approval.shown(rows.glance);
                panel.lines.under.set_text(detail.fg(theme.muted));
                (line, approval.hints(item), 0)
            }
            RequestKind::Question(call) => {
                let Some((_, questions)) = unanswered(item) else {
                    panel.view.visible(false);
                    return;
                };
                let heading = question_heading(app, call, questions, self.asker(asking).as_deref(), room, theme);
                let question = call.question(questions);
                let line = question_line(app, room, heading, question, usize::from(rows.line), theme);
                let answers = rows.keys > 0;
                let mark = call.mark();
                let shown = match question {
                    Some(question) => choices_shown(app, room, question, mark, call.picked(), theme),
                    None => review_shown(app, room, call, questions, theme),
                };
                for (at, choice) in shown.into_iter().filter(|_| answers) {
                    let choice = Text::new(app, choice).wrap(WrapMode::None);
                    if question.is_some() {
                        panel.rows.row(&choice, at);
                    }
                    panel.choices.add(&choice);
                }
                match question {
                    Some(question) => self.draw_own(app, room, question, call, mark, answers),
                    None => _ = panel.own.visible(false),
                }
                let padding = if answers { QUESTION_PADDING } else { 0 };
                (line, question_hints(call, questions), padding)
            }
        };
        let named = hint_rows(&hints, room);
        let keys = keys_line::stacked(
            named
                .iter()
                .map(|row| {
                    let (line, keys) = keys_line::naming(row, "");
                    keys_line::lit(&line, &line, &keys, theme)
                })
                .collect(),
        );
        let lines = named.iter().map(|row| Line::naming(app, 0, row, room));
        panel.named.show(lines.collect());
        panel.lines.line.set_text(line).height(rows.line);
        panel.lines.under.height(rows.glance).visible(rows.glance > 0);
        panel.block.border_color(theme.warning).bg(theme.surface).padding_y(padding);
        // A question's choices and keys are set off from its text and from each other.
        let apart = u16::from(padding > 0);
        panel.choices.padding_edge(Edge::Top, apart);
        // NamedKeys measures clicks from the text's own top edge.
        panel.keys.fg(theme.muted).set_text(keys).margin_edge(Edge::Top, apart);
        panel.answers.height(rows.keys.saturating_sub(2 * padding)).visible(rows.keys > 0);
        panel.view.visible(true);
    }

    /// The row of the user's own answer: the line it is written in while it is, and else what was written, or what the
    /// row is for.
    fn draw_own(&self, app: &App, room: usize, question: &Question, call: &Call, mark: Option<usize>, shows: bool) {
        let (panel, theme) = (&self.panel, theme::in_room(app.theme(), &self.room));
        panel.own.visible(shows);
        let at = question.choices.len();
        let marked = mark == Some(at);
        let (written, wrote) = call.words();
        let tick = match (question.several, wrote) {
            (false, _) => "",
            (true, true) => TICKED,
            (true, false) => UNTICKED,
        };
        let number = format!("{}. ", at + 1);
        let left = room.saturating_sub(columns(app, &number) + columns(app, tick));
        let number = if marked { number.fg(theme.warning).bold() } else { number.fg(theme.muted) };
        let tick = tick.fg(if tick == TICKED { theme.foreground } else { theme.muted });
        let number = Text::new(app, vec![number, tick]).wrap(WrapMode::None).shrink(0.0);
        panel.own_label.add(&number);
        let writing = call.writing() && shows;
        panel.own_line.in_theme(&theme).placeholder(OWN_ANSWER).visible(writing);
        if !writing {
            let written = one_line(app, written);
            let empty = written.trim().is_empty();
            let chose = !question.several && wrote;
            let room = left.saturating_sub(if chose { columns(app, PICKED) } else { 0 });
            let words = cut_end(app, if empty { OWN_ANSWER } else { &written }, room);
            let words = match (empty, marked) {
                (_, true) => words.fg(theme.warning).bold(),
                (true, false) => words.fg(theme.muted),
                (false, false) => words.fg(theme.foreground),
            };
            let chosen = if chose { PICKED } else { "" }.fg(theme.foreground);
            let words = Text::new(app, vec![words, chosen]).wrap(WrapMode::None);
            panel.rows.row(&words, at);
            panel.own_label.add(&words);
        }
        panel.rows.row(&number, at);
    }
}

fn hint_rows(hints: &[Hint], width: usize) -> Vec<Vec<&Hint>> {
    let mut rows: Vec<Vec<&Hint>> = Vec::new();
    for hint in hints {
        match rows.last_mut() {
            // Every hint is of characters one column wide.
            Some(row)
                if keys_line::naming(row, "").0.chars().count() + 3 + hint.to_string().chars().count() <= width =>
            {
                row.push(hint)
            }
            _ => rows.push(vec![hint]),
        }
    }
    rows
}

/// Above the question: whose it is where it is a task's, and then its header where it is alone, or else a tab for each
/// question and one for the review, the answered marked, or where they do not fit which tab shows. Empty where there is
/// none of these.
fn question_heading(
    app: &App,
    call: &Call,
    questions: &[Question],
    asker: Option<&str>,
    room: usize,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let room = room.saturating_sub(2);
    let asker = asker.map(|asker| one_line(app, asker)).filter(|asker| !asker.is_empty());
    if question::single(questions) {
        let header = questions.first().map(|question| one_line(app, &question.header));
        let parts: Vec<String> = [asker, header].into_iter().flatten().filter(|part| !part.is_empty()).collect();
        return match parts.is_empty() {
            true => Vec::new(),
            false => vec![cut_end(app, &parts.join(" · "), room).fg(theme.muted)],
        };
    }
    let lead = asker.map(|asker| format!("{asker} · ")).unwrap_or_default();
    let label = |at: usize, question: &Question| match one_line(app, &question.header) {
        header if header.is_empty() => format!("Question {}", at + 1),
        header => cut_end(app, &header, TAB_MOST),
    };
    let answered = (0..questions.len()).filter(|&at| call.reply(at).is_some()).count();
    let mut tabs: Vec<(String, bool)> = questions
        .iter()
        .enumerate()
        .map(|(at, question)| {
            let tick = if call.reply(at).is_some() { "✓ " } else { "" };
            (format!("{tick}{}", label(at, question)), at == call.tab())
        })
        .collect();
    tabs.push((SUBMIT.to_owned(), call.question(questions).is_none()));
    let width = columns(app, &lead)
        + tabs.iter().map(|(tab, _)| columns(app, tab)).sum::<usize>()
        + TAB_GAP.len() * (tabs.len() - 1);
    if width > room {
        let at = call.tab();
        let shown = match call.question(questions) {
            Some(question) => format!("{lead}{} · {} of {}", label(at, question), at + 1, questions.len()),
            None => format!("{lead}Review · {answered} of {} answered", questions.len()),
        };
        return vec![cut_end(app, &shown, room).fg(theme.muted)];
    }
    let mut shown = vec![lead.fg(theme.muted)];
    for (at, (tab, current)) in tabs.into_iter().enumerate() {
        if at > 0 {
            shown.push(TAB_GAP.into());
        }
        shown.push(if current { tab.fg(theme.foreground).bold() } else { tab.fg(theme.muted) });
    }
    shown
}

/// Opencode's limit on a tab's label.
const TAB_MOST: usize = 24;

const TAB_GAP: &str = "  ";

/// Opencode's name for the review's tab.
const SUBMIT: &str = "Submit";

/// The mark and the heading over the question's text where there is a heading, or else its text beside the mark alone,
/// in `rows`; on the review, the heading alone.
fn question_line(
    app: &App,
    room: usize,
    heading: Vec<Span<'static>>,
    question: Option<&Question>,
    rows: usize,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let mark = "?".fg(theme.warning).bold();
    let Some(question) = question else { return [mark, " ".into()].into_iter().chain(heading).collect() };
    let text = printable(&question.text);
    if heading.is_empty() {
        let line = wrapped_within(app, &format!("? {text}"), room, rows).join("\n");
        return vec![mark, line.strip_prefix('?').unwrap_or(&line).to_owned().fg(theme.foreground)];
    }
    let text = wrapped_within(app, &text, room, rows.saturating_sub(1)).join("\n");
    let text = if text.is_empty() { String::new() } else { format!("\n{text}") };
    [mark, " ".into()].into_iter().chain(heading).chain([text.fg(theme.foreground)]).collect()
}

/// As [`question_line`] draws it.
fn question_line_rows(app: &App, room: usize, headless: bool, question: Option<&Question>) -> usize {
    let Some(question) = question else { return 1 };
    let text = printable(&question.text);
    match headless {
        true => wrapped(app, &format!("? {text}"), room).len().min(LINE_ROWS),
        false => 1 + wrapped(app, &text, room).len().min(LINE_ROWS),
    }
}

/// Each choice's number, its tick where the question takes several, and its label, marked where it is picked, with its
/// description on a row of its own beneath: each row with the place of the choice it belongs to.
fn choices_shown(
    app: &App,
    room: usize,
    question: &Question,
    mark: Option<usize>,
    picked: &[u32],
    theme: &Theme,
) -> Vec<(usize, Vec<Span<'static>>)> {
    let mut shown = Vec::new();
    for (at, choice) in question.choices.iter().enumerate() {
        let marked = mark == Some(at);
        let number = format!("{}. ", at + 1);
        let chosen = u32::try_from(at).is_ok_and(|at| picked.contains(&at));
        let tick = match (question.several, chosen) {
            (false, _) => "",
            (true, true) => TICKED,
            (true, false) => UNTICKED,
        };
        let after = if chosen && !question.several { PICKED } else { "" };
        let lead = columns(app, &number) + columns(app, tick);
        let label = cut_end(app, &one_line(app, &choice.label), room.saturating_sub(lead + columns(app, after)));
        let (number, label) = match marked {
            true => (number.fg(theme.warning).bold(), label.fg(theme.warning).bold()),
            false => (number.fg(theme.muted), label.fg(theme.foreground)),
        };
        let tick = tick.fg(if tick == TICKED { theme.foreground } else { theme.muted });
        shown.push((at, vec![number, tick, label, after.fg(theme.foreground)]));
        let description = one_line(app, &choice.description);
        if !description.is_empty() {
            let description = cut_end(app, &description, room.saturating_sub(lead));
            shown.push((at, vec![format!("{}{description}", " ".repeat(lead)).fg(theme.muted)]));
        }
    }
    shown
}

/// Each question's header, or its text where it has none, and the answer held for it.
fn review_shown(
    app: &App,
    room: usize,
    call: &Call,
    questions: &[Question],
    theme: &Theme,
) -> Vec<(usize, Vec<Span<'static>>)> {
    let shown = questions.iter().enumerate().map(|(at, question)| {
        let header = one_line(app, &question.header);
        let named = if header.is_empty() { one_line(app, &question.text) } else { header };
        let named = cut_end(app, &format!("{named}: "), room.min(REVIEW_NAME_MOST));
        let left = room.saturating_sub(columns(app, &named));
        let answer = match call.reply(at) {
            Some(reply) => cut_end(app, &reply_words(app, question, &reply), left).fg(theme.foreground),
            None => cut_end(app, NOT_ANSWERED, left).fg(theme.warning),
        };
        (at, vec![named.fg(theme.muted), answer])
    });
    shown.collect()
}

/// Opencode's limit on a name in its review.
const REVIEW_NAME_MOST: usize = 42;

const NOT_ANSWERED: &str = "not answered";

/// The rows of a question's answers, or of the review: a row kept clear above them, the choices' rows and that of the
/// user's own answer, or a row for each question; a row kept clear; the keys; and the rows kept clear inside the panel
/// above and below.
fn answer_rows(call: &Call, questions: &[Question], room: usize) -> usize {
    let answers = match call.question(questions) {
        Some(question) => {
            question.choices.iter().map(|choice| 1 + usize::from(!choice.description.is_empty())).sum::<usize>() + 1
        }
        None => questions.len(),
    };
    let hints = question_hint_sets(questions).iter().map(|hints| hint_rows(hints, room).len()).max();
    1 + answers + 1 + hints.unwrap_or_default() + usize::from(QUESTION_PADDING) * 2
}

/// Above and below inside the panel, as the message box it stands in for has.
const QUESTION_PADDING: u16 = 1;

const TICKED: &str = "[✓] ";

const UNTICKED: &str = "[ ] ";

/// After the choice picked where only one may be.
const PICKED: &str = " ✓";

const OWN_ANSWER: &str = "Type your own answer";

/// For what is shown and marked, as opencode's form names them.
fn question_hints(call: &Call, questions: &[Question]) -> Vec<Hint> {
    let single = question::single(questions);
    let tab = (!single).then(|| Hint::own("⇆", "tab"));
    let enter = |does| Some(Hint::own("enter", does));
    let hints = match call.question(questions) {
        None => [tab, enter("submit"), Some(BACK), None],
        Some(question) if call.writing() => {
            let does = match () {
                () if single => "submit",
                () if question.several => "done",
                () => "confirm",
            };
            [tab, enter(does), Some(BACK), None]
        }
        Some(question) => {
            let does = match call.mark().and_then(|at| question::rows(question).get(at).copied()) {
                None => "choose",
                Some(Row::Own) => "write",
                Some(Row::Choice(_)) if question.several => "toggle",
                Some(Row::Choice(_)) if single => "submit",
                Some(Row::Choice(_)) => "confirm",
            };
            [tab, Some(Hint::own("↑↓", "select")), enter(does), Some(BACK)]
        }
    };
    hints.into_iter().flatten().chain((!call.writing()).then_some(STOP_TURN)).collect()
}

const BACK: Hint = Hint::own("esc", "back");
const STOP_TURN: Hint = Hint::own("ctrl+x", "stop turn");

/// Every set [`question_hints`] can give for these questions.
fn question_hint_sets(questions: &[Question]) -> Vec<Vec<Hint>> {
    let single = question::single(questions);
    let tab = (!single).then(|| Hint::own("⇆", "tab"));
    let set = |hints: [Option<Hint>; 4]| hints.into_iter().flatten().collect::<Vec<_>>();
    let choosing =
        |does| set([tab.clone(), Some(Hint::own("↑↓", "select")), Some(Hint::own("enter", does)), Some(BACK)]);
    let mut sets: Vec<Vec<Hint>> = ["write", "toggle", "submit", "confirm"].into_iter().map(choosing).collect();
    for does in ["submit", "done", "confirm"] {
        sets.push(set([tab.clone(), Some(Hint::own("enter", does)), Some(BACK), None]));
    }
    sets.push(set([tab.clone(), Some(Hint::own("enter", "submit")), Some(BACK), None]));
    for hints in &mut sets {
        hints.push(STOP_TURN);
    }
    sets
}
