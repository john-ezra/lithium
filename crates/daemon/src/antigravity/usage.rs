//! The limits on an Antigravity plan, as `agy usage --json` says them, as T3 Code reads them: two groups of models
//! counted apart, Gemini's and the other makers' it offers, Claude and GPT, each with a five-hour and a weekly bucket,
//! each saying what fraction of it is left and when it resets. Each bucket becomes a window in Lithium's own values,
//! named by its group and its length, never in `agy`'s words, which are its to change.

use lithium_protocol::{Limit, Models, Used, Window};
use serde::Deserialize;
use serde_json::Value;
use std::num::NonZeroU32;

/// The windows `printed`, all that `agy usage --json` printed, tells of, or `None` if it tells of none, as when `agy`
/// is not signed in, says it failed, or is older than 1.5.22, which has no `usage`.
pub(super) fn limits(printed: &[u8]) -> Option<Vec<Limit>> {
    let printed: Printed = serde_json::from_slice(printed).ok()?;
    if printed.status != "SUCCESS" {
        return None;
    }
    let buckets = printed.command.data.groups.into_iter().flat_map(|group| group.buckets);
    let windows: Vec<Limit> =
        buckets.filter_map(|bucket| serde_json::from_value::<Bucket>(bucket).ok()?.limit()).collect();
    (!windows.is_empty()).then_some(windows)
}

#[derive(Deserialize)]
struct Printed {
    status: String,
    command: Command,
}

#[derive(Deserialize)]
struct Command {
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    /// Each read by itself, so one Lithium cannot read costs only itself.
    #[serde(default)]
    buckets: Vec<Value>,
}

#[derive(Deserialize)]
struct Bucket {
    /// Its group's name for it and its length, as `gemini-5h` or `3p-weekly`.
    id: String,
    /// `5h` or `weekly`.
    window: String,
    remaining_fraction: f64,
    /// In ISO 8601; the Unix epoch for a bucket not yet touched, whose window has not begun.
    #[serde(default)]
    reset_time: Option<String>,
}

impl Bucket {
    /// The window it is, or `None` for one of a group or a length Lithium does not know.
    fn limit(self) -> Option<Limit> {
        let models = match self.id.split_once('-')?.0 {
            "gemini" => Models::Gemini,
            "3p" => Models::ClaudeAndGpt,
            _ => return None,
        };
        let minutes = match self.window.as_str() {
            "5h" => 5 * 60,
            "weekly" => 7 * 24 * 60,
            _ => return None,
        };
        let window = Window { minutes: NonZeroU32::new(minutes).expect("a window spans time"), models: Some(models) };
        let resets = self.reset_time.and_then(|at| at.parse::<jiff::Timestamp>().ok());
        let resets = resets.and_then(|at| u64::try_from(at.as_second()).ok()).filter(|at| *at > 0);
        Limit::new(window, Used::of_percent((1.0 - self.remaining_fraction) * 100.0), resets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What `agy` 1.5.22 printed, with its words for each group and bucket and the fields Lithium does not read.
    fn printed(gemini_weekly_left: f64) -> Vec<u8> {
        let bucket = |id: &str, window: &str, left: f64, reset: &str| {
            json!({"id": id, "name": "Limit Remaining", "description": "", "window": window,
                   "remaining_fraction": left, "reset_time": reset})
        };
        let gemini = [
            bucket("gemini-weekly", "weekly", gemini_weekly_left, "2026-12-08T08:28:49Z"),
            bucket("gemini-5h", "5h", 1.0, "2026-12-03T02:36:22Z"),
        ];
        let others = [bucket("3p-weekly", "weekly", 1.0, "1970-01-01T00:00:00Z"), bucket("3p-hourly", "1h", 0.5, "")];
        let groups = [
            json!({"name": "Gemini Models", "description": "", "buckets": gemini}),
            json!({"name": "Claude and GPT models", "description": "", "buckets": others}),
        ];
        serde_json::to_vec(&json!({"conversation_id": "", "status": "SUCCESS", "response": "", "num_turns": 0,
            "command": {"name": "usage", "data": {"description": "", "groups": groups}}}))
        .unwrap()
    }

    /// A bucket's fraction is what is left, so a window shows what is used; one not yet touched resets at no time the
    /// page can say; and a bucket of a length Lithium does not know is not shown.
    #[test]
    fn each_bucket_shows_as_much_used_as_agy_says_is_not_left() {
        let at = |text: &str| u64::try_from(text.parse::<jiff::Timestamp>().unwrap().as_second()).ok();
        let window = |minutes, models| Window { minutes: NonZeroU32::new(minutes).unwrap(), models: Some(models) };
        let mut heard = limits(&printed(0.25)).unwrap();
        heard.sort_by_key(|limit| (limit.window().minutes, format!("{:?}", limit.window().models)));
        let mut expected = vec![
            Limit::new(window(300, Models::Gemini), Used::of_percent(0.0), at("2026-12-03T02:36:22Z")),
            Limit::new(window(10_080, Models::Gemini), Used::of_percent(75.0), at("2026-12-08T08:28:49Z")),
            Limit::new(window(10_080, Models::ClaudeAndGpt), Used::of_percent(0.0), None),
        ]
        .into_iter()
        .map(Option::unwrap)
        .collect::<Vec<_>>();
        expected.sort_by_key(|limit| (limit.window().minutes, format!("{:?}", limit.window().models)));
        assert_eq!(heard, expected);
    }
}
