//! Written by hand against the schema `codex app-server generate-json-schema` prints. `schema/schema.json` holds it as
//! the Codex named in [`SCHEMA_OF`] printed it, a test holds every type here to it, and `bin/codex-schema` makes the
//! file again from the `codex` on `PATH`. A message's kind and ids are read first, leniently, so that whose it is is
//! judged before anything else in it is read. What Codex sends is read leniently, an unknown kind or status reading as
//! `Other`, so that a newer Codex is still followed; but every member of a request put to the user is read, since what
//! it asks beyond what Lithium knows must not go unseen.

use crate::account::Subscription;
use crate::jsonrpc::{self, Message};
use lithium_protocol::{DecodeError, decode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::BTreeMap;

/// The Codex whose schema `schema/schema.json` holds, as `codex --version` names it.
pub const SCHEMA_OF: &str = "codex-cli 0.177.4";

/// Codex gives it as a number or as text, and an answer gives it back as it came.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Number(i64),
    Text(String),
}

#[derive(Debug)]
pub enum Incoming {
    Response {
        id: RequestId,
        outcome: Result<Box<RawValue>, RpcError>,
    },
    Request {
        id: RequestId,
        kind: RequestMethod,
        message: Unread,
    },
    /// Of a kind Lithium does not answer; Codex still waits for the answer to `id`.
    Unanswered {
        id: RequestId,
    },
    Notification {
        kind: NotificationMethod,
        message: Unread,
    },
    /// Changes nothing in the conversation.
    Other,
}

/// Read by themselves and leniently: an id that is missing, or is not text, is no id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct About {
    pub conversation: Option<String>,
    pub turn: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    TurnId,
    /// Gives the turn as `turn`, named by its `id`.
    Turn,
    Conversation,
    Account,
}

impl About {
    fn read(params: Option<&RawValue>, place: Place) -> Self {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Ids<'a> {
            #[serde(borrow, default)]
            thread_id: Option<&'a RawValue>,
            #[serde(borrow, default)]
            turn_id: Option<&'a RawValue>,
            #[serde(borrow, default)]
            turn: Option<&'a RawValue>,
        }
        #[derive(Deserialize)]
        struct TurnIds<'a> {
            #[serde(borrow, default)]
            id: Option<&'a RawValue>,
        }
        let text = |raw: Option<&RawValue>| raw.and_then(|raw| serde_json::from_str::<String>(raw.get()).ok());
        let Some(ids) = params.and_then(|params| serde_json::from_str::<Ids>(params.get()).ok()) else {
            return Self::default();
        };
        let turn = match place {
            Place::TurnId => text(ids.turn_id),
            Place::Turn => ids
                .turn
                .and_then(|turn| serde_json::from_str::<TurnIds>(turn.get()).ok())
                .and_then(|turn| text(turn.id)),
            Place::Conversation | Place::Account => None,
        };
        Self { conversation: text(ids.thread_id), turn }
    }
}

/// Only whose it is has been read.
#[derive(Debug)]
pub struct Unread {
    pub about: About,
    params: Option<Box<RawValue>>,
}

impl Unread {
    fn new(params: Option<Box<RawValue>>, place: Place) -> Self {
        Self { about: About::read(params.as_deref(), place), params }
    }

    /// Absent, they read as `null` would.
    fn read<T: DeserializeOwned>(&self) -> Result<T, DecodeError> {
        decode(self.params.as_deref().map_or("null", RawValue::get))
    }
}

/// Definition `JSONRPCErrorError`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

pub const METHOD_NOT_FOUND: i64 = -32601;

pub const INVALID_PARAMS: i64 = -32602;

/// About the protocol rather than what was asked: an invalid request, an unknown method, and invalid parameters.
pub const PROTOCOL_ERRORS: [i64; 3] = [-32600, METHOD_NOT_FOUND, INVALID_PARAMS];

/// For an error Codex answers with that is not of the shape JSON-RPC gives an error.
const UNREADABLE_ERROR: &str = "an error Lithium cannot read";

impl Incoming {
    /// Codex writes no `jsonrpc` member, so none is required. A failure is told by where and how, never by what the
    /// line held. An error is Codex's, however it is shaped.
    pub fn read(line: &str) -> Result<Self, DecodeError> {
        let Ok(message) = jsonrpc::read::<RequestId>(line, None) else {
            // How a line that is no message fails is said as the protocol crate says it of any line.
            return Err(match decode::<Never>(line) {
                Err(error) => error,
                Ok(never) => match never {},
            });
        };
        Ok(match message {
            Message::Response { id, outcome } => {
                let unreadable = || RpcError { code: 0, message: UNREADABLE_ERROR.to_owned() };
                let outcome =
                    outcome.map_err(|error| serde_json::from_str(error.get()).unwrap_or_else(|_| unreadable()));
                Self::Response { id, outcome }
            }
            Message::Request { id, method, params } => match RequestMethod::of(&method) {
                Some(kind) => Self::Request { id, kind, message: Unread::new(params, kind.place()) },
                None => Self::Unanswered { id },
            },
            Message::Notification { method, params } => match NotificationMethod::of(&method) {
                Some(kind) => Self::Notification { kind, message: Unread::new(params, kind.place()) },
                None => Self::Other,
            },
        })
    }
}

/// Decoding it always fails, as a line that is no message does.
#[derive(Debug, Deserialize)]
enum Never {}

#[derive(Debug, Serialize)]
#[serde(tag = "method", content = "params")]
pub enum ClientRequest {
    #[serde(rename = "initialize")]
    Initialize(InitializeParams),
    #[serde(rename = "account/read")]
    AccountRead(AccountReadParams),
    #[serde(rename = "account/rateLimits/read")]
    RateLimitsRead(RateLimitsReadParams),
    #[serde(rename = "config/read")]
    ConfigRead(ConfigReadParams),
    #[serde(rename = "model/list")]
    ModelList(ModelListParams),
    #[serde(rename = "thread/start")]
    ThreadStart(ThreadStartParams),
    #[serde(rename = "thread/read")]
    ThreadRead(ThreadParams),
    #[serde(rename = "thread/resume")]
    ThreadResume(ThreadResumeParams),
    #[serde(rename = "thread/fork")]
    ThreadFork(ThreadForkParams),
    #[serde(rename = "thread/revert")]
    ThreadRevert(ThreadRevertParams),
    #[serde(rename = "turn/start")]
    TurnStart(TurnStartParams),
    #[serde(rename = "turn/steer")]
    TurnSteer(TurnSteerParams),
    #[serde(rename = "turn/interrupt")]
    TurnInterrupt(TurnInterruptParams),
    #[serde(rename = "thread/compact/start")]
    ThreadCompactStart(ThreadParams),
    #[serde(rename = "thread/goal/get")]
    ThreadGoalGet(ThreadParams),
    #[serde(rename = "thread/goal/set")]
    ThreadGoalSet(ThreadGoalSetParams),
    #[serde(rename = "thread/goal/clear")]
    ThreadGoalClear(ThreadParams),
    #[serde(rename = "skills/list")]
    SkillsList(SkillsListParams),
}

pub fn request(id: i64, request: ClientRequest) -> serde_json::Value {
    let mut line = serde_json::to_value(request).expect("a request is plain data");
    line["id"] = id.into();
    line
}

/// Sent once Codex has answered `initialize`. Definition `ClientNotification`.
pub fn initialized() -> serde_json::Value {
    serde_json::json!({"method": "initialized"})
}

pub fn answer(id: &RequestId, result: &impl Serialize) -> serde_json::Value {
    serde_json::json!({"id": id, "result": result})
}

/// Definition `JSONRPCError`.
pub fn refusal(id: &RequestId, code: i64, why: &str) -> serde_json::Value {
    serde_json::json!({"id": id, "error": RpcError { code, message: why.to_owned() }})
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    pub client_info: ClientInfo,
    pub capabilities: InitializeCapabilities,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeCapabilities {
    /// The collaboration mode is one of the fields Codex's protocol marks experimental.
    pub experimental_api: bool,
}

#[derive(Debug, Serialize)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

/// Definition `v2/GetAccountRateLimitsParams`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitsReadParams {
    /// Codex's schema asks this of a client that reads the limits in the background; Lithium does not read the credits'
    /// details.
    pub exclude_reset_credit_details: bool,
}

/// Definition `v2/GetAccountParams`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountReadParams {
    /// Never set, since refreshing the sign-in would reach OpenAI.
    pub refresh_token: bool,
}

