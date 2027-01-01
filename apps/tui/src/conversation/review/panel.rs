//! The same wrapping and choices determine the room requested, the visible rows and their click targets.
use super::*;
use crate::keys_line::{self, NamedKeys};
use crate::theme::BLOCK_SIDES;
use lithium_client::review::question::{self, PICKED, TICKED, UNTICKED};
use lithium_client::review::{Call, NOT_ANSWERED, OWN_ANSWER, Tap, WHY_DENY, unanswered};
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
    /// Each choice with the request it answers, so that a click made on one request never answers the next.
    pub(super) rows: Window<(u64, Tap)>,
    tabs: NamedKeys,
    keys: Text,
    named: NamedKeys,
}

impl Panel {
    pub(super) fn new(app: &App, clicks: &Clicks) -> Self {
        let inside = View::new(app).column();
        let lines = Lines::new(app, &inside);
        clicks.on(&lines.row, crate::click::Click::Command(Command::Review));
        let tabs = NamedKeys::new(clicks);
        tabs.clicked_in(&lines.line);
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
        Self { view, block, lines, answers, choices, own, own_label, own_line, rows, tabs, keys, named }
    }
}

impl Review {
    fn panel_room(&self) -> usize {
        usize::from(self.room.width().saturating_sub(BLOCK_SIDES))
    }

