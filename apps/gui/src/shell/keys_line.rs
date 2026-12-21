//! The keys line: the keys of what has the keys, each as its view names it, laid where that view is, as the terminal
//! interface lays them. The projects column names its keys inside itself, at its foot, over as many lines as they take;
//! a dialog, or the confirmation, in a footer of its panel, the same; and the page, the details column and a pane on
//! the line under the panes, under the pane they are for, on one line, the least useful giving way. How hints are
//! broken over lines or fitted to one is the client library's, [`line`]; a click on the hint of a command runs it, as
//! its key would.

use super::{Shell, confirming};
use crate::feature::Place;
use crate::keys::{self, Column, DialogKind, Hint, Layer};
use crate::look::{HAIRLINE, LANE, LINE, Look, MARGIN, SMALL, UNIT};
use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, Pixels, StatefulInteractiveElement,
    Styled, TextRun, Window, canvas, div, font, prelude::FluentBuilder as _, px,
};
use lithium_client::keys::line;
use lithium_client::panes::Pane;
use std::collections::HashMap;

/// Between two hints on a line.
const GAP: Pixels = px(16.);

/// Where the keys of what has the keys are named.
enum Named {
    Column,
    Dialog,
    Under(Pane),
}

impl Shell {
    fn named(&self, cx: &App) -> Named {
        if self.confirming.is_some() {
            return Named::Dialog;
        }
        match self.stack(cx).keys() {
            Layer::Dialog(_) => Named::Dialog,
            Layer::Column(Column::Threads) => Named::Column,
            Layer::Pane(pane) => Named::Under(Pane::Companion(pane)),
            Layer::Column(Column::Details) | Layer::Page(_) => Named::Under(Pane::Thread),
        }
    }

    fn hints_now(&self, cx: &App) -> Vec<Hint> {
        match &self.confirming {
            Some(_) => confirming::hints(),
            None => self.keyed(cx).map(|feature| feature.hints(cx)).unwrap_or_default(),
        }
    }

    /// The line under the panes, the height the panes leave it whether or not it names anything: under the thread's
    /// pane from the left edge of its lane, where the message box is, and under a pane beside it from the edge its bar
    /// names it from.
    pub(super) fn keys_line(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let foot = div().relative().w_full().h(LINE).mb(MARGIN).flex_none();
        let Named::Under(pane) = self.named(cx) else { return foot };
        let laid = self.laid(window, cx);
        // Where the pane is not shown, as the thread's is not while another shows alone, under what is.
        let shown = laid.panes.iter().find(|(shown, _)| *shown == pane).or(laid.panes.first());
        let Some(&(shown, area)) = shown else { return foot };
        let wide = px(f32::from(area.width));
        let (inset, room) = match shown {
            Pane::Thread => (MARGIN * 2., (wide - MARGIN * 4.).min(LANE)),
            Pane::Companion(_) => (UNIT * 2., wide - UNIT * 4.),
        };
        let hints = self.hints_now(cx);
        let kept: Vec<Hint> =
            line::fitting(&hints, whole(room), measure(&hints, window, cx)).into_iter().cloned().collect();
        let line = div().w_full().max_w(room).child(self.drawn(&[kept.iter().collect()], cx));
        let under = div().absolute().top_0().left(px(f32::from(area.x))).w(wide).flex().px(inset);
        foot.child(under.when(shown == Pane::Thread, |under| under.justify_center()).child(line))
    }

    /// The projects column's keys, under what it shows, while it has them.
    pub(super) fn column_keys(&self, wide: Pixels, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let Named::Column = self.named(cx) else { return None };
        let lines = self.wrapped(wide - MARGIN * 2., window, cx)?;
        Some(div().px(MARGIN).pb(MARGIN).child(lines))
    }

    /// The dialog's keys, in a footer joined to the foot of its panel, as wide as the panel was last drawn.
    pub(super) fn dialog_keys(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let Named::Dialog = self.named(cx) else { return None };
        let lines = self.wrapped(self.dialog_wide - MARGIN * 2. - HAIRLINE * 2., window, cx)?;
        let colors = Look::global(cx).colors;
        // As wide as the panel, which alone sets how wide the two are.
        let footer = div().w_0().min_w_full().px(MARGIN).py(UNIT * 2.).bg(colors.surface).border_color(colors.border);
        Some(footer.border_l(HAIRLINE).border_r(HAIRLINE).border_b(HAIRLINE).child(lines))
    }

