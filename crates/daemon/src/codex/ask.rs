use super::protocol::{
    Access, CommandApprovalParams, Decision, DecisionResponse, ElicitationAction, ElicitationParams,
    ElicitationResponse, FileChangeApprovalParams, FileSystemPath, PermissionProfile, PermissionsApprovalParams,
    PermissionsResponse, QuestionAnswer, QuestionsParams, QuestionsResponse, RequestMethod, Scope, ServerRequest,
    SpecialPath,
};
use super::translate::Translator;
use crate::agent::first_line;
use lithium_protocol::{AcceptedAnswers, Answer, Reply, RuntimeMode};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

pub struct Question {
    /// Codex's id for the tool call the request is of.
    pub call: Option<String>,
    /// One line; `detail` gives the request whole.
    pub text: String,
    pub detail: Vec<String>,
    pub asked: RequestKind,
}

pub enum RequestKind {
    Decision(RequestMethod),
    Permissions(Value),
    /// Allowing gives `once` as the answer, and allowing for the session gives `session`, where the server offers that.
    Elicitation {
        once: Value,
        session: Option<Value>,
    },
    /// Put to the user as questions, not allowed or denied: each question's id, and its choices' labels.
    Questions(Vec<(String, Vec<String>)>),
}

impl RequestKind {
    /// Codex offers allowing for the session for every request but a tool server's, and a tool server only where it
    /// says so.
    pub fn takes(&self) -> AcceptedAnswers {
        let session = match self {
            Self::Decision(_) | Self::Permissions(_) => true,
            Self::Elicitation { session, .. } => session.is_some(),
            Self::Questions(_) => false,
        };
        AcceptedAnswers { session, words: false }
    }

    pub fn result(&self, answer: &Answer) -> Value {
        let decision = |decision| serde_json::json!(DecisionResponse { decision });
        let access = |permissions, scope| serde_json::json!(PermissionsResponse { permissions, scope });
        let denied = matches!(answer, Answer::Deny | Answer::DenyWith(_));
        let session = *answer == Answer::AllowForSession;
        match self {
            Self::Decision(_) if denied => decision(Decision::Decline),
            Self::Decision(_) if session => decision(Decision::AcceptForSession),
            Self::Decision(_) => decision(Decision::Accept),
            Self::Permissions(_) if denied => access(&Value::Object(Map::new()), Scope::Turn),
            Self::Permissions(asked) => access(asked, if session { Scope::Session } else { Scope::Turn }),
            Self::Elicitation { .. } if denied => elicited(ElicitationAction::Decline, None, None),
            Self::Elicitation { session: Some(kept), .. } if session => kept.clone(),
            Self::Elicitation { once, .. } => once.clone(),
            // Only a denial comes here, as when the turn is interrupted, and leaves every question unanswered.
            Self::Questions(_) => json!(QuestionsResponse { answers: Default::default() }),
        }
    }

    /// One reply for each question, in their order: a choice is given back by its label, as Codex's own interface
    /// gives it, and the user's words as they wrote them.
    pub fn replied(&self, replies: &[Reply]) -> Option<Value> {
        let Self::Questions(asked) = self else { return None };
        let answer = |((id, labels), reply): (&(String, Vec<String>), &Reply)| {
            let answers = match reply {
                Reply::Chose(chosen) => chosen.iter().filter_map(|&at| labels.get(at as usize).cloned()).collect(),
                Reply::Wrote(words) => vec![words.clone()],
            };
            (id.clone(), QuestionAnswer { answers })
        };
        Some(json!(QuestionsResponse { answers: asked.iter().zip(replies).map(answer).collect() }))
    }

    pub fn kept_for_session(&self) -> Option<RequestMethod> {
        match self {
            Self::Decision(kind) => Some(*kind),
            Self::Permissions(_) | Self::Elicitation { .. } | Self::Questions(_) => None,
        }
    }
}

/// Allowed in `mode`, and forgotten when the mode changes.
#[derive(Default)]
pub struct SessionAllowance {
    mode: Option<RuntimeMode>,
    kinds: Vec<RequestMethod>,
}

impl SessionAllowance {
    pub fn unasked(&mut self, kind: RequestMethod, mode: RuntimeMode) -> Option<Value> {
        self.take_mode(mode);
        self.kinds.contains(&kind).then(|| RequestKind::Decision(kind).result(&Answer::AllowForSession))
    }

    pub fn keep(&mut self, asked: &RequestKind, mode: RuntimeMode) {
        self.take_mode(mode);
        if let Some(kind) = asked.kept_for_session().filter(|kind| !self.kinds.contains(kind)) {
            self.kinds.push(kind);
        }
    }

