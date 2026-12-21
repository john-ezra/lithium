//! The group names the expected skills. Only a complete local observation can establish a missing link.

use super::{Configuration, Line};
use crate::accounts::provider_name;
use crate::fit::{one_line, shown_reason, wrapped};
use lithium_client::data::{Harness, SkillAccess};
use opentui::prelude::App;
use std::collections::{BTreeMap, BTreeSet};

fn skills<'a>(status: &'a Configuration, catalogue: &'a [String]) -> BTreeSet<&'a String> {
    catalogue.iter().chain(status.source.iter().flat_map(|folder| &folder.skills)).collect()
}

fn found(access: &SkillAccess) -> bool {
    matches!(access, SkillAccess::Linked | SkillAccess::Existing | SkillAccess::Native)
}

pub(super) fn summary(status: &Configuration, catalogue: &[String]) -> String {
    let library = match &status.source {
        None => "No library".into(),
        Some(folder) if folder.unavailable => "Library unavailable".into(),
        Some(folder) if folder.skills.len() == 1 => "1 skill".into(),
        Some(folder) => format!("{} skills", folder.skills.len()),
    };
    let Some(report) = &status.report else { return format!("{library} · Links unknown") };
    let names = skills(status, catalogue);
    let instructions = status.source.as_ref().is_some_and(|folder| folder.instructions.is_some());
    let mut missing = 0;
    let mut review = report.problem.is_some();
    for harness in &report.providers {
        let Some(seen) = report.observed.get(harness).filter(|seen| seen.problem.is_none()) else {
            review = true;
            continue;
        };
        let access = names.iter().map(|name| seen.skills.get(*name).unwrap_or(&SkillAccess::Missing));
        for item in access.chain(instructions.then_some(&seen.instructions)) {
            if *item == SkillAccess::Missing {
                missing += 1;
            } else if !found(item) {
                review = true;
            }
        }
    }
    let mut details = vec![library];
    if missing > 0 {
        let noun = if missing == 1 { "link" } else { "links" };
        details.push(format!("{missing} missing {noun}"));
    }
    if review {
        details.push("Check links".into());
    }
    if let Some(peers) = &status.peers
        && peers.plan.is_some()
    {
        details.push(
            match peers.status.as_str() {
                "Current" => "Sync current",
                "Pending" => "Sync pending",
                "Conflict" => "Sync conflict",
                _ => "Sync unknown",
            }
            .into(),
        );
    }
    details.join(" · ")
}

fn label(app: &App, access: &SkillAccess) -> String {
    match access {
        SkillAccess::Linked => "Linked".into(),
        SkillAccess::Existing => "Manual link".into(),
        SkillAccess::Native => "Local (unverified)".into(),
        SkillAccess::Missing => "Missing".into(),
        SkillAccess::Disabled => "Disabled".into(),
        SkillAccess::Conflict => "Conflict".into(),
        SkillAccess::Blocked(why) => format!("Blocked ({})", shown_reason(app, why)),
    }
}

pub(super) fn lines(app: &App, lines: &mut Vec<Line>, width: usize, status: &Configuration, catalogue: &[String]) {
    let say = |lines: &mut Vec<Line>, text: &str| {
        lines.extend(wrapped(app, &one_line(app, text), width).into_iter().map(Line::Said));
    };
    say(lines, &summary(status, catalogue));
    let Some(report) = &status.report else { return };
    if let Some(why) = &report.problem {
        say(lines, &shown_reason(app, why));
    }
    if let Some(peers) = &status.peers {
        for name in &peers.conflicts {
            say(lines, &format!("Sync conflict · {}", one_line(app, name)));
        }
        for issue in &peers.issues {
            say(lines, issue);
        }
    }
    let expected = skills(status, catalogue);
    for harness in Harness::ALL {
        let name = provider_name(harness.id());
        let state = if report.providers.contains(&harness) { "" } else { " · Provider off" };
        lines.extend(wrapped(app, &format!("{name}{state}"), width).into_iter().map(Line::Heading));
        let Some(seen) = report.observed.get(&harness) else {
            say(lines, "Links unknown");
            continue;
        };
        if let Some(why) = &seen.problem {
            say(lines, &shown_reason(app, why));
            continue;
        }
        let names = expected.iter().copied().chain(seen.skills.keys().filter(|name| !expected.contains(name)));
        let mut groups = BTreeMap::<_, Vec<String>>::new();
        let (mut present, mut total) = (0, 0);
        for name in names {
            let access = seen.skills.get(name).unwrap_or(&SkillAccess::Missing);
            total += 1;
            let found = found(access);
            present += usize::from(found);
            // Show missing or conflicting skills before the longer lists of working ones.
            groups.entry((found, label(app, access))).or_default().push(one_line(app, name));
        }
        let count = match (total, &status.source) {
            (0, _) => "No skills".into(),
            (_, None) => format!("{present}/{total} found"),
            _ => format!("{present}/{total} linked"),
        };
        say(lines, &format!("{count} · Instructions · {}", label(app, &seen.instructions)));
        for ((_, state), names) in groups {
            say(lines, &format!("{state} · {}", names.join(", ")));
        }
    }
}