    /// The panel shown over everything, with its keys under it. How wide it was drawn is kept, for the keys to be
    /// broken to next time.
    pub(super) fn with_keys(&self, panel: AnyElement, window: &Window, cx: &mut Context<Self>) -> Div {
        let shell = cx.entity().downgrade();
        let measured = canvas(
            move |bounds, _, cx| {
                _ = shell.update(cx, |shell, cx| {
                    if shell.dialog_wide != bounds.size.width {
                        shell.dialog_wide = bounds.size.width;
                        cx.notify();
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        div().relative().flex().flex_col().child(measured).child(panel).children(self.dialog_keys(window, cx))
    }

    /// Whether the keys are those of a question the user answers, or of the keys view itself, which the key to the
    /// keys view does not follow, as in the terminal interface.
    fn asks(&self, cx: &App) -> bool {
        let list_asks = || self.features.at(Place::Threads).is_some_and(|list| list.key_state(cx).asking);
        self.confirming.is_some() || self.dialog == Some(DialogKind::Keys) || list_asks()
    }

    /// Broken over as few lines as hold them in `room`, with the key to the keys view after them where it follows.
    fn wrapped(&self, room: Pixels, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let hints = self.hints_now(cx);
        let hints = if self.asks(cx) { hints } else { line::row(&hints, &keys::bindings(cx)) };
        if hints.is_empty() {
            return None;
        }
        let lines = line::wrapped(&hints, whole(room), measure(&hints, window, cx));
        Some(self.drawn(&lines, cx))
    }

    fn drawn(&self, lines: &[Vec<&Hint>], cx: &mut Context<Self>) -> Div {
        let look = Look::global(cx);
        let (colors, mono) = (look.colors, look.mono.clone());
        let mut at = 0_usize;
        let mut shown = Vec::with_capacity(lines.len());
        for named in lines {
            let mut row = div().h(LINE).flex().items_center().gap(GAP).overflow_hidden();
            for hint in named {
                let key = div()
                    .flex_none()
                    .font_family(mono.clone())
                    .text_color(colors.foreground)
                    .child(hint.key.to_string());
                let part = div()
                    .id(("hint", at))
                    .min_w_0()
                    .flex()
                    .gap(UNIT)
                    .child(key)
                    .child(div().truncate().child(hint.does));
                at += 1;
                row = row.child(match hint.command {
                    Some(command) => part.cursor_pointer().on_click(cx.listener(move |shell, _, window, cx| {
                        if shell.works(command, window, cx) {
                            shell.run(command, window, cx);
                        }
                    })),
                    None => part,
                });
            }
            shown.push(row);
        }
        div().flex().flex_col().text_size(SMALL).text_color(colors.muted).children(shown)
    }
}

/// How wide a run of the hints is drawn, the gaps between them included, in whole pixels.
fn measure<'a>(hints: &'a [Hint], window: &Window, cx: &App) -> impl Fn(&[&Hint]) -> usize + use<'a> {
    let look = Look::global(cx);
    let width = |text: &str, family: &gpui::SharedString| {
        let run = TextRun { len: text.len(), font: font(family.clone()), ..TextRun::default() };
        window.text_system().shape_line(text.to_owned().into(), SMALL, &[run], None).width
    };
    let widths: HashMap<(&str, &str), Pixels> = hints
        .iter()
        .map(|hint| {
            ((hint.key.as_ref(), hint.does), width(&hint.key, &look.mono) + UNIT + width(hint.does, &look.sans))
        })
        .collect();
    move |named: &[&Hint]| {
        let gaps = GAP * named.len().saturating_sub(1) as f32;
        let drawn = named.iter().map(|hint| widths.get(&(hint.key.as_ref(), hint.does)).copied().unwrap_or_default());
        whole(drawn.fold(gaps, |sum, wide| sum + wide).ceil())
    }
}

fn whole(pixels: Pixels) -> usize {
    f32::from(pixels).max(0.) as usize
}