#[derive(Debug, Serialize)]
pub struct ModelListParams {
    /// Where the page before this one ended, for every page but the first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub enum AskForApproval {
    /// Codex runs unasked only what it knows to be safe.
    #[serde(rename = "untrusted")]
    Untrusted,
    /// Codex asks when it needs more than its sandbox allows.
    #[serde(rename = "on-request")]
    OnRequest,
    #[serde(rename = "granular")]
    Granular(Granular),
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Granular {
    pub mcp_elicitations: bool,
    pub request_permissions: bool,
    pub rules: bool,
    pub sandbox_approval: bool,
    pub skill_approval: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalsReviewer {
    User,
    /// A reviewer of Codex's own answers what it judges routine, and the user the rest.
    AutoReview,
}

/// The others as Codex takes them unless told more.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SandboxPolicy {
    ReadOnly,
    WorkspaceWrite(WorkspaceWrite),
    DangerFullAccess,
}

/// Read from the user's settings and sent with each turn, which names the same members in its own case.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all(serialize = "camelCase"))]
pub struct WorkspaceWrite {
    pub writable_roots: Vec<String>,
    pub network_access: bool,
    pub exclude_slash_tmp: bool,
    pub exclude_tmpdir_env_var: bool,
}

#[derive(Debug, Serialize)]
pub struct CollaborationMode {
    pub mode: ModeKind,
    pub settings: CollaborationSettings,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ModeKind {
    Plan,
    Default,
}

/// Definition `v2/Settings`. Lithium sets the model and the reasoning effort chosen, so that Codex gives the mode its
/// own instructions.
#[derive(Debug, Serialize)]
pub struct CollaborationSettings {
    pub model: String,
    /// None lets the mode take over the turn's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStartParams {
    pub cwd: String,
    pub config: Config,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadResumeParams {
    pub thread_id: String,
    /// Otherwise the answer would hold the whole conversation.
    pub exclude_turns: bool,
    pub config: Config,
}

/// In the folder of the thread forked from.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadForkParams {
    pub thread_id: String,
    /// The turns after it are left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_turn_id: Option<String>,
    /// Keep the goal when the same Lithium conversation moves to a different model provider.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub defer_goal_continuation: bool,
    pub exclude_turns: bool,
    pub config: Config,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigReadParams {
    pub cwd: String,
    pub include_layers: bool,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct ConfigReadResponse {
    pub config: TurnConfig,
}

#[derive(Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct TurnConfig {
    pub model_reasoning_summary: Option<String>,
    pub sandbox_workspace_write: Option<WorkspaceWrite>,
}

/// Each named by its dotted path in Codex's settings, set over the user's for this thread alone.
pub type Config = serde_json::Map<String, Value>;

/// What it says the turn runs on holds for the turns after it too.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnStartParams {
    pub summary: String,
    pub thread_id: String,
    pub input: Vec<UserInput>,
    /// None for the one the conversation runs on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub approval_policy: AskForApproval,
    pub approvals_reviewer: ApprovalsReviewer,
    pub sandbox_policy: SandboxPolicy,
    /// None for Codex's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// None for Codex's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    /// It names a model, so it is left out where none is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration_mode: Option<CollaborationMode>,
    /// Codex gives the entries to the model in the order of their keys.
    pub additional_context: BTreeMap<String, AdditionalContextEntry>,
}

#[derive(Debug, Serialize)]
pub struct AdditionalContextEntry {
    pub kind: AdditionalContextKind,
    pub value: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AdditionalContextKind {
    Application,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UserInput {
    Text { text: String },
    Image { url: String },
}

/// Codex refuses it if `expected_turn_id` is not the turn that runs.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnSteerParams {
    pub thread_id: String,
    pub expected_turn_id: String,
    /// Named again by the [`ThreadItem::UserMessage`] the input becomes.
    pub client_user_message_id: String,
    pub input: Vec<UserInput>,
}

/// Codex drops the conversation's history from the turn `before_turn_id` on.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRevertParams {
    pub thread_id: String,
    pub before_turn_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnInterruptParams {
    pub thread_id: String,
    pub turn_id: String,
}

/// Definitions `v2/ThreadReadParams` (without turns), `v2/ThreadCompactStartParams`, `v2/ThreadGoalGetParams`, and `v2/ThreadGoalClearParams`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadParams {
    pub thread_id: String,
}

/// A member left out leaves that part of the goal as it is.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadGoalSetParams {
    pub thread_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<GoalStatus>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsListParams {
    pub cwds: Vec<String>,
    pub force_reload: bool,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct InitializeResponse {
    /// The originator Lithium named in its `clientInfo`, Codex's own version after a slash, and then what Codex says of
    /// the system it runs on.
    pub user_agent: String,
}

impl InitializeResponse {
    pub fn version(&self) -> Option<&str> {
        let (_, after) = self.user_agent.split_once('/')?;
        after.split_whitespace().next().filter(|version| version.starts_with(|first: char| first.is_ascii_digit()))
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct ModelListResponse {
    pub data: Vec<ModelEntry>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct SkillsListResponse {
    pub data: Vec<SkillsListEntry>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct SkillsListEntry {
    pub cwd: String,
    pub skills: Vec<SkillMetadata>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct SkillMetadata {
    pub name: String,
    pub description: String,
    /// Only then may a message name it.
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<SkillInterface>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct SkillInterface {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_description: Option<String>,
}

/// Definitions `v2/ThreadGoalGetResponse` and `v2/ThreadGoalSetResponse`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct GoalResponse {
    #[serde(default)]
    pub goal: Option<Goal>,
}

/// Definition `v2/ThreadGoalClearResponse`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct GoalClearResponse {
    pub cleared: bool,
}

/// Definition `v2/ThreadGoal`.
#[derive(Clone, Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct Goal {
    pub objective: String,
    pub status: GoalStatus,
}

/// Definition `v2/ThreadGoalStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GoalStatus {
    /// Codex goes on with it, starting a turn of its own as each ends.
    Active,
    Paused,
    Blocked,
    UsageLimited,
    BudgetLimited,
    Complete,
    #[serde(other)]
    Other,
}

/// Definition `v2/Model`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct ModelEntry {
    /// The id a turn is set to run on it by.
    pub model: String,
    pub display_name: String,
    pub description: String,
    #[serde(default)]
    pub is_default: bool,
    pub supported_reasoning_efforts: Vec<ReasoningEffortOption>,
    pub default_reasoning_effort: String,
    #[serde(default)]
    pub service_tiers: Vec<ServiceTier>,
    /// A Codex older than `service_tiers` lists the tiers' ids here instead.
    #[serde(default)]
    pub additional_speed_tiers: Vec<String>,
    #[serde(default)]
    pub default_service_tier: Option<String>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct ReasoningEffortOption {
    pub reasoning_effort: String,
    /// Read only for its being there.
    #[serde(rename = "description")]
    pub _description: String,
}

/// Definition `v2/ModelServiceTier`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct ServiceTier {
    pub id: String,
    pub name: String,
    pub description: String,
}

/// Definition `v2/GetAccountResponse`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct AccountResponse {
    pub account: Option<Account>,
    /// Whether the model provider Codex is set up for needs a sign-in to OpenAI.
    pub requires_openai_auth: bool,
    #[serde(default, deserialize_with = "lenient")]
    pub workspace_routing: Option<WorkspaceRouting>,
}

/// The ChatGPT workspace signed in to.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRouting {
    pub chatgpt_account_id: String,
}

/// Read only as far as to know it is one of the schema's ways of signing in, so that anything else is not taken for a
/// sign-in.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Account {
    ApiKey,
    /// Both fields are required, even where the email is null.
    Chatgpt {
        #[serde(deserialize_with = "nullable")]
        email: Option<String>,
        #[serde(rename = "planType")]
        _plan_type: String,
    },
    AmazonBedrock,
    Gcp,
}

/// A member that must be there, as null or a value: unlike a plain `Option`, it is not taken as null when absent.
fn nullable<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(given: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(given)
}

impl AccountResponse {
    pub fn signed_in(&self) -> bool {
        self.account.is_some() || !self.requires_openai_auth
    }

    /// `None` unless signed in with ChatGPT, whose plan alone has limits.
    pub fn subscription(&self) -> Option<Subscription> {
        let Some(Account::Chatgpt { email: Some(address), .. }) = &self.account else { return None };
        let workspace = self.workspace_routing.as_ref().map(|routing| routing.chatgpt_account_id.clone());
        Some(Subscription::new("codex", address, workspace))
    }
}

/// Codex binds each saved thread to the model provider that created it.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct ThreadReadResponse {
    pub thread: SavedThread,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct SavedThread {
    pub model_provider: String,
}

/// Definitions `v2/ThreadStartResponse`, `v2/ThreadResumeResponse`, and `v2/ThreadForkResponse`, which agree in what
/// Lithium reads. What the conversation runs on is only shown, so it is read leniently, and one Lithium cannot read is
/// none.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct ThreadResponse {
    pub thread: ThreadRef,
    pub model_provider: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub model: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub service_tier: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub approval_policy: Option<Approval>,
    #[serde(default, deserialize_with = "lenient")]
    pub sandbox: Option<Sandbox>,
}

/// Definition `v2/AskForApproval`, as Codex says which is in force.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(untagged)]
pub enum Approval {
    Named(ApprovalName),
    Granular {
        #[serde(rename = "granular")]
        _granular: Value,
    },
}

/// The named policies of definition `v2/AskForApproval`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub enum ApprovalName {
    #[serde(rename = "untrusted")]
    Untrusted,
    #[serde(rename = "on-request")]
    OnRequest,
    #[serde(rename = "never")]
    Never,
    #[serde(other)]
    Other,
}

/// Definition `v2/SandboxPolicy`, as far as its kind.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct Sandbox {
    #[serde(rename = "type")]
    pub kind: SandboxKind,
}

/// The kinds of definition `v2/SandboxPolicy`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub enum SandboxKind {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
    ExternalSandbox,
    #[serde(other)]
    Other,
}

/// `None` for a value of any other shape, as for one that is missing. Taken unparsed, so that a value `serde_json`'s
/// values cannot hold, such as a number out of range, is one more that is not of the shape.
fn lenient<'de, D: serde::Deserializer<'de>, T: DeserializeOwned>(given: D) -> Result<Option<T>, D::Error> {
    Ok(Option::<Box<RawValue>>::deserialize(given)?.and_then(|raw| serde_json::from_str(raw.get()).ok()))
}

/// Definition `v2/Thread`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct ThreadRef {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct TurnStartResponse {
    pub turn: TurnRef,
}

/// Definition `v2/Turn`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct TurnRef {
    pub id: String,
}

/// The kinds of definition `ServerRequest` Lithium answers, each of a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestMethod {
    Command,
    FileChange,
    Permissions,
    Elicitation,
    Questions,
}

impl RequestMethod {
    fn of(method: &str) -> Option<Self> {
        Some(match method {
            "item/commandExecution/requestApproval" => Self::Command,
            "item/fileChange/requestApproval" => Self::FileChange,
            "item/permissions/requestApproval" => Self::Permissions,
            "mcpServer/elicitation/request" => Self::Elicitation,
            "item/tool/requestUserInput" => Self::Questions,
            _ => return None,
        })
    }

    /// A tool server's request is of the conversation, as Codex names its turn only where it can tell which turn the
    /// tool server asked in.
    pub fn place(self) -> Place {
        match self {
            Self::Elicitation => Place::Conversation,
            _ => Place::TurnId,
        }
    }

    pub fn read(self, message: &Unread) -> Result<ServerRequest, DecodeError> {
        Ok(match self {
            Self::Command => ServerRequest::Command(message.read()?),
            Self::FileChange => ServerRequest::FileChange(message.read()?),
            Self::Permissions => ServerRequest::Permissions(message.read()?),
            Self::Elicitation => ServerRequest::Elicitation(message.read()?),
            Self::Questions => ServerRequest::Questions(message.read()?),
        })
    }
}

#[derive(Debug)]
#[cfg_attr(test, derive(Serialize))]
#[cfg_attr(test, serde(tag = "method", content = "params"))]
pub enum ServerRequest {
    #[cfg_attr(test, serde(rename = "item/commandExecution/requestApproval"))]
    Command(CommandApprovalParams),
    #[cfg_attr(test, serde(rename = "item/fileChange/requestApproval"))]
    FileChange(FileChangeApprovalParams),
    #[cfg_attr(test, serde(rename = "item/permissions/requestApproval"))]
    Permissions(PermissionsApprovalParams),
    #[cfg_attr(test, serde(rename = "mcpServer/elicitation/request"))]
    Elicitation(ElicitationParams),
    #[cfg_attr(test, serde(rename = "item/tool/requestUserInput"))]
    Questions(QuestionsParams),
}

