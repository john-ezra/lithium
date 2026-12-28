//! How the app looks: Lithium's palette, which the client library works out from the theme the user chose, in GPUI's
//! colors; the tones the look steps from that palette; the app's faces; and the sizes and radii everything is set in.
//! Views read it from the [`Look`] global where they draw and keep no copy, since it changes while the app runs: with
//! the desktop's light or dark appearance, and with Omarchy's theme where the user chose it. What is drawn the same
//! way wherever it shows, a row, a key's chip, a pane's panel, is drawn from these in [`crate::parts`].
//!
//! The look is opaque, dense and quiet. The window is one base tone, which the columns stand on with no fill and no
//! line; each pane is a panel set into it. Things are told apart by a hairline or a step of tone, and only what floats
//! over the window casts a shadow.
//!
//! The parts of `gpui-component` the app uses (its text input, Markdown and diff views) draw in that kit's own theme,
//! which is set here from the same palette, so that they look Lithium's and not the kit's.

use crate::Places;
use crate::fonts;
use crate::preferences;
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    App, Div, FontFeatures, FontWeight, Global, Hsla, ParentElement, Pixels, Rgba, SharedString, Styled,
    WindowAppearance, div, px,
};
use lithium_client::palette::{Mode, Palette, Rgb, Tone, code_style};
use lithium_client::theme::{self, ThemeChoice};
use std::sync::Arc;

/// The size the chrome is set in: lists, bars, headings and dialogs.
pub const TEXT: Pixels = px(13.);
/// Lines of the chrome's text stand this far apart.
pub const LINE: Pixels = px(20.);
/// The size a conversation is read at and a message is written at, a step over [`TEXT`], and how far apart its lines
/// stand.
pub const READING: Pixels = px(14.);
pub const READING_LINE: Pixels = px(22.);
/// Notes and labels: the keys line, what is said beside a title, the words in a pill. One step under [`TEXT`], and
/// how far apart its lines stand.
pub const SMALL: Pixels = px(12.);
pub const SMALL_LINE: Pixels = px(18.);
/// Monospace text: a diff, a terminal's screen. Under [`TEXT`], since monospace reads the larger at one size.
pub const CODE: Pixels = px(12.);
/// Code where a conversation is read, under [`READING`] as [`CODE`] is under [`TEXT`].
pub const READING_CODE: Pixels = px(12.5);
/// Monospace in a note: a path, a count, a commit. Under [`SMALL`] in the same way.
pub const SMALL_CODE: Pixels = px(11.5);
/// What is typed at the top of what floats, to find something in it.
pub const FINDING: Pixels = px(15.);
/// The one large line of a page that has nothing said on it yet, which asks what to say, and how far apart its lines
/// stand.
pub const HEADLINE: Pixels = px(18.);
pub const HEADLINE_LINE: Pixels = px(26.);
/// A key in its chip.
pub const KEY: Pixels = px(11.);
/// The weight that sets text apart from what is around it: a title, a heading, the chosen row. The face has no
/// heavier weight than [`STRONG`], so nothing is set bolder than that.
pub const EMPHASIS: FontWeight = FontWeight::MEDIUM;
/// The weight of words on a fill, which have to carry against it: a button's label.
pub const STRONG: FontWeight = FontWeight::SEMIBOLD;
/// The unit every space is counted in.
pub const UNIT: Pixels = px(4.);
/// A column's margin, and the page's.
pub const MARGIN: Pixels = px(16.);
/// The room at each side of what stands in the lane a conversation is read in: a message's words in its block, a
/// reply, a step's row.
pub const INSET: Pixels = px(14.);
/// A hairline: the edge of a panel, a rule between two things.
pub const HAIRLINE: Pixels = px(1.);
/// A meter's thickness, and that of a line drawn as one.
pub const STROKE: Pixels = px(3.);
/// How high a row of a list is.
pub const ROW: Pixels = px(28.);
/// How high a line of the details column is, closer than a list's [`ROW`]: it is read more than it is chosen from.
pub const DETAIL: Pixels = px(24.);
/// How high a row is where a dialog lists what to choose from: a step over [`ROW`], since each is read before it is
/// taken.
pub const CHOICE: Pixels = px(32.);
/// How high the row along the top of a pane is.
pub const HEAD: Pixels = px(44.);
/// How high the row along the top of a card is.
pub const CARD_HEAD: Pixels = px(32.);
/// An icon's side, and that of one set small beside small text.
pub const ICON: Pixels = px(16.);
pub const SMALL_ICON: Pixels = px(14.);
/// The most a line of the page runs: about ninety characters, as the terminal interface's lane of a hundred columns holds
/// within its margins.
pub const LANE: Pixels = px(760.);
/// How readily what is said beside a name gives way to the name where the two do not fit a line: its share of
/// what the two give up, to the name's one.
pub const GIVES_WAY: f32 = 1000.;

