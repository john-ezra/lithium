//! The options Codex offers beside a model, as T3 Code offers them from Codex's own list of its models: how hard the
//! model reasons, and the service tier it answers on, a faster one among them where Codex offers one.

use super::protocol::ModelEntry;
use nullcode_protocol::{ModelOption, OptionValue};

/// The ids of the options, by which a selection names them.
pub(super) const EFFORT: &str = "reasoningEffort";
pub(super) const SERVICE_TIER: &str = "serviceTier";

/// The id of the service tier Codex runs on unless told otherwise, which Codex's list does not name.
const STANDARD: &str = "default";

/// What a reasoning effort is called, as T3 Code calls it, or its own id where T3 Code does not name it.
fn effort_label(effort: &str) -> &str {
    match effort {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        "ultra" => "Ultra",
        other => other,
    }
}

/// The options Codex's list offers beside the model `entry`: its reasoning efforts, Codex's default among them, and
/// its service tiers after the standard one, the default being the one Codex's list says or else the standard.
pub(super) fn model_options(entry: &ModelEntry) -> Vec<ModelOption> {
    let value = |id: &str, label: &str, description: &str, default: bool| OptionValue {
        id: id.to_owned(),
        label: label.to_owned(),
        description: description.to_owned(),
        default,
    };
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
        let standard = value(STANDARD, "Standard", "", default == STANDARD);
        let others = tiers.iter().map(|&(id, name, description)| value(id, name, description, id == default));
        let values = [standard].into_iter().chain(others).collect();
        options.push(ModelOption { id: SERVICE_TIER.to_owned(), label: "Service Tier".to_owned(), values });
    }
    options
}