    fn summary(&self, app: &App, reachable: bool, title: &str, room: usize) -> Vec<Span<'static>> {
        let theme = theme::in_room(app.theme(), &self.room);
        let action = if !reachable {
            "offline"
        } else if self.core.asking().is_some() && self.too_small == Some(self.room.size()) {
            "enlarge to review"
        } else {
            "review"
        };
        let action = cut_end(app, action, room);
        let left = room.saturating_sub(columns(app, &action) + 3);
        let title = if left == 0 { String::new() } else { format!("{} · ", cut_end(app, title, left)) };
        vec![title.fg(theme.foreground), action.fg(theme.warning).bold()]
    }

    pub(super) fn answer_hints(&self, requests: &Requests) -> Vec<Hint> {
        match self.core.current(&requests.thread) {
            Some((Open { answering: Answering::Approval(approval), .. }, _)) => self.glance.hints(approval),
            _ => self.core.hints(&requests.thread),
        }
    }

    pub(super) fn wants(
        &mut self,
        app: &App,
        requests: &Requests,
        contents: &HashMap<ContentHash, FetchState>,
        drafting: bool,
    ) -> Option<page::RequestRows> {
        if !self.core.reviewing() {
            let pending = self.core.asking().is_some() || self.core.private(&requests.thread).is_some();
            return pending.then_some(page::RequestRows { line: 1, ..Default::default() });
        }
        if self.approval().is_some() && self.glance.width != self.panel_room() {
            self.wrap_approval(app, contents);
        }
        let (asking, item) = self.core.current(&requests.thread)?;
        let room = self.panel_room();
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        let request = match &asking.answering {
            Answering::Approval(approval) => {
                let glance = &self.glance;
                let glanced = glance.lines.len().min(GLANCE_LINES) + usize::from(glance.more());
                let line = glance.heading.len();
                let buttons = buttons(app, approval, room);
                let controls = keys_line::controls(app, &glance.hints(approval), room, 0);
                let whole = buttons.iter().all(|row| row.fits(room)) && controls.fit;
                let keys = if requests.reachable && whole {
                    buttons.len() + controls.rows.len() + usize::from(approval.writing)
                } else {
                    0
                };
                page::RequestRows {
                    line: rows(line),
                    lead: rows(line),
                    glance: rows(glanced),
                    minimum_glance: if glance.more() { rows(glanced.min(2)) } else { rows(glanced) },
                    keys: rows(keys),
                    ..Default::default()
                }
            }
            Answering::Question(call) => {
                let (_, questions) = unanswered(item)?;
                let theme = theme::in_room(app.theme(), &self.room);
                let heading = question_heading(app, call, questions, self.core.asker(asking).as_deref(), room, &theme);
                let question = call.question(questions);
                let line = question_line_rows(app, room, heading.spans.is_empty(), question);
                let lead = if heading.spans.is_empty() || question.is_none() { 1 } else { 2 };
                let controls = keys_line::controls(app, &question::hints(call, questions), room, 0);
                let keys = if requests.reachable && controls.fit {
                    answer_rows(call, questions, controls.rows.len())
                } else {
                    0
                };
                let draft = match drafting {
                    false => page::DraftRows::None,
                    true if self.core.offered() => page::DraftRows::Typing,
                    true => page::DraftRows::IfRoom,
                };
                page::RequestRows { line: rows(line), lead, keys: rows(keys), draft, ..Default::default() }
            }
        };
        Some(request)
    }

    pub(super) fn wrap_approval(&mut self, app: &App, contents: &HashMap<ContentHash, FetchState>) {
        let room = self.panel_room();
        let Some(asking @ Open { answering: Answering::Approval(_), shown, .. }) = self.core.asking() else { return };
        let title = self.core.asks(asking, |text| one_line(app, text));
        self.glance = Glance::new(app, shown, &title, contents, room);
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
        panel.tabs.show(Vec::new());
        let current = self.core.current(&requests.thread);
        let Some((asking, item)) = current.filter(|(asking, _)| asking.expanded() && rows.keys > 0) else {
            panel.named.show(Vec::new());
            panel.answers.visible(false);
            panel.lines.under.visible(false);
            let asking = current.map(|(asking, _)| asking);
            let Some(title) = self.core.waits(asking, &requests.thread, |text| one_line(app, text)) else {
                panel.view.visible(false);
                return;
            };
            panel.lines.line.set_text(self.summary(app, requests.reachable, &title, room)).height(1);
            panel.block.border_color(theme.warning).bg(theme.surface).padding_y(0);
            panel.view.visible(true);
            return;
        };
        let (line, buttons, hints, padding) = match &asking.answering {
            Answering::Approval(approval) => {
                let title = self.glance.heading.join("\n  ");
                let line = vec!["? ".fg(theme.warning).bold(), title.fg(theme.foreground)];
                panel.own.visible(approval.writing);
                panel.own_line.in_theme(theme).placeholder(WHY_DENY).visible(approval.writing);
                let detail = self.glance.shown(rows.glance);
                panel.lines.under.set_text(detail.fg(theme.muted));
                let click = |at: usize| panel.rows.click((asking.number, Tap::Decide(approval.choices[at])));
                let buttons = buttons(app, approval, room).into_iter().map(|row| row.line(click)).collect();
                (line, buttons, self.glance.hints(approval), 0)
            }
            Answering::Question(call) => {
                let Some((_, questions)) = unanswered(item) else {
                    panel.view.visible(false);
                    return;
                };
                let heading = question_heading(app, call, questions, self.core.asker(asking).as_deref(), room, theme);
                let clicks =
                    heading.tabs.into_iter().map(|(range, target)| (range, panel.rows.click((asking.number, target))));
                panel.tabs.show(vec![keys_line::Line::clickable(clicks.collect())]);
                let question = call.question(questions);
                let line = question_line(app, room, heading.spans, question, usize::from(rows.line), theme);
                let mark = call.mark();
                let shown = match question {
                    Some(question) => choices_shown(app, room, question, mark, call.picked(), theme),
                    None => review_shown(app, room, call, questions, theme),
                };
                for (at, choice) in shown {
                    let choice = Text::new(app, choice).wrap(WrapMode::None);
                    if question.is_some() {
                        panel.rows.row(&choice, (asking.number, Tap::Row { tab: call.tab(), row: at }));
                    }
                    panel.choices.add(&choice);
                }
                match question {
                    Some(question) => self.draw_own(app, room, question, asking, call),
                    None => _ = panel.own.visible(false),
                }
                let hints = if self.drafting() {
                    vec![Hint::control("tab", "answer")]
                } else {
                    question::hints(call, questions)
                };
                (line, Vec::new(), hints, QUESTION_PADDING)
            }
        };
        let controls = keys_line::controls(app, &hints, room, 0);
        let (spans, lines) = buttons.into_iter().chain(controls.rows).unzip();
        let keys = keys_line::stacked(spans);
        panel.named.show(lines);
        panel.lines.line.set_text(line).height(rows.line);
        panel.lines.under.height(rows.glance).visible(rows.glance > 0);
        panel.block.border_color(theme.warning).bg(theme.surface).padding_y(padding);
        // A question's choices and buttons are set off from its text and from each other.
        let apart = u16::from(padding > 0);
        panel.choices.padding_edge(Edge::Top, apart);
        // NamedKeys measures clicks from the text's own top edge.
        panel.keys.fg(theme.muted).set_text(keys).margin_edge(Edge::Top, apart);
        panel.answers.height(rows.keys.saturating_sub(2 * padding)).visible(true);
        panel.view.visible(true);
    }

    /// The row of the user's own answer: the line it is written in while it is, and else what was written, or what the
    /// row is for.
    fn draw_own(&self, app: &App, room: usize, question: &Question, asking: &Open, call: &Call) {
        let (panel, theme) = (&self.panel, theme::in_room(app.theme(), &self.room));
        panel.own.visible(true);
        let at = question.choices.len();
        let target = (asking.number, Tap::Row { tab: call.tab(), row: at });
        let marked = call.mark() == Some(at);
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
        let writing = call.writing();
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
            panel.rows.row(&words, target);
            panel.own_label.add(&words);
        }
        panel.rows.row(&number, target);
    }
}

