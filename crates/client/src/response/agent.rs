//! Replies to [`crate::commands::agent`].

#[derive(Clone, Debug, PartialEq)]
pub enum AgentResponse {
    /// The daemon's file of accounts holds the change, which the offers tell.
    AccountChanged,
    /// The daemon's file of proxy connections holds the change, which the offers tell.
    ProxyChanged,
    PooledAccounts(Vec<lithium_protocol::PooledName>),
    SignIn(lithium_protocol::SignIn),
    LoginStatus(lithium_protocol::LoginStatus),
    LoginScreen(lithium_protocol::LoginScreen),
    LoginComplete(lithium_protocol::LoginStatus),
    DefaultModeSet,
    ThreadSettingChanged,
    WriterSet,
    ProvidersRefreshed {
        unavailable: Vec<String>,
    },
}
