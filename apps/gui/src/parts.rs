//! The parts the look is drawn from: each a thing drawn the same way wherever it shows, made from the sizes, radii and
//! tones of [`crate::look`]. A view calls the part and adds what it holds, its place and what a click on it does; no
//! view draws one by hand, so that the look is changed in one place.
//!
//! - [`icon`] and [`small_icon`]: a line icon, named by its job in [`Icon`]. [`leading`] stands one before words
//!   that may run to several lines.
//! - [`keys`], [`keys_on`] and [`keys_wide`]: a run of keys, each chord in a chip, and how wide the run is drawn.
//! - [`hint`]: a key and what it does, for the shortcuts menu.
//! - [`aside`] and [`aside_wide`]: what is said beside something, small and quiet.
//! - [`pill`] and [`pill_wide`]: a few words in an outline.
//! - [`tag`]: a word that has to be seen, in its tone on a tint of it.
//! - [`button`], [`buttons`] and [`values`]: a button, lit as it stands among those beside it ([`Lit`]): filled where
//!   it is the one Enter takes, quiet where it does nothing as things stand. A row of them, and a row of them that
//!   are a setting's values, the one in force told apart.
//! - [`icon_button`] and [`tip`]: a button that is an icon alone, and what says in words what an icon stands for.
//! - [`choice`] and [`choice_wide`]: a few values that all show, the one in force lit.
//! - [`entry`], [`row`] and [`row_tall`]: what a list is made of, with its tone under the pointer and its fill
//!   where it is set apart ([`Lit`], whose [`Lit::ink`] is what an icon on it is given, and [`Lit::note`] what is
//!   said beside its words): an entry as high as what it holds, laid one thing under another; a row of one line;
//!   and a row that holds more than a line. [`ROW_SIDE`] and [`ROW_WORDS`] say how far in a row sets what it holds,
//!   for what has to stand in line with that.
//! - [`rule`]: a hairline across.
//! - [`meter`]: how much of something is used.
//! - [`counts`]: the lines a change adds and removes.
//! - [`instead`]: what a pane says in place of what it shows.
//! - [`pane`] and [`head`]: a pane's panel, and the row along its top.
//! - [`field`], [`message_field`] and [`comment_field`]: the surface of where typing goes, a line's, the message
//!   box's and a titled comment's, whose [`Edge`] tells that it has the keys as a pane's does. [`ring`] is the soft
//!   ring about one that has them, for what else the keys are on.
//! - [`float`], [`float_head`], [`float_foot`] and [`shade`]: the surface of what floats over the window, the head
//!   and the foot of one, and what dims the window under it.
//! - [`mark`] and [`small_mark`]: how a thread stands.
//! - [`well`]: the surface of what is sunk into a pane, a piece of code or what a command printed.
//! - [`card`], [`card_head`] and [`card_action`]: a block of its own set in what is read, the row along its top that
//!   says what it is, and what that row offers at its end.
//! - [`switch`]: a setting that is on or off.
//!
//! GPUI clips to rectangles, never to a rounded corner, so each rounded part that holds others says beside it what
//! keeps a square corner from showing past its round one.

mod card;
mod choice;
mod counts;
mod field;
mod icon_button;
mod icons;
mod instead;
mod key_label;
mod pane;
mod standing;
mod switch;
mod tag;
mod tip;
mod well;

use crate::look::{self, HAIRLINE, KEY, Look, ROW, SMALL, SMALL_ICON, SMALL_LINE, STROKE, UNIT, round};
use gpui::{
    App, BoxShadow, Context, Div, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, TextRun, Window, div, font, point, px, relative,
};
use lithium_client::limits::filled;
use lithium_client::palette::Tone;

pub use card::{card, card_action, card_head};
pub use choice::{choice, choice_wide};
pub use counts::counts;
pub use field::{comment_field, field, message_field, ring};
pub use icon_button::icon_button;
pub use icons::{Icon, Icons, icon, leading, small_icon};
pub use instead::instead;
pub use key_label::start_key_labels;
pub use pane::{Edge, head, pane, takes_files};
pub use standing::{mark, small_mark};
pub use switch::switch;
pub use tag::tag;
pub use tip::tip;
pub use well::well;

/// A chip's height, the room at each side of its key, the room between two chips of a run, and between a run and
/// what it does.
const CHIP: Pixels = px(18.);
const CHIP_SIDE: Pixels = px(5.);
const CHIP_GAP: Pixels = px(3.);
const HINT_GAP: Pixels = px(6.);

/// The room at each side of a pill's words, and between them and a mark before them.
const PILL_SIDE: Pixels = px(8.);
const PILL_GAP: Pixels = px(6.);