#[derive(Default)]
struct Heading {
    spans: Vec<Span<'static>>,
    tabs: Vec<(Range<usize>, Tap)>,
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
) -> Heading {
    let inside = room.saturating_sub(2);
    if question::single(questions) {
        let said = question::heading(asker, &questions[0], |text| one_line(app, text));
        let heading = match said.is_empty() {
            true => Vec::new(),
            false => vec![cut_end(app, &said, inside).fg(theme.muted)],
        };
        return Heading { spans: heading, ..Heading::default() };
    }
    let asker = asker.map(|asker| one_line(app, asker)).filter(|asker| !asker.is_empty());
    let lead = asker.map(|asker| format!("{asker} · ")).unwrap_or_default();
    let mut from = 2 + columns(app, &lead);
    let mut shown = vec![lead.clone().fg(theme.muted)];
    let mut tabs = Vec::new();
    for (at, tab) in call.tabs(questions, |text| one_line(app, text)).enumerate() {
        let tick = if tab.answered { "✓ " } else { "" };
        let label = format!("{tick}{}", cut_end(app, &tab.name, TAB_MOST));
        if at > 0 {
            shown.push(TAB_GAP.into());
            from += TAB_GAP.len();
        }
        let to = from + columns(app, &label);
        if to > room {
            let at = call.tab();
            let summary = match call.question(questions) {
                Some(question) => {
                    let name = question::tab_name(at, &one_line(app, &question.header));
                    format!("{lead}{} · {} of {}", cut_end(app, &name, TAB_MOST), at + 1, questions.len())
                }
                None => {
                    let answered = (0..questions.len()).filter(|&at| call.reply(at).is_some()).count();
                    format!("{lead}Review · {answered} of {} answered", questions.len())
                }
            };
            return Heading { spans: vec![cut_end(app, &summary, inside).fg(theme.muted)], ..Heading::default() };
        }
        tabs.push((from..to, tab.target));
        from = to;
        shown.push(if at == call.tab() { label.fg(theme.foreground).bold() } else { label.fg(theme.muted) });
    }
    Heading { spans: shown, tabs }
}

/// Opencode's limit on a tab's label.
const TAB_MOST: usize = 24;

const TAB_GAP: &str = "  ";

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

/// The rows of a question's answers, or of the review: a row kept clear above them, the choices' rows and that of the
/// user's own answer, or a row for each question; a row kept clear; the buttons; and the rows kept clear inside the panel
/// above and below.
fn answer_rows(call: &Call, questions: &[Question], controls: usize) -> usize {
    let answers = match call.question(questions) {
        Some(question) => {
            question.choices.iter().map(|choice| 1 + usize::from(!choice.description.is_empty())).sum::<usize>() + 1
        }
        None => questions.len(),
    };
    1 + answers + 1 + controls + usize::from(QUESTION_PADDING) * 2
}

/// Above and below inside the panel, as the message box it stands in for has.
const QUESTION_PADDING: u16 = 1;