    fn take_mode(&mut self, mode: RuntimeMode) {
        if self.mode.replace(mode) != Some(mode) {
            self.kinds.clear();
        }
    }
}

fn elicited(action: ElicitationAction, content: Option<Value>, meta: Option<Value>) -> Value {
    json!(ElicitationResponse { action, content, meta })
}

/// A tool server's is cancelled, as nobody refused it.
pub fn denial(kind: RequestMethod) -> Value {
    let asked = match kind {
        RequestMethod::Command | RequestMethod::FileChange => RequestKind::Decision(kind),
        RequestMethod::Permissions => RequestKind::Permissions(Value::Null),
        RequestMethod::Elicitation => return elicited(ElicitationAction::Cancel, None, None),
        RequestMethod::Questions => RequestKind::Questions(Vec::new()),
    };
    asked.result(&Answer::Deny)
}

/// In Full access a command that would reach the network is still asked, since Codex asks that by the user's own rules
/// for it. A request Lithium cannot allow is cancelled in any mode.
pub fn unasked(request: &ServerRequest, mode: RuntimeMode) -> Option<Value> {
    let full = mode == RuntimeMode::FullAccess;
    match request {
        ServerRequest::Command(asked)
            if full
                && asked.network_approval_context.is_none()
                && asked.proposed_network_policy_amendments.as_ref().is_none_or(Vec::is_empty) =>
        {
            Some(json!(DecisionResponse { decision: Decision::Accept }))
        }
        ServerRequest::Elicitation(asked) => match acceptance(asked, false) {
            None => Some(elicited(ElicitationAction::Cancel, None, None)),
            Some(accepted) => full.then_some(accepted),
        },
        _ => None,
    }
}

/// What the user is asked: to allow or deny a request, or to answer questions.
pub enum UserPrompt {
    Request(Question),
    Questions(Vec<lithium_protocol::Question>, RequestKind),
}

pub fn put(translator: Option<&Translator>, request: &ServerRequest) -> UserPrompt {
    match request {
        ServerRequest::Command(asked) => UserPrompt::Request(command(translator, asked)),
        ServerRequest::FileChange(asked) => UserPrompt::Request(file_change(translator, asked)),
        ServerRequest::Permissions(asked) => UserPrompt::Request(permissions(asked)),
        ServerRequest::Elicitation(asked) => UserPrompt::Request(elicitation(asked)),
        ServerRequest::Questions(asked) => questions(asked),
    }
}

/// Each with its choices, none of which may be chosen with another.
fn questions(asked: &QuestionsParams) -> UserPrompt {
    let questions = asked.questions.iter().map(|asked| lithium_protocol::Question {
        header: asked.header.clone(),
        text: asked.question.clone(),
        choices: (asked.options.iter().flatten())
            .map(|option| lithium_protocol::Choice {
                label: option.label.clone(),
                description: option.description.clone(),
            })
            .collect(),
        several: false,
    });
    let labels = asked.questions.iter().map(|asked| {
        let labels = asked.options.iter().flatten().map(|option| option.label.clone()).collect();
        (asked.id.clone(), labels)
    });
    UserPrompt::Questions(questions.collect(), RequestKind::Questions(labels.collect()))
}

fn command(translator: Option<&Translator>, asked: &CommandApprovalParams) -> Question {
    let text = match (
        asked.kind.as_deref(),
        translator.and_then(|translator| translator.call(&asked.item_id)),
        asked.command.as_deref().and_then(first_line),
    ) {
        (Some("writeStdin"), ..) => "Send input to a running command".to_owned(),
        (Some("humanCommand"), ..) => "Review a command".to_owned(),
        (_, Some((title, _)), _) => title.to_owned(),
        (_, None, Some(command)) => format!("Run {command}"),
        (_, None, None) => "Run a command".to_owned(),
    };
    let network =
        asked.network_approval_context.as_ref().map(|reach| format!("{} over {}", reach.host, reach.protocol));
    let mut detail = lines(&[("kind", asked.kind.as_deref())]);
    if let Some(extra) = &asked.additional_permissions {
        detail.push(format!("extra access: {}", access_lines(extra).join(", ")));
    }
    detail.extend(lines(&[("command", asked.command.as_deref()), ("cwd", asked.cwd.as_deref())]));
    detail.extend(network.map(|network| format!("network: {network}")));
    detail.extend(because(asked.reason.as_deref()));
    Question { call: Some(asked.item_id.clone()), text, detail, asked: RequestKind::Decision(RequestMethod::Command) }
}