/// How round a corner is, by what it is the corner of. Nothing is rounder than what floats.
pub mod round {
    use gpui::{Pixels, px};

    /// A key's chip.
    pub const CHIP: Pixels = px(4.);
    /// A row, a button and a pill.
    pub const ROW: Pixels = px(6.);
    /// A block set in what is read: a message, a card, a piece of code.
    pub const BLOCK: Pixels = px(8.);
    /// A pane's panel, and what is as large within one.
    pub const PANE: Pixels = px(10.);
    /// What floats over the window: a menu, a list, a confirmation.
    pub const FLOAT: Pixels = px(12.);
}

/// The palette in GPUI's colors, each named by its job, as [`Palette`] names them.
#[derive(Clone, Copy)]
pub struct Colors {
    pub background: Hsla,
    pub surface: Hsla,
    pub foreground: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    pub fill: Hsla,
    pub on_fill: Hsla,
    pub border: Hsla,
    pub selection: Hsla,
    pub highlight: Hsla,
    pub raised: Hsla,
    pub track: Hsla,
    pub thumb: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub error: Hsla,
}

/// The tones the look steps from the palette in force. None is a new hue: each is the background, the text or the
/// accent, mixed into another or thinned, so that all of them follow light and dark and a theme as the palette does.
/// One that is thinned shows what is under it, and so reads on any ground.
#[derive(Clone, Copy)]
pub struct Tones {
    /// The window, which the columns stand on.
    pub base: Hsla,
    /// A pane's panel.
    pub pane: Hsla,
    /// What is sunk into a pane: a piece of code, a terminal's screen.
    pub well: Hsla,
    /// Where typing goes, and what the user wrote.
    pub field: Hsla,
    /// The message box.
    pub message_box: Hsla,
    /// What floats over the window.
    pub float: Hsla,
    /// A hairline.
    pub line: Hsla,
    /// A hairline that has to be seen: the edge of a chip, and of what floats.
    pub edge: Hsla,
    /// A row under the pointer, and the ground of a key's chip.
    pub hover: Hsla,
    /// The row that is open or in force, as against the one the keys are on, which is the palette's highlight. The
    /// ground of code in a line of text.
    pub chosen: Hsla,
    /// A meter's track, under the part of it that is used.
    pub meter_track: Hsla,
    /// The edge of what has the keys.
    pub keyed: Hsla,
    /// The glow outside that edge, around what is typed into, and around a picture the keys are on.
    pub glow: Hsla,
    /// A row's words at rest, a step back from the foreground that the chosen row is drawn in.
    pub rest: Hsla,
    /// A note: what is said beside a title, what a key does. A step back from the palette's muted, which labels are in.
    pub note: Hsla,
    /// Under a line of a diff that was added, and under one that was removed.
    pub added: Hsla,
    pub removed: Hsla,
    /// Under what changed within such a line, a step stronger, over the line's own tone.
    pub added_within: Hsla,
    pub removed_within: Hsla,
    /// Under what Find found, where it reads. The match stepped to is on the palette's warning itself.
    pub found: Hsla,
    /// Over the window, under what floats.
    pub scrim: Hsla,
    /// The shadow of what floats, the wide one and the close one.
    pub shadow: [Hsla; 2],
}

