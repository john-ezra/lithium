use crate::accounts::StandardSpeed;
use crate::agent::effort_label;
use lithium_protocol::{Model, ModelList, ModelOption, OptionValue, Options};
use serde::Deserialize;
use std::collections::BTreeMap;

/// The only fields the adapter passes on, since what else the SDK lists may be the account's.
pub const MODEL_FIELDS: [&str; 7] = [
    "value",
    "resolvedModel",
    "displayName",
    "description",
    "supportsEffort",
    "supportedEffortLevels",
    "supportsFastMode",
];

const EFFORT: &str = "effort";
const FAST_MODE: &str = "fastMode";
const CONTEXT_WINDOW: &str = "contextWindow";

/// Names no effort, so that Claude Code runs at its own.
const DEFAULT_EFFORT: &str = "default";

/// The SDK's name for whichever model Claude Code runs on unless told otherwise, chosen by naming none.
const DEFAULT_MODEL: &str = "default";

/// What Claude Code appends to a model's name for its larger context window.
const LARGER_WINDOW: &str = "[1m]";
const LARGER: &str = "1m";

const FAST: &str = "on";
const NORMAL: &str = "off";

pub(super) struct ResolvedOptions {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fast: Option<bool>,
}

pub(super) fn compile(model: Option<&str>, options: &Options) -> ResolvedOptions {
    let chosen = |option: &str| options.get(option).map(|value| value.id.as_str());
    let window = if chosen(CONTEXT_WINDOW) == Some(LARGER) { LARGER_WINDOW } else { "" };
    let named = model.filter(|model| !(*model == DEFAULT_MODEL && window.is_empty()));
    ResolvedOptions {
        model: named.map(|model| format!("{model}{window}")),
        effort: chosen(EFFORT).filter(|effort| *effort != DEFAULT_EFFORT).map(str::to_owned),
        fast: chosen(FAST_MODE).map(|fast| fast == FAST),
    }
}

fn value(id: &str, label: &str, default: bool) -> OptionValue {
    OptionValue { id: id.to_owned(), label: label.to_owned(), description: String::new(), default }
}

fn normal_speed() -> OptionValue {
    value(NORMAL, "Normal", true)
}

pub(super) fn standard_speed() -> StandardSpeed {
    (FAST_MODE.to_owned(), normal_speed())
}

/// A model listed again with its larger context window becomes that model with the window to choose. `None` if `listed`
/// holds no list.
pub fn models(listed: serde_json::Value) -> Option<ModelList> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Listed {
        #[serde(default, deserialize_with = "crate::agent::reading::lenient")]
        value: Option<String>,
        #[serde(default, deserialize_with = "crate::agent::reading::lenient")]
        resolved_model: Option<String>,
        #[serde(default, deserialize_with = "crate::agent::reading::lenient")]
        display_name: Option<String>,
        #[serde(default, deserialize_with = "crate::agent::reading::lenient")]
        description: Option<String>,
        #[serde(default, deserialize_with = "crate::agent::reading::lenient")]
        supports_effort: Option<bool>,
        #[serde(default, deserialize_with = "crate::agent::reading::lenient")]
        supported_effort_levels: Option<Vec<String>>,
        #[serde(default, deserialize_with = "crate::agent::reading::lenient")]
        supports_fast_mode: Option<bool>,
    }
    let listed: Vec<Listed> = serde_json::from_value(listed).ok()?;
    let listed: Vec<Listed> =
        listed.into_iter().filter(|model| model.value.as_ref().is_some_and(|id| !id.trim().is_empty())).collect();
    let ids: Vec<&str> = listed.iter().filter_map(|model| model.value.as_deref()).collect();
    let windowed = |id: &str| !id.ends_with(LARGER_WINDOW) && ids.contains(&format!("{id}{LARGER_WINDOW}").as_str());
    let (mut models, mut options) = (Vec::new(), BTreeMap::new());
    let mut resolved: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for model in &listed {
        let Some(id) = model.value.clone() else { continue };
        let windowless = id.strip_suffix(LARGER_WINDOW).filter(|base| ids.contains(base));
        if let Some(stands_for) = model.resolved_model.clone().filter(|stands_for| !stands_for.trim().is_empty()) {
            resolved.entry(windowless.unwrap_or(&id).to_owned()).or_default().push(stands_for);
        }
        if windowless.is_some() {
            continue;
        }
        let mut offered = Vec::new();
        let levels = model.supported_effort_levels.iter().flatten().filter(|_| model.supports_effort == Some(true));
        let levels: Vec<_> = levels.map(|level| value(level, effort_label(level), false)).collect();
        if !levels.is_empty() {
            let values = [value(DEFAULT_EFFORT, "Default", true)].into_iter().chain(levels).collect();
            offered.push(ModelOption { id: EFFORT.to_owned(), label: "Reasoning".to_owned(), values });
        }
        if model.supports_fast_mode == Some(true) {
            let values = vec![normal_speed(), value(FAST, "Fast", false)];
            offered.push(ModelOption { id: FAST_MODE.to_owned(), label: "Fast Mode".to_owned(), values });
        }
        if windowed(&id) {
            let values = vec![value("200k", "200k", true), value(LARGER, "1M", false)];
            offered.push(ModelOption { id: CONTEXT_WINDOW.to_owned(), label: "Context Window".to_owned(), values });
        }
        if !offered.is_empty() {
            options.insert(id.clone(), offered);
        }
        let name = model.display_name.clone().filter(|name| !name.trim().is_empty());
        let description = model.description.clone().unwrap_or_default();
        models.push(Model { name: name.unwrap_or_else(|| id.clone()), description, id });
    }
    let default = ids.contains(&DEFAULT_MODEL).then(|| DEFAULT_MODEL.to_owned());
    Some(ModelList::Listed { models, options, default, resolved })
}