fn file_change(translator: Option<&Translator>, asked: &FileChangeApprovalParams) -> Question {
    let (text, mut detail) = match translator.and_then(|translator| translator.call(&asked.item_id)) {
        Some((title, changes)) => (title.to_owned(), changes.to_vec()),
        None => ("Edit files".to_owned(), Vec::new()),
    };
    detail.extend(lines(&[("grant root", asked.grant_root.as_deref())]));
    detail.extend(because(asked.reason.as_deref()));
    Question {
        call: Some(asked.item_id.clone()),
        text,
        detail,
        asked: RequestKind::Decision(RequestMethod::FileChange),
    }
}

fn permissions(asked: &PermissionsApprovalParams) -> Question {
    let mut detail = access_lines(&asked.permissions);
    detail.extend(lines(&[("cwd", asked.cwd.as_deref())]));
    detail.extend(because(asked.reason.as_deref()));
    let text = "Let Codex have more access for this turn".to_owned();
    let asked_for = RequestKind::Permissions(asked.permissions.clone());
    Question { call: Some(asked.item_id.clone()), text, detail, asked: asked_for }
}

/// Only for a request [`unasked`] has found Lithium can allow.
fn elicitation(asked: &ElicitationParams) -> Question {
    let once = acceptance(asked, false).unwrap_or_else(|| elicited(ElicitationAction::Cancel, None, None));
    let session = offers_session(asked).then(|| acceptance(asked, true)).flatten();
    let text = match asked.message.as_deref().and_then(first_line) {
        Some(message) => message.to_owned(),
        None => format!("Allow the tool server {}", asked.server_name),
    };
    let meta = asked.meta.as_ref().unwrap_or(&Value::Null);
    let tool = meta["tool_name"].as_str();
    let mut detail = match tool {
        Some(tool) if session.is_some() => {
            vec![format!("Session approval covers all calls to {tool} on {}", asked.server_name)]
        }
        Some(tool) => vec![format!("tool: {tool} on {}", asked.server_name)],
        None => vec![format!("server: {}", asked.server_name)],
    };
    // The display template can leave out arguments. Never show the rest of the metadata, which may name an account.
    if !meta["tool_params"].is_null() {
        detail.push(format!("arguments: {}", meta["tool_params"]));
    } else if !meta["tool_params_display"].is_null() {
        detail.push(format!("Codex supplied only a display summary of the arguments: {}", meta["tool_params_display"]));
    } else {
        detail.push("Codex supplied no tool arguments".to_owned());
    }
    detail.extend(lines(&[("message", asked.message.as_deref())]));
    Question { call: None, text, detail, asked: RequestKind::Elicitation { once, session } }
}

