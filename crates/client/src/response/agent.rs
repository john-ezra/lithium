//! Replies to [`crate::commands::agent`].

#[derive(Clone, Debug, PartialEq)]
pub enum AgentResponse {
    /// The daemon's file of accounts holds the change, which the offers tell.
    AccountChanged,
    DefaultModeSet,
    ProvidersRefreshed {
        unavailable: Vec<String>,
    },
}
