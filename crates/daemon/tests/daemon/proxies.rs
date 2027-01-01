//! A stand-in for CLIProxyAPI's management API answers for made-up accounts, as version 8.2.0 (and, when asked,
//! older v0-only versions) of the proxy and the two providers behind it were seen to answer, so that no test reaches a
//! proxy or a provider.

use crate::claude::SignedIn;
use crate::client::{Client, Run, SocketPath, conversation, temp_folder};
use lithium_protocol::{
    Account, AccountChange, CommandList, ItemKind, Limit, Limits, ModelList, Models, PooledAccount, PooledFailure,
    ProxyChange, ProxyConnection, ProxyFailure, ProxyReading, ProxyRouting, RequestId, SecretValue, Streamed,
    UsedPercent, Window, WorkspaceUpdate, request,
};
use lithiumd::{Agents, Codex, Commander, Lister, Provider, ProviderParts, TestAgent};
use serde_json::{Value, json};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const CLAUDE_ONE: &str = "a1b2c3d4e5f60718";
const CLAUDE_TWO: &str = "b2c3d4e5f6071829";
const CODEX: &str = "c3d4e5f607182930";

const WEEK: u32 = 7 * 24 * 60;

/// Two Claude accounts and a Codex one, then an account the proxy has disabled and one of a provider Lithium does not
/// read, neither of which is asked about.
fn files() -> Value {
    let file = |name: &str, index: &str, provider: &str, email: &str, disabled: bool| {
        json!({
            "id": name, "name": name, "auth_index": index, "provider": provider, "type": provider, "email": email,
            "label": email, "account_type": "oauth", "disabled": disabled, "unavailable": false, "status": "active",
            "status_message": "",
        })
    };
    let mut codex = file("codex-ada.json", CODEX, "codex", "ada@example.com", false);
    codex["id_token"] = json!({"chatgpt_account_id": "00000000-0000-4000-8000-000000000001", "plan_type": "pro"});
    json!([
        file("claude-ada.json", CLAUDE_ONE, "claude", "ada@example.com", false),
        file("claude-grace.json", CLAUDE_TWO, "claude", "grace@example.com", false),
        codex,
        file("claude-off.json", "d4e5f60718293041", "claude", "off@example.com", true),
        file("gemini-ada.json", "e5f6071829304152", "gemini", "ada@example.com", false),
    ])
}

/// What the account's provider answers the relayed request: its status, and its body.
///
/// The first Claude account is on a plan with a weekly limit alone, part of it for one model. The Codex account's one
/// window is its weekly, which the provider gives first.
fn usage(account: &str, answers: Answers) -> (u16, Value) {
    match account {
        CLAUDE_ONE if matches!(answers, Answers::Limited(_)) => (
            200,
            json!({
                "five_hour": {"utilization": 100, "resets_at": "2099-01-01T13:00:00Z"},
                "seven_day": {"utilization": 100, "resets_at": "2099-01-01T16:00:00Z"},
            }),
        ),
        CLAUDE_TWO if let Answers::Limited(used) = answers => match used {
            Some(used) => (200, json!({"seven_day": {"utilization": used, "resets_at": "2099-01-01T14:00:00Z"}})),
            None => (429, json!({})),
        },
        CLAUDE_ONE => (
            200,
            json!({
                "five_hour": null,
                "seven_day": {"utilization": 41.0, "utilization_precise": 41.2, "resets_at": "2027-01-05T08:00:00+00:00"},
                "limits": [
                    {"kind": "weekly_all", "percent": 41, "resets_at": "2027-01-05T08:00:00+00:00", "scope": null},
                    {"kind": "weekly_scoped", "percent": 12, "resets_at": "2027-01-05T08:00:00+00:00",
                     "scope": {"model": {"display_name": "Opus"}}},
                ],
                "extra_usage": {"is_enabled": false},
            }),
        ),
        CLAUDE_TWO if answers == Answers::RateLimitsOne => (429, json!({"error": {"type": "rate_limit_error"}})),
        CLAUDE_TWO => (
            200,
            json!({
                "five_hour": {"utilization": 8.0, "resets_at": "2027-01-01T12:00:00+00:00"},
                "seven_day": {"utilization": 0.0, "resets_at": "2027-01-06T00:00:00+00:00"},
                "limits": [],
            }),
        ),
        CODEX => (
            200,
            json!({
                "plan_type": "pro", "email": "ada@example.com",
                "rate_limit": {
                    "allowed": true, "limit_reached": false,
                    "primary_window": {"used_percent": 67, "limit_window_seconds": 604_800,
                                       "reset_after_seconds": 92_907, "reset_at": 1_798_322_334},
                    "secondary_window": null,
                },
                "additional_rate_limits": null,
            }),
        ),
        _ => (404, json!({"error": "no such account"})),
    }
}

/// What each account's limits are, as [`usage`] gives them.
fn expected() -> Vec<(String, u32, Vec<Limit>)> {
    let limit = |minutes: u32, models, used: f64, resets: u64| {
        let window = Window { minutes: NonZeroU32::new(minutes).unwrap(), models };
        Limit::new(window, UsedPercent::of_percent(used), Some(resets)).unwrap()
    };
    vec![
        (
            "claude".to_owned(),
            1,
            vec![limit(WEEK, None, 41.0, 1_799_136_000), limit(WEEK, Some(Models::Opus), 12.0, 1_799_136_000)],
        ),
        ("claude".to_owned(), 2, vec![limit(5 * 60, None, 8.0, 1_798_804_800), limit(WEEK, None, 0.0, 1_799_193_600)]),
        ("codex".to_owned(), 1, vec![limit(WEEK, None, 67.0, 1_798_322_334)]),
    ]
}

