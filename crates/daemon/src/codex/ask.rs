//! How a request of Codex's is put to the user, and how the user's answer is said back. A request is shown by what it
//! asks: the command and where it runs and what it would reach, the files an edit changes and the folder it would
//! write under, the access asked for, with Codex's reason, or a tool server's own words. What a mode lets Codex do
//! unasked is answered without the user, as T3 Code answers it.

use super::protocol::{
    Access, Asking, CommandApprovalParams, Decision, DecisionResponse, ElicitationAction, ElicitationParams,
    ElicitationResponse, FileChangeApprovalParams, FileSystemPath, PermissionProfile, PermissionsApprovalParams,
    PermissionsResponse, Scope, ServerRequest, SpecialPath,
};
use super::translate::{Translator, first_line};
use nullcode_protocol::{Answer, RuntimeMode};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

/// A request put to the user.
pub struct Question {
    /// Codex's id for the tool call the request is of, if it is of one.
    pub call: Option<String>,
    /// The request in one line.
    pub text: String,
    /// The lines that give the request whole.
    pub detail: Vec<String>,
    /// Whether allowing it grants more than the one action, so that it must be allowed deliberately.
    pub deliberate: bool,
    pub asked: Asked,
}

/// What a request that Null Code answers asks, by which an answer to it is said.
pub enum Asked {
    /// To run a command or make an edit, once, which Codex then does or does without.
    Decision,
    /// To be granted more access, as Codex asks for it.
    Permissions(Value),
    /// A tool server's word, which allowing gives as this answer.
    Elicitation(Value),
}

impl Asked {
    /// The result that answers the request as `answer` says. Allowed, a decision is taken once, which is the
    /// narrowest allowing Codex gives, and access is granted for the turn alone; denied, Codex does without, and a
    /// request for access is granted none.
    pub fn result(&self, answer: Answer) -> Value {
        let decision = |decision| serde_json::json!(DecisionResponse { decision });
        let access = |permissions| serde_json::json!(PermissionsResponse { permissions, scope: Scope::Turn });
        match (self, answer) {
            (Self::Decision, Answer::Allow) => decision(Decision::Accept),
            (Self::Decision, Answer::Deny) => decision(Decision::Decline),
            (Self::Permissions(asked), Answer::Allow) => access(asked),
            (Self::Permissions(_), Answer::Deny) => access(&Value::Object(Map::new())),
            (Self::Elicitation(accepted), Answer::Allow) => accepted.clone(),
            (Self::Elicitation(_), Answer::Deny) => elicited(ElicitationAction::Decline, None),
        }
    }
}

/// The answer to a tool server's request that is `action`, with what a form is filled in with.
fn elicited(action: ElicitationAction, content: Option<Value>) -> Value {
    json!(ElicitationResponse { action, content })
}

/// The result that answers a request of the kind `kind` as denied, which needs nothing else of the request: a tool
/// server's is cancelled, as nobody refused it.
pub fn denial(kind: Asking) -> Value {
    let asked = match kind {
        Asking::Command | Asking::FileChange => Asked::Decision,
        Asking::Permissions => Asked::Permissions(Value::Null),
        Asking::Elicitation => return elicited(ElicitationAction::Cancel, None),
    };
    asked.result(Answer::Deny)
}

/// The answer to `request` given without asking the user in `mode`, if it is not put to the user. In Full access a
/// command runs, unless it would reach the network, which Codex asks by the user's own rules for it, and a tool
/// server's request is allowed; one Null Code cannot allow is cancelled in any mode.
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
        ServerRequest::Elicitation(asked) => match acceptance(asked) {
            None => Some(elicited(ElicitationAction::Cancel, None)),
            Some(accepted) => full.then_some(accepted),
        },
        _ => None,
    }
}

/// What the user is asked of `request`, a request of the turn `translator` translates.
pub fn question(translator: &Translator, request: &ServerRequest) -> Question {
    match request {
        ServerRequest::Command(asked) => command(translator, asked),
        ServerRequest::FileChange(asked) => file_change(translator, asked),
        ServerRequest::Permissions(asked) => permissions(asked),
        ServerRequest::Elicitation(asked) => elicitation(asked),
    }
}

/// A request to run a command, titled by the call it is of, or else by the first line of the command, and shown with
/// the whole command, where it runs, and the host it would reach.
fn command(translator: &Translator, asked: &CommandApprovalParams) -> Question {
    let text = match (translator.call(&asked.item_id), asked.command.as_deref().and_then(first_line)) {
        (Some((title, _)), _) => title.to_owned(),
        (None, Some(command)) => format!("Run {command}"),
        (None, None) => "Run a command".to_owned(),
    };
    let network =
        asked.network_approval_context.as_ref().map(|reach| format!("{} over {}", reach.host, reach.protocol));
    let mut detail = lines(&[("command", asked.command.as_deref()), ("cwd", asked.cwd.as_deref())]);
    detail.extend(network.map(|network| format!("network: {network}")));
    detail.extend(because(asked.reason.as_deref()));
    Question { call: Some(asked.item_id.clone()), text, detail, deliberate: false, asked: Asked::Decision }
}