impl Tones {
    /// Light takes the darker of the two grounds for the window, so that a pane is the lighter one in both.
    fn of(palette: &Palette) -> Self {
        let (ground, ink) = (palette.background, palette.foreground);
        let into = |from: Rgb, by: f32| hsla(ground.mixed(from, by));
        let thin = |color: Rgb, alpha: f32| hsla(color).opacity(alpha);
        match palette.mode {
            Mode::Dark => Self {
                base: hsla(ground),
                pane: into(ink, 0.035),
                well: hsla(ground),
                field: into(ink, 0.065),
                message_box: into(ink, 0.065),
                float: into(ink, 0.07),
                line: thin(ink, 0.09),
                edge: thin(ink, 0.16),
                hover: thin(ink, 0.05),
                chosen: thin(ink, 0.09),
                meter_track: thin(ink, 0.09),
                keyed: thin(palette.accent, 0.62),
                glow: thin(palette.accent, 0.13),
                rest: into(ink, 0.88),
                note: into(palette.muted, 0.68),
                added: thin(palette.success, 0.11),
                removed: thin(palette.error, 0.11),
                added_within: thin(palette.success, 0.2),
                removed_within: thin(palette.error, 0.22),
                found: thin(palette.warning, 0.3),
                scrim: thin(ground, 0.58),
                shadow: [gpui::black().opacity(0.6), gpui::black().opacity(0.45)],
            },
            Mode::Light => Self {
                base: into(ink, 0.06),
                pane: hsla(ground),
                well: into(ink, 0.035),
                field: into(ink, 0.035),
                message_box: hsla(ground),
                float: hsla(ground),
                line: thin(ink, 0.12),
                edge: thin(ink, 0.2),
                hover: thin(ink, 0.05),
                chosen: thin(ink, 0.09),
                meter_track: thin(ink, 0.13),
                keyed: thin(palette.accent, 0.72),
                glow: thin(palette.accent, 0.08),
                rest: into(ink, 0.9),
                note: into(palette.muted, 0.76),
                added: thin(palette.success, 0.13),
                removed: thin(palette.error, 0.11),
                added_within: thin(palette.success, 0.2),
                removed_within: thin(palette.error, 0.16),
                found: thin(palette.warning, 0.3),
                scrim: thin(ink, 0.22),
                shadow: [thin(ink, 0.22), thin(ink, 0.12)],
            },
        }
    }
}

pub struct Look {
    pub colors: Colors,
    pub tones: Tones,
    pub palette: Palette,
    pub sans: SharedString,
    pub mono: SharedString,
    chosen: theme::Look,
}

impl Global for Look {}

pub fn hsla(color: Rgb) -> Hsla {
    Rgba { r: f32::from(color.r) / 255., g: f32::from(color.g) / 255., b: f32::from(color.b) / 255., a: 1. }.into()
}

impl Colors {
    fn of(palette: &Palette) -> Self {
        Self {
            background: hsla(palette.background),
            surface: hsla(palette.surface),
            foreground: hsla(palette.foreground),
            muted: hsla(palette.muted),
            accent: hsla(palette.accent),
            fill: hsla(palette.fill),
            on_fill: hsla(palette.on_fill),
            border: hsla(palette.border),
            selection: hsla(palette.selection),
            highlight: hsla(palette.highlight),
            raised: hsla(palette.raised),
            track: hsla(palette.track),
            thumb: hsla(palette.thumb),
            success: hsla(palette.success),
            warning: hsla(palette.warning),
            error: hsla(palette.error),
        }
    }
}

fn mode(appearance: WindowAppearance) -> Mode {
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => Mode::Light,
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Mode::Dark,
    }
}

impl Look {
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// The theme chosen, and those offered.
    pub fn theme(&self) -> (ThemeChoice, Vec<ThemeChoice>) {
        (self.chosen.choice(), self.chosen.offered())
    }
}