/// A key's chip: one chord, in the keys' face, in a box of its own. On the row the keys are on it is drawn in outline,
/// in the row's own ink, since that row is filled already.
fn key(chord: String, on: Lit, cx: &App) -> Div {
    let look = Look::global(cx);
    let chip = div()
        .flex_none()
        .h(CHIP)
        .px(CHIP_SIDE)
        .flex()
        .items_center()
        .rounded(round::CHIP)
        .border(HAIRLINE)
        .font_family(look.mono.clone())
        .text_size(KEY)
        .line_height(CHIP)
        .child(key_label::KeyLabel(chord.into()));
    match on {
        Lit::Marked => chip.border_color(look.colors.foreground.opacity(0.24)).text_color(look.colors.foreground),
        _ => chip.border_color(look.tones.edge).bg(look.tones.hover).text_color(look.colors.muted),
    }
}

/// A run of chips, one for each chord of keys pressed one after another, as `ctrl+space t` is two.
pub fn keys(chords: &str, cx: &App) -> Div {
    keys_on(chords, Lit::No, cx)
}

/// [`keys`] on a [`row`] lit so.
pub fn keys_on(chords: &str, on: Lit, cx: &App) -> Div {
    let chips = chords.split_whitespace().map(|chord| key(chord.to_owned(), on, cx));
    div().flex_none().flex().items_center().gap(CHIP_GAP).children(chips)
}

/// How wide [`keys`] draws those chords, for what has to fit a line of them to its room.
pub fn keys_wide(chords: &str, window: &Window, cx: &App) -> Pixels {
    let face = font(Look::global(cx).mono.clone());
    let chips = chords.split_whitespace().map(|chord| {
        let run = TextRun { len: chord.len(), font: face.clone(), ..TextRun::default() };
        let drawn = window.text_system().shape_line(chord.to_owned().into(), KEY, &[run], None).width;
        drawn + (CHIP_SIDE + HAIRLINE) * 2.
    });
    let (count, wide) = chips.fold((0_usize, px(0.)), |(count, wide), chip| (count + 1, wide + chip));
    wide + CHIP_GAP * count.saturating_sub(1) as f32
}

/// A key and what it does in the shortcuts menu: its chips, then the words as an [`aside`], which give way
/// where room runs out.
pub fn hint(chords: &str, does: impl Into<SharedString>, cx: &App) -> Div {
    let does = aside(does, cx).min_w_0().truncate();
    div().min_w_0().flex().items_center().gap(HINT_GAP).child(keys(chords, cx)).child(does)
}

/// What is said beside something: of a pane beside its title, of a key beside its chip. Small, in the note tone.
pub fn aside(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_size(SMALL).line_height(SMALL_LINE).text_color(Look::global(cx).tones.note).child(text.into())
}

/// How wide [`aside`] draws those words on one line.
pub fn aside_wide(text: &str, window: &Window, cx: &App) -> Pixels {
    let font = gpui::Font { weight: look::INTERFACE, ..font(Look::global(cx).sans.clone()) };
    let run = TextRun { len: text.len(), font, ..TextRun::default() };
    window.text_system().shape_line(text.to_owned().into(), SMALL, &[run], None).width
}

/// A pill: a few quiet words in an outline, such as how a thread stands. What it holds is added to it, a mark or an
/// icon before its words.
pub fn pill(cx: &App) -> Div {
    let look = Look::global(cx);
    div()
        .flex_none()
        .h(UNIT * 6.)
        .px(PILL_SIDE)
        .flex()
        .items_center()
        .gap(PILL_GAP)
        .rounded(round::ROW)
        .border(HAIRLINE)
        .border_color(look.tones.line)
        .text_size(SMALL)
        .text_color(look.colors.muted)
        .whitespace_nowrap()
}

/// How wide [`pill`] draws those words, behind a small mark or icon where it is `marked`.
pub fn pill_wide(words: &str, marked: bool, window: &Window, cx: &App) -> Pixels {
    let mark = if marked { SMALL_ICON + PILL_GAP } else { px(0.) };
    aside_wide(words, window, cx) + mark + (PILL_SIDE + HAIRLINE) * 2.
}

/// The room at each side of a button's label.
const BUTTON_SIDE: Pixels = px(10.);

/// The width of a quiet text-only [`button`].
pub fn button_wide(words: &str, window: &Window, cx: &App) -> Pixels {
    aside_wide(words, window, cx) + (BUTTON_SIDE + HAIRLINE) * 2.
}

/// How strongly the button of a value in force is filled, of the fill of the one Enter takes.
const IN_FORCE: f32 = 0.5;