/// Definition `ToolRequestUserInputParams`: questions the model puts to the user through its `request_user_input`
/// tool, which Codex offers in Plan. Whether the request blocks, and when Codex would answer it itself, are Codex's to
/// act on, and are not read.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct QuestionsParams {
    pub questions: Vec<AskedQuestion>,
}

/// Definition `ToolRequestUserInputQuestion`. Codex's own interface offers an answer in the user's words where
/// `isOther` says so, and hides what is typed where `isSecret` does; Lithium takes words for every question and shows
/// them as typed.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct AskedQuestion {
    /// The answer is given back under it.
    pub id: String,
    pub header: String,
    pub question: String,
    #[serde(default)]
    pub options: Option<Vec<AskedOption>>,
}

/// Definition `ToolRequestUserInputOption`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct AskedOption {
    pub label: String,
    pub description: String,
}

/// Definition `ToolRequestUserInputResponse`: each question's answers by its id, a choice by its label. A question
/// with no answer is one the user did not answer.
#[derive(Debug, Serialize)]
pub struct QuestionsResponse {
    pub answers: BTreeMap<String, QuestionAnswer>,
}

/// Definition `ToolRequestUserInputAnswer`.
#[derive(Debug, Serialize)]
pub struct QuestionAnswer {
    pub answers: Vec<String>,
}

/// Definition `McpServerElicitationRequestParams`: a tool server's request for the user's word, which Codex makes
/// before it calls one of the server's tools.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct ElicitationParams {
    pub server_name: String,
    /// A form, a page to visit, or another of Codex's.
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// For a form, what it asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_schema: Option<Value>,
    /// Codex includes the tool arguments and any persistence options here.
    #[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

/// Definition `CommandExecutionRequestApprovalParams`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct CommandApprovalParams {
    /// Older servers omit the kind for an ordinary command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default)]
    pub additional_permissions: Option<Value>,
    /// The call may run more than the command asked about.
    pub item_id: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// When reaching it is what is asked.
    #[serde(default)]
    pub network_approval_context: Option<NetworkContext>,
    /// The hosts Codex offers to let the command reach, or not, from then on, each as Codex writes it.
    #[serde(default)]
    pub proposed_network_policy_amendments: Option<Vec<Value>>,
    /// When present Codex limits the choices for this specific request.
    #[serde(default)]
    pub available_decisions: Option<Vec<Value>>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Definition `NetworkApprovalContext`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct NetworkContext {
    pub host: String,
    /// One of `v2/NetworkApprovalProtocol`, as Codex names it.
    pub protocol: String,
}

/// Definition `FileChangeRequestApprovalParams`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct FileChangeApprovalParams {
    pub item_id: String,
    /// Codex asks to write anything under it for the rest of the session.
    #[serde(default)]
    pub grant_root: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Definition `PermissionsRequestApprovalParams`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct PermissionsApprovalParams {
    pub item_id: String,
    /// The paths asked for are resolved against it.
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    /// Allowing grants it as asked; [`PermissionProfile`] reads it.
    pub permissions: Value,
}

/// Definitions `v2/RequestPermissionProfile` and `AdditionalPermissionProfile`. An unknown field makes the
/// display fall back to the original profile, so extra access cannot silently disappear.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PermissionProfile {
    #[serde(default)]
    pub file_system: Option<FileSystemPermissions>,
    #[serde(default)]
    pub network: Option<NetworkPermissions>,
}

/// Definition `v2/AdditionalFileSystemPermissions`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileSystemPermissions {
    #[serde(default)]
    pub read: Option<Vec<String>>,
    #[serde(default)]
    pub write: Option<Vec<String>>,
    #[serde(default)]
    pub entries: Option<Vec<FileSystemEntry>>,
}

/// Definition `v2/AdditionalNetworkPermissions`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(deny_unknown_fields)]
pub struct NetworkPermissions {
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// Definition `v2/FileSystemSandboxEntry`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(deny_unknown_fields)]
pub struct FileSystemEntry {
    pub access: Access,
    pub path: FileSystemPath,
}

/// Definition `v2/FileSystemAccessMode`.
#[derive(Clone, Copy, Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub enum Access {
    Read,
    Write,
    Deny,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FileSystemPath {
    Path { path: String },
    GlobPattern { pattern: String },
    Special { value: SpecialPath },
}

/// Definition `v2/FileSystemSpecialPath`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SpecialPath {
    Root,
    Minimal,
    ProjectRoots {
        #[serde(default)]
        subpath: Option<String>,
    },
    Tmpdir,
    SlashTmp,
    Unknown {
        path: String,
        #[serde(default)]
        subpath: Option<String>,
    },
}

/// Definitions `CommandExecutionRequestApprovalResponse` and `FileChangeRequestApprovalResponse`.
#[derive(Debug, Serialize)]
pub struct DecisionResponse {
    pub decision: Decision,
}

/// Definitions `CommandExecutionApprovalDecision` and `FileChangeApprovalDecision`, of which Lithium gives the three
/// that keep no rule beyond the session.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Accept,
    /// Codex remembers matching commands, edits to the same files or access to the network destination.
    AcceptForSession,
    /// Codex does without it, and carries on with the turn.
    Decline,
}

/// Definition `PermissionsRequestApprovalResponse`.
#[derive(Debug, Serialize)]
pub struct PermissionsResponse<'a> {
    pub permissions: &'a Value,
    pub scope: Scope,
}

/// Definition `McpServerElicitationRequestResponse`.
#[derive(Debug, Serialize)]
pub struct ElicitationResponse {
    pub action: ElicitationAction,
    /// What an accepted form is filled in with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Value>,
    /// For how long the tool server is to keep an acceptance, where it is to keep it.
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

/// Definition `McpServerElicitationAction`.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ElicitationAction {
    Accept,
    /// A tool server may keep it.
    Decline,
    /// Nothing keeps it.
    Cancel,
}

/// Definition `PermissionGrantScope`.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    Turn,
    Session,
}

/// The kinds of definition `ServerNotification` Lithium follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationMethod {
    TurnStarted,
    TurnCompleted,
    ItemStarted,
    ItemCompleted,
    AgentMessageDelta,
    ReasoningSummaryTextDelta,
    ReasoningSummaryPartAdded,
    Error,
    ServerRequestResolved,
    RateLimitsUpdated,
    ThreadSettingsUpdated,
    GoalUpdated,
    GoalCleared,
    TokenUsageUpdated,
    PlanUpdated,
}

impl NotificationMethod {
    fn of(method: &str) -> Option<Self> {
        Some(match method {
            "turn/started" => Self::TurnStarted,
            "turn/completed" => Self::TurnCompleted,
            "item/started" => Self::ItemStarted,
            "item/completed" => Self::ItemCompleted,
            "item/agentMessage/delta" => Self::AgentMessageDelta,
            "item/reasoning/summaryTextDelta" => Self::ReasoningSummaryTextDelta,
            "item/reasoning/summaryPartAdded" => Self::ReasoningSummaryPartAdded,
            "error" => Self::Error,
            "serverRequest/resolved" => Self::ServerRequestResolved,
            "account/rateLimits/updated" => Self::RateLimitsUpdated,
            "thread/settings/updated" => Self::ThreadSettingsUpdated,
            "thread/goal/updated" => Self::GoalUpdated,
            "thread/goal/cleared" => Self::GoalCleared,
            "thread/tokenUsage/updated" => Self::TokenUsageUpdated,
            "turn/plan/updated" => Self::PlanUpdated,
            _ => return None,
        })
    }

    pub fn place(self) -> Place {
        match self {
            Self::TurnStarted | Self::TurnCompleted => Place::Turn,
            Self::ServerRequestResolved | Self::ThreadSettingsUpdated | Self::GoalUpdated | Self::GoalCleared => {
                Place::Conversation
            }
            Self::RateLimitsUpdated => Place::Account,
            _ => Place::TurnId,
        }
    }

    pub fn read(self, message: &Unread) -> Result<Notification, DecodeError> {
        Ok(match self {
            Self::TurnStarted => Notification::TurnStarted,
            Self::TurnCompleted => Notification::TurnCompleted(message.read()?),
            Self::ItemStarted => Notification::ItemStarted(message.read()?),
            Self::ItemCompleted => Notification::ItemCompleted(message.read()?),
            Self::AgentMessageDelta => Notification::AgentMessageDelta(message.read()?),
            Self::ReasoningSummaryTextDelta => Notification::ReasoningSummaryTextDelta(message.read()?),
            Self::ReasoningSummaryPartAdded => Notification::ReasoningSummaryPartAdded(message.read()?),
            Self::Error => Notification::Error(message.read()?),
            Self::ServerRequestResolved => Notification::ServerRequestResolved(message.read()?),
            Self::RateLimitsUpdated => Notification::RateLimitsUpdated(message.read()?),
            Self::ThreadSettingsUpdated => Notification::ThreadSettingsUpdated(message.read()?),
            Self::GoalUpdated => Notification::GoalUpdated(message.read()?),
            Self::GoalCleared => Notification::GoalCleared,
            Self::TokenUsageUpdated => Notification::TokenUsageUpdated(message.read()?),
            Self::PlanUpdated => Notification::PlanUpdated(message.read()?),
        })
    }
}

