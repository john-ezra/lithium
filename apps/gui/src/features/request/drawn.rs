//! How the request is drawn: the line that says what waits, and the request under review in the message box's place,
//! on the box's own surface with its edge in the warning, as a pane's is while something in it asks.

use super::Request;
use crate::feature::Ask;
use crate::features::message_box::inset;
use crate::keys::{self, Command};
use crate::look::{EMPHASIS, HAIRLINE, LINE, Look, MARGIN, ROW, SMALL, TEXT, UNIT, one_line, round};
use crate::parts::{self, Edge, Icon, Lit};
use crate::preferences;
use gpui::{
    AnyElement, Context, Div, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div,
};
use gpui_component::input::Input;
use lithium_client::data::{Item, Question, Thread};
use lithium_client::review::question::{self, Row, reply_words};
use lithium_client::review::{
    Answering, Approval, Call, Decision, NOT_ANSWERED, OWN_ANSWER, Open, PRIVATE_REQUEST, Review, SUBMIT, unanswered,
};

pub(super) fn request(request: &Request, cx: &mut Context<Request>) -> Div {
    let outer = div().w_full().flex().justify_center().px(MARGIN * 2.).pb(UNIT * 2.);
    let (Some((_, review)), Some(of)) = (&request.review, request.thread(cx)) else { return outer };
    let thread = of.thread();
    let reviewed = review.current(&thread).filter(|(asking, _)| asking.reviewing);
    let block = match reviewed {
        Some((asking, item)) => reviewing(request, review, asking, item, cx),
        None => match waiting(request, review, &thread, cx) {
            Some(line) => line,
            None => return outer,
        },
    };
    outer.child(block)
}

/// The surface every state of the request is drawn on: the message box's, as wide, its edge in the warning. What it
/// holds starts as far in as the box's text does.
fn surface(cx: &Context<Request>) -> Div {
    parts::message_field(Edge::Asking, cx).w_full().max_w(preferences::lane(cx)).flex().flex_col()
}

/// The mark of a request, in the warning, beside the first line of what it is the mark of.
fn mark(cx: &Context<Request>) -> Div {
    beside(Icon::Asking, Look::global(cx).colors.warning)
}

/// The line that says what waits to be reviewed, and how: a click on it reviews it, as its key does.
fn waiting(request: &Request, review: &Review, thread: &Thread, cx: &mut Context<Request>) -> Option<Div> {
    let hover = Look::global(cx).tones.hover;
    let said = match (review.asking(), review.private(thread)) {
        (Some(asking), _) => review.summary(asking, one_line),
        (None, Some((_, _, title))) => format!("{PRIVATE_REQUEST} · {}", one_line(title)),
        (None, None) => return None,
    };
    let action = match request.reachable(cx) {
        false => parts::aside("offline", cx),
        true => match keys::bindings(cx).key_of(Command::Review, |command| command == Command::Review) {
            Some(key) => parts::hint(&key.to_string(), "review", cx),
            None => parts::aside("Review", cx),
        },
    };
    // It fills the surface, so its ground under the pointer is rounded to lie inside the surface's edge.
    let line = div()
        .id("review")
        .h(ROW + UNIT * 2.)
        .px(inset())
        .flex()
        .items_center()
        .gap(UNIT * 2.)
        .rounded(round::PANE - HAIRLINE)
        .cursor_pointer()
        .hover(move |line| line.bg(hover))
        .child(mark(cx))
        .child(div().flex_1().min_w_0().truncate().child(said))
        .child(action.flex_none())
        .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::Run(Command::Review))));
    Some(surface(cx).child(line))
}

/// The request under review, its answers and the line to write in: the mark at its left, and beside it what it asks
/// with everything under that in one column.
fn reviewing(request: &Request, review: &Review, asking: &Open, item: &Item, cx: &mut Context<Request>) -> Div {
    let body = match &asking.answering {
        Answering::Approval(approval) => approval_drawn(request, review, asking, approval, cx),
        Answering::Question(call) => match unanswered(item) {
            Some((_, questions)) => question_drawn(request, review, asking, call, questions, cx),
            None => div(),
        },
    };
    let asked = div().px(inset()).py(UNIT * 3.).flex().gap(UNIT * 2.).child(mark(cx)).child(body.flex_1().min_w_0());
    surface(cx).track_focus(&request.focus).child(asked)
}

