//! The words a thread's page gives the user's usage limits on its agent's provider account, as the daemon last heard
//! of them, and how full the thread's context window is: for its session row from the fullest to the least, to choose
//! among as its room allows, and for its details a window at a time, in the same words and colours.

use crate::fit::columns;
use lithium_protocol::{Context, Heard, Limits, Models};
use opentui::prelude::*;
use opentui::style::Span;
use std::cmp::Reverse;

/// How old a report of the limits is before the page says how old, since a number that old may no longer hold.
const OLD_AFTER: u64 = 15 * 60;

/// How much of a window is used before it shows in the colour of a warning, as Claude Code warns.
const NEAR: u8 = 75;

/// What says that nothing has been heard yet, of the limits or of how full the context window is.
pub const NOT_YET_KNOWN: &str = "not yet known";

/// What says of the limits that the agent's provider offers no way to hear of them.
const NO_SOURCE: &str = "no source";

/// What says of the limits that the agent's provider, asked, said none.
const NOT_AVAILABLE: &str = "not available";

/// The ways to say a thread's limits, each fullest first, and each the same as the one before it or less of it.
pub struct Said {
    /// Those that give way before the model and the mode do.
    pub fuller: Vec<Form>,
    /// Those the row keeps after the model and the mode have given way: of limits heard, the most used window, with
    /// how old the report is once that matters, since a number shown without its age would seem to hold now, and
    /// last that window alone.
    pub kept: Vec<Form>,
}