/// Definition `ServerNotification`, as far as the conversation goes.
#[derive(Debug)]
#[cfg_attr(test, derive(Serialize))]
#[cfg_attr(test, serde(tag = "method", content = "params"))]
pub enum Notification {
    /// Tells nothing more once the turn is known to be this one.
    #[cfg_attr(test, serde(rename = "turn/started"))]
    TurnStarted,
    #[cfg_attr(test, serde(rename = "turn/completed"))]
    TurnCompleted(TurnNotification),
    #[cfg_attr(test, serde(rename = "item/started"))]
    ItemStarted(ItemNotification),
    #[cfg_attr(test, serde(rename = "item/completed"))]
    ItemCompleted(ItemNotification),
    #[cfg_attr(test, serde(rename = "item/agentMessage/delta"))]
    AgentMessageDelta(DeltaNotification),
    #[cfg_attr(test, serde(rename = "item/reasoning/summaryTextDelta"))]
    ReasoningSummaryTextDelta(DeltaNotification),
    #[cfg_attr(test, serde(rename = "item/reasoning/summaryPartAdded"))]
    ReasoningSummaryPartAdded(SummaryPartNotification),
    #[cfg_attr(test, serde(rename = "error"))]
    Error(ErrorNotification),
    #[cfg_attr(test, serde(rename = "serverRequest/resolved"))]
    ServerRequestResolved(ResolvedNotification),
    /// Said unasked, of the account Codex runs under, which is no conversation's.
    #[cfg_attr(test, serde(rename = "account/rateLimits/updated"))]
    RateLimitsUpdated(RateLimitsNotification),
    /// As a turn started on another model or mode changes it.
    #[cfg_attr(test, serde(rename = "thread/settings/updated"))]
    ThreadSettingsUpdated(SettingsNotification),
    /// By Lithium or by Codex.
    #[cfg_attr(test, serde(rename = "thread/goal/updated"))]
    GoalUpdated(GoalUpdatedNotification),
    #[cfg_attr(test, serde(rename = "thread/goal/cleared"))]
    GoalCleared,
    #[cfg_attr(test, serde(rename = "thread/tokenUsage/updated"))]
    TokenUsageUpdated(TokenUsageNotification),
    /// The whole plan, each time it changes.
    #[cfg_attr(test, serde(rename = "turn/plan/updated"))]
    PlanUpdated(PlanNotification),
}

/// Definition `v2/TurnPlanUpdatedNotification`, but for its ids and its explanation.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct PlanNotification {
    pub plan: Vec<PlanStep>,
}

/// Definition `v2/TurnPlanStep`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct PlanStep {
    pub step: String,
    pub status: PlanStepStatus,
}

/// Definition `v2/TurnPlanStepStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub enum PlanStepStatus {
    Pending,
    InProgress,
    Completed,
    #[serde(other)]
    Other,
}

/// Definition `v2/ThreadTokenUsageUpdatedNotification`, but for its ids.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct TokenUsageNotification {
    pub token_usage: ThreadTokenUsage,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct ThreadTokenUsage {
    /// Since the conversation began, on whichever app-server.
    pub total: TokenUsageBreakdown,
    /// The last request's.
    pub last: TokenUsageBreakdown,
    #[serde(default)]
    pub model_context_window: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct TokenUsageBreakdown {
    /// The next two are within it.
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    /// A Codex older than this says none.
    #[serde(default)]
    pub cache_write_input_tokens: u64,
    pub output_tokens: u64,
    /// Within `output_tokens`.
    pub reasoning_output_tokens: u64,
    pub total_tokens: u64,
}

/// Definition `v2/ThreadGoalUpdatedNotification`, but for its ids.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct GoalUpdatedNotification {
    pub goal: Goal,
}

/// Definition `v2/TurnCompletedNotification`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct TurnNotification {
    pub turn: Turn,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct Turn {
    pub status: TurnStatus,
    #[serde(default)]
    pub error: Option<TurnError>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub enum TurnStatus {
    Completed,
    Interrupted,
    Failed,
    InProgress,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct TurnError {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_error_info: Option<Value>,
}

impl TurnError {
    pub fn limited(&self) -> bool {
        let Some(info) = &self.codex_error_info else { return false };
        // A custom endpoint can surface as an HTTP failure after Codex has exhausted its retries.
        matches!(info.as_str(), Some("usageLimitExceeded" | "rateLimitExceeded"))
            || info.as_object().is_some_and(|kinds| kinds.values().any(|details| details["httpStatusCode"] == 429))
    }
}

/// Definitions `v2/ItemStartedNotification` and `v2/ItemCompletedNotification`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct ItemNotification {
    pub item: ThreadItem,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ThreadItem {
    AgentMessage {
        id: String,
        text: String,
        /// The turn's answer, or what Codex says on the way to it; Codex does not always say.
        #[serde(default)]
        phase: Option<MessagePhase>,
    },
    /// Whole once it completes.
    Plan {
        id: String,
        text: String,
    },
    Reasoning {
        id: String,
        #[serde(default)]
        summary: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    CommandExecution {
        id: String,
        command: String,
        #[serde(default)]
        command_actions: Vec<CommandAction>,
        status: ToolStatus,
        #[serde(default)]
        aggregated_output: Option<String>,
    },
    FileChange {
        id: String,
        changes: Vec<FileChange>,
        status: ToolStatus,
    },
    McpToolCall {
        id: String,
        server: String,
        tool: String,
        /// Read as a value, since an item is read by way of its kind's tag, which a raw value cannot be; its object's
        /// fields come in the order of their names.
        #[serde(default)]
        arguments: Option<serde_json::Value>,
        status: ToolStatus,
        #[serde(default)]
        result: Option<McpResult>,
        #[serde(default)]
        error: Option<TurnError>,
    },
    WebSearch {
        id: String,
        query: String,
    },
    /// Codex has read the image at the path, which is absolute, and shown it to the model.
    ImageView {
        id: String,
        path: String,
    },
    /// An image Codex makes. It starts with none, and ends holding the image in Base64 unless it failed, or Codex kept
    /// the image elsewhere and names it by an id Lithium does not read.
    #[serde(rename_all = "camelCase")]
    ImageGeneration {
        id: String,
        /// `in_progress`, `completed`, or `failed`, which the schema leaves open.
        status: String,
        /// What it was asked to draw, once it ends.
        #[serde(default)]
        revised_prompt: Option<String>,
        #[serde(default)]
        result: Option<String>,
        /// Where Codex wrote the image.
        #[serde(default)]
        saved_path: Option<String>,
    },
    ContextCompaction {
        id: String,
    },
    /// For a subagent's conversation, what its parent sent it.
    #[serde(rename_all = "camelCase")]
    UserMessage {
        #[serde(default)]
        client_id: Option<String>,
        content: Vec<UserContent>,
    },
    /// A call of the first kind of Codex's tools for its subagents. A start names the conversation each runs in once
    /// the call completes.
    #[serde(rename_all = "camelCase")]
    CollabAgentToolCall {
        id: String,
        tool: CollabTool,
        receiver_thread_ids: Vec<String>,
        #[serde(default)]
        prompt: Option<String>,
        /// Codex leaves it empty until the call completes.
        #[serde(default)]
        model: Option<String>,
        /// By the conversation each runs in, as far as Codex knows.
        agents_states: BTreeMap<String, AgentState>,
    },
    /// A subagent's start or end, as the second kind of Codex's tools for its subagents tells it.
    #[serde(rename_all = "camelCase")]
    SubAgentActivity {
        id: String,
        kind: ActivityKind,
        agent_thread_id: String,
        /// The path of names from the first conversation down to it.
        agent_path: String,
        #[serde(default)]
        model: Option<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "snake_case")]
pub enum MessagePhase {
    Commentary,
    FinalAnswer,
    #[serde(other)]
    Other,
}

/// Definition `v2/UserInput`, as read in a conversation's turn.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UserContent {
    Text {
        text: String,
    },
    #[serde(other)]
    Other,
}

/// Definition `v2/CollabAgentTool`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub enum CollabTool {
    SpawnAgent,
    #[serde(other)]
    Other,
}

/// Definition `v2/CollabAgentState`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct AgentState {
    pub status: AgentStatus,
    /// What the subagent last said, or why it failed.
    #[serde(default)]
    pub message: Option<String>,
}

/// Definition `v2/CollabAgentStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub enum AgentStatus {
    PendingInit,
    Running,
    Interrupted,
    Completed,
    Errored,
    /// Closed by the conversation that started it.
    Shutdown,
    NotFound,
    #[serde(other)]
    Other,
}

/// Definition `v2/SubAgentActivityKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub enum ActivityKind {
    Started,
    Interrupted,
    Completed,
    #[serde(other)]
    Other,
}

/// One of the commands a shell command is made of, as Codex parsed it; each kind gives that command's own text.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct CommandAction {
    pub command: String,
}

/// Definitions `v2/CommandExecutionStatus`, `v2/PatchApplyStatus`, and `v2/McpToolCallStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub enum ToolStatus {
    InProgress,
    Completed,
    Failed,
    /// The user declined it, so it never ran.
    Declined,
    #[serde(other)]
    Other,
}

/// Definition `v2/FileUpdateChange`.
#[derive(Clone, Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct FileChange {
    pub path: String,
    pub diff: String,
}

/// Definition `v2/McpToolCallResult`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct McpResult {
    /// The schema leaves the blocks open; Lithium keeps their text and their images, which are the Model Context
    /// Protocol's `{"type": "image", "data": <Base64>, "mimeType": ...}`.
    pub content: Vec<serde_json::Value>,
}

/// Definitions `v2/AgentMessageDeltaNotification` and `v2/ReasoningSummaryTextDeltaNotification`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct DeltaNotification {
    pub item_id: String,
    pub delta: String,
}

/// Definition `v2/ReasoningSummaryPartAddedNotification`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct SummaryPartNotification {
    pub item_id: String,
    pub summary_index: i64,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct ErrorNotification {
    pub error: TurnError,
    /// Codex is trying again, so the turn goes on.
    pub will_retry: bool,
}

/// Definition `v2/ThreadSettingsUpdatedNotification`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct SettingsNotification {
    pub thread_settings: ThreadSettings,
}

/// Read as leniently as [`ThreadResponse`] reads it.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct ThreadSettings {
    #[serde(default, deserialize_with = "lenient")]
    pub model: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub service_tier: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub approval_policy: Option<Approval>,
    #[serde(default, deserialize_with = "lenient")]
    pub sandbox_policy: Option<Sandbox>,
}

/// Definition `v2/AccountRateLimitsUpdatedNotification`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct RateLimitsNotification {
    pub rate_limits: RateLimitSnapshot,
}

/// Definition `v2/GetAccountRateLimitsResponse`: the snapshot Codex keeps for older clients, and those of every limit
/// by its id.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct RateLimitsResponse {
    #[serde(default, deserialize_with = "lenient")]
    pub rate_limits: Option<RateLimitSnapshot>,
    #[serde(default, deserialize_with = "lenient")]
    pub rate_limits_by_limit_id: Option<BTreeMap<String, RateLimitSnapshot>>,
}

impl RateLimitsResponse {
    pub fn codex(self) -> Option<RateLimitSnapshot> {
        self.rate_limits_by_limit_id.and_then(|mut by_id| by_id.remove("codex")).or(self.rate_limits)
    }
}

