//! The words a thread's page gives the user's usage limits on its agent's provider account, as the daemon last heard
//! of them, from the fullest to the least, for the page to choose among as its room allows.

use crate::fit::{columns, one_line};
use nullcode_protocol::{Heard, Limit, Limits};
use opentui::prelude::*;
use opentui::style::Span;
use std::cmp::Reverse;

/// How old a report of the limits is before the page says how old, since a number that old may no longer hold.
const OLD_AFTER: u64 = 15 * 60;

/// How much of a window is used before it shows in the colour of a warning, as Claude Code warns.
const NEAR: u8 = 75;

/// The ways to say a thread's limits, fullest first.
pub struct Said {
    /// For limits heard, the last is the most used window alone, which the row keeps after everything else, and the
    /// one before it is that window with how old the report is, once that matters, which the row keeps after the
    /// model and the mode, since a number shown without its age would seem to hold now.
    pub forms: Vec<Form>,
    /// Whether the limits keep their room before the model and the mode do, as limits heard do, which the user must
    /// always be able to see; words that say nothing is known of them give way first.
    pub heard: bool,
}

/// One way to say the limits, a window at a time, each in its colour.
#[derive(Clone)]
pub struct Form(pub Vec<Span<'static>>);

impl Form {
    pub fn columns(&self, app: &App) -> usize {
        self.0.iter().map(|span| columns(app, &span.content)).sum()
    }
}

/// The ways to say `limits` at `now`, in seconds since the Unix epoch, in the theme's muted colour: limits heard as
/// each window with how much of it is used and when it resets; then without when; then the most used window alone.
/// Each says how old the report is once that matters, but for a last form that says that window alone without its
/// age; a window near its limit is in the colour of a warning, and one at its limit in the colour of an error.
pub fn said(app: &App, limits: &Limits, now: u64, theme: &Theme) -> Said {
    let words = |texts: &[&str]| texts.iter().map(|text| Form(vec![(*text).to_owned().fg(theme.muted)])).collect();
    let windows = match limits {
        Limits::NoSource => return Said { forms: words(&["limits: no source"]), heard: false },
        Limits::NotYetKnown => {
            return Said { forms: words(&["limits: not yet known", "limits: unknown"]), heard: false };
        }
        Limits::Heard { windows } => windows,
    };
    let windows: Vec<Window> = windows.iter().filter_map(|heard| Window::of(app, heard, now)).collect();
    // The first of the most used, as a window whose use is not known comes after every other.
    let Some(most) = windows.iter().min_by_key(|window| Reverse(window.used)) else {
        return Said { forms: Vec::new(), heard: true };
    };
    let all: Vec<&Window> = windows.iter().collect();
    let least = form(&[most], theme, Window::used);
    let forms = vec![
        aged(form(&all, theme, Window::whole), &all, now, theme),
        aged(form(&all, theme, Window::used), &all, now, theme),
        aged(least.clone(), &[most], now, theme),
        least,
    ];
    Said { forms, heard: true }
}

/// `windows`, each in the words `said` gives it.
fn form(windows: &[&Window], theme: &Theme, said: fn(&Window) -> String) -> Form {
    let mut spans = Vec::new();
    for window in windows {
        if !spans.is_empty() {
            spans.push(" · ".fg(theme.muted));
        }
        let color = match window.used {
            Some(100..) => theme.error,
            Some(used) if used >= NEAR => theme.warning,
            _ => theme.muted,
        };
        spans.push(said(window).fg(color));
    }
    Form(spans)
}

/// `form`, which says `windows`, and how long ago the oldest of them was heard, once that matters.
fn aged(Form(mut spans): Form, windows: &[&Window], now: u64, theme: &Theme) -> Form {
    let oldest = windows.iter().map(|window| window.heard).min().unwrap_or(now);
    let age = now.saturating_sub(oldest);
    if age >= OLD_AFTER {
        spans.push(format!(" ({} ago)", duration(age)).fg(theme.muted));
    }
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
    /// The window `heard` at `now`, unless nothing was heard of it but its name.
    fn of(app: &App, Heard { limit: Limit { window, used, resets }, heard }: &Heard, now: u64) -> Option<Self> {
        let (used, resets) = match *resets {
            None => (*used, Reset::Unknown),
            Some(resets) if resets > now => (*used, Reset::In(resets - now)),
            Some(_) => (None, Reset::Passed),
        };
        let said = used.is_some() || !matches!(resets, Reset::Unknown);
        said.then(|| Self { name: one_line(app, window), used, resets, heard: *heard })
    }

    /// The window's name, how much of it is used, and when it resets.
    fn whole(&self) -> String {
        match (&self.resets, self.used) {
            (Reset::In(left), Some(used)) => format!("{} {used}%, resets in {}", self.name, duration(*left)),
            (Reset::In(left), None) => format!("{} resets in {}", self.name, duration(*left)),
            (Reset::Unknown | Reset::Passed, _) => self.used(),
        }
    }

    /// The window's name and how much of it is used.
    fn used(&self) -> String {
        match (&self.resets, self.used) {
            (Reset::Passed, _) => format!("{} has reset", self.name),
            (_, Some(used)) => format!("{} {used}%", self.name),
            (_, None) => self.whole(),
        }
    }
}

/// `seconds` in one unit, rounded down: in days from two days, in hours from two hours, and else in minutes, at least
/// one.
fn duration(seconds: u64) -> String {
    match (seconds / 86_400, seconds / 3600, seconds / 60) {
        (days, ..) if days >= 2 => format!("{days}d"),
        (_, hours, _) if hours >= 2 => format!("{hours}h"),
        (.., minutes) => format!("{}m", minutes.max(1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentui::testing::TestApp;

    const NOW: u64 = 1_767_225_600;

    fn heard(window: &str, used: Option<u8>, resets: Option<u64>, ago: u64) -> Heard {
        Heard {
            limit: Limit { window: window.to_owned(), used, resets: resets.map(|resets| NOW + resets) },
            heard: NOW - ago,
        }
    }

    /// Each way to say the limits, as its words and the colour of each window in it, fullest first.
    fn shown(app: &App, windows: Vec<Heard>) -> Vec<(String, Vec<Option<Color>>)> {
        let said = said(app, &Limits::Heard { windows }, NOW, &app.theme());
        assert!(said.heard, "limits heard gave way before the model and the mode");
        let shown = |Form(spans): &Form| {
            let text = spans.iter().map(|span| span.content.as_ref()).collect::<String>();
            let windows = spans.iter().filter(|span| !span.content.starts_with([' ', '('])).map(|span| span.style.fg);
            (text, windows.collect())
        };
        said.forms.iter().map(shown).collect()
    }

    /// A window near its limit takes the theme's warning colour and one at it the error's, and nothing else of the
    /// limits is louder than the theme's muted colour; the most used window is the one kept last.
    #[test]
    fn a_window_near_or_at_its_limit_alone_takes_the_colour_that_says_so() {
        let app = TestApp::new(80, 10);
        let theme = app.theme();
        let windows = vec![heard("5h", Some(100), Some(1800), 60), heard("7d", Some(75), Some(3 * 86_400), 60)];
        let near = vec![heard("5h", Some(74), Some(1800), 60), heard("7d", Some(75), Some(3 * 86_400), 60)];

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

    /// What the provider left out is not said and never shown as nothing used; a window it said nothing of but its
    /// name is not shown; a window that has reset says so; and the age of the oldest window said shows once it is a
    /// quarter of an hour old, in every form but the last, and counts only the windows the form says.
    #[test]
    fn a_window_says_only_what_was_heard_of_it_that_still_holds() {
        let app = TestApp::new(80, 10);
        let windows = vec![
            heard("5h", None, Some(3 * 3600), 60),
            heard("7d", Some(40), None, 60),
            heard("7d Opus", None, None, 60),
            heard("7d Sonnet", Some(90), Some(0), 15 * 60),
        ];

        let texts: Vec<String> = shown(&app, windows).into_iter().map(|(text, _)| text).collect();

        assert_eq!(
            texts,
            [
                "5h resets in 3h · 7d 40% · 7d Sonnet has reset (15m ago)",
                "5h resets in 3h · 7d 40% · 7d Sonnet has reset (15m ago)",
                "7d 40%",
                "7d 40%",
            ]
        );
    }

    /// A stretch of time is said in one unit, rounded down, and never as none.
    #[test]
    fn a_stretch_of_time_is_said_in_its_largest_unit_from_two_of_them() {
        let said: Vec<String> = [0, 59, 119, 7199, 7200, 172_799, 172_800].into_iter().map(duration).collect();

        assert_eq!(said, ["1m", "1m", "1m", "119m", "2h", "47h", "2d"]);
    }

    /// What says nothing is known of the limits gives way before the model and the mode, as limits heard do not.
    #[test]
    fn words_that_say_nothing_is_known_are_muted_and_give_way_first() {
        let app = TestApp::new(80, 10);
        let theme = app.theme();
        for (limits, words) in [
            (Limits::NotYetKnown, vec!["limits: not yet known", "limits: unknown"]),
            (Limits::NoSource, vec!["limits: no source"]),
        ] {
            let said = said(&app, &limits, NOW, &theme);
            let texts: Vec<&str> = said.forms.iter().map(|Form(spans)| spans[0].content.as_ref()).collect();
            assert_eq!((said.heard, texts), (false, words));
            assert!(said.forms.iter().all(|Form(spans)| spans[0].style.fg == Some(theme.muted)));
        }
        assert!(said(&app, &Limits::Heard { windows: Vec::new() }, NOW, &theme).forms.is_empty());
    }
}