fn approval_drawn(
    request: &Request,
    review: &Review,
    asking: &Open,
    approval: &Approval,
    cx: &mut Context<Request>,
) -> Div {
    let title = match review.asker(asking) {
        Some(asker) => format!("{}: {}", one_line(&asker), asking.shown.text),
        None => asking.shown.text.clone(),
    };
    let details = request.details.drawn(&asking.shown, cx);
    let answers: AnyElement = match approval.writing {
        true => line(&request.feedback, cx).into_any_element(),
        false => {
            let labels = approval.choices.iter().map(|choice| Decision::label(*choice));
            let clicked = |request: &mut Request, at: usize, window: &mut Window, cx: &mut Context<Request>| {
                request.point(at, window, cx)
            };
            parts::buttons(labels, approval.selected, clicked, cx).into_any_element()
        }
    };
    let title = div().line_height(LINE).font_weight(EMPHASIS).child(title);
    div().flex().flex_col().gap(UNIT * 3.).child(title).children(details).child(answers)
}

/// The line the user writes in, which has the keys while it shows, its words the size of those around it.
fn line(field: &gpui::Entity<gpui_component::input::InputState>, cx: &Context<Request>) -> Div {
    parts::field(Edge::Keyed, cx).child(Input::new(field).appearance(false).text_size(TEXT))
}

fn question_drawn(
    request: &Request,
    review: &Review,
    asking: &Open,
    call: &Call,
    questions: &[Question],
    cx: &mut Context<Request>,
) -> Div {
    let asker = review.asker(asking).map(|asker| one_line(&asker)).filter(|asker| !asker.is_empty());
    let heading = heading(call, questions, asker, cx);
    let shown = call.question(questions);
    let title = shown.map(|question| div().line_height(LINE).font_weight(EMPHASIS).child(question.text.clone()));
    let rows: Vec<AnyElement> = match shown {
        Some(question) => choices(request, call, question, cx),
        None => answered(call, questions, cx),
    };
    // A row keeps room at its sides for its ground, so the rows stand that much further out, their words under the
    // question's.
    let rows = div().mx(-UNIT * 2.).flex().flex_col().children(rows);
    let asked = div().flex().flex_col().gap(UNIT / 2.).children(heading).children(title);
    div().flex().flex_col().gap(UNIT * 2.).child(asked).child(rows)
}

/// Over the question: whose it is where it is a task's, then its header where it is alone, or else a tab for each
/// question and one for the review, the answered ticked and the one shown set apart.
fn heading(call: &Call, questions: &[Question], asker: Option<String>, cx: &Context<Request>) -> Option<Div> {
    if question::single(questions) {
        let header = questions.first().map(|question| one_line(&question.header));
        let parts: Vec<String> = [asker, header].into_iter().flatten().filter(|part| !part.is_empty()).collect();
        return (!parts.is_empty()).then(|| parts::aside(parts.join(" · "), cx).line_height(LINE));
    }
    let look = Look::global(cx);
    let (foreground, note) = (look.colors.foreground, look.tones.note);
    let tab = |name: SharedString, current: bool, answered: bool| {
        let ink = if current { foreground } else { note };
        let tab = div().flex_none().flex().items_center().gap(UNIT).text_color(ink);
        let tab = if current { tab.font_weight(EMPHASIS) } else { tab };
        tab.children(answered.then(|| parts::small_icon(Icon::Picked, ink))).child(name)
    };
    let tabs = questions.iter().enumerate().map(|(at, question)| {
        let name = question::tab_name(at, &one_line(&question.header));
        tab(name.into(), at == call.tab(), call.reply(at).is_some())
    });
    let review = tab(SUBMIT.into(), call.question(questions).is_none(), false);
    let lead = asker.map(|asker| div().flex_none().text_color(note).child(format!("{asker} ·")));
    let line = div().flex().flex_wrap().gap_x(UNIT * 4.).text_size(SMALL).line_height(LINE);
    Some(line.children(lead).children(tabs).child(review))
}