/// A button, lit as it stands among those beside it. The one Enter takes ([`Lit::Marked`], or a plain `true`) is
/// filled in the accent. The value in force ([`Lit::Chosen`]) is filled half as strongly, so that where the keys are
/// on another it tells from that one and from the rest. Any other is outlined and quiet until the pointer is on it,
/// and one that does nothing as things stand ([`Lit::Off`]) is outlined with its words quiet, unmoved by the pointer.
/// Its label is added to it, and an icon before that where it has one, in the color of its words: the note tone on one
/// that does nothing.
pub fn button(lit: impl Into<Lit>, cx: &App) -> Div {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let button = div()
        .flex_none()
        .h(UNIT * 6.5)
        .px(BUTTON_SIDE)
        .flex()
        .items_center()
        .gap(UNIT)
        .rounded(round::ROW)
        .border(HAIRLINE)
        .text_size(SMALL)
        .whitespace_nowrap();
    let ink = colors.foreground;
    let button = button.font_weight(look::INTERFACE);
    let button = match lit.into() {
        Lit::Marked => button.border_color(colors.fill).bg(colors.fill).text_color(colors.on_fill),
        // Its edge is left clear, since a second coat of a thinned fill would show as a line about it.
        Lit::Chosen => button.border_color(gpui::transparent_black()).bg(colors.fill.opacity(IN_FORCE)).text_color(ink),
        Lit::No => button.border_color(tones.edge).text_color(ink).hover(|button| button.bg(tones.hover)),
        Lit::Off => return button.border_color(tones.line).text_color(tones.note),
    };
    button.cursor_pointer()
}

/// A [`button`] for each choice, side by side, the one `taken` filled. A click on one tells `clicked` which, counted
/// from the first.
pub fn buttons<V: 'static>(
    labels: impl IntoIterator<Item = impl Into<SharedString>>,
    taken: Option<usize>,
    clicked: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Div {
    values(labels, taken, None, clicked, cx)
}

/// [`buttons`] that are a setting's values: the one `in_force`, if any is, is told apart where the keys are on
/// another.
pub fn values<V: 'static>(
    labels: impl IntoIterator<Item = impl Into<SharedString>>,
    taken: Option<usize>,
    in_force: Option<usize>,
    clicked: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Div {
    let buttons: Vec<Stateful<Div>> = labels
        .into_iter()
        .enumerate()
        .map(|(at, label)| {
            let clicked = clicked.clone();
            let lit = match () {
                () if taken == Some(at) => Lit::Marked,
                () if in_force == Some(at) => Lit::Chosen,
                () => Lit::No,
            };
            button(lit, cx)
                .child(label.into())
                .id(("button", at))
                .on_click(cx.listener(move |view, _, window, cx| clicked(view, at, window, cx)))
        })
        .collect();
    div().flex().flex_wrap().gap(UNIT * 2.).children(buttons)
}

/// How a row stands among the rows of its list, or a button among those beside it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lit {
    /// As the rest.
    No,
    /// The one open or in force: the thread on the page, the file shown, the value a setting has.
    Chosen,
    /// The one the keys are on, which Enter takes.
    Marked,
    /// One that does nothing as things stand: quiet, and unmoved by the pointer.
    Off,
}

/// Of a button that is told only whether it is the one Enter takes.
impl From<bool> for Lit {
    fn from(taken: bool) -> Self {
        if taken { Lit::Marked } else { Lit::No }
    }
}

impl Lit {
    /// What the words of a row lit so are drawn in, for an icon on it: a drawing takes no color from what it stands
    /// in, so the row cannot give it one.
    pub fn ink(self, cx: &App) -> Hsla {
        let look = Look::global(cx);
        match self {
            Lit::No => look.tones.rest,
            Lit::Chosen | Lit::Marked => look.colors.foreground,
            Lit::Off => look.tones.note,
        }
    }

    /// What is said beside the words of a row lit so, quieter than they are: a note, and on the fill of the row the
    /// keys are on the tone that still reads there.
    pub fn note(self, cx: &App) -> Hsla {
        let look = Look::global(cx);
        match self {
            Lit::Marked => look.colors.muted,
            Lit::No | Lit::Chosen | Lit::Off => look.tones.note,
        }
    }
}

/// The room at each side of a [`row`] or an [`entry`], and between two things a row holds.
pub const ROW_SIDE: Pixels = px(8.);
const ROW_GAP: Pixels = px(8.);
/// How far in from a [`row`]'s edge its words stand where an icon leads it: its side, the icon, and the gap after.
pub const ROW_WORDS: Pixels = px(32.);

/// A row of a list: its height, its rounding and the room at its sides, its words in the tone of a row at rest and
/// its ground lit under the pointer; set apart, its words in the foreground on a fill. It lays what it holds in a
/// line, an icon's gap apart.
pub fn row(lit: Lit, cx: &App) -> Div {
    entry(lit, cx).h(ROW).flex().items_center().gap(ROW_GAP)
}

