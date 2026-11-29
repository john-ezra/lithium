//! The models Claude offers and the options beside each, as the Agent SDK lists them, in the shape T3 Code offers
//! them: how hard the model reasons, whether it answers in fast mode, and, for a model Claude Code lists both with and
//! without its larger context window, which window it runs with.

use nullcode_protocol::{Model, ModelList, ModelOption, OptionValue, Options};
use serde::Deserialize;
use std::collections::BTreeMap;

/// The fields of each model the SDK lists that the daemon reads, which are all the adapter passes on: what the SDK
/// lists beside them may be the account's.
pub const MODEL_FIELDS: [&str; 7] = [
    "value",
    "resolvedModel",
    "displayName",
    "description",
    "supportsEffort",
    "supportedEffortLevels",
    "supportsFastMode",
];

/// The ids of the options, by which a selection names them.
const EFFORT: &str = "effort";
const FAST_MODE: &str = "fastMode";
const CONTEXT_WINDOW: &str = "contextWindow";

/// The value of the reasoning option that names no effort, so that Claude Code runs at its own.
const DEFAULT_EFFORT: &str = "default";

/// The model the SDK lists for whichever Claude Code runs on unless told otherwise, which is set by naming none.
const DEFAULT_MODEL: &str = "default";

/// What Claude Code appends to a model's name for its larger context window, and the value that chooses it.
const LARGER_WINDOW: &str = "[1m]";
const LARGER: &str = "1m";

/// The value of fast mode that turns it on.
const FAST: &str = "on";

/// How a model is to run, as Claude Code takes it: the model's name, the effort, if one is chosen, and fast mode, if
/// it is chosen either way.
pub(super) struct Compiled {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fast: Option<bool>,
}

/// What `model`, of those the SDK listed, with `options` chosen for it, comes to in Claude Code's terms.
pub(super) fn compile(model: Option<&Model>, options: &Options) -> Compiled {
    let chosen = |option: &str| options.get(option).map(|value| value.id.as_str());
    let window = if chosen(CONTEXT_WINDOW) == Some(LARGER) { LARGER_WINDOW } else { "" };
    let named = model.filter(|model| !(model.id == DEFAULT_MODEL && window.is_empty()));
    Compiled {
        model: named.map(|model| format!("{}{window}", model.id)),
        effort: chosen(EFFORT).filter(|effort| *effort != DEFAULT_EFFORT).map(str::to_owned),
        fast: chosen(FAST_MODE).map(|fast| fast == FAST),
    }
}

fn value(id: &str, label: &str, default: bool) -> OptionValue {
    OptionValue { id: id.to_owned(), label: label.to_owned(), description: String::new(), default }
}

/// What an effort is called, as T3 Code calls it, or its own id where T3 Code does not name it.
fn effort_label(effort: &str) -> &str {
    match effort {
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        other => other,
    }
}

/// The models the SDK listed, as `listed`, the adapter's answer, holds them, under their names, each to be chosen by
/// the name the SDK sets it by, with the options offered beside each, by its name, or `None` if it holds no list.
/// One with no such name is passed over. Claude Code's `default`, whichever model it runs on unless told otherwise, is
/// the one a thread runs on where none is chosen. A model listed again with its larger context window is that model
/// with the window to choose. Each model is listed with the ids the SDK says its name stands for, with either window.
pub fn models(listed: serde_json::Value) -> Option<ModelList> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Listed {
        #[serde(default, deserialize_with = "super::translate::lenient")]
        value: Option<String>,
        #[serde(default, deserialize_with = "super::translate::lenient")]
        resolved_model: Option<String>,
        #[serde(default, deserialize_with = "super::translate::lenient")]
        display_name: Option<String>,
        #[serde(default, deserialize_with = "super::translate::lenient")]
        description: Option<String>,
        #[serde(default, deserialize_with = "super::translate::lenient")]
        supports_effort: Option<bool>,
        #[serde(default, deserialize_with = "super::translate::lenient")]
        supported_effort_levels: Option<Vec<String>>,
        #[serde(default, deserialize_with = "super::translate::lenient")]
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
            // As T3 Code names a model's speed beside it.
            let values = vec![value("off", "Normal", true), value(FAST, "Fast", false)];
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
