use crate::fit::columns;
use lithium_client::data::{ContextUsage, LimitReading, Limits, Models};
use opentui::prelude::*;
use opentui::style::Span;
use std::cmp::Reverse;

const OLD_AFTER: u64 = 15 * 60;

/// Claude Code warns from here.
const NEAR: u8 = 75;

pub const NOT_YET_KNOWN: &str = "not yet known";

const NO_SOURCE: &str = "no source";

const NOT_AVAILABLE: &str = "not available";

/// Each list runs fullest first, each form saying no more than the one before it.
pub struct LimitsText {
    /// Give way before the model and the mode do.
    pub fuller: Vec<Form>,
    /// Kept after the model and the mode have given way. The age stays with the number while it matters, since a number
    /// without its age would seem to hold now.
    pub kept: Vec<Form>,
}

#[derive(Clone)]
pub struct Form(pub Vec<Span<'static>>);

impl Form {
    pub fn columns(&self, app: &App) -> usize {
        self.0.iter().map(|span| columns(app, &span.content)).sum()
    }
}

/// `now` is seconds since the Unix epoch.
pub fn text(limits: &Limits, now: u64, theme: &Theme) -> LimitsText {
    let words = |text: &str| LimitsText { fuller: vec![Form(vec![text.to_owned().fg(theme.muted)])], kept: Vec::new() };
    let windows = match limits {
        Limits::NoSource => return words(&format!("limits: {NO_SOURCE}")),
        Limits::NotYetKnown => return words(&format!("limits: {NOT_YET_KNOWN}")),
        Limits::Unavailable => return words(&format!("limits: {NOT_AVAILABLE}")),
        Limits::Heard { windows } => windows,
    };
    let windows: Vec<Window> = windows.iter().map(|heard| Window::of(heard, now)).collect();
    // `Reverse` puts a window whose use is unknown after every other.
    let Some(most) = windows.iter().min_by_key(|window| Reverse(window.used)) else {
        return LimitsText { fuller: Vec::new(), kept: Vec::new() };
    };
    let all: Vec<&Window> = windows.iter().collect();
    let mut uses: Vec<&Window> = windows.iter().filter(|window| window.says_more_than_its_reset()).collect();
    if uses.is_empty() {
        uses.push(most);
    }
    let least = form(&[most], theme, Window::used);
    LimitsText {
        fuller: vec![
            aged(form(&all, theme, Window::whole), &all, now, theme),
            aged(form(&uses, theme, Window::used), &uses, now, theme),
        ],
        kept: vec![aged(least.clone(), &[most], now, theme), least],
    }
}

pub struct Gauge {
    pub name: String,
    /// Percent; `None` where unknown or the window has reset since.
    pub used: Option<(u8, Color)>,
    pub reset: Option<String>,
}

pub enum LimitGauges {
    Unknown(&'static str),
    Heard { windows: Vec<Gauge>, age: Option<String> },
}

/// `now` is seconds since the Unix epoch.
pub fn gauges(limits: &Limits, now: u64, theme: &Theme) -> LimitGauges {
    let windows = match limits {
        Limits::NoSource => return LimitGauges::Unknown(NO_SOURCE),
        Limits::NotYetKnown => return LimitGauges::Unknown(NOT_YET_KNOWN),
        Limits::Unavailable => return LimitGauges::Unknown(NOT_AVAILABLE),
        Limits::Heard { windows } => windows,
    };
    let windows: Vec<Window> = windows.iter().map(|heard| Window::of(heard, now)).collect();
    let age = age(&windows.iter().collect::<Vec<_>>(), now);
    let gauge = |window: Window| Gauge {
        used: window.used.map(|used| (used, color(Some(used), theme))),
        reset: window.reset(),
        name: window.name,
    };
    LimitGauges::Heard { windows: windows.into_iter().map(gauge).collect(), age }
}

/// `width` columns, the part used in `color` and any use at all showing.
pub fn meter(width: usize, percent: u8, color: Color, theme: &Theme) -> Vec<Span<'static>> {
    let used = (width * usize::from(percent.min(100)) + 50) / 100;
    let used = used.max(usize::from(percent > 0)).min(width);
    vec!["━".repeat(used).fg(color), "━".repeat(width - used).fg(theme.track)]
}

pub struct Fill {
    pub used: String,
    /// The window's size, the percent used, and its colour; `None` where the provider gives no size.
    pub of: Option<(String, u8, Color)>,
}

pub fn fill(ContextUsage { used, size }: ContextUsage, theme: &Theme) -> Fill {
    let of = size.filter(|size| *size > 0).map(|size| {
        let full = (used as f64 / size as f64 * 100.0).round().min(100.0) as u8;
        let color = match full {
            90.. => theme.error,
            80.. => theme.warning,
            _ => theme.muted,
        };
        (tokens(size), full, color)
    });
    Fill { used: tokens(used), of }
}

/// The context goes in front of the fullest form, so it gives way first.
pub fn with_context(mut said: LimitsText, context: Option<ContextUsage>, theme: &Theme) -> LimitsText {
    let Some(context) = context else { return said };
    let (words, color) = match fill(context, theme) {
        Fill { used, of: Some((size, _, color)) } => (format!("context {used} / {size}"), color),
        Fill { used, of: None } => (format!("context {used}"), theme.muted),
    };
    let mut spans = vec![words.fg(color)];
    if let Some(Form(fullest)) = said.fuller.first().or(said.kept.first()) {
        spans.push(" · ".fg(theme.muted));
        spans.extend(fullest.iter().cloned());
    }
    said.fuller.insert(0, Form(spans));
    said
}

fn tokens(count: u64) -> String {
    let tenths = |value: f64, unit: &str| format!("{}{unit}", format!("{value:.1}").trim_end_matches(".0"));
    if count < 1_000 {
        count.to_string()
    } else if count < 10_000 {
        tenths(count as f64 / 1_000.0, "k")
    } else if count < 999_500 {
        format!("{}k", (count as f64 / 1_000.0).round())
    } else {
        tenths(count as f64 / 1_000_000.0, "m")
    }
}

fn form(windows: &[&Window], theme: &Theme, said: fn(&Window) -> String) -> Form {
    let mut spans = Vec::new();
    for window in windows {
        if !spans.is_empty() {
            spans.push(" · ".fg(theme.muted));
        }
        spans.push(said(window).fg(color(window.used, theme)));
    }
    Form(spans)
}

fn color(used: Option<u8>, theme: &Theme) -> Color {
    match used {
        Some(100..) => theme.error,
        Some(used) if used >= NEAR => theme.warning,
        _ => theme.muted,
    }
}

fn age(windows: &[&Window], now: u64) -> Option<String> {
    let oldest = windows.iter().map(|window| window.heard).min().unwrap_or(now);
    let age = now.saturating_sub(oldest);
    (age >= OLD_AFTER).then(|| format!("{} ago", duration(age)))
}

fn aged(Form(mut spans): Form, windows: &[&Window], now: u64, theme: &Theme) -> Form {
    spans.extend(age(windows, now).map(|age| format!(" ({age})").fg(theme.muted)));
    Form(spans)
}

struct Window {
    name: String,
    /// Percent; `None` where the provider did not say or the window has reset since.
    used: Option<u8>,
    resets: Reset,
    heard: u64,
}

enum Reset {
    Unknown,
    In(u64),
    Passed,
}

impl Window {
    fn of(LimitReading { limit, heard }: &LimitReading, now: u64) -> Self {
        let used = limit.used().map(|used| used.percent());
        let (used, resets) = match limit.resets() {
            None => (used, Reset::Unknown),
            Some(resets) if resets > now => (used, Reset::In(resets - now)),
            Some(_) => (None, Reset::Passed),
        };
        let window = limit.window();
        let models = match window.models {
            None => "",
            Some(Models::Opus) => " Opus",
            Some(Models::Sonnet) => " Sonnet",
            Some(Models::Fable) => " Fable",
            Some(Models::Gemini) => " Gemini",
            Some(Models::ClaudeAndGpt) => " Claude/GPT",
        };
        Self { name: format!("{}{models}", length(window.minutes.get())), used, resets, heard: *heard }
    }

    fn says_more_than_its_reset(&self) -> bool {
        self.used.is_some() || matches!(self.resets, Reset::Passed)
    }

    fn reset(&self) -> Option<String> {
        match self.resets {
            Reset::Unknown => None,
            Reset::In(left) => Some(format!("resets in {}", duration(left))),
            Reset::Passed => Some("has reset".to_owned()),
        }
    }

    fn whole(&self) -> String {
        match (self.used, self.reset()) {
            (Some(used), Some(reset)) => format!("{} {used}%, {reset}", self.name),
            _ => self.used(),
        }
    }

    fn used(&self) -> String {
        match (self.used, self.reset()) {
            (Some(used), _) => format!("{} {used}%", self.name),
            (None, Some(reset)) => format!("{} {reset}", self.name),
            (None, None) => self.name.clone(),
        }
    }
}

fn length(minutes: u32) -> String {
    match minutes {
        minutes if minutes % (24 * 60) == 0 => format!("{}d", minutes / (24 * 60)),
        minutes if minutes % 60 == 0 => format!("{}h", minutes / 60),
        minutes => format!("{minutes}m"),
    }
}

pub(crate) fn duration(seconds: u64) -> String {
    match (seconds / 86_400, seconds / 3600, seconds / 60) {
        (days, ..) if days >= 2 => format!("{days}d"),
        (_, hours, _) if hours >= 2 => format!("{hours}h"),
        (.., minutes) => format!("{}m", minutes.max(1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{Limit, UsedPercent, Window as Named};
    use opentui::testing::TestApp;
    use std::num::NonZeroU32;

    const NOW: u64 = 1_767_225_600;

    fn heard(minutes: u32, models: Option<Models>, used: Option<u8>, resets: Option<u64>, ago: u64) -> LimitReading {
        let window = Named { minutes: NonZeroU32::new(minutes).unwrap(), models };
        let used = used.map(|used| UsedPercent::try_from(used).unwrap());
        LimitReading { limit: Limit::new(window, used, resets.map(|resets| NOW + resets)).unwrap(), heard: NOW - ago }
    }

    fn shown(app: &App, windows: Vec<LimitReading>) -> Vec<(String, Vec<Option<Color>>)> {
        let said = text(&Limits::Heard { windows }, NOW, &app.theme());
        assert_eq!(said.kept.len(), 2, "limits heard gave way before the model and the mode");
        let shown = |Form(spans): &Form| {
            let text = spans.iter().map(|span| span.content.as_ref()).collect::<String>();
            let windows = spans.iter().filter(|span| !span.content.starts_with([' ', '('])).map(|span| span.style.fg);
            (text, windows.collect())
        };
        said.fuller.iter().chain(&said.kept).map(shown).collect()
    }

    fn texts(app: &App, windows: Vec<LimitReading>) -> Vec<String> {
        shown(app, windows).into_iter().map(|(text, _)| text).collect()
    }

    #[test]
    fn a_window_near_or_at_its_limit_alone_takes_the_colour_that_says_so() {
        let app = TestApp::new(80, 10);
        let theme = app.theme();
        let week = 7 * 24 * 60;
        let windows =
            vec![heard(300, None, Some(100), Some(1800), 60), heard(week, None, Some(75), Some(3 * 86_400), 60)];
        let near = vec![heard(300, None, Some(74), Some(1800), 60), heard(week, None, Some(75), Some(3 * 86_400), 60)];

        let (at, near) = (shown(&app, windows), shown(&app, near));

        let (muted, warning, error) = (Some(theme.muted), Some(theme.warning), Some(theme.error));
        assert_eq!(
            at,
            [
                ("5h 100%, resets in 30m · 7d 75%, resets in 3d".to_owned(), vec![error, warning]),
                ("5h 100% · 7d 75%".to_owned(), vec![error, warning]),
                ("5h 100%".to_owned(), vec![error]),
                ("5h 100%".to_owned(), vec![error]),
            ]
        );
        assert_eq!(near[3], ("7d 75%".to_owned(), vec![warning]), "the most used is not the one kept");
        assert_eq!(near[1].1, [muted, warning]);
    }

    #[test]
    fn a_window_says_only_what_was_heard_of_it_that_still_holds() {
        let app = TestApp::new(80, 10);
        let week = 7 * 24 * 60;
        let windows = vec![
            heard(300, None, None, Some(3 * 3600), 60),
            heard(week, None, Some(40), None, 60),
            heard(week, Some(Models::Sonnet), Some(90), Some(0), 15 * 60),
        ];

        assert_eq!(
            texts(&app, windows),
            [
                "5h resets in 3h · 7d 40% · 7d Sonnet has reset (15m ago)",
                "7d 40% · 7d Sonnet has reset (15m ago)",
                "7d 40%",
                "7d 40%",
            ]
        );
    }

    #[test]
    fn a_window_that_says_only_when_it_resets_is_kept_when_no_window_says_more() {
        let app = TestApp::new(80, 10);
        let windows =
            vec![heard(300, None, None, Some(3 * 3600), 60), heard(90, Some(Models::Opus), None, Some(60), 60)];

        assert_eq!(
            texts(&app, windows),
            ["5h resets in 3h · 90m Opus resets in 1m", "5h resets in 3h", "5h resets in 3h", "5h resets in 3h"]
        );
    }

    #[test]
    fn a_window_is_named_by_its_length_and_the_models_it_counts() {
        let names: Vec<String> = [(10_080, None), (300, None), (90, None), (1440, Some(Models::Opus))]
            .into_iter()
            .map(|(minutes, models)| Window::of(&heard(minutes, models, Some(1), None, 0), NOW).name)
            .collect();

        assert_eq!(names, ["7d", "5h", "90m", "1d Opus"]);
    }
}