/// The percent used of the week every model counts towards.
fn week(limits: &Limits) -> Option<u8> {
    let Limits::Heard { windows } = limits else { return None };
    let week = Window { minutes: NonZeroU32::new(WEEK).unwrap(), models: None };
    windows.iter().find(|reading| reading.limit.window() == week)?.limit.used().map(|used| used.percent())
}

fn said(accounts: &[PooledAccount]) -> Vec<(String, u32, Vec<Limit>)> {
    let limits = |account: &PooledAccount| match &account.limits {
        Limits::Heard { windows } => windows.iter().map(|reading| reading.limit.clone()).collect(),
        _ => Vec::new(),
    };
    accounts.iter().map(|account| (account.provider.clone(), account.number, limits(account))).collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Answers {
    Well,
    /// The first Claude account is full. The second reports this percentage or cannot be read.
    Limited(Option<u8>),
    /// The second Claude account's provider answers 429.
    RateLimitsOne,
    /// The proxy answers 401, as it does a wrong key.
    RefusesKey,
}

/// One request: its `authorization` header, and the account a relayed one asks about.
struct Asked {
    authorization: String,
    account: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Api {
    /// CLIProxyAPI 8.2.0 and newer, where built-in `/v0/management/*` routes are retired.
    V8,
    /// Proxies older than v8, which answer only under `/v0/management/*`.
    V0,
}

#[derive(Clone)]
struct StandIn {
    address: String,
    asked: Arc<Mutex<Vec<Asked>>>,
    answers: Arc<Mutex<Answers>>,
    /// The keys it takes from its clients, as its configuration lists them, or `None` when `access.api-keys` is absent.
    client_keys: Arc<Mutex<Option<Vec<&'static str>>>>,
}

impl StandIn {
    /// A v8.2.0+ proxy whose management key is `key`.
    async fn start(key: &'static str) -> Self {
        Self::start_api(key, Api::V8).await
    }

    /// An older proxy answering only `/v0/management/*`, whose management key is `key`.
    async fn start_v0(key: &'static str) -> Self {
        Self::start_api(key, Api::V0).await
    }

    async fn start_api(key: &'static str, api: Api) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let answers = Arc::new(Mutex::new(Answers::Well));
        let client_keys = Arc::new(Mutex::new(Some(Vec::new())));
        let proxy = Self { address, asked: Arc::default(), answers, client_keys };
        let serving = proxy.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { return };
                let serving = serving.clone();
                tokio::spawn(async move {
                    let (reader, mut writer) = stream.into_split();
                    let mut reader = BufReader::new(reader);
                    let mut first = String::new();
                    reader.read_line(&mut first).await.unwrap();
                    let (mut length, mut authorization) = (0, String::new());
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap() == 0 || line.trim_end().is_empty() {
                            break;
                        }
                        let (name, value) = line.trim_end().split_once(':').unwrap();
                        match name.to_ascii_lowercase().as_str() {
                            "content-length" => length = value.trim().parse().unwrap(),
                            "authorization" => authorization = value.trim().to_owned(),
                            _ => {}
                        }
                    }
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).await.unwrap();
                    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let account = body["auth_index"].as_str().map(str::to_owned);
                    let answers = *serving.answers.lock().unwrap();
                    let keyed = authorization == format!("Bearer {key}") && answers != Answers::RefusesKey;
                    let (status, answer) = match (api, first.split(' ').collect::<Vec<_>>().as_slice()) {
                        (Api::V8, [_, path, ..]) if !path.starts_with("/v8/management/") => {
                            (404, json!({"error": "not found"}))
                        }
                        (Api::V0, [_, path, ..]) if !path.starts_with("/v0/management/") => {
                            (404, json!({"error": "not found"}))
                        }
                        _ if !keyed => (401, json!({"error": "invalid management key"})),
                        (Api::V8, ["GET", "/v8/management/credentials", ..])
                        | (Api::V0, ["GET", "/v0/management/auth-files", ..]) => (200, json!({"files": files()})),
                        (Api::V8, ["GET", "/v8/management/config/access/api-keys", ..]) => {
                            match serving.client_keys.lock().unwrap().as_ref() {
                                Some(keys) => (200, json!(keys)),
                                None => (404, json!({"error": "not_found"})),
                            }
                        }
                        (Api::V0, ["GET", "/v0/management/api-keys", ..]) => (
                            200,
                            json!({"api-keys": serving.client_keys.lock().unwrap().as_deref().unwrap_or_default()}),
                        ),
                        (Api::V8, ["POST", "/v8/management/requests/api-call", ..])
                        | (Api::V0, ["POST", "/v0/management/api-call", ..]) => {
                            assert_eq!(body["header"]["Authorization"], "Bearer $TOKEN$", "no place for the token");
                            let (status, usage) = usage(account.as_deref().unwrap_or_default(), answers);
                            (200, json!({"status_code": status, "header": {}, "body": usage.to_string()}))
                        }
                        _ => (404, json!({"error": "not found"})),
                    };
                    serving.asked.lock().unwrap().push(Asked { authorization, account });
                    let answer = answer.to_string();
                    let head = format!(
                        "HTTP/1.1 {status} Said\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                         connection: close\r\n\r\n",
                        answer.len()
                    );
                    writer.write_all(head.as_bytes()).await.unwrap();
                    writer.write_all(answer.as_bytes()).await.unwrap();
                });
            }
        });
        proxy
    }

    fn answer(&self, answers: Answers) {
        *self.answers.lock().unwrap() = answers;
    }

    fn take_from_clients(&self, keys: &[&'static str]) {
        *self.client_keys.lock().unwrap() = Some(keys.to_vec());
    }

    fn omit_client_keys(&self) {
        *self.client_keys.lock().unwrap() = None;
    }

    /// The `authorization` header of each request so far.
    fn keys(&self) -> Vec<String> {
        self.asked.lock().unwrap().iter().map(|asked| asked.authorization.clone()).collect()
    }

    /// The accounts the relay has been asked about so far, sorted, since they are asked about together.
    fn relayed(&self) -> Vec<String> {
        let mut accounts: Vec<String> =
            self.asked.lock().unwrap().iter().filter_map(|asked| asked.account.clone()).collect();
        accounts.sort();
        accounts
    }
}

