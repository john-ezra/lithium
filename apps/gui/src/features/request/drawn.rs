//! How the request is drawn: the line that says what waits, and the request under review in the message box's place,
//! in a block of the box's width with the warning's line down its left, as the terminal draws its panel.

use super::Request;
use crate::conversation::held;
use crate::dialog;
use crate::feature::Ask;
use crate::keys::{self, Command};
use crate::look::{LINE, Look, MARGIN, UNIT, one_line};
use crate::preferences;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, px,
};
use gpui_component::input::Input;
use lithium_client::data::{Item, Question, Thread};
use lithium_client::review::question::{self, PICKED, Row, TICKED, UNTICKED, reply_words};
use lithium_client::review::{
    Answering, Approval, Call, Decision, NOT_ANSWERED, OWN_ANSWER, Open, PRIVATE_REQUEST, Review, SUBMIT, unanswered,
};

/// The block's line, as wide as the message box's.
const BAR: f32 = 3.;

/// The most the details of an approval run down before they scroll.
const DETAILS: f32 = 240.;

pub(super) fn request(request: &Request, cx: &mut Context<Request>) -> Div {
    let outer = div().w_full().flex().justify_center().px(MARGIN * 2.).pb(MARGIN / 2.);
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

/// The block every state of the request is drawn in.
fn block(cx: &Context<Request>) -> Div {
    let colors = Look::global(cx).colors;
    div()
        .w_full()
        .max_w(preferences::lane(cx))
        .flex()
        .flex_col()
        .bg(colors.raised)
        .border_l(px(BAR))
        .border_color(colors.warning)
        .pl(MARGIN - px(BAR))
        .pr(MARGIN)
}

/// The line that says what waits to be reviewed, and how: a click on it reviews it, as its key does.
fn waiting(request: &Request, review: &Review, thread: &Thread, cx: &mut Context<Request>) -> Option<Div> {
    let colors = Look::global(cx).colors;
    let said = match (review.asking(), review.private(thread)) {
        (Some(asking), _) => review.summary(asking, one_line),
        (None, Some((_, _, title))) => format!("{PRIVATE_REQUEST} · {}", one_line(title)),
        (None, None) => return None,
    };
    let action = match request.reachable(cx) {
        false => "offline".to_owned(),
        true => match keys::bindings(cx).key_of(Command::Review, |command| command == Command::Review) {
            Some(key) => format!("{key} review"),
            None => "Review".to_owned(),
        },
    };
    let line = div()
        .id("review")
        .py(UNIT * 2.)
        .flex()
        .gap(UNIT * 2.)
        .line_height(LINE)
        .cursor_pointer()
        .child(div().min_w_0().truncate().child(format!("{said} ·")))
        .child(div().flex_none().text_color(colors.warning).font_weight(FontWeight::SEMIBOLD).child(action))
        .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::Run(Command::Review))));
    Some(block(cx).child(line))
}

/// The request under review, its answers and the line to write in.
fn reviewing(request: &Request, review: &Review, asking: &Open, item: &Item, cx: &mut Context<Request>) -> Div {
    let body = match &asking.answering {
        Answering::Approval(approval) => approval_drawn(request, review, asking, approval, cx),
        Answering::Question(call) => match unanswered(item) {
            Some((_, questions)) => question_drawn(request, review, asking, call, questions, cx),
            None => div(),
        },
    };
    block(cx).track_focus(&request.focus).py(UNIT * 3.).gap(UNIT * 2.).child(body)
}

/// The mark of a request, in the warning, before its first line.
fn asks(title: impl IntoElement, cx: &Context<Request>) -> Div {
    let colors = Look::global(cx).colors;
    div()
        .flex()
        .gap(UNIT * 2.)
        .line_height(LINE)
        .child(div().flex_none().text_color(colors.warning).font_weight(FontWeight::SEMIBOLD).child("?"))
        .child(div().flex_1().min_w_0().child(title))
}

fn approval_drawn(
    request: &Request,
    review: &Review,
    asking: &Open,
    approval: &Approval,
    cx: &mut Context<Request>,
) -> Div {
    let look = Look::global(cx);
    let (colors, mono) = (look.colors, look.mono.clone());
    let title = match review.asker(asking) {
        Some(asker) => format!("{}: {}", one_line(&asker), asking.shown.text),
        None => asking.shown.text.clone(),
    };
    let details: Vec<String> =
        asking.shown.attachments.iter().map(|attachment| held(attachment).unwrap_or_else(|instead| instead)).collect();
    let details = (!details.is_empty()).then(|| {
        div()
            .id("details")
            .max_h(px(DETAILS))
            .overflow_y_scroll()
            .pl(UNIT * 4.)
            .font_family(mono)
            .text_color(colors.muted)
            .line_height(LINE)
            .child(details.join("\n"))
    });
    let answers: AnyElement = match approval.writing {
        true => line(&request.feedback, cx).into_any_element(),
        false => {
            let labels = approval.choices.iter().map(|choice| Decision::label(*choice));
            let clicked = |request: &mut Request, at: usize, window: &mut Window, cx: &mut Context<Request>| {
                request.point(at, window, cx)
            };
            dialog::buttons(labels, approval.selected, clicked, cx).pt(UNIT * 2.).into_any_element()
        }
    };
    div().flex().flex_col().gap(UNIT).child(asks(title, cx)).children(details).child(answers)
}

