use super::Refusal;
use crate::agents::Agents;
use lithium_protocol::{ModelList, ModelOption, Options, Selection};
use std::collections::BTreeMap;

/// The model an agent asks for a thread it starts to run on, and that model's options.
#[derive(Default)]
pub(crate) struct ModelRequest {
    /// By the provider's id. None means the caller's on the same agent, or else the agent's default.
    pub model: Option<String>,
    /// By each option's id, the id of the value asked for. None means the caller's on the same model.
    pub options: Option<BTreeMap<String, String>>,
}

impl ModelRequest {
    /// Whether the agent must be asked for its list, which can start the provider's program. Otherwise the list this
    /// daemon holds, if any, will do.
    pub(super) fn needs_list(&self) -> bool {
        self.options.as_ref().is_some_and(|options| !options.is_empty())
    }

    /// `held` is what the caller runs on, where that is the same agent.
    pub(crate) async fn settle_here(
        self,
        agents: &Agents,
        agent: &str,
        held: Option<&Selection>,
    ) -> Result<(Option<String>, Options), Refusal> {
        let list = match self.needs_list() {
            true => Some(agents.models(agent.to_owned()).await),
            false => agents.held_models(agent),
        };
        self.settle(held, list.as_ref())
    }

    /// The caller's options go only with its model, which they were chosen for. Each option asked for replaces the
    /// caller's, and asking for an empty set clears them. One the model does not offer is refused, since the provider
    /// would otherwise run on its default and nothing would say so.
    pub(super) fn settle(
        self,
        held: Option<&Selection>,
        list: Option<&ModelList>,
    ) -> Result<(Option<String>, Options), Refusal> {
        let refused = |message: String| Refusal::new("invalid_request", message);
        let model = self.model.or_else(|| held?.model.clone());
        // An agent often names its own model by the id its provider tells it, not the name its thread holds.
        let same = held.filter(|held| match list {
            Some(list) => list.one_model(held.model.as_deref(), model.as_deref()),
            None => held.model == model,
        });
        let mut options = same.map(|held| held.options.clone()).unwrap_or_default();
        let Some(asked) = self.options else { return Ok((model, options)) };
        if asked.is_empty() {
            return Ok((model, Options::new()));
        }
        let offered = match list {
            Some(list @ ModelList::Listed { .. }) => list.options_of(model.as_deref()),
            Some(ModelList::Unavailable { reason }) => {
                return Err(refused(format!("Lithium could not check the options: {reason}")));
            }
            None => return Err(refused("Lithium could not check the options: no list of models came.".to_owned())),
        };
        for (id, value) in asked {
            let option = offered.iter().find(|option| option.id == id);
            let Some(value) = option.and_then(|option| option.values.iter().find(|offered| offered.id == value)) else {
                let model = model.as_deref().unwrap_or("The agent's default model");
                let message = format!("{model} does not take {id} \"{value}\". Its options: {}.", said(offered));
                return Err(refused(message));
            };
            options.insert(id, value.clone());
        }
        Ok((model, options))
    }
}

fn said(offered: &[ModelOption]) -> String {
    let values = |option: &ModelOption| {
        let ids: Vec<&str> = option.values.iter().map(|value| value.id.as_str()).collect();
        format!("{} ({})", option.id, ids.join(", "))
    };
    match offered {
        [] => "none".to_owned(),
        _ => offered.iter().map(values).collect::<Vec<_>>().join("; "),
    }
}

/// As [`ModelRequest::options`] asks for them.
pub(crate) fn option_ids(options: &Options) -> BTreeMap<&str, &str> {
    options.iter().map(|(id, value)| (id.as_str(), value.id.as_str())).collect()
}
