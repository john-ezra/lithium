//! How the app looks: Lithium's palette, which the client library works out from the theme the user chose, in GPUI's
//! colors; the system's faces; and the few sizes the type is set in. Views read it from the [`Look`] global where they
//! draw and keep no copy, since it changes while the app runs: with the desktop's light or dark appearance, and with
//! Omarchy's theme where the user chose it.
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
    WindowAppearance, div, px, relative,
};
use lithium_client::limits::filled;
use lithium_client::palette::{Given, Mode, Palette, Rgb, Tone, code_style};
use lithium_client::theme;
use std::sync::Arc;

/// The one size text is read at, and set in the chrome: lists, headings, the message box and the conversation.
pub const TEXT: Pixels = px(14.);
/// Lines of text, and rows of a list, stand this far apart.
pub const LINE: Pixels = px(20.);
/// Text set apart by its place: the keys line and the notes under a heading. One step under [`TEXT`].
pub const SMALL: Pixels = px(12.);
/// The unit every space is counted in.
pub const UNIT: Pixels = px(4.);
/// A column's margin, and the page's.
pub const MARGIN: Pixels = px(16.);
/// Hairline dividers between the columns.
pub const HAIRLINE: Pixels = px(1.);
/// A meter's thickness, and that of a line drawn as one.
pub const STROKE: Pixels = px(4.);
/// The most a line of the page runs: about ninety characters, as the terminal interface's lane of a hundred columns holds
/// within its margins.
pub const LANE: Pixels = px(760.);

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

pub struct Look {
    pub colors: Colors,
    pub palette: Palette,
    pub sans: SharedString,
    pub mono: SharedString,
    chosen: theme::Look,
    appearance: Mode,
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
    pub fn theme(&self) -> (theme::ThemeChoice, Vec<theme::ThemeChoice>) {
        (self.chosen.choice(), self.chosen.offered())
    }

    /// The palette chosen: Omarchy's theme where chosen and found, and else Lithium's own in the desktop's appearance,
    /// which stands in for a terminal's own colors.
    fn palette(&self) -> Palette {
        self.chosen.palette(&Given { mode: Some(self.appearance), ..Given::default() })
    }
}

/// Reads the choice kept in the state directory, sets the look from it, and follows what changes it.
pub fn start(places: &Places, cx: &mut App) {
    let chosen = match &places.state {
        Some(state) => theme::Look::in_state(state, places.home.as_deref()),
        None => theme::Look::kept_nowhere(),
    };
    let faces = fonts::system();
    let appearance = mode(cx.window_appearance());
    let palette = Palette::own(appearance);
    let look = Look { colors: Colors::of(&palette), palette, sans: faces.sans, mono: faces.mono, chosen, appearance };
    cx.set_global(look);
    follow(cx);
    apply(cx);
}

/// Omarchy's switches come on a thread of the client library's, and are carried to the app's own.
fn follow(cx: &mut App) {
    let (switched, mut switches) = mpsc::unbounded();
    cx.global_mut::<Look>().chosen.follow(move || switched.unbounded_send(()).is_ok());
    cx.spawn(async move |cx| {
        while switches.next().await.is_some() {
            cx.update(apply);
        }
    })
    .detach();
}

/// The user chose the theme, which is kept for every app and in force at once.
pub fn choose(choice: theme::ThemeChoice, cx: &mut App) {
    cx.global_mut::<Look>().chosen.choose(choice);
    follow(cx);
    apply(cx);
}

/// The desktop's appearance changed, as a window was told.
pub fn appeared(appearance: WindowAppearance, cx: &mut App) {
    let appearance = mode(appearance);
    if cx.global::<Look>().appearance != appearance {
        cx.global_mut::<Look>().appearance = appearance;
        apply(cx);
    }
}

/// Sets the palette in force, in the app's colors and the kit's, and draws every window again in it.
fn apply(cx: &mut App) {
    let look = cx.global_mut::<Look>();
    let palette = look.palette();
    look.palette = palette;
    look.colors = Colors::of(&palette);
    let (colors, sans, mono) = (look.colors, look.sans.clone(), look.mono.clone());
    kit(&colors, &palette, sans, mono, cx);
    cx.refresh_windows();
}

/// The kit's theme from the same palette: flat, square, with no shadow and no ring around what has the keys. Through
/// the kit's own `update`, which carries it to the layer under the kit that draws its Markdown, selectable text,
/// scrollbars and resizable panels; a switch of mode loads the kit's theme for that mode, so the palette is set after.
fn kit(colors: &Colors, palette: &Palette, sans: SharedString, mono: SharedString, cx: &mut App) {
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
        painted(theme, colors, sans, mono);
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

fn painted(theme: &mut gpui_component::Theme, colors: &Colors, sans: SharedString, mono: SharedString) {
    theme.font_family = sans;
    // The kit's root sets the window's rem to this, and sets its fields at 0.875 rem, which at GPUI's own rem of 16
    // pixels is the reading size.
    theme.font_size = px(16.);
    theme.mono_font_family = mono;
    theme.mono_font_size = TEXT;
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
    kit.caret = colors.foreground;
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
    kit.overlay = colors.background.opacity(0.45);
}

/// A heading in a column or a dialog: the reading size, set apart by weight alone.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).line_height(LINE).child(text.into())
}

/// Figures in columns line up, digit under digit.
pub fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// What stands along the top of a page, in its lane.
pub fn page_head(holds: Div, cx: &App) -> Div {
    let lane = holds.w_full().min_w_0().max_w(preferences::lane(cx));
    div().w_full().flex().justify_center().px(MARGIN * 2.).pt(MARGIN).child(lane)
}

/// What is said of a part with nothing in it yet, or in the margin of what is: muted, at the reading size.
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

/// A window `percent` used, as long as it is given room for: the part used in its tone, over the track.
pub fn meter(percent: u8, used: Tone, cx: &App) -> Div {
    // In hundredths of the meter, any use at all showing.
    let share = filled(100, percent) as f32 / 100.;
    let track = Look::global(cx).colors.track;
    div().h(STROKE).w_full().bg(track).child(div().h_full().w(relative(share)).bg(tone(used, cx)))
}