/// The line the user writes in, in the box's own field.
fn line(field: &gpui::Entity<gpui_component::input::InputState>, cx: &Context<Request>) -> Div {
    let colors = Look::global(cx).colors;
    div().mt(UNIT * 2.).px(UNIT * 2.).py(UNIT).bg(colors.surface).child(Input::new(field).appearance(false))
}

fn question_drawn(
    request: &Request,
    review: &Review,
    asking: &Open,
    call: &Call,
    questions: &[Question],
    cx: &mut Context<Request>,
) -> Div {
    let colors = Look::global(cx).colors;
    let asker = review.asker(asking).map(|asker| one_line(&asker)).filter(|asker| !asker.is_empty());
    let heading = heading(call, questions, asker, cx);
    let shown = call.question(questions);
    let mut drawn = div().flex().flex_col().gap(UNIT);
    let title = shown.map(|question| div().child(question.text.clone()));
    drawn = drawn.child(asks(div().flex().flex_col().children(heading).children(title), cx));
    let rows: Vec<AnyElement> = match shown {
        Some(question) => choices(request, call, question, cx),
        None => answered(call, questions, cx),
    };
    drawn.child(div().pt(UNIT * 2.).flex().flex_col().children(rows)).text_color(colors.foreground)
}

/// Over the question: whose it is where it is a task's, then its header where it is alone, or else a tab for each
/// question and one for the review, the answered ticked and the one shown set apart.
fn heading(call: &Call, questions: &[Question], asker: Option<String>, cx: &Context<Request>) -> Option<Div> {
    let colors = Look::global(cx).colors;
    if question::single(questions) {
        let header = questions.first().map(|question| one_line(&question.header));
        let parts: Vec<String> = [asker, header].into_iter().flatten().filter(|part| !part.is_empty()).collect();
        return (!parts.is_empty()).then(|| div().text_color(colors.muted).child(parts.join(" · ")));
    }
    let mut tabs: Vec<(String, bool)> = questions
        .iter()
        .enumerate()
        .map(|(at, question)| {
            let tick = if call.reply(at).is_some() { "✓ " } else { "" };
            (format!("{tick}{}", question::tab_name(at, &one_line(&question.header))), at == call.tab())
        })
        .collect();
    tabs.push((SUBMIT.to_owned(), call.question(questions).is_none()));
    let lead = asker.map(|asker| div().text_color(colors.muted).child(format!("{asker} ·")));
    let tabs = tabs.into_iter().map(|(tab, current)| match current {
        true => div().font_weight(FontWeight::SEMIBOLD).text_color(colors.foreground).child(tab),
        false => div().text_color(colors.muted).child(tab),
    });
    Some(div().flex().flex_wrap().gap(UNIT * 4.).children(lead).children(tabs))
}

/// Each choice, numbered, ticked where the question takes several, its description under it, and last the row of the
/// user's own answer. The row marked is lit in the warning. A click on a row marks it, and on the marked one picks it.
fn choices(request: &Request, call: &Call, question: &Question, cx: &mut Context<Request>) -> Vec<AnyElement> {
    let colors = Look::global(cx).colors;
    let mark = call.mark();
    let picked = call.picked();
    let rows = question::rows(question);
    rows.iter()
        .enumerate()
        .map(|(at, row)| {
            let marked = mark == Some(at);
            let number = div()
                .flex_none()
                .w(UNIT * 6.)
                .text_color(if marked { colors.warning } else { colors.muted })
                .child(format!("{}.", at + 1));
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
            let tick = question.several.then_some(if chosen { TICKED } else { UNTICKED });
            let after = (chosen && !question.several).then_some(PICKED);
            let own_written = *row == Row::Own && call.writing();
            let shown: AnyElement = if own_written {
                line(&request.own, cx).mt(px(0.)).flex_1().into_any_element()
            } else {
                let empty = text.is_empty();
                let words = if *row == Row::Own && empty { OWN_ANSWER.to_owned() } else { text };
                let color = match (marked, *row == Row::Own && empty) {
                    (true, _) => colors.warning,
                    (false, true) => colors.muted,
                    (false, false) => colors.foreground,
                };
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(color)
                    .when(marked, |text| text.font_weight(FontWeight::SEMIBOLD))
                    .child(format!("{}{words}{}", tick.unwrap_or_default(), after.unwrap_or_default()))
                    .into_any_element()
            };
            let first = div().flex().items_center().gap(UNIT * 2.).line_height(LINE).child(number).child(shown);
            let under = (!description.is_empty())
                .then(|| div().pl(UNIT * 8.).text_color(colors.muted).line_height(LINE).child(description));
            div()
                .id(("choice", at))
                .cursor_pointer()
                .child(first)
                .children(under)
                .on_click(cx.listener(move |request, _, window, cx| request.point(at, window, cx)))
                .into_any_element()
        })
        .collect()
}

/// On the review of a call: each question by its header, or its text where it has none, and the answer held for it.
fn answered(call: &Call, questions: &[Question], cx: &Context<Request>) -> Vec<AnyElement> {
    let colors = Look::global(cx).colors;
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
            div()
                .flex()
                .gap(UNIT * 2.)
                .line_height(LINE)
                .child(div().flex_none().text_color(colors.muted).child(format!("{named}:")))
                .child(answer.min_w_0().truncate())
                .into_any_element()
        })
        .collect()
}
