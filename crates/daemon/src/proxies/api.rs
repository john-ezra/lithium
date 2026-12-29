//! CLIProxyAPI's management API, as far as Lithium uses it: the list of the accounts it holds, its relay, which sends
//! a request to a provider with one account's token put in, and the keys it takes from its clients. So Lithium asks
//! each provider for an account's usage, and runs a provider's program through the proxy, without ever holding a
//! provider's credential. Some proxies that answer it also say which account a conversation is on. `SOURCES.md` beside
//! this file says where each shape is known from.
//!
//! The management key goes only to the address it was typed for: a redirect is never followed, and the daemon's own
//! proxy settings are not used. Each call blocks until the proxy answers or [`ANSWERED_WITHIN`] passes, so it is made
//! off the runtime's threads. A failure says what failed and nothing more, since a reply's body or headers can hold
//! credentials: none of either, and nothing of the key, reaches an error, a log or an interface.

use crate::account::{Subscription, now};
use crate::agent::reading::lenient;
use lithium_protocol::{Limit, PooledFailure, ProxyAddress, ProxyFailure};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

pub(super) const ANSWERED_WITHIN: Duration = Duration::from_secs(15);

/// Far more than a list of accounts or a provider's answer about one takes.
const LONGEST_ANSWER: u64 = 4 * 1024 * 1024;

const LONGEST_EMAIL: usize = 254;

/// What the relay replaces with the account's token.
const TOKEN: &str = "Bearer $TOKEN$";

pub(super) fn agent() -> ureq::Agent {
    // A refusal is read for its status, which a status taken for an error would hide behind the library's own words.
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .proxy(None)
        .timeout_global(Some(ANSWERED_WITHIN))
        .build();
    ureq::Agent::new_with_config(config)
}

/// The providers whose pooled accounts Lithium reads, each by the name the proxy and Lithium both give it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Provider {
    Claude,
    Codex,
}

impl Provider {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub(super) const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    pub(super) fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|provider| provider.name() == name)
    }
}

/// An account the proxy holds and has not disabled, of a provider Lithium reads.
#[derive(Clone)]
pub(super) struct Listed {
    /// The proxy's name for it, which names its owner and so stays on this machine.
    pub file: String,
    pub provider: Provider,
    pub email: Option<String>,
    /// The user's own name for it, where they gave it one at the proxy.
    pub name: Option<String>,
    /// What the proxy knows it by in every other call.
    pub index: String,
    /// The ChatGPT workspace a Codex account is signed in to, which OpenAI's endpoint is told.
    workspace: Option<String>,
}

pub(super) struct Proxy {
    pub agent: ureq::Agent,
    pub address: ProxyAddress,
    pub key: String,
}

impl Listed {
    /// Only an account signed in to a subscription has an address.
    pub(super) fn subscription(&self) -> Option<Subscription> {
        Some(Subscription::new(self.provider.name(), self.email.as_deref()?, self.workspace.clone()))
    }
}

impl Proxy {
    /// An account of a provider Lithium does not read, or one the proxy has disabled, is left out.
    pub(super) fn accounts(&self) -> Result<Vec<Listed>, ProxyFailure> {
        let listing: Listing =
            serde_json::from_str(&self.get("v0/management/auth-files", None)?).map_err(|_| unreadable())?;
        let listed = listing.files.into_iter().filter(|file| file.disabled != Some(true)).filter_map(|file| {
            let workspace = file.id_token.and_then(|token| token.chatgpt_account_id);
            let workspace = workspace.filter(|id| !id.is_empty() && !id.chars().any(char::is_control));
            Some(Listed {
                provider: Provider::named(&file.provider)?,
                file: file.id,
                index: file.auth_index,
                email: line(file.email, LONGEST_EMAIL),
                name: line(file.note, super::LONGEST_NAME),
                workspace,
            })
        });
        Ok(listed.collect())
    }

    /// The account's limits as its provider says them now, and when it did.
    pub(super) fn limits(&self, account: &Listed) -> Result<(Vec<Limit>, u64), PooledFailure> {
        let (url, mut header) = match account.provider {
            // Anthropic's endpoint can refuse a request that does not name Claude Code.
            Provider::Claude => (
                "https://api.anthropic.com/api/oauth/usage",
                json!({"Authorization": TOKEN, "anthropic-beta": "oauth-2025-04-20", "User-Agent": "claude-code/2.1.273"}),
            ),
            Provider::Codex => (
                "https://chatgpt.com/backend-api/wham/usage",
                json!({"Authorization": TOKEN, "Content-Type": "application/json", "OpenAI-Beta": "codex-1",
                    "Originator": "Codex Desktop"}),
            ),
        };
        if let Some(workspace) = &account.workspace {
            header["Chatgpt-Account-Id"] = json!(workspace);
        }
        let asked = json!({"auth_index": account.index, "method": "GET", "url": url, "header": header});
        let relayed =
            self.post("v0/management/api-call", asked.to_string()).map_err(|why| PooledFailure::Proxy { why })?;
        let received = now();
        let relayed: Relayed =
            serde_json::from_str(&relayed).map_err(|_| PooledFailure::Proxy { why: unreadable() })?;
        let said = match relayed.status_code {
            429 => return Err(PooledFailure::RateLimited),
            200..300 => match account.provider {
                Provider::Claude => crate::claude::usage::relayed(&relayed.body),
                Provider::Codex => crate::codex::usage::relayed(&relayed.body, received),
            },
            status => {
                return Err(match u16::try_from(status) {
                    Ok(status) => PooledFailure::Refused { status },
                    Err(_) => PooledFailure::Proxy { why: unreadable() },
                });
            }
        };
        said.map(|limits| (limits, received)).ok_or(PooledFailure::Unreadable)
    }