/// An entry of a list that takes more than a line: a [`row`]'s rounding, the room at its sides, its words and its
/// ground, as high as what it holds, which it lays one under another.
pub fn entry(lit: Lit, cx: &App) -> Div {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let entry = div().px(ROW_SIDE).rounded(round::ROW).text_color(lit.ink(cx));
    match lit {
        Lit::No => entry.hover(|entry| entry.bg(tones.hover)),
        Lit::Chosen => entry.bg(tones.chosen),
        Lit::Marked => entry.bg(colors.highlight),
        Lit::Off => entry,
    }
}

/// A [`row`] that holds more than a line, as a choice with what is said of it under its name: as high as what it
/// holds, which starts at its top, where a row of one line would have it.
pub fn row_tall(lit: Lit, cx: &App) -> Div {
    row(lit, cx).h_auto().min_h(ROW).py((ROW - look::LINE) / 2.).items_start()
}

/// A hairline across, between two things one above the other.
pub fn rule(cx: &App) -> Div {
    div().flex_none().h(HAIRLINE).bg(Look::global(cx).tones.line)
}

/// A window `percent` used, as long as it is given room for: the part used over the track, in the accent until its
/// tone tells of something, that it is nearly spent or spent, and then in that tone. The accent as a line's, not an
/// area's: a bar this thin has to show against its track, which the pale fill of light mode does not.
pub fn meter(percent: u8, used: Tone, cx: &App) -> Div {
    let look = Look::global(cx);
    // In hundredths of the meter, any use at all showing.
    let share = filled(100, percent) as f32 / 100.;
    let round = STROKE / 2.;
    let ink = match used {
        Tone::Muted => look.colors.accent,
        told => look::tone(told, cx),
    };
    let track = div().h(STROKE).w_full().rounded(round).bg(look.tones.meter_track);
    track.child(div().h_full().w(relative(share)).rounded(round).bg(ink))
}

/// The surface of what floats over the window: a menu, a list, a confirmation. Its own tone, an edge that shows on
/// any ground, the roundest corners of the look, and the one shadow the look has.
///
/// It stands on whatever is under it, so nothing covers its corners for it. What it holds keeps inside them by
/// standing clear of its edge: give it padding, as its rows and their rounding need anyway, and let what scrolls
/// scroll in a box of its own inside that padding, never the surface itself. What runs edge to edge is its head and
/// its foot, which [`float_head`] and [`float_foot`] round to match.
pub fn float(cx: &App) -> Div {
    let tones = Look::global(cx).tones;
    let (wide, close) = (tones.wide_shadow, tones.close_shadow);
    let cast = |color, down: f32, blur: f32| BoxShadow {
        color,
        offset: point(px(0.), px(down)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    };
    div()
        .rounded(round::FLOAT)
        .border(HAIRLINE)
        .border_color(tones.edge)
        .bg(tones.float)
        .shadow(vec![cast(wide, 28., 72.), cast(close, 4., 14.)])
}

/// The head of a [`float`], where it is titled: the float's margin at its sides, clear of its top edge, and its upper
/// corners rounded to lie inside the float's own, a hairline in from them, as [`float_foot`]'s lower ones are. A
/// ground it is given along the float's top so shows no square corner.
pub fn float_head() -> Div {
    div().flex_none().px(look::MARGIN).pt(UNIT * 3.).rounded_t(round::FLOAT - HAIRLINE)
}

/// The shortcut menu's footer sits inside the panel's rounded corners.
pub fn float_foot(cx: &App) -> Div {
    let tones = Look::global(cx).tones;
    div()
        .flex_none()
        .px(look::MARGIN)
        .py(UNIT * 2.5)
        .border_t(HAIRLINE)
        .border_color(tones.line)
        .bg(tones.hover)
        .rounded_b(round::FLOAT - HAIRLINE)
}

/// The shade blocks clicks on the window beneath it. The whole panel, including its empty space, blocks clicks
/// on the shade.
pub fn shade(id: &'static str, panel: impl IntoElement + InteractiveElement, cx: &App) -> Stateful<Div> {
    let scrim = Look::global(cx).tones.scrim;
    div().id(id).occlude().absolute().inset_0().bg(scrim).flex().justify_center().items_start().child(panel.occlude())
}

/// Scrolls `scroll` vertically by `by`: down where positive, up where negative, clamped to its range.
pub fn scroll_by(scroll: &ScrollHandle, by: Pixels) {
    let (offset, most) = (scroll.offset(), scroll.max_offset());
    scroll.set_offset(point(offset.x, (offset.y - by).clamp(-most.y, px(0.))));
}
