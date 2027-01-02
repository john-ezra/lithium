use super::Refusal;
use crate::accounts::StandardSpeed;
use crate::daemon::Daemon;
use lithium_protocol::{Account, ModelList, ModelOption, Options, Selection};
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

    /// As asked of a thread that starts on `started`, its project's own choice, and on nothing of its caller's: the
    /// model asked for, or else the project's, with its options there unless others are asked for. The `speed` the
    /// thread is held to is left out of the project's, so that it is held to it without a word, where asking for the
    /// speed the project keeps would be refused.
    pub(super) fn or_started(self, started: Selection, speed: Option<&StandardSpeed>) -> Self {
        if self.model.is_some() {
            return self;
        }
        let mut held = option_ids(&started.options);
        if let Some((speed, _)) = speed {
            held.remove(speed.as_str());
        }
        let held: BTreeMap<String, String> =
            held.into_iter().map(|(id, value)| (id.to_owned(), value.to_owned())).collect();
        Self { model: started.model, options: self.options.or(Some(held)).filter(|options| !options.is_empty()) }
    }

    /// `held` is what the caller runs on, where that is the same agent.
    pub(crate) async fn settle_here(
        self,
        daemon: &Daemon,
        agent: &str,
        held: Option<&Selection>,
    ) -> Result<(Option<String>, Options), Refusal> {
        let agents = daemon.agents();
        let list = match self.needs_list() {
            true => Some(agents.models(agent.to_owned()).await),
            false => agents.held_models(agent),
        };
        self.settle(held, list.as_ref(), held_speed(daemon, &daemon.accounts().listed(agents), agent))
    }

    /// The caller's options go only with its model, which they were chosen for. Each option asked for replaces the
    /// caller's, and asking for an empty set clears them. One the model does not offer is refused, since the provider
    /// would otherwise run on its default and nothing would say so. A `speed` is kept to whatever else is asked or held.
    pub(super) fn settle(
        self,
        held: Option<&Selection>,
        list: Option<&ModelList>,
        speed: Option<StandardSpeed>,
    ) -> Result<(Option<String>, Options), Refusal> {
        let refused = |message: String| Refusal::new("invalid_request", message);
        let clears = self.options.as_ref().is_some_and(BTreeMap::is_empty);
        let mut asked = self.options.unwrap_or_default();
        if let Some((option, standard)) = &speed
            && asked.remove(option).is_some_and(|value| value != standard.id)
        {
            return Err(Refusal::new("fast_mode_off", FAST_MODE_OFF));
        }
        let model = self.model.or_else(|| held?.model.clone());
        // An agent often names its own model by the id its provider tells it, not the name its thread holds.
        let same = held.filter(|held| match list {
            Some(list) => list.one_model(held.model.as_deref(), model.as_deref()),
            None => held.model == model,
        });
        let mut options = same.filter(|_| !clears).map(|held| held.options.clone()).unwrap_or_default();
        let offered = match list {
            _ if asked.is_empty() => &[],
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
        options.extend(speed);
        Ok((model, options))
    }
}

pub(crate) const FAST_MODE_OFF: &str = "Fast mode is off for what agents start. The user can allow it under Thread defaults \
                                        in the settings for the machine running this thread.";

/// The speed a thread that an agent here starts on `agent` is held to, `accounts` being those of the machine it is to
/// run on. It has to be said, since a provider told nothing can go fast by the user's own settings. `None` where the
/// user lets agents start others in fast mode, or the provider has one speed.
pub(crate) fn held_speed(daemon: &Daemon, accounts: &[Account], agent: &str) -> Option<StandardSpeed> {
    match daemon.remembered().agents_start_fast() {
        true => None,
        false => daemon.agents().standard_speed(accounts, agent),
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