/// A working connection for tests that run the daemon as a separate process.
#[cfg(unix)]
pub(super) async fn connect(client: &mut Client) {
    let proxy = StandIn::start("the-key").await;
    proxy.take_from_clients(&["client-key"]);
    let change = ProxyChange::Add { address: proxy.address, management_key: SecretValue("the-key".into()) };
    client.call(request::ChangeProxy { change }).await.unwrap();
}

/// A provider of the name, whose agent is the test agent: one that needs no program and asks nothing of its own.
fn provider(name: &str) -> Provider {
    Provider {
        name: name.to_owned(),
        programs: &[],
        hears_limits: false,
        takes_arguments: false,
        standard_speed: None,
        agent: Arc::new(|_| {
            let lister: Lister =
                Arc::new(|| Box::pin(std::future::ready(ModelList::Unavailable { reason: "-".into() })));
            let commander: Commander =
                Arc::new(|_: &Path| Box::pin(std::future::ready(CommandList::Unavailable { reason: "-".into() })));
            ProviderParts {
                constructor: Arc::new(|_: &Path, _| Box::new(TestAgent::new(Duration::ZERO)) as _),
                lister,
                commander,
                asker: None,
                sign_in: None,
                changed: None,
                live: false,
                writer: None,
            }
        }),
    }
}

/// An interface that manages the machine, following its workspace: a proxy is read only while one does.
struct Watching {
    client: Client,
    stream: RequestId,
    accounts: Vec<Account>,
    proxies: Vec<ProxyConnection>,
}

impl Watching {
    /// Of a daemon that has Claude and Codex, with each of `on` switched on.
    async fn start(path: &SocketPath, on: &[&str]) -> Self {
        let agents = Agents::new().provide("claude", provider("Claude")).provide("codex", provider("Codex"));
        Self::start_with(path, agents, on).await
    }

    async fn start_with(path: &SocketPath, agents: Agents, on: &[&str]) -> Self {
        crate::client::start_daemon(path, agents);
        Self::join(path, on).await
    }

    async fn join(path: &SocketPath, on: &[&str]) -> Self {
        let mut client = Client::join(&path.0).await;
        for provider in on {
            let change = AccountChange::SetProviderEnabled { provider: (*provider).to_owned(), enabled: true };
            client
                .call(request::ChangeAccount { change })
                .await
                .unwrap_or_else(|failure| panic!("{}", failure.message));
        }
        let stream =
            client.subscribe(request::Workspace { proxy_addresses: true, ..Default::default() }).await.unwrap();
        let Streamed::Item(WorkspaceUpdate::Snapshot { workspace }) =
            client.streamed::<request::Workspace>(stream).await
        else {
            panic!("the workspace's stream did not begin whole")
        };
        Self { client, stream, accounts: workspace.accounts, proxies: workspace.proxies }
    }

    async fn change(&mut self, change: ProxyChange) {
        let changed = self.client.call(request::ChangeProxy { change }).await;
        changed.unwrap_or_else(|failure| panic!("the change was refused: {}", failure.message));
    }

    async fn connect(&mut self, proxy: &StandIn, key: &str) {
        let management_key = SecretValue(key.to_owned());
        self.change(ProxyChange::Add { address: proxy.address.clone(), management_key }).await;
    }

    async fn refresh(&mut self) {
        let refreshed = self.client.call(request::RefreshProviders {}).await;
        refreshed.unwrap_or_else(|failure| panic!("the refresh was refused: {}", failure.message));
    }

    /// The machine's one connection, once it is as `awaited` says.
    async fn until(&mut self, awaited: impl Fn(&ProxyConnection) -> bool) -> ProxyConnection {
        loop {
            if let [only] = self.proxies.as_slice()
                && awaited(only)
            {
                return only.clone();
            }
            self.next().await;
        }
    }