fn offers_session(asked: &ElicitationParams) -> bool {
    let persist = asked.meta.as_ref().and_then(|meta| meta.get("persist"));
    let said = match persist {
        Some(Value::String(persist)) => vec![persist.as_str()],
        Some(Value::Array(persist)) => persist.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let form = asked.requested_schema.clone().and_then(|schema| serde_json::from_value::<Form>(schema).ok());
    let fields = form.and_then(|form| form.properties).unwrap_or_default();
    let choices = fields
        .values()
        .flat_map(|field| serde_json::from_value::<Field>(field.clone()).ok())
        .flat_map(|field| choices(&field));
    said.into_iter().any(for_session) || choices.into_iter().any(|choice| for_session(&choice))
}

fn for_session(text: &str) -> bool {
    text.to_lowercase().contains("session")
}

fn choices(field: &Field) -> Vec<String> {
    match &field.one_of {
        Some(choices) => choices.iter().map(|choice| choice.value.clone()).collect(),
        None => field.choices.clone().unwrap_or_default(),
    }
}

#[derive(Deserialize)]
struct Form {
    #[serde(default)]
    properties: Option<Map<String, Value>>,
    #[serde(default)]
    required: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
struct Field {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    default: Option<Value>,
    #[serde(default, rename = "enum")]
    choices: Option<Vec<String>>,
    #[serde(default, rename = "oneOf")]
    one_of: Option<Vec<Choice>>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(rename = "const")]
    value: String,
}

/// A field that would keep the allowing for good is answered no. `None` where Lithium cannot allow the request, as a
/// page to visit, or a form whose required fields this leaves empty.
fn acceptance(asked: &ElicitationParams, session: bool) -> Option<Value> {
    if !matches!(asked.mode.as_str(), "form" | "openai/form" | "openaiForm") {
        return None;
    }
    let meta = session.then(|| json!({"persist": "session"}));
    let form = asked.requested_schema.clone().and_then(|schema| serde_json::from_value::<Form>(schema).ok());
    let Some(form) = form else { return Some(elicited(ElicitationAction::Accept, None, meta)) };
    let mut content = Map::new();
    for (key, field) in form.properties.iter().flatten() {
        let field: Field = serde_json::from_value(field.clone()).unwrap_or_default();
        let allows = |choice: &String| if session { for_session(choice) } else { allows_once(choice) };
        if let Some(chosen) = choices(&field).into_iter().find(allows) {
            content.insert(key.clone(), Value::String(chosen));
        } else if field.kind.as_deref() == Some("boolean") && keeps_field(key, &field) {
            content.insert(key.clone(), Value::Bool(false));
        } else if let Some(default) = field.default.filter(|default| !default.is_null()) {
            content.insert(key.clone(), default);
        }
    }
    if form.required.iter().flatten().any(|key| !content.contains_key(key)) {
        return None;
    }
    Some(elicited(ElicitationAction::Accept, Some(Value::Object(content)), meta))
}

fn keeps(text: &str) -> bool {
    let text = text.to_lowercase();
    ["session", "always", "permanent", "forever", "persistent"].iter().any(|word| text.contains(word))
}

fn keeps_field(key: &str, field: &Field) -> bool {
    keeps(key)
        || key.eq_ignore_ascii_case("persist")
        || field.title.as_deref().is_some_and(keeps)
        || field.description.as_deref().is_some_and(keeps)
}

fn allows_once(choice: &str) -> bool {
    let choice = choice.trim().to_lowercase();
    let Some(rest) = ["once", "accept", "approve", "allow"].iter().find_map(|word| choice.strip_prefix(word)) else {
        return false;
    };
    let separated =
        |text: &str| text.trim_start_matches(|c: char| c == '_' || c == '-' || c.is_whitespace()).to_owned();
    let rest = separated(rest);
    let once = match rest.strip_prefix("once") {
        Some("") => true,
        Some(only) => separated(only) == "only",
        None => rest.strip_prefix("this").is_some_and(|time| separated(time) == "time"),
    };
    (rest.is_empty() || once) && !keeps(&choice)
}

/// Show the profile as sent if we cannot describe all its grants.
fn access_lines(permissions: &Value) -> Vec<String> {
    let Ok(profile) = serde_json::from_value::<PermissionProfile>(permissions.clone()) else {
        return vec![permissions.to_string()];
    };
    let mut grants = Vec::new();
    if let Some(files) = &profile.file_system {
        for (access, paths) in [("read", &files.read), ("write", &files.write)] {
            grants.extend(paths.iter().flatten().map(|path| format!("{access} {path}")));
        }
        for entry in files.entries.iter().flatten() {
            let access = match entry.access {
                Access::Read => "read",
                Access::Write => "write",
                Access::Deny => "deny",
            };
            grants.push(format!("{access} {}", place(&entry.path)));
        }
    }
    if profile.network.as_ref().and_then(|network| network.enabled) == Some(true) {
        grants.push("network".to_owned());
    }
    let mut seen = HashSet::new();
    grants.retain(|grant| seen.insert(grant.clone()));
    if grants.is_empty() {
        grants.push(permissions.to_string());
    }
    grants
}

fn place(path: &FileSystemPath) -> String {
    match path {
        FileSystemPath::Path { path } => path.clone(),
        FileSystemPath::GlobPattern { pattern } => pattern.clone(),
        FileSystemPath::Special { value } => match value {
            SpecialPath::Root => "/ (entire filesystem)".to_owned(),
            SpecialPath::Minimal => "minimal system paths".to_owned(),
            SpecialPath::ProjectRoots { subpath: None } => "project roots".to_owned(),
            SpecialPath::ProjectRoots { subpath: Some(subpath) } => format!("project roots/{subpath}"),
            SpecialPath::Tmpdir => "temporary directory".to_owned(),
            SpecialPath::SlashTmp => "/tmp".to_owned(),
            SpecialPath::Unknown { path, subpath: None } => path.clone(),
            SpecialPath::Unknown { path, subpath: Some(subpath) } => format!("{path}/{subpath}"),
        },
    }
}

fn lines(members: &[(&str, Option<&str>)]) -> Vec<String> {
    members.iter().filter_map(|(name, value)| value.map(|value| format!("{name}: {value}"))).collect()
}

fn because(reason: Option<&str>) -> Option<String> {
    reason.filter(|reason| first_line(reason).is_some()).map(|reason| format!("reason: {reason}"))
}