/// Match the native window edges on macOS. Clearing the override resumes system appearance notifications.
fn window_appearance(choice: ThemeChoice, cx: &App) -> Mode {
    cx.set_window_appearance(match choice {
        ThemeChoice::Fixed(Mode::Light) => Some(WindowAppearance::Light),
        ThemeChoice::Fixed(Mode::Dark) => Some(WindowAppearance::Dark),
        ThemeChoice::System | ThemeChoice::Omarchy => None,
    });
    mode(cx.window_appearance())
}

/// Reads the choice kept in the state directory, sets the look from it, and follows what changes it.
pub fn start(places: &Places, cx: &mut App) {
    let chosen = theme::Look::new(theme::Display::Desktop, places.state.as_deref(), places.home.as_deref());
    let faces = fonts::start(cx);
    let palette = chosen.palette(window_appearance(chosen.choice(), cx));
    let (colors, tones) = (Colors::of(&palette), Tones::of(&palette));
    kit(&colors, tones.scrim, &palette, faces.sans.clone(), faces.mono.clone(), cx);
    cx.set_global(Look { colors, tones, palette, sans: faces.sans, mono: faces.mono, chosen });
    follow(cx);
}

/// Omarchy's switches come on a thread of the client library's, and are carried to the app's own.
fn follow(cx: &mut App) {
    let (switched, mut switches) = mpsc::unbounded();
    cx.global_mut::<Look>().chosen.follow(move || switched.unbounded_send(()).is_ok());
    cx.spawn(async move |cx| {
        while switches.next().await.is_some() {
            cx.update(|cx| apply(mode(cx.window_appearance()), cx));
        }
    })
    .detach();
}

/// The user chose the theme, which is kept for every app and in force at once.
pub fn choose(choice: ThemeChoice, cx: &mut App) {
    cx.global_mut::<Look>().chosen.choose(choice);
    follow(cx);
    apply(window_appearance(choice, cx), cx);
}

pub fn appeared(appearance: WindowAppearance, cx: &mut App) {
    apply(mode(appearance), cx);
}

/// Sets the palette in force, in the app's colors and the kit's, and draws every window again in it.
fn apply(appearance: Mode, cx: &mut App) {
    let look = cx.global_mut::<Look>();
    let palette = look.chosen.palette(appearance);
    if look.palette == palette {
        return;
    }
    look.palette = palette;
    look.colors = Colors::of(&palette);
    look.tones = Tones::of(&palette);
    let (colors, scrim, sans, mono) = (look.colors, look.tones.scrim, look.sans.clone(), look.mono.clone());
    kit(&colors, scrim, &palette, sans, mono, cx);
    cx.refresh_windows();
}

/// The kit's theme from the same palette: flat, square, with no shadow and no ring around what has the keys. Through
/// the kit's own `update`, which carries it to the layer under the kit that draws its Markdown, selectable text,
/// scrollbars and resizable panels; a switch of mode loads the kit's theme for that mode, so the palette is set after.
fn kit(colors: &Colors, scrim: Hsla, palette: &Palette, sans: SharedString, mono: SharedString, cx: &mut App) {
    use gpui_component::{Theme, ThemeMode};
    let mode = match palette.mode {
        Mode::Dark => ThemeMode::Dark,
        Mode::Light => ThemeMode::Light,
    };
    if Theme::global(cx).mode != mode {
        Theme::update(cx, |theme| theme.mode = mode);
    }
    let code = code(palette);
    Theme::update(cx, |theme| {
        painted(theme, colors, scrim, sans, mono);
        if let Some(code) = code {
            theme.highlight_theme = code;
        }
    });
}