    async fn next(&mut self) {
        if let Streamed::Item(WorkspaceUpdate::Accounts { accounts, proxies, .. }) =
            self.client.streamed::<request::Workspace>(self.stream).await
        {
            (self.accounts, self.proxies) = (accounts, proxies);
        }
    }

    /// How much of its week the machine's own Claude account has used, once that is `used`, and the same of the pooled
    /// account it is one with, where there is one.
    async fn until_used(&mut self, used: u8) -> Option<(u32, Option<u8>)> {
        let waiting = async {
            loop {
                let own = self.accounts.iter().find(|account| account.id == "claude").unwrap();
                if week(&own.limits) == Some(used) {
                    let pooled = self.pooled().into_iter().find(|pooled| Some(pooled.id) == own.pooled);
                    assert_eq!(own.pooled.is_some(), pooled.is_some(), "one with an account no proxy lists");
                    return pooled.map(|pooled| (pooled.number, week(&pooled.limits)));
                }
                self.next().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), waiting).await.expect("the account never showed that use")
    }

    fn pooled(&self) -> Vec<PooledAccount> {
        match self.proxies.first().map(|connection| &connection.reading) {
            Some(ProxyReading::Read { accounts }) => accounts.clone(),
            _ => Vec::new(),
        }
    }

    /// The pooled accounts, once the proxy has been read.
    async fn read(&mut self) -> (ProxyConnection, Vec<PooledAccount>) {
        let connection = self.until(|connection| matches!(connection.reading, ProxyReading::Read { .. })).await;
        let ProxyReading::Read { accounts } = connection.reading.clone() else { unreachable!() };
        (connection, accounts)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_management_key_is_kept_in_a_private_file_sent_only_to_its_own_proxy_and_told_to_no_one() {
    let path = SocketPath::new();
    let (first, second) = (StandIn::start("the-first-key").await, StandIn::start("the-second-key").await);
    let mut watching = Watching::start(&path, &["claude", "codex"]).await;
    // A request to an address whose port is no number goes to the scheme's own port, on whatever answers there.
    let (address, management_key) = (format!("{}abc", first.address), SecretValue("the-first-key".to_owned()));
    let mistyped = watching.client.call(request::ChangeProxy { change: ProxyChange::Add { address, management_key } });
    assert!(mistyped.await.is_err(), "a key was kept for an address whose port is not a number");
    watching.connect(&first, "the-first-key").await;
    let (connection, before) = watching.read().await;

    let shown = Client::join(&path.0)
        .await
        .workspace_asked(request::Workspace { proxy_addresses: true, ..Default::default() })
        .await;
    let read = Client::join(&path.0).await.workspace().await;

    assert_eq!(shown.proxies[0].address.as_deref(), Some(first.address.as_str()));
    assert_eq!(read.proxies[0].address, None, "a reader that manages nothing was told where the proxy is");
    for told in [&shown, &read] {
        let told = serde_json::to_string(told).unwrap();
        assert!(!told.contains("the-first-key") && !told.contains("example.com"), "{told}");
    }
    let file = std::fs::read_to_string(path.state().join("proxies.json")).unwrap();
    assert!(!file.contains("the-first-key"), "{file}");
    let secrets = path.state().join("secrets");
    let kept = |folder: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).collect()
    };
    let files = kept(&secrets);
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(std::fs::read_to_string(&files[0]).unwrap(), "the-first-key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&secrets), mode(&files[0])), (0o700, 0o600));
    }

    let (address, management_key) = (second.address.clone(), SecretValue("the-second-key".to_owned()));
    watching.change(ProxyChange::SetAddress { connection: connection.id.clone(), address, management_key }).await;
    let asked_again = |connection: &ProxyConnection| {
        connection.address.as_deref() == Some(second.address.as_str()) && connection.reading != ProxyReading::NotYetRead
    };
    let moved = watching.until(asked_again).await;

    let sent = |proxy: &StandIn| {
        let mut keys = proxy.keys();
        keys.dedup();
        keys
    };
    assert_eq!(sent(&first), ["Bearer the-first-key"]);
    assert_eq!(sent(&second), ["Bearer the-second-key"], "a key reached an address it was not typed for");
    let files = kept(&secrets);
    assert_eq!(files.len(), 1, "the key of the address before was kept: {files:?}");
    assert_eq!(std::fs::read_to_string(&files[0]).unwrap(), "the-second-key");
    // What an interface knows of the first proxy's accounts by their ids, as their addresses, it shows of no other's.
    let ProxyReading::Read { accounts: after } = moved.reading else { panic!("the second proxy was not read") };
    let told_alike = after.iter().any(|account| before.iter().any(|other| other.id == account.id));
    assert!(!told_alike, "an account of the second proxy is told by the id of one of the first's");

    watching.change(ProxyChange::Remove { connection: connection.id }).await;

    assert_eq!(kept(&secrets), Vec::<PathBuf>::new(), "the key outlived its connection");
}

