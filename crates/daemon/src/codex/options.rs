use super::protocol::ModelEntry;
use crate::accounts::StandardSpeed;
use crate::agent::effort_label;
use lithium_protocol::{ModelOption, OptionValue};

/// A selection names the options by these ids.
pub(super) const EFFORT: &str = "reasoningEffort";
pub(super) const SERVICE_TIER: &str = "serviceTier";

/// The tier Codex runs on unless told otherwise, which Codex's list does not name.
const STANDARD: &str = "default";

fn value(id: &str, label: &str, description: &str, default: bool) -> OptionValue {
    OptionValue { id: id.to_owned(), label: label.to_owned(), description: description.to_owned(), default }
}

/// Codex may otherwise take a faster tier from the user's own settings or the model's default.
pub(super) fn standard_speed() -> StandardSpeed {
    (SERVICE_TIER.to_owned(), standard_tier(true))
}

fn standard_tier(default: bool) -> OptionValue {
    value(STANDARD, "Standard", "", default)
}

pub(super) fn model_options(entry: &ModelEntry) -> Vec<ModelOption> {
    let mut options = Vec::new();
    let efforts: Vec<_> = (entry.supported_reasoning_efforts.iter())
        .map(|offered| {
            let effort = offered.reasoning_effort.as_str();
            value(effort, effort_label(effort), "", effort == entry.default_reasoning_effort)
        })
        .collect();
    if !efforts.is_empty() {
        options.push(ModelOption { id: EFFORT.to_owned(), label: "Reasoning".to_owned(), values: efforts });
    }
    // A Codex older than its list's service tiers names only their ids.
    let tiers: Vec<(&str, &str, &str)> = match entry.service_tiers.is_empty() {
        false => entry.service_tiers.iter().map(|tier| (&*tier.id, &*tier.name, &*tier.description)).collect(),
        true => {
            entry.additional_speed_tiers.iter().map(|id| (&**id, if id == "fast" { "Fast" } else { id }, "")).collect()
        }
    };
    if !tiers.is_empty() {
        let default = entry.default_service_tier.as_deref().filter(|tier| tiers.iter().any(|(id, ..)| id == tier));
        let default = default.unwrap_or(STANDARD);
        let standard = standard_tier(default == STANDARD);
        let others = tiers.iter().map(|&(id, name, description)| value(id, name, description, id == default));
        let values = [standard].into_iter().chain(others).collect();
        options.push(ModelOption { id: SERVICE_TIER.to_owned(), label: "Service Tier".to_owned(), values });
    }
    options
}
