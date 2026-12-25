//! The keys line: the keys of what has the keys, each as its view names it, laid where that view is, as the terminal
//! interface lays them. The projects column names its keys inside itself, at its foot, over as many lines as they take;
//! a dialog, or the confirmation, in a footer of its panel, the same; a page, the thread's or a side chat's, on one line
//! at the foot of its pane, under the message box, the least useful giving way, and the details column on the thread's;
//! and any other pane beside the thread its own, at its own foot, whether or not it has the keys, as the terminal's do.
//! How hints are broken over lines or fitted to one is the client library's, [`line`]; a click on the hint of a command
//! runs it, as its key would.

use super::{Shell, confirming};
use crate::keys::{self, Column, DialogKind, Hint, Layer};
use crate::look::{HAIRLINE, LINE, Look, MARGIN, SMALL, UNIT};
use crate::preferences;
use crate::shown::PaneOf;
use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, Pixels, StatefulInteractiveElement,
    Styled, TextRun, Window, canvas, div, font, px,
};
use lithium_client::keys::line;
use lithium_client::panes::Pane;
use lithium_client::panes::layout::Area;
use std::collections::HashMap;

/// Between two hints on a line.
const GAP: Pixels = px(16.);

/// Where the keys of what has the keys are named.
#[derive(PartialEq, Eq)]
enum Named {
    Column,
    Dialog,
    /// On the thread's page's line, for that page or the details column.
    Page,
    /// In the pane beside the thread that has them.
    Beside(PaneOf),
}

impl Shell {
    fn named(&self, cx: &App) -> Named {
        if self.confirming.is_some() {
            return Named::Dialog;
        }
        match self.stack(cx).keys() {
            Layer::Dialog(_) => Named::Dialog,
            Layer::Column(Column::Threads) => Named::Column,
            Layer::Pane(pane) => Named::Beside(pane),
            Layer::Column(Column::Details) | Layer::Page(_) => Named::Page,
        }
    }

    /// The hints of what has the keys, a view's own action with a place under the leader named by that place.
    fn hints_now(&self, cx: &App) -> Vec<Hint> {
        let hints = match &self.confirming {
            Some(asking) => confirming::hints(asking),
            None => self.keyed(cx).map(|feature| feature.hints(cx)).unwrap_or_default(),
        };
        line::named(hints, &keys::bindings(cx))
    }

    /// What the pane names at its foot. One that shows a page, the thread's or a side chat's, keeps a line for its keys,
    /// inside the lane the message box is in and empty while something else has them. The details column's are named on
    /// the thread's, or in the one pane shown where that is not (`footed`). Any other pane names its view's keys, as
    /// many lines as they take.
    pub(super) fn pane_keys(
        &self,
        pane: Pane,
        footed: bool,
        area: &Area,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let wide = px(f32::from(area.width));
        let named = self.named(cx);
        let (line, here) = match pane {
            _ if footed && named == Named::Page => (true, true),
            Pane::Thread => (footed, false),
            Pane::Companion(companion) => (self.shows_page(pane, cx), named == Named::Beside(companion)),
        };
        if line {
            let room = preferences::lane_within(wide - MARGIN * 4., cx);
            let hints = if here { self.hints_now(cx) } else { Vec::new() };
            let kept: Vec<&Hint> = line::fitting(&hints, whole(room), measure(&hints, window, cx));
            let line = div().w_full().max_w(room).h(LINE).child(self.drawn(&[kept], None, cx));
            let foot = div().w_full().flex_none().flex().justify_center().px(MARGIN * 2.).pb(MARGIN);
            return Some(foot.child(line).into_any_element());
        }
        let Pane::Companion(companion) = pane else { return None };
        let hints = line::named(self.workspace.view(companion)?.hints(cx), &keys::bindings(cx));
        if hints.is_empty() {
            return None;
        }
        let hints = line::row(&hints, &keys::bindings(cx));
        let lines = line::wrapped(&hints, whole(wide - UNIT * 4.), measure(&hints, window, cx));
        // Its last line as far from the pane's foot as the thread's, so that two panes side by side name theirs level.
        let foot = div().flex_none().px(UNIT * 2.).pt(UNIT * 2.).pb(MARGIN);
        Some(foot.child(self.drawn(&lines, Some(pane), cx)).into_any_element())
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
        let footer = div().w_0().min_w_full().flex_none().px(MARGIN).py(UNIT * 2.).child(lines);
        if self.covers() {
            return Some(footer.bg(colors.background));
        }
        let footer = footer.bg(colors.surface).border_color(colors.border);
        Some(footer.border_l(HAIRLINE).border_r(HAIRLINE).border_b(HAIRLINE))
    }

    /// The panel shown over everything, with its keys under it. How wide it was drawn is kept, for the keys to be
    /// broken to next time.
    pub(super) fn with_keys(&self, panel: AnyElement, window: &Window, cx: &mut Context<Self>) -> Div {
        let shell = cx.entity().downgrade();
        // GPUI does not hear a notice to draw again while it draws, so it is sent once it is done.
        let measured = canvas(
            move |bounds, window, cx| {
                _ = shell.update(cx, |shell, cx| {
                    if shell.dialog_wide != bounds.size.width {
                        shell.dialog_wide = bounds.size.width;
                        cx.defer_in(window, |_, _, cx| cx.notify());
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        // No wider than the window, so that a dialog narrows with it as the terminal's does.
        let framed = div().relative().max_w_full().flex().flex_col().child(measured);
        let framed = match self.covers() {
            true => framed.size_full().child(div().flex_1().min_h_0().child(panel)),
            false if self.confirming.as_ref().is_some_and(|c| c.reviewing_updates()) => {
                framed.max_h_full().child(panel)
            }
            false => framed.child(panel),
        };
        framed.children(self.dialog_keys(window, cx))
    }

    /// Whether what is over everything covers the whole window, as a picture shown large does, and the terminal's.
    pub(super) fn covers(&self) -> bool {
        self.dialog == Some(DialogKind::Large) && self.confirming.is_none()
    }

    /// Whether the keys are those of a question the user answers, or of the keys view itself, which the key to the
    /// keys view does not follow, as in the terminal interface.
    fn asks(&self, cx: &App) -> bool {
        self.confirming.is_some() || self.dialog == Some(DialogKind::Keys) || self.list_asks(cx)
    }

    /// Broken over as few lines as hold them in `room`, with the key to the keys view after them where it follows.
    fn wrapped(&self, room: Pixels, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let hints = self.hints_now(cx);
        let hints = if self.asks(cx) { hints } else { line::row(&hints, &keys::bindings(cx)) };
        if hints.is_empty() {
            return None;
        }
        let lines = line::wrapped(&hints, whole(room), measure(&hints, window, cx));
        Some(self.drawn(&lines, None, cx))
    }

    /// The hints, a line each. A click on one beside the thread gives that pane the keys first, for its command to
    /// run there.
    fn drawn(&self, lines: &[Vec<&Hint>], pane: Option<Pane>, cx: &mut Context<Self>) -> Div {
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
                        if let Some(pane) = pane {
                            shell.keys_to(pane, window, cx);
                        }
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