    /// The keys the proxy takes from its clients, in the order its configuration lists them. A program that Lithium
    /// starts through the proxy is given the first, as any other client of the proxy is given one by hand.
    pub(super) fn api_keys(&self) -> Result<Vec<String>, ProxyFailure> {
        let listed: ApiKeys =
            serde_json::from_str(&self.get("v0/management/api-keys", None)?).map_err(|_| unreadable())?;
        // What a program's environment can carry, and a request's header.
        let usable = |key: &String| !key.is_empty() && !key.chars().any(char::is_control);
        Ok(listed.api_keys.into_iter().filter(usable).collect())
    }

    /// The accounts the proxy has the conversation on, most recently used first: one for each model and client key it
    /// has served the conversation for, and none where it keeps no conversation to an account. A proxy that lacks this
    /// call answers 404.
    pub(super) fn bindings(&self, conversation: &str) -> Result<Vec<Binding>, ProxyFailure> {
        let said = self.get("v8/management/routing/session-affinity", Some(("session_id", conversation)))?;
        let said: Affinity = serde_json::from_str(&said).map_err(|_| unreadable())?;
        Ok(said.bindings)
    }

    fn get(&self, path: &str, query: Option<(&str, &str)>) -> Result<String, ProxyFailure> {
        answer(self.agent.get(self.address.at(path)).query_pairs(query).header("authorization", self.bearer()).call())
    }

    fn post(&self, path: &str, body: String) -> Result<String, ProxyFailure> {
        let asked = self.agent.post(self.address.at(path)).header("authorization", self.bearer());
        answer(asked.header("content-type", "application/json").send(body))
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.key)
    }
}

/// The body of the proxy's answer to a management call.
fn answer(sent: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<String, ProxyFailure> {
    let mut response = sent.map_err(failure)?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(ProxyFailure::Status { status });
    }
    response.body_mut().with_config().limit(LONGEST_ANSWER).read_to_string().map_err(failure)
}

fn unreadable() -> ProxyFailure {
    ProxyFailure::Unreadable
}

/// Only its kind is kept: its own words can hold the address, and what the proxy sent.
fn failure(error: ureq::Error) -> ProxyFailure {
    match error {
        ureq::Error::Timeout(_) => ProxyFailure::TimedOut,
        ureq::Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => ProxyFailure::TimedOut,
        ureq::Error::StatusCode(status) => ProxyFailure::Status { status },
        ureq::Error::Protocol(_) | ureq::Error::BodyExceedsLimit(_) => ProxyFailure::Unreadable,
        _ => ProxyFailure::Unreachable,
    }
}

/// `said` without the space around it, where that is one line of 1 to `longest` characters.
fn line(said: Option<String>, longest: usize) -> Option<String> {
    let said = said?.trim().to_owned();
    let fits = !said.is_empty() && said.chars().count() <= longest && !said.chars().any(char::is_control);
    fits.then_some(said)
}

/// The answer to `auth-files`. An account that lacks its name, its index or its provider fails the listing, since the
/// answer is then not the list this reads.
#[derive(Deserialize)]
struct Listing {
    files: Vec<AuthFile>,
}

/// What the proxy observed of an account's quota in passing is also here, and is not read: it is missing for an
/// account that has served nothing, and goes stale.
#[derive(Deserialize)]
struct AuthFile {
    id: String,
    auth_index: String,
    provider: String,
    #[serde(default, deserialize_with = "lenient")]
    email: Option<String>,
    /// What the user wrote of the account, which names it where it is short enough to.
    #[serde(default, deserialize_with = "lenient")]
    note: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    disabled: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    id_token: Option<IdToken>,
}

#[derive(Deserialize)]
struct IdToken {
    #[serde(default, deserialize_with = "lenient")]
    chatgpt_account_id: Option<String>,
}

/// The answer to `api-keys`.
#[derive(Deserialize)]
struct ApiKeys {
    #[serde(rename = "api-keys")]
    api_keys: Vec<String>,
}

/// The answer to `api-call`: the provider's status, and its answer as text.
#[derive(Deserialize)]
struct Relayed {
    status_code: i64,
    #[serde(default)]
    body: String,
}

/// The answer to `session-affinity`. Whether the proxy keeps conversations to an account at all is also here, and is
/// not read: one that does not has no bindings.
#[derive(Deserialize)]
struct Affinity {
    bindings: Vec<Binding>,
}

/// The account a conversation is on for one model.
#[derive(Deserialize)]
pub(super) struct Binding {
    pub auth_index: String,
    pub model: String,
}
