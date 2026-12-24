//! Lithium's colors, worked out once from what a terminal or a theme gives, so that every app shows the same palette.
//! Nothing here draws: an app turns a [`Palette`] into its toolkit's colors.

/// WCAG 2's contrast bar for large text and for marks that tell a state, which is what these colors draw.
const LEGIBLE: f32 = 3.0;

/// Lithium's one accent, the same on a light page as on a dark one.
const ACCENT: Rgb = Rgb::hex(0x96c6dd);

const PANEL: f32 = 0.05;
/// How far toward the text a field, or what is raised above a surface, is stepped from what it stands on.
pub const RAISED: f32 = 0.10;
const TRACK: f32 = 0.14;
const THUMB: f32 = 0.55;
const BORDER: f32 = 0.24;

const CHOSEN: f32 = 0.22;
const SELECTED: f32 = 0.38;

const RED: usize = 1;
const GREEN: usize = 2;
const YELLOW: usize = 3;
const BLUE: usize = 4;
const MAGENTA: usize = 5;
const CYAN: usize = 6;
const MUTED: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn hex(value: u32) -> Self {
        Self { r: (value >> 16) as u8, g: (value >> 8) as u8, b: value as u8 }
    }

    /// Three, four, six or eight hexadecimal digits, after a `#` or not. What a color says of its alpha is left out,
    /// since every color here is opaque.
    pub fn parse(text: &str) -> Option<Self> {
        let digits = text.strip_prefix('#').unwrap_or(text);
        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let value = u32::from_str_radix(digits, 16).ok()?;
        let expand = |shift: u32| ((value >> shift) & 0xf) as u8 * 17;
        match digits.len() {
            3 => Some(Self { r: expand(8), g: expand(4), b: expand(0) }),
            4 => Some(Self { r: expand(12), g: expand(8), b: expand(4) }),
            6 => Some(Self::hex(value)),
            8 => Some(Self::hex(value >> 8)),
            _ => None,
        }
    }

    /// `by` of the way from this color to `to`.
    pub fn mixed(self, to: Rgb, by: f32) -> Rgb {
        let channel = |from: u8, to: u8| (f32::from(from) + (f32::from(to) - f32::from(from)) * by).round() as u8;
        Rgb { r: channel(self.r, to.r), g: channel(self.g, to.g), b: channel(self.b, to.b) }
    }

    /// WCAG 2's contrast ratio, from 1 for the same color to 21 for black and white.
    pub fn contrast(self, other: Rgb) -> f32 {
        let (one, other) = (self.luminance(), other.luminance());
        (one.max(other) + 0.05) / (one.min(other) + 0.05)
    }

    /// WCAG 2's relative luminance.
    fn luminance(self) -> f32 {
        let light = |channel: u8| {
            let step = f32::from(channel) / 255.0;
            if step <= 0.040_45 { step / 12.92 } else { ((step + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * light(self.r) + 0.7152 * light(self.g) + 0.0722 * light(self.b)
    }

    /// Preserve the color where it can be, including on light themes where more contrast means darker text.
    fn legible(self, toward: Rgb, against: Rgb) -> Rgb {
        (0..100)
            .step_by(5)
            .map(|percent| self.mixed(toward, percent as f32 / 100.0))
            .find(|candidate| candidate.contrast(against) >= LEGIBLE)
            .unwrap_or(toward)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Dark,
    Light,
}

impl Mode {
    /// By the brightness the eye sees, as terminals tell a light background from a dark one.
    pub fn of_background(color: Rgb) -> Self {
        let brightness = u32::from(color.r) * 299 + u32::from(color.g) * 587 + u32::from(color.b) * 114;
        if brightness > 128_000 { Self::Light } else { Self::Dark }
    }
}

/// What a terminal reports of its colors, or what a theme gives. Each it leaves out is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Given {
    /// The ANSI colors from index 0, as many as are known.
    pub ansi: Vec<Option<Rgb>>,
    pub foreground: Option<Rgb>,
    pub background: Option<Rgb>,
    /// Where a theme says whether it is light or dark, rather than leaving its background to tell.
    pub mode: Option<Mode>,
    pub accent: Option<Rgb>,
}

/// The colors every app draws in, each named by its job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub mode: Mode,
    /// Behind everything.
    pub background: Rgb,
    /// Columns and blocks set apart from the background.
    pub surface: Rgb,
    pub foreground: Rgb,
    /// Secondary text: hints, descriptions, placeholders.
    pub muted: Rgb,
    /// What has the keys, and marks that draw the eye: lines and text, never what lies behind text.
    pub accent: Rgb,
    /// The accent as an area: a button, a check, a bar of a chart.
    pub fill: Rgb,
    /// Text on [`Palette::fill`].
    pub on_fill: Rgb,
    /// Lines between and around things.
    pub border: Rgb,
    /// Text chosen with the mouse or the keyboard, behind its own foreground.
    pub selection: Rgb,
    /// The chosen row of a list.
    pub highlight: Rgb,
    /// A field that takes typing, and what is raised above a surface.
    pub raised: Rgb,
    pub track: Rgb,
    pub thumb: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    /// The hues code is colored in.
    pub hues: Hues,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hues {
    pub muted: Rgb,
    pub red: Rgb,
    pub green: Rgb,
    pub yellow: Rgb,
    pub blue: Rgb,
    pub magenta: Rgb,
    pub cyan: Rgb,
}

/// Lithium's own colors for what neither the terminal nor the theme gives.
struct Own {
    background: Rgb,
    foreground: Rgb,
    muted: Rgb,
    success: Rgb,
    warning: Rgb,
    error: Rgb,
}

const fn own(mode: Mode) -> Own {
    match mode {
        Mode::Dark => Own {
            background: Rgb::hex(0x0c0b0c),
            foreground: Rgb::hex(0xeef1f2),
            muted: Rgb::hex(0xa0a5a8),
            success: Rgb::hex(0x68d3a8),
            warning: Rgb::hex(0xf0c674),
            error: Rgb::hex(0xff6b6b),
        },
        Mode::Light => Own {
            background: Rgb::hex(0xeef1f2),
            foreground: Rgb::hex(0x181718),
            muted: Rgb::hex(0x545b5e),
            success: Rgb::hex(0x0f8a64),
            warning: Rgb::hex(0xb7791f),
            error: Rgb::hex(0xc53030),
        },
    }
}

impl Palette {
    /// Lithium's own palette in that mode, as an app shows it where nothing gives colors of its own.
    pub fn own(mode: Mode) -> Self {
        Self::of(&Given { mode: Some(mode), ..Given::default() })
    }

    /// Every color is stepped from what is given toward its job, and made legible against what it is drawn on.
    pub fn of(given: &Given) -> Self {
        let slot = |index: usize| given.ansi.get(index).copied().flatten();
        let background = given.background.or_else(|| slot(0));
        let mode = given.mode.or_else(|| background.map(Mode::of_background)).unwrap_or_default();
        let fixed = own(mode);
        let base = background.unwrap_or(fixed.background);
        let foreground = given.foreground.or_else(|| slot(7).filter(|color| color.contrast(base) >= LEGIBLE));
        let text = foreground.unwrap_or(fixed.foreground);
        let raised = base.mixed(text, RAISED);
        let track = base.mixed(text, TRACK);
        let thumb = base.mixed(text, THUMB).legible(text, track);

        // Some terminals report their foreground and background but no ANSI colors.
        let ansi = |index| slot(index).or_else(|| slot(index + 8));
        let has_colors = given.accent.is_some() || (RED..=CYAN).any(|index| ansi(index).is_some());
        let fallback = |default| if has_colors { text } else { default };
        let hue = |index, otherwise: Rgb| ansi(index).unwrap_or(otherwise).legible(text, base);
        // On a light page Lithium's accent is too pale to read, and a darker one would be a second accent. So there it is
        // only an area with text on it, and what would be drawn in it takes the text's color.
        let drawn = if ACCENT.contrast(base) >= LEGIBLE { ACCENT } else { text };
        let blue = hue(BLUE, given.accent.unwrap_or_else(|| fallback(drawn)));
        let accent = given.accent.unwrap_or(blue).legible(text, base);
        let fill = if has_colors { accent } else { ACCENT };
        let on_fill = if fill.contrast(base) >= LEGIBLE { base } else { text };
        let highlight = raised.mixed(fill, CHOSEN);
        // Derive a missing muted color from the supplied palette so it shares that palette's tint.
        let secondary = if has_colors || foreground.is_some() || background.is_some() { thumb } else { fixed.muted };
        let muted = slot(MUTED).unwrap_or(secondary).legible(text, highlight);
        let hues = Hues {
            muted,
            red: hue(RED, fallback(fixed.error)),
            green: hue(GREEN, fallback(fixed.success)),
            yellow: hue(YELLOW, fallback(fixed.warning)),
            blue,
            magenta: hue(MAGENTA, accent),
            cyan: hue(CYAN, accent),
        };
        Palette {
            mode,
            background: base,
            surface: base.mixed(text, PANEL),
            foreground: text,
            muted,
            accent,
            fill,
            on_fill,
            border: base.mixed(text, BORDER),
            selection: base.mixed(fill, SELECTED).legible(base, text),
            highlight,
            raised,
            track,
            thumb,
            success: hues.green,
            warning: hues.yellow,
            error: hues.red,
            hues,
        }
    }
}

/// A color named by its job, where the library says which a figure or a word is drawn in and each app turns it into its
/// own: a limit near its end in the warning color, a provider's bars in its own, a thread done in the success color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tone {
    Foreground,
    Muted,
    Accent,
    /// The accent as an area, where [`Tone::Accent`] is a line or text.
    Fill,
    Border,
    Track,
    Success,
    Warning,
    Error,
    /// This many hundredths of the way from the surface to the text, as the parts of one whole are told apart.
    Shade(u8),
}

impl Palette {
    pub fn tone(&self, tone: Tone) -> Rgb {
        match tone {
            Tone::Foreground => self.foreground,
            Tone::Muted => self.muted,
            Tone::Accent => self.accent,
            Tone::Fill => self.fill,
            Tone::Border => self.border,
            Tone::Track => self.track,
            Tone::Success => self.success,
            Tone::Warning => self.warning,
            Tone::Error => self.error,
            Tone::Shade(hundredths) => self.surface.mixed(self.foreground, f32::from(hundredths) / 100.0),
        }
    }
}

/// One of the [`Hues`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hue {
    Muted,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
}

impl Hues {
    pub fn of(&self, hue: Hue) -> Rgb {
        match hue {
            Hue::Muted => self.muted,
            Hue::Red => self.red,
            Hue::Green => self.green,
            Hue::Yellow => self.yellow,
            Hue::Blue => self.blue,
            Hue::Magenta => self.magenta,
            Hue::Cyan => self.cyan,
        }
    }
}

/// How code of one kind is set: its hue, or the text's own where it has none, and its emphasis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CodeStyle {
    pub hue: Option<Hue>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
}