#[tokio::test(flavor = "multi_thread")]
async fn each_pooled_account_is_told_by_number_with_its_limits_and_named_only_when_asked() {
    let path = SocketPath::new();
    let proxy = StandIn::start("the-key").await;
    let mut watching = Watching::start(&path, &["claude", "codex"]).await;
    watching.connect(&proxy, "the-key").await;

    let (connection, accounts) = watching.read().await;
    let names = watching.client.call(request::PooledAccounts { connection: connection.id }).await.unwrap();

    assert_eq!(said(&accounts), expected());
    let email = |account: &PooledAccount| names.iter().find(|name| name.id == account.id)?.email.as_deref();
    let names: Vec<_> =
        accounts.iter().map(|account| (account.provider.as_str(), account.number, email(account))).collect();
    assert_eq!(
        names,
        [
            ("claude", 1, Some("ada@example.com")),
            ("claude", 2, Some("grace@example.com")),
            ("codex", 1, Some("ada@example.com"))
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pooled_account_of_a_provider_that_is_off_is_not_asked_about() {
    let path = SocketPath::new();
    let proxy = StandIn::start("the-key").await;
    let mut watching = Watching::start(&path, &["claude"]).await;
    watching.connect(&proxy, "the-key").await;

    let (_, accounts) = watching.read().await;

    assert_eq!(
        proxy.relayed(),
        [CLAUDE_ONE, CLAUDE_TWO],
        "the proxy was asked about an account of a provider that is off"
    );
    assert_eq!(said(&accounts), expected()[..2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_that_fails_keeps_its_last_reading_and_a_proxy_that_fails_shows_none() {
    let path = SocketPath::new();
    let proxy = StandIn::start("the-key").await;
    let mut watching = Watching::start(&path, &["claude", "codex"]).await;
    watching.connect(&proxy, "the-key").await;
    let (_, first) = watching.read().await;

    proxy.answer(Answers::RateLimitsOne);
    watching.refresh().await;
    let one_failed = |connection: &ProxyConnection| match &connection.reading {
        ProxyReading::Read { accounts } => accounts.iter().any(|account| account.failed.is_some()),
        _ => false,
    };
    let ProxyReading::Read { accounts } = watching.until(one_failed).await.reading else { unreachable!() };

    let failed: Vec<_> = accounts.iter().map(|account| account.failed).collect();
    assert_eq!(failed, [None, Some(PooledFailure::RateLimited), None]);
    assert_eq!(said(&accounts), said(&first), "an account lost what was last read of it");

    proxy.answer(Answers::RefusesKey);
    watching.refresh().await;
    let failed = watching.until(|connection| matches!(connection.reading, ProxyReading::Failed { .. })).await;

    assert_eq!(failed.reading, ProxyReading::Failed { why: ProxyFailure::Status { status: 401 } });
}

/// A machine whose own Claude account is signed in as `who`, and whose proxy pools the accounts [`files`] lists.
async fn signed_in_beside_a_proxy(path: &SocketPath, proxy: &StandIn, who: &Arc<Mutex<SignedIn>>) -> Watching {
    let agents =
        Agents::new().provide("claude", crate::claude::signed_in(who.clone())).provide("codex", provider("Codex"));
    let mut watching = Watching::start_with(path, agents, &["claude", "codex"]).await;
    assert_eq!(watching.until_used(5).await, None);
    watching.connect(proxy, "the-key").await;
    watching
}

fn signed_in_as(address: &'static str) -> Arc<Mutex<SignedIn>> {
    Arc::new(Mutex::new(SignedIn { address, when_asked: 5, in_a_turn: 50, asked: 0 }))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_signed_in_here_and_pooled_has_one_meter_and_is_asked_about_once() {
    let path = SocketPath::new();
    let proxy = StandIn::start("the-key").await;
    let who = signed_in_as("Ada@Example.com");
    let mut watching = signed_in_beside_a_proxy(&path, &proxy, &who).await;

    assert_eq!(watching.until_used(41).await, Some((1, Some(41))), "not one with the pooled account of its address");
    assert_eq!(said(&watching.pooled()), expected(), "an account that is only pooled changed");
    let asked = who.lock().unwrap().asked;
    watching.refresh().await;
    assert_eq!(watching.until_used(41).await, Some((1, Some(41))));
    let mut client = Client::join(&path.0).await;
    let mut thread = client.start("claude", &temp_folder()).await;
    client.exchange(&mut thread, "Hello").await;

    assert_eq!(watching.until_used(50).await, Some((1, Some(50))), "what the turn said is not the pooled account's");
    assert_eq!(week(&thread.limits), Some(50));
    assert_eq!(who.lock().unwrap().asked, asked, "the provider was asked again for what the proxy tells");

    let connection = watching.proxies[0].id.clone();
    watching.change(ProxyChange::SetEnabled { connection, enabled: false }).await;

    assert_eq!(watching.until_used(5).await, None, "the account was not asked about on its own again");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_signed_in_as_another_outside_lithium_never_shows_or_feeds_the_meter_it_shared() {
    let path = SocketPath::new();
    let proxy = StandIn::start("the-key").await;
    let who = signed_in_as("ada@example.com");
    let mut watching = signed_in_beside_a_proxy(&path, &proxy, &who).await;
    assert_eq!(watching.until_used(41).await, Some((1, Some(41))));
    let (mut client, mut other) = (Client::join(&path.0).await, Client::join(&path.0).await);
    let mut before = client.start("claude", &temp_folder()).await;
    client.exchange(&mut before, "Hello").await;
    assert_eq!(watching.until_used(50).await, Some((1, Some(50))));

    *who.lock().unwrap() = SignedIn { address: "eve@example.com", when_asked: 9, in_a_turn: 9, asked: 0 };
    let mut after = other.start("claude", &temp_folder()).await;
    other.exchange(&mut after, "Hello").await;
    assert_eq!(watching.until_used(9).await, None, "still one with a subscription it is not signed in to");
    // Its program was opened while the first was signed in, and still tells of the first's use.
    client.exchange(&mut before, "Again").await;

    let now = Client::join(&path.0).await.workspace().await;
    let own = now.accounts.iter().find(|account| account.id == "claude").unwrap();
    assert_eq!((week(&own.limits), own.pooled), (Some(9), None));
    let Limits::Heard { windows } = &own.limits else { unreachable!() };
    assert_eq!(windows.len(), 1, "a window of the first subscription stayed: {windows:?}");
    let ProxyReading::Read { accounts } = &now.proxies[0].reading else { panic!("the proxy was not read") };
    assert_eq!(week(&accounts[0].limits), Some(50), "another subscription's use reached the pooled account");
}

/// What the stand-in for Claude Code writes of each start: the proxy's address and key as it was given them, its own
/// key, a login its daemon inherited, and how long it is to cache for.
const CLAUDE_STARTED_WITH: &str = r#"printf '%s|%s|%s|%s|%s\n' "${ANTHROPIC_BASE_URL-unset}" "${ANTHROPIC_AUTH_TOKEN-unset}" "${ANTHROPIC_API_KEY-unset}" "${CLAUDE_CODE_OAUTH_TOKEN-unset}" "${ENABLE_PROMPT_CACHING_1H-unset}" >> "$1.variables"; "#;

/// What the stand-in for Codex writes of each start: the proxy's key, a key its daemon inherited, and what the daemon
/// added to its command line.
const CODEX_STARTED_WITH: &str = r#"(printf '%s|%s|' "${LITHIUM_PROXY_API_KEY-unset}" "${OPENAI_API_KEY-unset}"; shift 2; printf '%s\n' "$*") >> "$1.variables"; "#;

/// A daemon whose Claude and Codex are stand-ins that write what each was started with beside `launches`, and whose
/// own environment holds a login of each provider's. Both are on.
async fn standing_in(path: &SocketPath, launches: &Path) -> Watching {
    let claude = crate::claude::stand_in_inheriting(
        &launches.join("claude"),
        "lasts",
        CLAUDE_STARTED_WITH,
        &[
            ("CLAUDE_CODE_OAUTH_TOKEN", "inherited-token"),
            ("ANTHROPIC_API_KEY", "inherited-key"),
            ("ANTHROPIC_AUTH_TOKEN", "direct-token"),
            ("ANTHROPIC_BASE_URL", "https://direct.example"),
        ],
    );
    let codex = crate::codex::stand_in_inheriting(
        &launches.join("codex"),
        "lasts",
        CODEX_STARTED_WITH,
        &[("OPENAI_API_KEY", "inherited-key")],
    );
    let agents = Agents::new()
        .provide("claude", crate::claude::with_launch_options(claude))
        .provide("codex", running_codex(codex));
    Watching::start_with(path, agents, &["claude", "codex"]).await
}

fn running_codex(codex: Codex) -> Provider {
    Provider {
        name: "Codex".to_owned(),
        agent: Arc::new(move |launching| {
            let codex = codex.on(launching);
            let constructor = Arc::new(move |folder: &Path, kept| Box::new(codex.agent(folder, kept)) as _);
            ProviderParts { constructor, ..(provider("Codex").agent)(Default::default()) }
        }),
        ..provider("Codex")
    }
}

/// The agent the connection is for the provider, as the machine lists it beside the provider's accounts.
async fn entry(path: &SocketPath, connection: &ProxyConnection, provider: &str) -> Account {
    let listed = Client::join(&path.0).await.workspace().await;
    let through =
        |account: &&Account| account.provider == provider && account.through.as_deref() == Some(connection.id.as_str());
    let entry = listed.accounts.iter().find(through).unwrap_or_else(|| panic!("no {provider} through the connection"));
    assert!(entry.enabled && listed.choosing.contains(&entry.id), "{entry:?} is not offered");
    entry.clone()
}

fn started(launches: &Path, program: &str) -> Vec<String> {
    let written = std::fs::read_to_string(launches.join(program).with_extension("variables")).unwrap_or_default();
    written.lines().map(str::to_owned).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limit_stop_shows_the_first_usable_account_only_when_the_fresh_pool_is_exhausted() {
    let path = SocketPath::new();
    let proxy = StandIn::start("the-key").await;
    proxy.take_from_clients(&["pooled"]);
    let claude = crate::claude::stand_in_inheriting(&path.folder().join("claude"), "limited", "", &[]);
    let agents =
        Agents::new().provide("claude", crate::claude::with_launch_options(claude)).provide("codex", provider("Codex"));
    let mut watching = Watching::start_with(&path, agents, &["claude", "codex"]).await;
    watching.connect(&proxy, "the-key").await;
    let (connection, _) = watching.read().await;
    let claude = entry(&path, &connection, "claude").await;
    let (mut client, mut thread) = Client::with_thread(&path.0, &claude.id, &temp_folder()).await;

    // The 13:00 reset still leaves the first account blocked until 16:00. Only the second can serve at 14:00.
    // Its last reading stays on the meter when it subsequently fails, but cannot establish exhaustion.
    for (used, expected) in [(Some(100), Some(4_070_959_200)), (None, None), (Some(99), None)] {
        proxy.answer(Answers::Limited(used));
        client.exchange(&mut thread, "Continue").await;
        let failure = thread.items.last().unwrap();
        assert_eq!(failure.kind, ItemKind::Failure);
        watching
            .until(|connection| {
                let ProxyReading::Read { accounts } = &connection.reading else { return false };
                let second = &accounts[1];
                week(&accounts[0].limits) == Some(100)
                    && second.failed.is_some() == used.is_none()
                    && used.is_none_or(|used| week(&second.limits) == Some(used))
            })
            .await;
        let shown = Client::join(&path.0).await.open(thread.id).await;
        let recovery = shown.limits.pool().unwrap().recovery;
        assert_eq!(recovery.map(|r| (r.failure, r.at)), expected.map(|at| (failure.id, at)));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn open_direct_threads_use_a_required_proxy_and_return_to_their_logins_when_it_is_only_preferred() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    std::fs::create_dir(&launches).unwrap();
    let proxy = StandIn::start("the-key").await;
    proxy.take_from_clients(&["pooled"]);
    let mut watching = standing_in(&path, &launches).await;
    watching.connect(&proxy, "the-key").await;
    let (connection, _) = watching.read().await;
    let (mut first, mut second) = (Client::join(&path.0).await, Client::join(&path.0).await);
    let mut claude = first.start("claude", &temp_folder()).await;
    let mut codex = second.start("codex", &temp_folder()).await;
    for routing in [ProxyRouting::Optional, ProxyRouting::Required, ProxyRouting::Preferred] {
        if routing != ProxyRouting::Optional {
            watching.change(ProxyChange::SetRouting { connection: connection.id.clone(), routing }).await;
        }
        first.exchange(&mut claude, "Hello").await;
        second.exchange(&mut codex, "Hello").await;
        let required = (routing == ProxyRouting::Required).then_some(&connection.id);
        for thread in [&claude, &codex] {
            assert_eq!(conversation(thread).last(), Some(&(ItemKind::AssistantText, "Partial reply", false)));
            // Whose limits an interface shows for the thread.
            let pool = thread.limits.pool().map(|pool| &pool.connection);
            assert_eq!(pool, required, "{} by {routing:?}", thread.agent);
        }
        let saved = std::fs::read_to_string(launches.join("codex.provider")).unwrap();
        assert_eq!(saved.trim(), if routing == ProxyRouting::Required { "lithium-proxy" } else { "openai" });

        let claude_run = started(&launches, "claude").pop().unwrap();
        let codex_run = started(&launches, "codex").pop().unwrap();
        if routing == ProxyRouting::Required {
            assert!(claude_run.starts_with(&format!("{}|pooled||unset|", proxy.address)));
            assert!(codex_run.starts_with("pooled|unset|"));
            assert!(codex_run.contains("model_provider=lithium-proxy"));
            assert!(codex_run.contains(&format!("model_providers.lithium-proxy.base_url={}/v1", proxy.address)));
        } else {
            assert!(claude_run.starts_with("https://direct.example|direct-token|inherited-key|inherited-token|"));
            assert!(codex_run.starts_with("unset|inherited-key|"));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_required_proxy_that_refuses_the_key_after_restart_never_starts_a_direct_program() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    std::fs::create_dir(&launches).unwrap();
    let proxy = StandIn::start("the-key").await;
    proxy.take_from_clients(&["pooled"]);
    let first = Run::start(&path, Agents::new().provide("codex", provider("Codex")));
    let mut watching = Watching::join(&path, &["codex"]).await;
    watching.connect(&proxy, "the-key").await;
    let (connection, _) = watching.read().await;
    watching.change(ProxyChange::SetRouting { connection: connection.id, routing: ProxyRouting::Required }).await;
    drop(watching);
    assert!(tokio::task::spawn_blocking(move || first.stop()).await.unwrap());

    proxy.answer(Answers::RefusesKey);
    let _watching = standing_in(&path, &launches).await;
    let mut client = Client::join(&path.0).await;
    let mut thread = client.start("codex", &temp_folder()).await;
    client.exchange(&mut thread, "Hello").await;

    assert!(started(&launches, "codex").is_empty());
    assert_eq!(conversation(&thread).last().unwrap().0, ItemKind::Failure);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_on_a_connection_runs_through_its_proxy_on_a_key_read_for_each_program_and_never_directly() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    std::fs::create_dir(&launches).unwrap();
    let proxy = StandIn::start("the-key").await;
    proxy.take_from_clients(&["first-client-key", "another-client-key"]);
    let mut watching = standing_in(&path, &launches).await;
    // A proxy that has not answered since it was connected, as one that is down when the daemon starts has not, says
    // nothing against its choices. Were they withdrawn, a project that starts on one would be given another agent.
    proxy.answer(Answers::RefusesKey);
    watching.connect(&proxy, "the-key").await;
    let connection = watching.until(|connection| matches!(connection.reading, ProxyReading::Failed { .. })).await;
    let (claude, codex) = (entry(&path, &connection, "claude").await, entry(&path, &connection, "codex").await);
    proxy.answer(Answers::Well);
    watching.refresh().await;
    watching.read().await;
    let mut client = Client::join(&path.0).await;
    let mut on_claude = client.start(&claude.id, &temp_folder()).await;
    let mut on_codex = client.start(&codex.id, &temp_folder()).await;

    client.exchange(&mut on_claude, "First").await;
    client.exchange(&mut on_codex, "First").await;
    // The proxy takes another key from now on, and the connection is changed, which the next turn starts anew by.
    proxy.take_from_clients(&["second-client-key"]);
    let management_key = SecretValue("the-key".to_owned());
    watching.change(ProxyChange::SetManagementKey { connection: connection.id.clone(), management_key }).await;
    client.exchange(&mut on_claude, "Second").await;
    watching.change(ProxyChange::SetEnabled { connection: connection.id.clone(), enabled: false }).await;
    client.exchange(&mut on_claude, "Third").await;

    let address = &proxy.address;
    assert_eq!(
        started(&launches, "claude"),
        [format!("{address}|first-client-key||unset|1"), format!("{address}|second-client-key||unset|1")],
        "Claude Code was not started through the proxy alone, on the key the proxy took then, or started while its \
         connection was off"
    );
    let configured = format!(
        "-c model_provider=lithium-proxy -c model_providers.lithium-proxy.name=Proxy -c \
         model_providers.lithium-proxy.base_url={address}/v1 -c model_providers.lithium-proxy.wire_api=responses -c \
         model_providers.lithium-proxy.env_key=LITHIUM_PROXY_API_KEY"
    );
    assert_eq!(started(&launches, "codex"), [format!("first-client-key|unset|{configured}")]);
    let said = conversation(&on_claude);
    let (ended, ..) = said.last().unwrap();
    assert_eq!(*ended, ItemKind::Failure, "the turn that started nothing did not say so: {said:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_key_a_program_runs_through_a_proxy_on_is_kept_in_no_file_and_told_to_no_one() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    std::fs::create_dir(&launches).unwrap();
    let proxy = StandIn::start("the-key").await;
    proxy.take_from_clients(&["the-client-key"]);
    let mut watching = standing_in(&path, &launches).await;
    watching.connect(&proxy, "the-key").await;
    let (connection, _) = watching.read().await;
    let claude = entry(&path, &connection, "claude").await;
    let mut client = Client::join(&path.0).await;
    let mut thread = client.start(&claude.id, &temp_folder()).await;

    client.exchange(&mut thread, "First").await;

    assert_eq!(started(&launches, "claude").len(), 1, "no program ran through the proxy");
    let shown = Client::join(&path.0)
        .await
        .workspace_asked(request::Workspace { proxy_addresses: true, ..Default::default() })
        .await;
    let told = format!("{}{}", serde_json::to_string(&shown).unwrap(), serde_json::to_string(&thread).unwrap());
    assert!(!told.contains("the-client-key") && !told.contains("the-key"), "{told}");
    let mut folders = vec![path.home()];
    while let Some(folder) = folders.pop() {
        for kept in std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()) {
            if kept.is_dir() {
                folders.push(kept);
            } else if let Ok(held) = std::fs::read_to_string(&kept) {
                assert!(!held.contains("the-client-key"), "{} holds the key", kept.display());
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_proxy_that_answers_only_v0_management_routes_still_reads_limits_and_runs_threads() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    std::fs::create_dir(&launches).unwrap();
    let proxy = StandIn::start_v0("the-key").await;
    proxy.take_from_clients(&["v0-client-key"]);
    let mut watching = standing_in(&path, &launches).await;
    watching.connect(&proxy, "the-key").await;

    let (connection, accounts) = watching.read().await;
    assert_eq!(said(&accounts), expected());
    let claude = entry(&path, &connection, "claude").await;
    let mut client = Client::join(&path.0).await;
    let mut thread = client.start(&claude.id, &temp_folder()).await;
    client.exchange(&mut thread, "Hello").await;

    assert_eq!(started(&launches, "claude"), [format!("{}|v0-client-key||unset|1", proxy.address)]);

    proxy.answer(Answers::RefusesKey);
    watching.refresh().await;
    let failed = watching.until(|connection| matches!(connection.reading, ProxyReading::Failed { .. })).await;
    assert_eq!(failed.reading, ProxyReading::Failed { why: ProxyFailure::Status { status: 401 } });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_v8_proxy_whose_config_omits_api_keys_reports_missing_keys_rather_than_404() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    std::fs::create_dir(&launches).unwrap();
    let proxy = StandIn::start("the-key").await;
    proxy.omit_client_keys();
    let mut watching = standing_in(&path, &launches).await;
    watching.connect(&proxy, "the-key").await;
    let (connection, _) = watching.read().await;
    let claude = entry(&path, &connection, "claude").await;
    let mut client = Client::join(&path.0).await;
    let mut thread = client.start(&claude.id, &temp_folder()).await;

    client.exchange(&mut thread, "Hello").await;

    assert!(started(&launches, "claude").is_empty());
    let (kind, text, _) = conversation(&thread).pop().unwrap();
    assert_eq!(kind, ItemKind::Failure);
    assert!(text.contains("api-keys") && !text.contains("404"), "unexpected failure: {text}");
}
