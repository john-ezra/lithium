//! Other programs read the JSON, whose fields [`Hourly`] names, so it is printed exactly. Only the plain text is cleaned
//! for display.

use crate::fit::plain_text;
use lithium_client::amounts::{clock, dollars, tokens};
use lithium_client::data::{Cost, Tokens};
use lithium_client::usage::{Hourly, NOTHING_COUNTED};
use std::collections::BTreeMap;
use std::path::Path;

pub const HELP: &str = "\
Usage: lithium usage [--since <seconds>] [--json]

Print the tokens and estimated API cost of this machine's threads, deleted
ones included, with what it last had from the other machines of its group.

  --since <seconds>  Count the hours that began at or after this Unix time
                     (default: 30 days ago)
  --json             Print JSON, with a row for each UTC hour and model";

/// Counted where `--since` is not given.
const DAYS: u64 = 30;

#[derive(Debug, PartialEq, Eq)]
pub struct UsageCommand {
    /// In seconds since the Unix epoch.
    since: Option<u64>,
    json: bool,
}

pub fn command(args: &[&str]) -> Result<UsageCommand, String> {
    let mut args = args.iter().copied();
    let (mut since, mut json) = (None, false);
    while let Some(arg) = args.next() {
        match arg {
            "--json" => json = true,
            "--since" => {
                let seconds = args.next().and_then(|seconds| seconds.parse().ok());
                since = Some(seconds.ok_or("--since needs a Unix time in seconds")?);
            }
            flag if flag.starts_with('-') => return Err(format!("unknown option '{flag}'")),
            _ => return Err(format!("unexpected argument '{arg}'")),
        }
    }
    Ok(UsageCommand { since, json })
}

/// What to print, as of `now` in seconds since the Unix epoch. Only the daemon at `path` is asked, and one that is not
/// running is not started.
pub async fn run(command: UsageCommand, path: &Path, now: u64) -> Result<String, String> {
    let since = command.since.unwrap_or(now.saturating_sub(DAYS * 24 * 60 * 60));
    let hourly = Hourly::since(path, since, now).await.map_err(|error| error.to_string())?;
    if command.json {
        return serde_json::to_string(&hourly).map_err(|error| error.to_string());
    }
    Ok(plain_text(summary(&hourly)))
}

/// Each model's whole, then which machines the figures hold beside this one.
fn summary(hourly: &Hourly) -> String {
    let mut models: BTreeMap<(&str, &str), (Tokens, Option<Cost>)> = BTreeMap::new();
    for used in &hourly.used {
        let (sum, price) = models.entry((&used.provider, &used.model)).or_insert((Tokens::NONE, None));
        *sum += used.tokens;
        if let Some(more) = used.cost {
            *price.get_or_insert_default() += more;
        }
    }
    let rows: Vec<[String; 4]> = models
        .into_iter()
        .map(|((provider, model), (used, cost))| {
            let cost = cost.map_or("no price".to_owned(), |cost| dollars(cost.total()));
            [provider.to_owned(), model.to_owned(), format!("{} tokens", tokens(used.total())), cost]
        })
        .collect();
    let widest = |at: usize| rows.iter().map(|row| row[at].chars().count()).max().unwrap_or(0);
    let (provider, model, used) = (widest(0), widest(1), widest(2));
    let row = |[of, name, count, cost]: &[String; 4]| format!("{of:provider$}  {name:model$}  {count:>used$}  {cost}");
    let mut lines = vec![format!("Since {}", clock(hourly.since))];
    lines.extend(rows.iter().map(row));
    if rows.is_empty() {
        lines.push(NOTHING_COUNTED.to_owned());
    }
    let cached = hourly.cached.iter();
    lines.extend(cached.map(|held| format!("{} included as of {}.", held.machine, clock(held.confirmed))));
    let missing = hourly.missing.iter();
    lines.extend(missing.map(|machine| format!("{machine} is not included: this machine holds none of its figures.")));
    lines.join("\n")
}