/// Each choice as a row, the key that marks it in a chip before it, a box ticked or not where the question takes
/// several and a check after the one picked where it takes one, its description under it, and last the row of the
/// user's own answer. The row marked is lit as the one the keys are on. A click on a row marks it, and on the marked
/// one picks it.
fn choices(request: &Request, call: &Call, question: &Question, cx: &mut Context<Request>) -> Vec<AnyElement> {
    let note = Look::global(cx).tones.note;
    let mark = call.mark();
    let picked = call.picked();
    let rows = question::rows(question);
    rows.iter()
        .enumerate()
        .map(|(at, row)| {
            let lit = if mark == Some(at) { Lit::Marked } else { Lit::No };
            let ink = lit.ink(cx);
            // A digit marks a row, and there are nine of them.
            let number = (at + 1).to_string();
            let number = if at < 9 { parts::keys_on(&number, lit, cx) } else { parts::aside(number, cx) };
            let (text, description, chosen) = match row {
                Row::Choice(choice) => {
                    let choice_at = *choice;
                    let choice = &question.choices[choice_at as usize];
                    (one_line(&choice.label), one_line(&choice.description), picked.contains(&choice_at))
                }
                Row::Own => {
                    let (words, wrote) = call.words();
                    (one_line(words), String::new(), wrote)
                }
            };
            let own = *row == Row::Own;
            let ticked = |ticked: bool| match ticked {
                true => beside(Icon::Ticked, ink),
                false => beside(Icon::Unticked, note),
            };
            let tick = question.several.then(|| ticked(chosen));
            let after = (chosen && !question.several).then(|| beside(Icon::Picked, ink));
            let drawn = parts::row_tall(lit, cx).id(("choice", at)).cursor_pointer();
            let drawn = if own && call.writing() {
                let number = div().flex_none().child(number);
                drawn.items_center().child(number).children(tick).child(line(&request.own, cx).flex_1())
            } else {
                let unwritten = own && text.is_empty();
                let words = div().flex_1().min_w_0().line_height(LINE);
                let words = match unwritten {
                    true => words.text_color(note).child(OWN_ANSWER),
                    false => words.child(text),
                };
                let first = div().flex().gap(UNIT * 2.).child(words).children(after);
                let under = (!description.is_empty()).then(|| parts::aside(description, cx));
                let said = div().flex_1().min_w_0().flex().flex_col().child(first).children(under);
                let number = div().flex_none().h(LINE).flex().items_center().child(number);
                drawn.child(number).children(tick).child(said)
            };
            drawn.on_click(cx.listener(move |request, _, window, cx| request.point(at, window, cx))).into_any_element()
        })
        .collect()
}

/// An icon beside a line of a row's words, in the middle of that line whatever is under it.
fn beside(icon: Icon, ink: Hsla) -> Div {
    div().flex_none().h(LINE).flex().items_center().child(parts::icon(icon, ink))
}

/// On the review of a call: each question by its header, or its text where it has none, and the answer held for it.
fn answered(call: &Call, questions: &[Question], cx: &Context<Request>) -> Vec<AnyElement> {
    let look = Look::global(cx);
    let (colors, note) = (look.colors, look.tones.note);
    questions
        .iter()
        .enumerate()
        .map(|(at, question)| {
            let header = one_line(&question.header);
            let named = if header.is_empty() { one_line(&question.text) } else { header };
            let answer = match call.reply(at) {
                Some(reply) => div().text_color(colors.foreground).child(reply_words(question, &reply, one_line)),
                None => div().text_color(colors.warning).child(NOT_ANSWERED),
            };
            parts::row(Lit::Off, cx)
                .child(div().flex_none().text_color(note).child(format!("{named}:")))
                .child(answer.min_w_0().truncate())
                .into_any_element()
        })
        .collect()
}