/// One way to say the limits, a window at a time, each in its colour.
#[derive(Clone)]
pub struct Form(pub Vec<Span<'static>>);

impl Form {
    pub fn columns(&self, app: &App) -> usize {
        self.0.iter().map(|span| columns(app, &span.content)).sum()
    }
}

/// The ways to say `limits` at `now`, in seconds since the Unix epoch, in the theme's muted colour. Limits heard give
/// way first by when each window resets, and with that a window that says nothing else; then by every window but the
/// most used; and then, once the model and the mode have, by how old the report is. Words that say nothing is known of
/// the limits give way before the model and the mode. A window near its limit is in the colour of a warning, and one at
/// its limit in the colour of an error.
pub fn said(limits: &Limits, now: u64, theme: &Theme) -> Said {
    let words = |text: &str| Said { fuller: vec![Form(vec![text.to_owned().fg(theme.muted)])], kept: Vec::new() };
    let windows = match limits {
        Limits::NoSource => return words(&format!("limits: {NO_SOURCE}")),
        Limits::NotYetKnown => return words(&format!("limits: {NOT_YET_KNOWN}")),
        Limits::Unavailable => return words(&format!("limits: {NOT_AVAILABLE}")),
        Limits::Heard { windows } => windows,
    };
    let windows: Vec<Window> = windows.iter().map(|heard| Window::of(heard, now)).collect();
    // The first of the most used, as a window whose use is not known comes after every other.
    let Some(most) = windows.iter().min_by_key(|window| Reverse(window.used)) else {
        return Said { fuller: Vec::new(), kept: Vec::new() };
    };
    let all: Vec<&Window> = windows.iter().collect();
    let mut uses: Vec<&Window> = windows.iter().filter(|window| window.says_more_than_its_reset()).collect();
    if uses.is_empty() {
        uses.push(most);
    }
    let least = form(&[most], theme, Window::used);
    Said {
        fuller: vec![
            aged(form(&all, theme, Window::whole), &all, now, theme),
            aged(form(&uses, theme, Window::used), &uses, now, theme),
        ],
        kept: vec![aged(least.clone(), &[most], now, theme), least],
    }
}

/// A window of the limits, as a thread's details say it.
pub struct Gauge {
    pub name: String,
    /// How much of it is used, in percent, and the colour that says so, where that is known and still holds.
    pub used: Option<(u8, Color)>,
    /// When it resets, or that it has, where the provider said when.
    pub reset: Option<String>,
}

/// What a thread's details say of its limits.
pub enum Gauged {
    /// That nothing is known of them, and why.
    Unknown(&'static str),
    /// Each window heard, and how long ago the oldest of them was, once that matters.
    Heard { windows: Vec<Gauge>, age: Option<String> },
}

/// What a thread's details say of `limits` at `now`, in seconds since the Unix epoch: every window, each in the words
/// and the colour [`said`] gives it.
pub fn gauged(limits: &Limits, now: u64, theme: &Theme) -> Gauged {
    let windows = match limits {
        Limits::NoSource => return Gauged::Unknown(NO_SOURCE),
        Limits::NotYetKnown => return Gauged::Unknown(NOT_YET_KNOWN),
        Limits::Unavailable => return Gauged::Unknown(NOT_AVAILABLE),
        Limits::Heard { windows } => windows,
    };
    let windows: Vec<Window> = windows.iter().map(|heard| Window::of(heard, now)).collect();
    let age = age(&windows.iter().collect::<Vec<_>>(), now);
    let gauge = |window: Window| Gauge {
        used: window.used.map(|used| (used, color(Some(used), theme))),
        reset: window.reset(),
        name: window.name,
    };
    Gauged::Heard { windows: windows.into_iter().map(gauge).collect(), age }
}

/// How full a context window is, as the session row and a thread's details both say it.
pub struct Fill {
    /// The tokens used, as T3 Code writes a count.
    pub used: String,
    /// Where the provider says the window's size: the size, likewise; how full the window is, in percent, at most a
    /// hundred, as T3 Code has it; and the colour that says so, of a warning from 80% full and of an error from 90%,
    /// as T3 Code colours it.
    pub of: Option<(String, u8, Color)>,
}

/// How full `context` is.
pub fn fill(Context { used, size }: Context, theme: &Theme) -> Fill {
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

/// `said`, with how full the context window is in front of the fullest of it, as the fullest of all, so that it gives
/// way first. It says the tokens used, against the window's size where that is known, as T3 Code says them, in the
/// colour [`fill`] gives it.
pub fn with_context(mut said: Said, context: Option<Context>, theme: &Theme) -> Said {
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

/// A count of tokens, as T3 Code writes one: whole under a thousand, in thousands with a tenth under ten thousand,
/// in whole thousands under a million, and in millions with a tenth from there.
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

/// `windows`, each in the words `said` gives it.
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

/// The colour of a window `used` percent used: of a warning near its limit, and of an error at it.
fn color(used: Option<u8>, theme: &Theme) -> Color {
    match used {
        Some(100..) => theme.error,
        Some(used) if used >= NEAR => theme.warning,
        _ => theme.muted,
    }
}

/// How long ago the oldest of `windows` was heard, once that matters.
fn age(windows: &[&Window], now: u64) -> Option<String> {
    let oldest = windows.iter().map(|window| window.heard).min().unwrap_or(now);
    let age = now.saturating_sub(oldest);
    (age >= OLD_AFTER).then(|| format!("{} ago", duration(age)))
}

/// `form`, which says `windows`, and how long ago the oldest of them was heard, once that matters.
fn aged(Form(mut spans): Form, windows: &[&Window], now: u64, theme: &Theme) -> Form {
    spans.extend(age(windows, now).map(|age| format!(" ({age})").fg(theme.muted)));
    Form(spans)
}

/// A window, as the page says it.
struct Window {
    name: String,
    /// How much is used, unless the provider did not say, or the window has reset since.
    used: Option<u8>,
    resets: Reset,
    heard: u64,
}

enum Reset {
    Unknown,
    In(u64),
    /// What was heard of the window no longer holds.
    Passed,
}

impl Window {
    /// The window `heard` at `now`.
    fn of(Heard { limit, heard }: &Heard, now: u64) -> Self {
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

    /// Whether it says more of itself than when it resets.
    fn says_more_than_its_reset(&self) -> bool {
        self.used.is_some() || matches!(self.resets, Reset::Passed)
    }

    /// When it resets, or that it has, where the provider said when.
    fn reset(&self) -> Option<String> {
        match self.resets {
            Reset::Unknown => None,
            Reset::In(left) => Some(format!("resets in {}", duration(left))),
            Reset::Passed => Some("has reset".to_owned()),
        }
    }

    /// The window's name, how much of it is used, and when it resets.
    fn whole(&self) -> String {
        match (self.used, self.reset()) {
            (Some(used), Some(reset)) => format!("{} {used}%, {reset}", self.name),
            _ => self.used(),
        }
    }

    /// The window's name and how much of it is used, or else when it resets, or that it has.
    fn used(&self) -> String {
        match (self.used, self.reset()) {
            (Some(used), _) => format!("{} {used}%", self.name),
            (None, Some(reset)) => format!("{} {reset}", self.name),
            (None, None) => self.name.clone(),
        }
    }
}

/// A window `minutes` long, in the fewest words: in days, hours, or minutes, whichever it is whole in.
fn length(minutes: u32) -> String {
    match minutes {
        minutes if minutes % (24 * 60) == 0 => format!("{}d", minutes / (24 * 60)),
        minutes if minutes % 60 == 0 => format!("{}h", minutes / 60),
        minutes => format!("{minutes}m"),
    }
}

/// `seconds` in one unit, rounded down: in days from two days, in hours from two hours, and else in minutes, at least
/// one.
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
    use lithium_protocol::{Limit, Used, Window as Named};
    use opentui::testing::TestApp;
    use std::num::NonZeroU32;

    const NOW: u64 = 1_767_225_600;

    fn heard(minutes: u32, models: Option<Models>, used: Option<u8>, resets: Option<u64>, ago: u64) -> Heard {
        let window = Named { minutes: NonZeroU32::new(minutes).unwrap(), models };
        let used = used.map(|used| Used::try_from(used).unwrap());
        Heard { limit: Limit::new(window, used, resets.map(|resets| NOW + resets)).unwrap(), heard: NOW - ago }
    }

    /// Each way to say the limits, as its words and the colour of each window in it, fullest first.
    fn shown(app: &App, windows: Vec<Heard>) -> Vec<(String, Vec<Option<Color>>)> {
        let said = said(&Limits::Heard { windows }, NOW, &app.theme());
        assert_eq!(said.kept.len(), 2, "limits heard gave way before the model and the mode");
        let shown = |Form(spans): &Form| {
            let text = spans.iter().map(|span| span.content.as_ref()).collect::<String>();
            let windows = spans.iter().filter(|span| !span.content.starts_with([' ', '('])).map(|span| span.style.fg);
            (text, windows.collect())
        };
        said.fuller.iter().chain(&said.kept).map(shown).collect()
    }

    fn texts(app: &App, windows: Vec<Heard>) -> Vec<String> {
        shown(app, windows).into_iter().map(|(text, _)| text).collect()
    }

    /// A window near its limit takes the theme's warning colour and one at it the error's, and nothing else of the
    /// limits is louder than the theme's muted colour; the most used window is the one kept last.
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

    /// What the provider left out is not said and never shown as nothing used; a window that has reset says so; a
    /// window that says only when it resets gives way with the reset times; and the age of the oldest window said
    /// shows once it is a quarter of an hour old, in every form but the last, and counts only the windows the form
    /// says.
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

    /// Limits of which nothing is known but when they reset are said by when the first resets, and that is kept.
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

    /// A window is named by its length in the fewest words, and by the models it alone counts.
    #[test]
    fn a_window_is_named_by_its_length_and_the_models_it_counts() {
        let names: Vec<String> = [(10_080, None), (300, None), (90, None), (1440, Some(Models::Opus))]
            .into_iter()
            .map(|(minutes, models)| Window::of(&heard(minutes, models, Some(1), None, 0), NOW).name)
            .collect();

        assert_eq!(names, ["7d", "5h", "90m", "1d Opus"]);
    }
}