/// What it says of the plan, its credits, and its spending is the account's, and is not read; nor is what it calls the
/// limit, which may name the account's workspace or plan. Each window is read by itself, so one Lithium cannot read
/// costs only itself.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct RateLimitSnapshot {
    /// `None` only where the snapshot names no limit.
    #[serde(default)]
    pub limit_id: Option<LimitId>,
    #[serde(default, deserialize_with = "lenient")]
    pub primary: Option<RateLimitWindow>,
    #[serde(default, deserialize_with = "lenient")]
    pub secondary: Option<RateLimitWindow>,
}

/// Only whether it is Codex's own is kept, since any other id is the provider's word for something of the account. An
/// id Lithium cannot read as `codex` is another limit's.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
pub enum LimitId {
    #[cfg_attr(test, serde(rename = "codex"))]
    Codex,
    Other,
}

impl<'de> Deserialize<'de> for LimitId {
    fn deserialize<D: serde::Deserializer<'de>>(given: D) -> Result<Self, D::Error> {
        Ok(match lenient::<D, String>(given)? {
            Some(id) if id == "codex" => Self::Codex,
            _ => Self::Other,
        })
    }
}

/// Each member is read by itself, so one Lithium cannot read costs only itself.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct RateLimitWindow {
    #[serde(default, deserialize_with = "lenient")]
    pub used_percent: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    pub window_duration_mins: Option<i64>,
    /// In seconds since the Unix epoch: the schema does not say, and Codex 0.172.0 was seen to send a time two days
    /// off for its seven-day window.
    #[serde(default, deserialize_with = "lenient")]
    pub resets_at: Option<i64>,
}

