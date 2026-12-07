//! What the interface says of the threads a daemon has on disk and does not list, so that none goes missing unsaid.

use crate::fit::{folder_as_shown, one_line};
use lithium_client::data::{NotLoadedReason, ThreadNotLoaded};
use opentui::prelude::App;
use std::path::Path;

/// `home` is the one folders are shown from, and `machine` the name of the daemon's machine where it is not this one.
pub fn message(app: &App, not_loaded: &[ThreadNotLoaded], home: Option<&str>, machine: Option<&str>) -> Option<String> {
    let first = not_loaded.first()?;
    let count = |why| not_loaded.iter().filter(|not| not.why == why).count();
    let reasons =
        [NotLoadedReason::Newer, NotLoadedReason::Older, NotLoadedReason::Unreadable, NotLoadedReason::NoAgent];
    let mut parts = Vec::new();
    for (count, why) in reasons.map(|why| (count(why), why)).into_iter().filter(|(count, _)| *count > 0) {
        let threads = match (parts.is_empty(), count) {
            (true, 1) => "1 thread".to_owned(),
            (true, count) => format!("{count} threads"),
            (false, count) => count.to_string(),
        };
        parts.push(match why {
            NotLoadedReason::Newer => format!("{threads} written by a newer Lithium"),
            NotLoadedReason::Older => format!("{threads} written by an older Lithium"),
            NotLoadedReason::Unreadable if count == 1 => format!("{threads} whose file cannot be read"),
            NotLoadedReason::Unreadable => format!("{threads} whose files cannot be read"),
            NotLoadedReason::NoAgent => format!("{threads} of an account since removed"),
        });
    }
    let listed = match parts.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => return None,
    };
    let folder = Path::new(&first.file).parent().map_or_else(String::new, |folder| folder.display().to_string());
    let mut folder = one_line(app, &folder_as_shown(&folder, home));
    if let Some(machine) = machine {
        folder = format!("{folder} on {}", one_line(app, machine));
    }
    let left = if not_loaded.len() == 1 { "Its file is left as it is" } else { "Their files are left as they are" };
    Some(format!("Not listed: {listed}. {left} in {folder}."))
}
