//! A stand-in for CLIProxyAPI's management API answers for made-up accounts, as version 8.1.37 of the proxy and the two
//! providers behind it were seen to answer, so that no test reaches a proxy or a provider.

use crate::client::{Client, SocketPath};
use lithium_protocol::{
    AccountChange, CommandList, Limit, Limits, ModelList, Models, PooledAccount, PooledFailure, ProxyChange,
    ProxyConnection, ProxyFailure, ProxyReading, RequestId, SecretValue, Streamed, UsedPercent, Window,
    WorkspaceUpdate, request,
};
use lithiumd::{Agents, Commander, Lister, Provider, ProviderParts, TestAgent};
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

#[derive(Clone)]
struct StandIn {
    address: String,
    asked: Arc<Mutex<Vec<Asked>>>,
    answers: Arc<Mutex<Answers>>,
}

impl StandIn {
    /// A proxy whose management key is `key`.
    async fn start(key: &'static str) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let proxy = Self { address, asked: Arc::default(), answers: Arc::new(Mutex::new(Answers::Well)) };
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
                    let (status, answer) = match first.split(' ').collect::<Vec<_>>().as_slice() {
                        _ if !keyed => (401, json!({"error": "invalid management key"})),
                        ["GET", "/v0/management/auth-files", ..] => (200, json!({"files": files()})),
                        ["POST", "/v0/management/api-call", ..] => {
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
    proxies: Vec<ProxyConnection>,
}

impl Watching {
    /// Of a daemon that has Claude and Codex, with each of `on` switched on.
    async fn start(path: &SocketPath, on: &[&str]) -> Self {
        crate::client::start_daemon(
            path,
            Agents::new().provide("claude", provider("Claude")).provide("codex", provider("Codex")),
        );
        let mut client = Client::join(&path.0).await;
        for provider in on {
            let change = AccountChange::SetProviderEnabled { provider: (*provider).to_owned(), enabled: true };
            client
                .call(request::ChangeAccount { change })
                .await
                .unwrap_or_else(|failure| panic!("{}", failure.message));
        }
        let stream = client.subscribe(request::Workspace { variables: true }).await.unwrap();
        let Streamed::Item(WorkspaceUpdate::Snapshot { workspace }) =
            client.streamed::<request::Workspace>(stream).await
        else {
            panic!("the workspace's stream did not begin whole")
        };
        Self { client, stream, proxies: workspace.proxies }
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
            if let Streamed::Item(WorkspaceUpdate::Accounts { proxies, .. }) =
                self.client.streamed::<request::Workspace>(self.stream).await
            {
                self.proxies = proxies;
            }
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

    let shown = Client::join(&path.0).await.workspace_asked(request::Workspace { variables: true }).await;
    let read = Client::join(&path.0).await.workspace().await;

    assert_eq!(shown.proxies[0].address.as_deref(), Some(first.address.as_str()));
    assert_eq!(read.proxies[0].address, None, "a reader that manages nothing was told where the proxy is");
    for told in [&shown, &read] {
        let told = serde_json::to_string(told).unwrap();
        assert!(!told.contains("the-first-key") && !told.contains("example.com"), "{told}");
    }
    let file = std::fs::read_to_string(path.state().join("cliproxyapi.json")).unwrap();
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