/// Definition `v2/ServerRequestResolvedNotification`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct ResolvedNotification {
    pub request_id: RequestId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;

    /// Or the file `LITHIUM_CODEX_SCHEMA` names, as `bin/codex-schema --check` names one it has just made from a newer
    /// Codex.
    fn schema() -> Value {
        let text = match std::env::var_os("LITHIUM_CODEX_SCHEMA") {
            Some(path) => std::fs::read_to_string(path).expect("the schema named can be read"),
            None => include_str!("schema/schema.json").to_owned(),
        };
        serde_json::from_str(&text).expect("the schema is JSON")
    }

    /// What Codex writes need hold only what Lithium reads of it; what Lithium writes must hold everything the schema
    /// requires. A value read may be asked of one member alone, by its path, whether the schema requires it.
    #[derive(Clone, Copy, PartialEq)]
    enum Direction<'p> {
        Read(Option<&'p str>),
        Written,
    }

    /// A member that no part of the schema applying to the value names fails, unless the schema says what other members
    /// may be, so that a field misspelt, or one a newer Codex drops, is caught.
    fn check(root: &Value, schema: &Value, value: &Value, direction: Direction, path: &str) -> Result<(), String> {
        let known = fits(root, schema, value, direction, path)?;
        if let (Value::Object(members), Known::Named(names)) = (value, known)
            && let Some(name) = members.keys().find(|name| !names.contains(name.as_str()))
        {
            return Err(format!("{path}.{name}: the schema has no such member"));
        }
        Ok(())
    }

    enum Known<'a> {
        Named(BTreeSet<&'a str>),
        Any,
    }

    impl<'a> Known<'a> {
        fn add(&mut self, other: Known<'a>) {
            match (&mut *self, other) {
                (Known::Named(names), Known::Named(more)) => names.extend(more),
                (_, Known::Any) => *self = Known::Any,
                (Known::Any, _) => {}
            }
        }
    }

    /// Leaves the value's unnamed members to `check`.
    fn fits<'a>(
        root: &'a Value,
        schema: &'a Value,
        value: &Value,
        direction: Direction,
        path: &str,
    ) -> Result<Known<'a>, String> {
        let mut known = Known::Named(BTreeSet::new());
        let schema = match schema {
            Value::Bool(true) => return Ok(Known::Any),
            Value::Bool(false) => return Err(format!("{path}: the schema allows nothing here")),
            schema => schema,
        };
        if let Some(Value::String(target)) = schema.get("$ref") {
            let pointer = target.strip_prefix('#').expect("refs are within the schema");
            let Some(target) = root.pointer(pointer) else {
                return Err(format!("{path}: {pointer} is not in the schema; add it to examples/codex-schema.rs"));
            };
            known.add(fits(root, target, value, direction, path)?);
        }
        for part in schema.get("allOf").and_then(Value::as_array).into_iter().flatten() {
            known.add(fits(root, part, value, direction, path)?);
        }
        for union in ["anyOf", "oneOf"] {
            let Some(branches) = schema.get(union).and_then(Value::as_array) else { continue };
            let mut failures = Vec::new();
            let mut matched = 0;
            for branch in branches {
                match fits(root, branch, value, direction, path) {
                    Ok(names) => {
                        matched += 1;
                        known.add(names);
                    }
                    Err(failure) => failures.push(failure),
                }
            }
            // What Lithium reads holds only what it reads, which may fit several branches; whether a branch lets
            // what it reads be absent or null is what `read_check` asks.
            if union == "oneOf" && direction == Direction::Written && matched > 1 {
                return Err(format!("{path}: matches {matched} branches of a oneOf, which must match one alone"));
            }
            if matched == 0 {
                // The branch whose tag the value carries says best why it does not match.
                let tagged = branches.iter().zip(&failures).find(|(branch, _)| {
                    ["type", "method"].iter().any(|tag| {
                        let named = branch.pointer(&format!("/properties/{tag}/enum/0"));
                        named.is_some() && named == value.get(*tag)
                    })
                });
                return Err(match tagged {
                    Some((_, failure)) => failure.clone(),
                    None => {
                        format!("{path}: matches none of the {} branches the schema has: {failures:?}", failures.len())
                    }
                });
            }
        }
        if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
            && !allowed.contains(value)
        {
            return Err(format!("{path}: {value} is not one of {allowed:?}"));
        }
        if let Some(constant) = schema.get("const")
            && constant != value
        {
            return Err(format!("{path}: {value} is not {constant}"));
        }
        if let Some(types) = schema.get("type") {
            let types: Vec<&str> = match types {
                Value::String(one) => vec![one],
                types => types.as_array().unwrap().iter().map(|one| one.as_str().unwrap()).collect(),
            };
            let is = |kind: &str| match kind {
                "null" => value.is_null(),
                "boolean" => value.is_boolean(),
                "integer" => value.is_i64() || value.is_u64(),
                "number" => value.is_number(),
                "string" => value.is_string(),
                "array" => value.is_array(),
                "object" => value.is_object(),
                other => panic!("the schema has a type {other} the check does not know"),
            };
            if !types.iter().any(|kind| is(kind)) {
                return Err(format!("{path}: {value} is not of type {types:?}"));
            }
        }
        if let Value::Object(members) = value {
            let properties = schema.get("properties").and_then(Value::as_object);
            let others = schema.get("additionalProperties");
            if let Some(properties) = properties {
                known.add(Known::Named(properties.keys().map(String::as_str).collect()));
            }
            if others.is_some() {
                known.add(Known::Any);
            }
            for (name, member) in members {
                let inner = format!("{path}.{name}");
                match (properties.and_then(|properties| properties.get(name)), others) {
                    (Some(property), _) => check(root, property, member, direction, &inner)?,
                    (None, Some(others)) => check(root, others, member, direction, &inner)?,
                    (None, None) => {}
                }
            }
            for required in schema.get("required").and_then(Value::as_array).into_iter().flatten() {
                let required = required.as_str().unwrap();
                let asked = match direction {
                    Direction::Written => true,
                    Direction::Read(focus) => focus == Some(format!("{path}.{required}").as_str()),
                };
                if asked && !members.contains_key(required) {
                    return Err(format!("{path}: the schema requires {required}, which is not there"));
                }
            }
        }
        if let (Value::Array(values), Some(items)) = (value, schema.get("items")) {
            for (index, item) in values.iter().enumerate() {
                check(root, items, item, direction, &format!("{path}[{index}]"))?;
            }
        }
        Ok(known)
    }

    fn holds(root: &Value, failures: &mut Vec<String>, name: &str, value: &Value, direction: Direction) {
        let Some(definition) = root.pointer(&format!("/definitions/{name}")) else {
            failures.push(format!("{name} is not in the schema; add it to examples/codex-schema.rs"));
            return;
        };
        if let Err(failure) = check(root, definition, value, direction, name) {
            failures.push(failure);
        }
    }

    fn value(serializable: impl Serialize) -> Value {
        serde_json::to_value(serializable).unwrap()
    }

    fn config() -> Config {
        let server = json!({"command": "/bin/lithiumd", "args": ["tools"], "env": {"LITHIUM_TOOLS": "token"}});
        Config::from_iter([("mcp_servers.lithium".to_owned(), server)])
    }

    fn written() -> Vec<(&'static str, Value)> {
        let thread = || "thread".to_owned();
        let mut requests = vec![
            ClientRequest::Initialize(InitializeParams {
                client_info: ClientInfo { name: "lithium".to_owned(), version: "0.1.0".to_owned() },
                capabilities: InitializeCapabilities { experimental_api: true },
            }),
            ClientRequest::AccountRead(AccountReadParams { refresh_token: false }),
            ClientRequest::RateLimitsRead(RateLimitsReadParams { exclude_reset_credit_details: true }),
            ClientRequest::ConfigRead(ConfigReadParams { cwd: "/work".to_owned(), include_layers: false }),
            ClientRequest::ModelList(ModelListParams { cursor: None }),
            ClientRequest::ModelList(ModelListParams { cursor: Some("page".to_owned()) }),
            ClientRequest::ThreadStart(ThreadStartParams { cwd: "/work".to_owned(), config: config() }),
            ClientRequest::ThreadRead(ThreadParams { thread_id: thread() }),
            ClientRequest::ThreadResume(ThreadResumeParams {
                thread_id: thread(),
                exclude_turns: true,
                config: config(),
            }),
            ClientRequest::ThreadFork(ThreadForkParams {
                thread_id: thread(),
                last_turn_id: Some("turn".to_owned()),
                defer_goal_continuation: false,
                exclude_turns: true,
                config: config(),
            }),
            ClientRequest::ThreadFork(ThreadForkParams {
                thread_id: thread(),
                last_turn_id: None,
                defer_goal_continuation: true,
                exclude_turns: true,
                config: config(),
            }),
            ClientRequest::ThreadRevert(ThreadRevertParams { thread_id: thread(), before_turn_id: "turn".to_owned() }),
            ClientRequest::TurnSteer(TurnSteerParams {
                thread_id: thread(),
                expected_turn_id: "turn".to_owned(),
                client_user_message_id: "7".to_owned(),
                input: vec![UserInput::Text { text: "And this".to_owned() }],
            }),
            ClientRequest::TurnInterrupt(TurnInterruptParams { thread_id: thread(), turn_id: "turn".to_owned() }),
            ClientRequest::ThreadCompactStart(ThreadParams { thread_id: thread() }),
            ClientRequest::ThreadGoalGet(ThreadParams { thread_id: thread() }),
            ClientRequest::ThreadGoalClear(ThreadParams { thread_id: thread() }),
            ClientRequest::ThreadGoalSet(ThreadGoalSetParams {
                thread_id: thread(),
                objective: Some("Ship it".to_owned()),
                status: Some(GoalStatus::Paused),
            }),
            ClientRequest::ThreadGoalSet(ThreadGoalSetParams {
                thread_id: thread(),
                objective: None,
                status: Some(GoalStatus::Active),
            }),
            ClientRequest::SkillsList(SkillsListParams { cwds: vec!["/work".to_owned()], force_reload: true }),
        ];
        let granular = Granular {
            mcp_elicitations: true,
            request_permissions: false,
            rules: false,
            sandbox_approval: false,
            skill_approval: false,
        };
        let policies = [
            (AskForApproval::Untrusted, ApprovalsReviewer::User, SandboxPolicy::ReadOnly, ModeKind::Plan),
            (
                AskForApproval::OnRequest,
                ApprovalsReviewer::AutoReview,
                SandboxPolicy::WorkspaceWrite(WorkspaceWrite {
                    writable_roots: vec!["/work/out".to_owned()],
                    ..WorkspaceWrite::default()
                }),
                ModeKind::Default,
            ),
            (
                AskForApproval::Granular(granular),
                ApprovalsReviewer::User,
                SandboxPolicy::DangerFullAccess,
                ModeKind::Plan,
            ),
        ];
        for (approval_policy, approvals_reviewer, sandbox_policy, mode) in policies {
            let effort = matches!(mode, ModeKind::Plan).then(|| "high".to_owned());
            let settings = CollaborationSettings { model: "gpt-6.2-sol".to_owned(), reasoning_effort: effort.clone() };
            requests.push(ClientRequest::TurnStart(TurnStartParams {
                summary: "auto".to_owned(),
                effort,
                service_tier: matches!(mode, ModeKind::Plan).then(|| "fast".to_owned()),
                thread_id: thread(),
                input: vec![
                    UserInput::Text { text: "Hello".to_owned() },
                    UserInput::Image { url: "data:image/png;base64,iVBORw0KGgo=".to_owned() },
                ],
                model: Some("gpt-6.2-sol".to_owned()),
                approval_policy,
                approvals_reviewer,
                sandbox_policy,
                collaboration_mode: Some(CollaborationMode { mode, settings }),
                additional_context: BTreeMap::from([(
                    "lithium_runtime".to_owned(),
                    AdditionalContextEntry { kind: AdditionalContextKind::Application, value: "Lithium".to_owned() },
                )]),
            }));
        }
        let mut written: Vec<_> = requests.into_iter().map(|one| ("ClientRequest", request(7, one))).collect();
        written.push(("ClientNotification", initialized()));
        for decision in [Decision::Accept, Decision::AcceptForSession, Decision::Decline] {
            let response = value(DecisionResponse { decision });
            written.push(("CommandExecutionRequestApprovalResponse", response.clone()));
            written.push(("FileChangeRequestApprovalResponse", response));
        }
        // What a form is filled in with, and what is said of keeping it, are the tool server's, which Codex's schema
        // leaves open.
        let filled = [Some(json!({})), None];
        let actions = [ElicitationAction::Accept, ElicitationAction::Decline, ElicitationAction::Cancel];
        let kept = [None, Some(json!({}))];
        for ((action, content), meta) in
            actions.into_iter().zip(filled.into_iter().cycle()).zip(kept.into_iter().cycle())
        {
            let response = value(ElicitationResponse { action, content, meta });
            written.push(("McpServerElicitationRequestResponse", response));
        }
        let answered = QuestionAnswer { answers: vec!["Strict schemas".to_owned()] };
        for answers in [BTreeMap::from([("schema".to_owned(), answered)]), BTreeMap::new()] {
            written.push(("ToolRequestUserInputResponse", value(QuestionsResponse { answers })));
        }
        let scopes = [Scope::Turn, Scope::Session];
        for (asked, scope) in [json!({"fileSystem": {"write": ["/work/out"]}, "network": {"enabled": true}}), json!({})]
            .into_iter()
            .zip(scopes)
        {
            let response = value(PermissionsResponse { permissions: &asked, scope });
            written.push(("PermissionsRequestApprovalResponse", response));
        }
        for id in [RequestId::Number(3), RequestId::Text("three".to_owned())] {
            let answered = answer(&id, &DecisionResponse { decision: Decision::Accept });
            assert_eq!(answered["id"], value(&id));
            written.push(("JSONRPCError", refusal(&id, METHOD_NOT_FOUND, "Lithium does not answer this.")));
        }
        written
    }

    /// What it read, written again as the test-only `Serialize` writes it, or why it could not.
    type Reader = fn(&str) -> Result<Value, String>;

    /// It cannot read a line that does not say whose it is, which Lithium passes over as not this turn's.
    fn incoming(line: &str) -> Result<Value, String> {
        let (read, about, place) = match Incoming::read(line) {
            Ok(Incoming::Request { id, kind, message }) => {
                let mut read = value(kind.read(&message).map_err(|error| error.to_string())?);
                read["id"] = value(id);
                (read, message.about, kind.place())
            }
            Ok(Incoming::Notification { kind, message }) => {
                (value(kind.read(&message).map_err(|error| error.to_string())?), message.about, kind.place())
            }
            Ok(other) => return Err(format!("read as {other:?}")),
            Err(error) => return Err(error.to_string()),
        };
        if place == Place::Account {
            return Ok(read);
        }
        let conversation = about.conversation.ok_or("it does not say its conversation")?;
        let turn = match place {
            Place::Conversation => None,
            _ => Some(about.turn.ok_or("it does not say its turn")?),
        };
        Ok(with_ids(read, &conversation, turn.as_deref(), place))
    }

    fn with_ids(mut line: Value, conversation: &str, turn: Option<&str>, place: Place) -> Value {
        if place == Place::Account {
            return line;
        }
        let params = &mut line["params"];
        params["threadId"] = json!(conversation);
        match (place, turn) {
            (Place::TurnId, Some(turn)) => params["turnId"] = json!(turn),
            (Place::Turn, Some(turn)) => params["turn"]["id"] = json!(turn),
            _ => {}
        }
        line
    }

    fn told(line: Value) -> Value {
        let place = NotificationMethod::of(line["method"].as_str().unwrap()).unwrap().place();
        with_ids(line, "thread", Some("turn"), place)
    }

    fn typed<T: DeserializeOwned + Serialize>(line: &str) -> Result<Value, String> {
        serde_json::from_str::<T>(line).map(value).map_err(|error| error.to_string())
    }

    /// Each as the pointer to the object that holds it, its name, and its path as `check` names it.
    fn members(value: &Value, pointer: &str, path: &str, found: &mut Vec<(String, String, String)>) {
        match value {
            Value::Object(members) => {
                for (name, member) in members {
                    let inner = format!("{pointer}/{}", name.replace('~', "~0").replace('/', "~1"));
                    found.push((pointer.to_owned(), name.clone(), format!("{path}.{name}")));
                    self::members(member, &inner, &format!("{path}.{name}"), found);
                }
            }
            Value::Array(values) => {
                for (index, item) in values.iter().enumerate() {
                    self::members(item, &format!("{pointer}/{index}"), &format!("{path}[{index}]"), found);
                }
            }
            _ => {}
        }
    }

    fn read_check(root: &Value, failures: &mut Vec<String>, name: &str, line: &Value, reader: Reader) {
        holds(root, failures, name, line, Direction::Read(None));
        match reader(&line.to_string()) {
            Ok(read) if read == *line => {}
            Ok(read) => failures.push(format!("{name}: {line} reads back as {read}")),
            Err(why) => failures.push(format!("{name}: {line} cannot be read: {why}")),
        }
        let Some(definition) = root.pointer(&format!("/definitions/{name}")) else { return };
        let mut found = Vec::new();
        members(line, "", name, &mut found);
        for (holder, member, path) in found {
            let mut absent = line.clone();
            absent.pointer_mut(&holder).and_then(Value::as_object_mut).unwrap().remove(&member);
            let mut null = line.clone();
            null.pointer_mut(&holder).and_then(Value::as_object_mut).unwrap()[&member] = Value::Null;
            for (mutant, how) in [(absent, "absent"), (null, "null")] {
                let allowed = check(root, definition, &mutant, Direction::Read(Some(&path)), name).is_ok();
                if allowed && let Err(why) = reader(&mutant.to_string()) {
                    failures.push(format!("{path}: the schema lets it be {how}, and Lithium cannot read it so: {why}"));
                }
            }
        }
    }

    fn read() -> Vec<(&'static str, Value, Reader)> {
        let turn = || "turn".to_owned();
        let user_agent = "lithium/0.173.0 (Linux)".to_owned();
        let mut read: Vec<(&str, Value, Reader)> = vec![
            ("InitializeResponse", value(InitializeResponse { user_agent }), typed::<InitializeResponse>),
            (
                "v2/ThreadReadResponse",
                value(ThreadReadResponse { thread: SavedThread { model_provider: "openai".to_owned() } }),
                typed::<ThreadReadResponse>,
            ),
            (
                "v2/ConfigReadResponse",
                value(ConfigReadResponse {
                    config: TurnConfig {
                        model_reasoning_summary: Some("none".to_owned()),
                        sandbox_workspace_write: None,
                    },
                }),
                typed::<ConfigReadResponse>,
            ),
            (
                "v2/TurnStartResponse",
                value(TurnStartResponse { turn: TurnRef { id: turn() } }),
                typed::<TurnStartResponse>,
            ),
        ];
        let models = ModelListResponse {
            data: vec![ModelEntry {
                model: "gpt-6.2-sol".to_owned(),
                display_name: "GPT-6.2 Sol".to_owned(),
                description: "Codex's own.".to_owned(),
                is_default: true,
                supported_reasoning_efforts: vec![ReasoningEffortOption {
                    reasoning_effort: "high".to_owned(),
                    _description: "Harder.".to_owned(),
                }],
                default_reasoning_effort: "high".to_owned(),
                service_tiers: vec![ServiceTier {
                    id: "fast".to_owned(),
                    name: "Fast".to_owned(),
                    description: String::new(),
                }],
                additional_speed_tiers: vec!["fast".to_owned()],
                default_service_tier: Some("fast".to_owned()),
            }],
            next_cursor: Some("page".to_owned()),
        };
        read.push(("v2/ModelListResponse", value(models), typed::<ModelListResponse>));
        let skill = |name: &str, short: Option<&str>, interface: Option<&str>| SkillMetadata {
            name: name.to_owned(),
            description: "Reviews.".to_owned(),
            enabled: true,
            short_description: short.map(str::to_owned),
            interface: Some(SkillInterface { short_description: interface.map(str::to_owned) }),
        };
        let skills = SkillsListResponse {
            data: vec![SkillsListEntry {
                cwd: "/work".to_owned(),
                skills: vec![skill("review", Some("Review"), Some("Reviews")), skill("pdf", None, None)],
            }],
        };
        read.push(("v2/SkillsListResponse", value(skills), typed::<SkillsListResponse>));
        let statuses = [
            GoalStatus::Active,
            GoalStatus::Paused,
            GoalStatus::Blocked,
            GoalStatus::UsageLimited,
            GoalStatus::BudgetLimited,
            GoalStatus::Complete,
        ];
        let goals: Vec<Goal> =
            statuses.into_iter().map(|status| Goal { objective: "Ship it".to_owned(), status }).collect();
        for goal in &goals {
            let response = || value(GoalResponse { goal: Some(goal.clone()) });
            read.push(("v2/ThreadGoalGetResponse", response(), typed::<GoalResponse>));
            read.push(("v2/ThreadGoalSetResponse", response(), typed::<GoalResponse>));
        }
        read.push(("v2/ThreadGoalGetResponse", json!({"goal": null}), typed::<GoalResponse>));
        read.push((
            "v2/ThreadGoalClearResponse",
            value(GoalClearResponse { cleared: true }),
            typed::<GoalClearResponse>,
        ));
        let chatgpt = Account::Chatgpt { email: Some("user@example.com".to_owned()), _plan_type: "plus".to_owned() };
        for account in [Account::ApiKey, chatgpt, Account::AmazonBedrock, Account::Gcp] {
            let answer =
                AccountResponse { account: Some(account), requires_openai_auth: true, workspace_routing: None };
            read.push(("v2/GetAccountResponse", value(answer), typed::<AccountResponse>));
        }
        let snapshot = || RateLimitSnapshot {
            limit_id: Some(LimitId::Codex),
            primary: Some(RateLimitWindow {
                used_percent: Some(2),
                window_duration_mins: Some(300),
                resets_at: Some(1_795_915_348),
            }),
            secondary: None,
        };
        let by_id = BTreeMap::from([("codex".to_owned(), snapshot())]);
        let limits = RateLimitsResponse { rate_limits: Some(snapshot()), rate_limits_by_limit_id: Some(by_id) };
        read.push(("v2/GetAccountRateLimitsResponse", value(limits), typed::<RateLimitsResponse>));
        let granular = json!({"mcp_elicitations": true, "rules": false, "sandbox_approval": true});
        let policies = [
            Approval::Named(ApprovalName::Untrusted),
            Approval::Named(ApprovalName::OnRequest),
            Approval::Named(ApprovalName::Never),
            Approval::Granular { _granular: granular },
        ];
        let sandboxes = [
            SandboxKind::ReadOnly,
            SandboxKind::WorkspaceWrite,
            SandboxKind::DangerFullAccess,
            SandboxKind::ExternalSandbox,
        ];
        let mut settings_updated = Vec::new();
        for (policy, kind) in policies.into_iter().zip(sandboxes) {
            let policy = || Some(serde_json::from_value(value(&policy)).unwrap());
            let sandbox = || Some(Sandbox { kind: serde_json::from_value(value(&kind)).unwrap() });
            for name in ["v2/ThreadStartResponse", "v2/ThreadResumeResponse", "v2/ThreadForkResponse"] {
                let response = ThreadResponse {
                    thread: ThreadRef { id: "thread".to_owned() },
                    model_provider: Some("openai".to_owned()),
                    model: Some("gpt-6.2-sol".to_owned()),
                    service_tier: Some("priority".to_owned()),
                    approval_policy: policy(),
                    sandbox: sandbox(),
                };
                read.push((name, value(response), typed::<ThreadResponse>));
            }
            let thread_settings = ThreadSettings {
                model: Some("gpt-6.2-sol".to_owned()),
                service_tier: Some("priority".to_owned()),
                approval_policy: policy(),
                sandbox_policy: sandbox(),
            };
            settings_updated.push(value(Notification::ThreadSettingsUpdated(SettingsNotification { thread_settings })));
        }
        let (reason, some) = (|| Some("Codex's reason".to_owned()), |text: &str| Some(text.to_owned()));
        let mut requests: Vec<_> = ["http", "https", "socks5Tcp", "socks5Udp"]
            .map(|protocol| {
                let context = NetworkContext { host: "crates.io".to_owned(), protocol: protocol.to_owned() };
                ServerRequest::Command(CommandApprovalParams {
                    kind: some("command"),
                    additional_permissions: Some(json!({"fileSystem": {"write": ["/work/out"]}})),
                    item_id: "item".to_owned(),
                    command: some("ls"),
                    cwd: some("/work"),
                    network_approval_context: Some(context),
                    available_decisions: Some(vec![json!("accept"), json!("decline")]),
                    proposed_network_policy_amendments: Some(vec![json!({"action": "allow", "host": "crates.io"})]),
                    reason: reason(),
                })
            })
            .into();
        requests.extend([
            ServerRequest::FileChange(FileChangeApprovalParams {
                item_id: "item".to_owned(),
                grant_root: some("/work"),
                reason: reason(),
            }),
            ServerRequest::Permissions(PermissionsApprovalParams {
                item_id: "item".to_owned(),
                cwd: some("/work"),
                reason: reason(),
                permissions: json!({"network": {"enabled": true}}),
            }),
        ]);
        let path = |path: &str| FileSystemPath::Path { path: path.to_owned() };
        let special = |value: SpecialPath| FileSystemPath::Special { value };
        let places = [
            path("/work/out"),
            FileSystemPath::GlobPattern { pattern: "**/*.rs".to_owned() },
            special(SpecialPath::Root),
            special(SpecialPath::Minimal),
            special(SpecialPath::ProjectRoots { subpath: some("src") }),
            special(SpecialPath::Tmpdir),
            special(SpecialPath::SlashTmp),
            special(SpecialPath::Unknown { path: "~".to_owned(), subpath: some(".cache") }),
        ];
        let accesses = [Access::Read, Access::Write, Access::Deny].into_iter().cycle();
        let entries = accesses.zip(places).map(|(access, path)| FileSystemEntry { access, path }).collect();
        let profile = PermissionProfile {
            file_system: Some(FileSystemPermissions {
                read: Some(vec!["/work".to_owned()]),
                write: Some(vec!["/work/out".to_owned()]),
                entries: Some(entries),
            }),
            network: Some(NetworkPermissions { enabled: Some(true) }),
        };
        read.push(("AdditionalPermissionProfile", value(&profile), typed::<PermissionProfile>));
        read.push(("v2/RequestPermissionProfile", value(profile), typed::<PermissionProfile>));
        let form = json!({"type": "object", "properties": {"approve": {"type": "string", "enum": ["accept", "always"]}},
            "required": ["approve"]});
        requests.extend([
            ServerRequest::Elicitation(ElicitationParams {
                server_name: "lithium".to_owned(),
                mode: "form".to_owned(),
                message: some("Allow the lithium MCP server to run tool \"delegate_task\"?"),
                requested_schema: Some(form),
                meta: Some(json!({"persist": ["session", "always"]})),
            }),
            ServerRequest::Elicitation(ElicitationParams {
                server_name: "docs".to_owned(),
                mode: "openai/form".to_owned(),
                message: some("Sign in"),
                requested_schema: Some(json!({})),
                meta: None,
            }),
        ]);
        let option = |label: &str| AskedOption { label: label.to_owned(), description: "Why".to_owned() };
        requests.push(ServerRequest::Questions(QuestionsParams {
            questions: vec![
                AskedQuestion {
                    id: "schema".to_owned(),
                    header: "Fixture".to_owned(),
                    question: "Strict schemas or flexibility?".to_owned(),
                    options: Some(vec![option("Strict schemas"), option("Flexibility")]),
                },
                AskedQuestion {
                    id: "name".to_owned(),
                    header: "Name".to_owned(),
                    question: "What is it called?".to_owned(),
                    options: None,
                },
            ],
        }));
        for request in requests {
            let place = match request {
                ServerRequest::Elicitation(_) => Place::Conversation,
                _ => Place::TurnId,
            };
            let mut line = with_ids(value(request), "thread", Some("turn"), place);
            line["id"] = json!(0);
            read.push(("ServerRequest", line, incoming));
        }
        let mut items = vec![
            ThreadItem::AgentMessage { id: "item".to_owned(), text: "Hi".to_owned(), phase: None },
            ThreadItem::AgentMessage {
                id: "item".to_owned(),
                text: "Hi".to_owned(),
                phase: Some(MessagePhase::Commentary),
            },
            ThreadItem::AgentMessage {
                id: "item".to_owned(),
                text: "Hi".to_owned(),
                phase: Some(MessagePhase::FinalAnswer),
            },
            ThreadItem::UserMessage {
                client_id: Some("7".to_owned()),
                content: vec![UserContent::Text { text: "Read a.txt".to_owned() }],
            },
            ThreadItem::CollabAgentToolCall {
                id: "item".to_owned(),
                tool: CollabTool::SpawnAgent,
                receiver_thread_ids: vec!["child".to_owned()],
                prompt: Some("Read a.txt".to_owned()),
                model: Some("gpt-5.5".to_owned()),
                agents_states: [AgentStatus::Completed, AgentStatus::Errored, AgentStatus::Shutdown]
                    .into_iter()
                    .enumerate()
                    .map(|(at, status)| (format!("child{at}"), AgentState { status, message: Some("Done".to_owned()) }))
                    .collect(),
            },
            ThreadItem::Plan { id: "item".to_owned(), text: "1. Read".to_owned() },
            ThreadItem::Reasoning { id: "item".to_owned(), summary: vec!["Thinking".to_owned()] },
            ThreadItem::WebSearch { id: "item".to_owned(), query: "rust".to_owned() },
            ThreadItem::ImageView { id: "item".to_owned(), path: "/work/a.png".to_owned() },
            ThreadItem::ImageGeneration {
                id: "item".to_owned(),
                status: "completed".to_owned(),
                revised_prompt: Some("A red square".to_owned()),
                result: Some("iVBORw0KGgo=".to_owned()),
                saved_path: Some("/work/generated_images/a.png".to_owned()),
            },
            ThreadItem::ContextCompaction { id: "item".to_owned() },
        ];
        for kind in [ActivityKind::Started, ActivityKind::Interrupted, ActivityKind::Completed] {
            items.push(ThreadItem::SubAgentActivity {
                id: "item".to_owned(),
                kind,
                agent_thread_id: "child".to_owned(),
                agent_path: "/root/reader".to_owned(),
                model: Some("gpt-5.5".to_owned()),
            });
        }
        let statuses = [ToolStatus::InProgress, ToolStatus::Completed, ToolStatus::Failed, ToolStatus::Declined];
        for status in statuses {
            items.push(ThreadItem::CommandExecution {
                id: "item".to_owned(),
                command: "/bin/sh -lc ls".to_owned(),
                command_actions: vec![CommandAction { command: "ls".to_owned() }],
                status,
                aggregated_output: Some("a.txt\n".to_owned()),
            });
            items.push(ThreadItem::FileChange {
                id: "item".to_owned(),
                changes: vec![FileChange { path: "/work/a.txt".to_owned(), diff: "+a\n".to_owned() }],
                status,
            });
        }
        for status in &statuses[..3] {
            items.push(ThreadItem::McpToolCall {
                id: "item".to_owned(),
                server: "docs".to_owned(),
                tool: "search".to_owned(),
                arguments: Some(json!({"q": "rust"})),
                status: *status,
                result: Some(McpResult { content: vec![json!({"type": "text", "text": "Found"})] }),
                error: Some(TurnError { message: "Failed".to_owned(), codex_error_info: None }),
            });
        }
        let mut notifications = Vec::new();
        for item in items {
            let started = value(Notification::ItemStarted(ItemNotification { item }));
            let mut completed = started.clone();
            completed["method"] = json!("item/completed");
            notifications.extend([started, completed]);
        }
        for status in [TurnStatus::Completed, TurnStatus::Interrupted, TurnStatus::Failed, TurnStatus::InProgress] {
            let error =
                Some(TurnError { message: "Failed".to_owned(), codex_error_info: Some(json!("usageLimitExceeded")) });
            notifications.push(value(Notification::TurnCompleted(TurnNotification { turn: Turn { status, error } })));
        }
        notifications.push(value(Notification::TurnStarted));
        let (item_id, delta) = (|| "item".to_owned(), || "Hi".to_owned());
        notifications.extend([
            value(Notification::AgentMessageDelta(DeltaNotification { item_id: item_id(), delta: delta() })),
            value(Notification::ReasoningSummaryTextDelta(DeltaNotification { item_id: item_id(), delta: delta() })),
            value(Notification::ReasoningSummaryPartAdded(SummaryPartNotification {
                item_id: item_id(),
                summary_index: 1,
            })),
            value(Notification::Error(ErrorNotification {
                error: TurnError { message: "Failed".to_owned(), codex_error_info: Some(json!("rateLimitExceeded")) },
                will_retry: false,
            })),
        ]);
        for request_id in [RequestId::Number(0), RequestId::Text("zero".to_owned())] {
            notifications.push(value(Notification::ServerRequestResolved(ResolvedNotification { request_id })));
        }
        let window = |minutes| RateLimitWindow {
            used_percent: Some(2),
            window_duration_mins: Some(minutes),
            resets_at: Some(1_795_915_348),
        };
        notifications.push(value(Notification::RateLimitsUpdated(RateLimitsNotification {
            rate_limits: RateLimitSnapshot {
                limit_id: Some(LimitId::Codex),
                primary: Some(window(300)),
                secondary: Some(window(10080)),
            },
        })));
        notifications.extend(settings_updated);
        notifications
            .extend(goals.into_iter().map(|goal| value(Notification::GoalUpdated(GoalUpdatedNotification { goal }))));
        notifications.push(value(Notification::GoalCleared));
        for model_context_window in [Some(258_400), None] {
            let last = TokenUsageBreakdown {
                input_tokens: 45_000,
                cached_input_tokens: 40_000,
                cache_write_input_tokens: 2_000,
                output_tokens: 120,
                reasoning_output_tokens: 20,
                total_tokens: 45_120,
            };
            let token_usage = ThreadTokenUsage { total: last, last, model_context_window };
            notifications.push(value(Notification::TokenUsageUpdated(TokenUsageNotification { token_usage })));
        }
        let statuses = [PlanStepStatus::Pending, PlanStepStatus::InProgress, PlanStepStatus::Completed];
        let plan = statuses.map(|status| PlanStep { step: "Read".to_owned(), status }).into();
        notifications.push(value(Notification::PlanUpdated(PlanNotification { plan })));
        read.extend(
            notifications
                .into_iter()
                .map(|notification| ("ServerNotification", told(notification), incoming as Reader)),
        );
        read
    }

    #[test]
    fn every_message_lithium_speaks_is_held_to_codexs_schema() {
        let (root, mut failures) = (schema(), Vec::new());
        for (name, value) in written() {
            holds(&root, &mut failures, name, &value, Direction::Written);
        }
        failures.extend(read_failures(&root));
        assert!(failures.is_empty(), "the types no longer match Codex's schema:\n{}", failures.join("\n"));
    }

    #[test]
    fn the_checked_in_schema_is_of_the_codex_the_types_name() {
        let schema: Value = serde_json::from_str(include_str!("schema/schema.json")).unwrap();
        assert_eq!(
            schema["codex"], SCHEMA_OF,
            "bin/codex-schema made schema/schema.json from another Codex; say so in SCHEMA_OF"
        );
    }

    #[test]
    fn the_check_catches_what_does_not_match() {
        let started = |item: Value| json!({"method": "item/started", "params": {"turnId": "turn", "item": item}});
        let cases = [
            (
                "ServerNotification",
                started(json!({"type": "agentMessage", "id": "a", "txt": "Hi"})),
                Direction::Read(None),
                "ServerNotification.params.item.txt: the schema has no such member",
            ),
            (
                "ServerNotification",
                started(json!({"type": "agentMessage", "id": "a", "text": 7})),
                Direction::Read(None),
                "ServerNotification.params.item.text: 7 is not of type",
            ),
            (
                "ServerNotification",
                started(json!({"type": "dream", "id": "a"})),
                Direction::Read(None),
                "matches none of",
            ),
            (
                "ServerNotification",
                json!({"method": "turn/dreamt", "params": {}}),
                Direction::Read(None),
                "matches none of",
            ),
            (
                "ClientRequest",
                json!({"id": 1, "method": "turn/interrupt", "params": {"threadId": "t"}}),
                Direction::Written,
                "ClientRequest.params: the schema requires turnId, which is not there",
            ),
            (
                "CommandExecutionRequestApprovalResponse",
                json!({"decision": "maybe"}),
                Direction::Written,
                "CommandExecutionRequestApprovalResponse.decision: matches none of",
            ),
        ];
        for (name, value, direction, why) in cases {
            let mut failures = Vec::new();
            holds(&schema(), &mut failures, name, &value, direction);
            assert!(matches!(&failures[..], [failure] if failure.contains(why)), "{value}: {failures:?}");
        }
    }

    fn read_failures(root: &Value) -> Vec<String> {
        let mut failures = Vec::new();
        for (name, line, reader) in read() {
            read_check(root, &mut failures, name, &line, reader);
        }
        failures
    }

    fn with_agent_message(change: impl FnOnce(&mut Value, &mut Vec<Value>)) -> Value {
        let mut root = schema();
        let branches = root.pointer_mut("/definitions/v2/ThreadItem/oneOf").and_then(Value::as_array_mut).unwrap();
        let index =
            branches.iter().position(|branch| branch["properties"]["type"]["enum"][0] == "agentMessage").unwrap();
        let mut branch = branches[index].clone();
        let mut added = Vec::new();
        change(&mut branch, &mut added);
        branches[index] = branch;
        branches.extend(added);
        root
    }

    #[test]
    fn the_check_fails_where_codex_may_leave_out_what_lithium_reads() {
        let nullable = with_agent_message(|branch, _| branch["properties"]["text"]["type"] = json!(["string", "null"]));
        let optional = with_agent_message(|branch, _| {
            branch["required"].as_array_mut().unwrap().retain(|name| name != "text");
        });
        let second = with_agent_message(|branch, added| {
            let mut without = branch.clone();
            without["properties"].as_object_mut().unwrap().remove("text");
            without["required"].as_array_mut().unwrap().retain(|name| name != "text");
            added.push(without);
        });
        let missed: Vec<_> = [(nullable, "null"), (optional, "absent"), (second, "absent")]
            .into_iter()
            .filter(|(schema, why)| {
                !read_failures(schema)
                    .iter()
                    .any(|failure| failure.contains("params.item.text") && failure.contains(why))
            })
            .map(|(_, why)| why)
            .collect();
        assert!(missed.is_empty(), "the check let these through: {missed:?}");
    }

    #[test]
    fn a_line_reads_as_a_response_a_request_or_a_notification_and_an_unknown_method_as_other() {
        let response = Incoming::read(r#"{"id":4,"result":{"turn":{"id":"t"}}}"#).unwrap();
        let failed = Incoming::read(r#"{"id":"x","error":{"code":-32601,"message":"no such method"}}"#).unwrap();
        let asked = Incoming::read(r#"{"id":0,"method":"item/tool/call","params":{"anything":1}}"#).unwrap();
        let told = Incoming::read(r#"{"method":"turn/diff/updated","params":{},"emittedAtMs":1}"#).unwrap();

        let Incoming::Response { id: RequestId::Number(4), outcome: Ok(result) } = response else {
            panic!("{response:?}")
        };
        assert_eq!(result.get(), r#"{"turn":{"id":"t"}}"#);
        let Incoming::Response { outcome: Err(error), .. } = failed else { panic!("{failed:?}") };
        assert_eq!(error, RpcError { code: METHOD_NOT_FOUND, message: "no such method".to_owned() });
        assert!(matches!(asked, Incoming::Unanswered { id: RequestId::Number(0) }));
        assert!(matches!(told, Incoming::Other));
        assert!(Incoming::read(r#"{"emittedAtMs":1}"#).is_err());
        assert!(Incoming::read("Codex says hello").is_err());
        let changed = Incoming::read(r#"{"method":"item/started","params":{"item":7}}"#).unwrap();
        let Incoming::Notification { kind, message } = changed else { panic!("{changed:?}") };
        assert!(kind.read(&message).is_err());
    }
}