/// A request to edit files, titled by the call that makes the edit, and shown with the changes it makes and the folder
/// it asks to write anything under for the rest of the session, which grants more than the edit and so must be
/// allowed deliberately.
fn file_change(translator: &Translator, asked: &FileChangeApprovalParams) -> Question {
    let (text, mut detail) = match translator.call(&asked.item_id) {
        Some((title, changes)) => (title.to_owned(), changes.to_vec()),
        None => ("Edit files".to_owned(), Vec::new()),
    };
    detail.extend(lines(&[("grant root", asked.grant_root.as_deref())]));
    detail.extend(because(asked.reason.as_deref()));
    let deliberate = asked.grant_root.is_some();
    Question { call: Some(asked.item_id.clone()), text, detail, deliberate, asked: Asked::Decision }
}

/// A request for more access, for this turn, shown as each path it would read or write and whether it would use the
/// network, or as Codex wrote it where Null Code cannot read it; since that is more than one action, it must be
/// allowed deliberately.
fn permissions(asked: &PermissionsApprovalParams) -> Question {
    let mut detail = match serde_json::from_value::<PermissionProfile>(asked.permissions.clone()) {
        Ok(profile) => grants(&profile),
        Err(_) => vec![format!("permissions: {}", asked.permissions)],
    };
    detail.extend(lines(&[("cwd", asked.cwd.as_deref())]));
    detail.extend(because(asked.reason.as_deref()));
    let text = "Let Codex have more access for this turn".to_owned();
    let asked_for = Asked::Permissions(asked.permissions.clone());
    Question { call: Some(asked.item_id.clone()), text, detail, deliberate: true, asked: asked_for }
}

/// A tool server's request, in its own words, which [`unasked`] has found Null Code can allow.
fn elicitation(asked: &ElicitationParams) -> Question {
    let accepted = acceptance(asked).unwrap_or_else(|| elicited(ElicitationAction::Cancel, None));
    let text = match asked.message.as_deref().and_then(first_line) {
        Some(message) => message.to_owned(),
        None => format!("Allow the tool server {}", asked.server_name),
    };
    let detail = lines(&[("server", Some(&asked.server_name)), ("message", asked.message.as_deref())]);
    Question { call: None, text, detail, deliberate: false, asked: Asked::Elicitation(accepted) }
}

/// A form a tool server asks to be filled in, as far as allowing it once needs.
#[derive(Deserialize)]
struct Form {
    #[serde(default)]
    properties: Option<Map<String, Value>>,
    #[serde(default)]
    required: Option<Vec<String>>,
}

/// One field of a [`Form`].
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

/// The answer that allows a tool server's request once, as T3 Code fills it in: each field of its form with the
/// choice that allows once, or no to a field that would keep the allowing, or else its default; or `None` where
/// Null Code cannot allow it, as a page to visit, a form whose required fields that leaves empty, or a kind T3 Code
/// does not answer.
fn acceptance(asked: &ElicitationParams) -> Option<Value> {
    if !matches!(asked.mode.as_str(), "form" | "openai/form" | "openaiForm") {
        return None;
    }
    let form = asked.requested_schema.clone().and_then(|schema| serde_json::from_value::<Form>(schema).ok());
    let Some(form) = form else { return Some(elicited(ElicitationAction::Accept, None)) };
    let mut content = Map::new();
    for (key, field) in form.properties.iter().flatten() {
        let field: Field = serde_json::from_value(field.clone()).unwrap_or_default();
        let choices = match &field.one_of {
            Some(choices) => choices.iter().map(|choice| choice.value.clone()).collect(),
            None => field.choices.clone().unwrap_or_default(),
        };
        if let Some(once) = choices.into_iter().find(|choice| allows_once(choice)) {
            content.insert(key.clone(), Value::String(once));
        } else if field.kind.as_deref() == Some("boolean") && keeps_field(key, &field) {
            content.insert(key.clone(), Value::Bool(false));
        } else if let Some(default) = field.default.filter(|default| !default.is_null()) {
            content.insert(key.clone(), default);
        }
    }
    if form.required.iter().flatten().any(|key| !content.contains_key(key)) {
        return None;
    }
    Some(elicited(ElicitationAction::Accept, Some(Value::Object(content))))
}

/// Whether `text` speaks of keeping an allowing, for the session or for good.
fn keeps(text: &str) -> bool {
    let text = text.to_lowercase();
    ["session", "always", "permanent", "forever", "persistent"].iter().any(|word| text.contains(word))
}

/// Whether a form's field `key` asks whether to keep the allowing.
fn keeps_field(key: &str, field: &Field) -> bool {
    keeps(key)
        || key.eq_ignore_ascii_case("persist")
        || field.title.as_deref().is_some_and(keeps)
        || field.description.as_deref().is_some_and(keeps)
}

/// Whether the choice `choice` allows once: "allow", "accept", "approve", or "once", alone or followed by "once",
/// "once only", or "this time", and keeping nothing.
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

/// A line for each path `profile` grants access to, once however many times Codex lists it, and one if it lets Codex
/// use the network.
fn grants(profile: &PermissionProfile) -> Vec<String> {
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
    grants
}

/// Where access is to.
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

/// A line for each member given, by its name.
fn lines(members: &[(&str, Option<&str>)]) -> Vec<String> {
    members.iter().filter_map(|(name, value)| value.map(|value| format!("{name}: {value}"))).collect()
}

/// The line that gives Codex's reason, if it gave one with something in it.
fn because(reason: Option<&str>) -> Option<String> {
    reason.filter(|reason| first_line(reason).is_some()).map(|reason| format!("reason: {reason}"))
}