/// Code in a reply colored as the terminal interface colors it: each name the kit's highlight theme sets, as the client
/// library's table of code styles sets that name. The kit's theme reads its names from JSON, so it is written that way,
/// and its names are those of its own default theme.
fn code(palette: &Palette) -> Option<std::sync::Arc<gpui_component::highlighter::HighlightTheme>> {
    use gpui_component::highlighter::HighlightTheme;
    use serde_json::{Map, Value, json};
    let named = serde_json::to_value(&HighlightTheme::default_dark().style.syntax).ok()?;
    let mut syntax = Map::new();
    for name in named.as_object()?.keys() {
        let Some(style) = code_style(name) else { continue };
        let mut set = Map::new();
        if let Some(hue) = style.hue {
            let Rgb { r, g, b } = palette.hues.of(hue);
            set.insert("color".to_owned(), json!(format!("#{r:02x}{g:02x}{b:02x}")));
        }
        if style.italic {
            set.insert("font_style".to_owned(), json!("italic"));
        }
        if style.bold {
            set.insert("font_weight".to_owned(), json!(700));
        }
        syntax.insert(name.clone(), Value::Object(set));
    }
    let appearance = match palette.mode {
        Mode::Dark => "dark",
        Mode::Light => "light",
    };
    let theme = json!({ "name": "Lithium", "appearance": appearance, "style": { "syntax": syntax } });
    serde_json::from_value(theme).ok().map(std::sync::Arc::new)
}

fn painted(theme: &mut gpui_component::Theme, colors: &Colors, scrim: Hsla, sans: SharedString, mono: SharedString) {
    theme.font_family = sans;
    // The kit's root sets the window's rem to this, and sets its fields at 0.875 rem, which at GPUI's own rem of 16
    // pixels is the size a message is written at, [`READING`].
    theme.font_size = px(16.);
    theme.mono_font_family = mono;
    theme.mono_font_size = READING_CODE;
    theme.radius = px(0.);
    theme.radius_lg = px(0.);
    theme.shadow = false;
    theme.focus_ring = false;
    let kit = &mut theme.colors;
    kit.background = colors.background;
    kit.foreground = colors.foreground;
    kit.border = colors.border;
    kit.input = colors.border;
    kit.ring = colors.accent;
    kit.caret = colors.accent;
    kit.selection = colors.selection;
    kit.muted = colors.raised;
    kit.muted_foreground = colors.muted;
    kit.accent = colors.highlight;
    kit.accent_foreground = colors.foreground;
    kit.primary = colors.fill;
    kit.primary_foreground = colors.on_fill;
    kit.secondary = colors.raised;
    kit.secondary_foreground = colors.foreground;
    kit.popover = colors.surface;
    kit.popover_foreground = colors.foreground;
    kit.link = colors.accent;
    kit.link_hover = colors.accent;
    kit.link_active = colors.accent;
    kit.scrollbar = colors.track;
    kit.scrollbar_thumb = colors.thumb;
    kit.scrollbar_thumb_hover = colors.thumb;
    kit.danger = colors.error;
    kit.warning = colors.warning;
    kit.success = colors.success;
    kit.overlay = scrim;
}

/// A heading in what is read, by its level: the first three each a step over [`READING`], and any deeper at its
/// size, set apart by weight alone.
pub fn reading_heading(level: u8) -> Pixels {
    match level {
        1 => px(18.),
        2 => px(16.),
        3 => px(15.),
        _ => READING,
    }
}

/// A heading in a column or a dialog: the size of what is under it, set apart by weight alone.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div().font_weight(EMPHASIS).line_height(LINE).child(text.into())
}

/// Figures in columns line up, digit under digit.
pub fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// What stands across a page in the lane its conversation keeps to, as what is said on the page under its head.
pub fn in_lane(holds: Div, cx: &App) -> Div {
    let lane = holds.w_full().min_w_0().max_w(preferences::lane(cx));
    div().w_full().flex().justify_center().px(MARGIN * 2.).child(lane)
}

/// What is said of a part with nothing in it yet, or in the margin of what is: muted, at the size of what is around it.
pub fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_color(Look::global(cx).colors.muted).line_height(LINE).child(text.into())
}

/// Text from outside on one line, its runs of white space each a space, as a row shows it.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The palette's color for what the client library says is drawn in that tone.
pub fn tone(tone: Tone, cx: &App) -> Hsla {
    hsla(Look::global(cx).palette.tone(tone))
}
