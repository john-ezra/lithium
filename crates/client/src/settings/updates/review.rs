//! What the user is agreeing to, from the offers selected when the confirmation opened.

use super::{Channel, PACKAGES, ReleaseStatus, UpdateOffer, Updates, package_name};
use crate::search::capitalized;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateReview {
    pub title: String,
    pub subtitle: String,
    pub columns: Vec<String>,
    pub machines: Vec<Vec<String>>,
    pub skipped: Vec<(String, String)>,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
}

struct Target<'a> {
    name: &'a str,
    channel: Channel,
    packages: Vec<(&'a str, &'a str)>,
}

impl<T: Copy + Eq> Updates<T> {
    /// A late answer may change a reason for skipping a machine, never add it to the selected machines.
    pub fn install_asked(&self, only: Option<usize>) -> Option<UpdateReview> {
        let mut targets = Vec::new();
        let mut skipped = Vec::new();
        let mut restarts = Vec::new();
        let mut warnings = Vec::new();
        let mut reopening = false;
        for row in &self.rows {
            let Some(ReleaseStatus { channel, update: Some(update), .. }) =
                row.status.as_ref().filter(|_| row.selected)
            else {
                if only.is_none() {
                    let why = row.left_out().unwrap_or("up to date");
                    skipped.push((row.name().to_owned(), capitalized(why)));
                }
                continue;
            };
            // Older machines offer a single archive without naming its individual packages.
            let packages = if update.changes.is_empty() {
                vec![("Bundle", update.target.as_str())]
            } else {
                update.changes.iter().map(|p| (package_name(p), p.version.as_str())).collect()
            };
            targets.push(Target { name: row.name(), channel: *channel, packages });
            let name = row.machine.as_deref().unwrap_or("this machine");
            if update.restarts() {
                restarts.push(name);
                if let Some(cost) = interruption(name, update) {
                    warnings.push(cost);
                }
            }
            if !update.affected.is_empty() {
                warnings.push(format!(
                    "Conversations between {name} and {} may need matching protocol updates.",
                    update.affected.join(", ")
                ));
            }
            if row.machine.is_none() {
                reopening = update.changes.is_empty() || crate::reopen::changed(&update.changes);
            }
        }

        let channel = targets.first()?.channel;
        let count = targets.len();
        let total = self.rows.len();
        let title = if only.is_some() || total == 1 {
            "Update Lithium?".to_owned()
        } else if count == total {
            format!("Update {count} machines?")
        } else {
            format!("Update {count} of {total} machines?")
        };
        let mut notes = vec![match restarts.as_slice() {
            [] => "Agents and terminals will keep running.".to_owned(),
            [_] if count == 1 => "The daemon will restart.".to_owned(),
            [name] => format!("The daemon will restart on {name}."),
            names if names.len() == count => format!("All {count} daemons will restart."),
            [others @ .., last] => format!("Daemons will restart on {} and {last}.", others.join(", ")),
        }];
        if reopening {
            notes.push("Lithium will reopen here with your draft intact.".to_owned());
        }
        let mut review = UpdateReview {
            title,
            subtitle: String::new(),
            columns: vec!["Machine".into()],
            machines: Vec::new(),
            skipped,
            notes,
            warnings,
        };
        review.table(&targets, channel);
        Some(review)
    }
}

impl UpdateReview {
    fn table(&mut self, targets: &[Target<'_>], channel: Channel) {
        let shared = targets.iter().all(|t| t.channel == channel);
        if shared {
            self.subtitle = format!("{channel:?}");
        } else {
            self.columns.push("Channel".into());
        }

        let packages = targets.iter().flat_map(|t| t.packages.iter().copied());
        let mut labels = Vec::new();
        for (name, _) in packages.clone() {
            if !labels.contains(&name) {
                labels.push(name);
            }
        }
        labels.sort_by_key(|label| PACKAGES.iter().position(|(_, name)| name == label).unwrap_or(PACKAGES.len()));
        self.columns.extend(labels.iter().map(|label| label.to_string()));

        // A release may carry packages forward from different builds. Shorten only a suffix shared by every cell.
        let common = common_build(packages.map(|(_, version)| version)).filter(|_| shared);
        if let Some(number) = common {
            self.subtitle = format!("{} · Build {number}", self.subtitle);
        }
        for target in targets {
            let mut cells = vec![target.name.to_owned()];
            if !shared {
                cells.push(format!("{:?}", target.channel));
            }
            for label in &labels {
                let version = target.packages.iter().find(|(name, _)| name == label).map_or("-", |(_, v)| *v);
                let shown = match (common, version.rsplit_once("-build.")) {
                    (Some(_), Some((base, _))) => base,
                    _ => version,
                };
                cells.push(shown.to_owned());
            }
            self.machines.push(cells);
        }
    }
}

fn common_build<'a>(mut versions: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let (_, build) = versions.next()?.rsplit_once("-build.")?;
    let suffix = format!("-build.{build}");
    (!build.is_empty() && build.bytes().all(|c| c.is_ascii_digit()) && versions.all(|v| v.ends_with(&suffix)))
        .then_some(build)
}

fn interruption(name: &str, update: &UpdateOffer) -> Option<String> {
    let mut ends = Vec::new();
    match update.turns {
        0 => {}
        1 => ends.push("1 active turn".to_owned()),
        n => ends.push(format!("{n} active turns")),
    }
    match update.terminals {
        0 => {}
        1 => ends.push("all processes in 1 terminal".to_owned()),
        n => ends.push(format!("all processes in {n} terminals")),
    }
    if ends.is_empty() {
        return None;
    }
    let mut warning = format!("Restarting on {name} will end {}.", ends.join(" and "));
    if !update.threads.is_empty() {
        warning.push_str(&format!(" Affected threads include “{}”.", update.threads.join("”, “")));
    }
    Some(warning)
}