const fn hued(hue: Hue) -> CodeStyle {
    CodeStyle { hue: Some(hue), bold: false, italic: false, underline: false, strikethrough: false }
}

const PLAIN: CodeStyle = CodeStyle { hue: None, bold: false, italic: false, underline: false, strikethrough: false };

/// By the names tree-sitter's highlight queries give, each taking the style of its longest dotted prefix named here, as
/// a terminal editor colors code from the terminal's own palette.
pub const CODE: &[(&[&str], CodeStyle)] = &[
    (&["keyword", "conditional", "repeat", "include", "import", "exception", "preproc"], hued(Hue::Magenta)),
    (&["string", "character", "markup.raw", "text.literal"], hued(Hue::Green)),
    (
        &["escape", "string.escape", "string.regexp", "string.special", "character.special", "punctuation.special"],
        hued(Hue::Cyan),
    ),
    (&["type", "constructor", "namespace", "module", "label"], hued(Hue::Cyan)),
    (&["number", "float", "boolean", "constant", "attribute", "markup.list"], hued(Hue::Yellow)),
    (&["function", "method", "markup.link", "text.reference"], hued(Hue::Blue)),
    (&["tag", "variable.builtin"], hued(Hue::Red)),
    (&["comment", "markup.quote"], CodeStyle { italic: true, ..hued(Hue::Muted) }),
    (&["markup.heading", "text.title"], CodeStyle { bold: true, ..hued(Hue::Blue) }),
    (&["markup.strong", "markup.bold", "text.strong"], CodeStyle { bold: true, ..PLAIN }),
    (&["markup.italic", "text.emphasis"], CodeStyle { italic: true, ..PLAIN }),
    (&["markup.strikethrough"], CodeStyle { strikethrough: true, ..PLAIN }),
    (&["markup.link.url", "text.uri"], CodeStyle { underline: true, ..hued(Hue::Cyan) }),
];

/// How code a highlight query names `name` is set, from its longest dotted prefix in [`CODE`]: `keyword.function` as
/// `keyword`. `None` where no prefix is named, as `variable`, which takes the text's own color.
pub fn code_style(name: &str) -> Option<CodeStyle> {
    let mut prefix = name;
    loop {
        if let Some((_, style)) = CODE.iter().find(|(names, _)| names.contains(&prefix)) {
            return Some(*style);
        }
        prefix = &prefix[..prefix.rfind('.')?];
    }
}
