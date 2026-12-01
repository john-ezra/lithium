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
use lithium_protocol::{Answer, RuntimeMode, Takes};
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
    pub asked: Asked,
}

/// What a request that Lithium answers asks, by which an answer to it is said.
pub enum Asked {
    /// To run a command or make an edit, as the request of the kind given asks, which Codex then does or does without.
    Decision(Asking),
    /// To be granted more access, as Codex asks for it.
    Permissions(Value),
    /// A tool server's word, which allowing gives as the answer `once`, and allowing for the session as `session`,
    /// where the server offers that.
    Elicitation { once: Value, session: Option<Value> },
}

impl Asked {
    /// The answers the request takes besides allowing once and denying: allowing for the session, which Codex
    /// offers for every request but a tool server's, and a tool server where it says so.
    pub fn takes(&self) -> Takes {
        let session = match self {
            Self::Decision(_) | Self::Permissions(_) => true,
            Self::Elicitation { session, .. } => session.is_some(),
        };
        Takes { session, words: false }
    }

    /// The result that answers the request as `answer` says. Allowed once, a decision is taken once, and access is
    /// granted for the turn alone; allowed for the session, Codex takes the same again in the session without
    /// asking, and access is granted for the session; denied, Codex does without, and a request for access is
    /// granted none.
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
        }
    }

    /// The kind of request that, once one of it is allowed for the session, Codex is let make again without asking
    /// for the rest of the session, as T3 Code lets it: any command, or any edit.
    pub fn kept_for_session(&self) -> Option<Asking> {
        match self {
            Self::Decision(kind) => Some(*kind),
            Self::Permissions(_) | Self::Elicitation { .. } => None,
        }
    }
}

/// The kinds of request the user has allowed for the session, in the mode they were allowed in, which Codex is
/// let make again without asking, as T3 Code lets it, until the mode changes.
#[derive(Default)]
pub struct Allowed {
    mode: Option<RuntimeMode>,
    kinds: Vec<Asking>,
}

impl Allowed {
    /// The answer to a request of the kind `kind` in `mode` that allows it for the session unasked, if one of its
    /// kind was allowed so in that mode.
    pub fn unasked(&mut self, kind: Asking, mode: RuntimeMode) -> Option<Value> {
        self.take_mode(mode);
        self.kinds.contains(&kind).then(|| Asked::Decision(kind).result(&Answer::AllowForSession))
    }

    /// Keeps the user's allowing of `asked` for the session in `mode`, if it lets Codex make its kind of request again.
    pub fn keep(&mut self, asked: &Asked, mode: RuntimeMode) {
        self.take_mode(mode);
        if let Some(kind) = asked.kept_for_session().filter(|kind| !self.kinds.contains(kind)) {
            self.kinds.push(kind);
        }
    }

    /// Forgets what was allowed in another mode than `mode`.
    fn take_mode(&mut self, mode: RuntimeMode) {
        if self.mode.replace(mode) != Some(mode) {
            self.kinds.clear();
        }
    }
}

/// The answer to a tool server's request that is `action`, with what a form is filled in with, and `meta`.
fn elicited(action: ElicitationAction, content: Option<Value>, meta: Option<Value>) -> Value {
    json!(ElicitationResponse { action, content, meta })
}

/// The result that answers a request of the kind `kind` as denied, which needs nothing else of the request: a tool
/// server's is cancelled, as nobody refused it.
pub fn denial(kind: Asking) -> Value {
    let asked = match kind {
        Asking::Command | Asking::FileChange => Asked::Decision(kind),
        Asking::Permissions => Asked::Permissions(Value::Null),
        Asking::Elicitation => return elicited(ElicitationAction::Cancel, None, None),
    };
    asked.result(&Answer::Deny)
}

/// The answer to `request` given without asking the user in `mode`, if it is not put to the user. In Full access a
/// command runs, unless it would reach the network, which Codex asks by the user's own rules for it, and a tool
/// server's request is allowed; one Lithium cannot allow is cancelled in any mode.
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

/// What the user is asked of `request`, a request of the turn `translator` translates, if one does.
pub fn question(translator: Option<&Translator>, request: &ServerRequest) -> Question {
    match request {
        ServerRequest::Command(asked) => command(translator, asked),
        ServerRequest::FileChange(asked) => file_change(translator, asked),
        ServerRequest::Permissions(asked) => permissions(asked),
        ServerRequest::Elicitation(asked) => elicitation(asked),
    }
}

/// A request to run a command, titled by the call it is of, or else by the first line of the command, and shown with
/// the whole command, where it runs, and the host it would reach.
fn command(translator: Option<&Translator>, asked: &CommandApprovalParams) -> Question {
    let text = match (
        translator.and_then(|translator| translator.call(&asked.item_id)),
        asked.command.as_deref().and_then(first_line),
    ) {
        (Some((title, _)), _) => title.to_owned(),
        (None, Some(command)) => format!("Run {command}"),
        (None, None) => "Run a command".to_owned(),
    };
    let network =
        asked.network_approval_context.as_ref().map(|reach| format!("{} over {}", reach.host, reach.protocol));
    let mut detail = lines(&[("command", asked.command.as_deref()), ("cwd", asked.cwd.as_deref())]);
    detail.extend(network.map(|network| format!("network: {network}")));
    detail.extend(because(asked.reason.as_deref()));
    Question { call: Some(asked.item_id.clone()), text, detail, asked: Asked::Decision(Asking::Command) }
}

/// A request to edit files, titled by the call that makes the edit, and shown with the changes it makes and the folder
/// it asks to write anything under for the rest of the session.
fn file_change(translator: Option<&Translator>, asked: &FileChangeApprovalParams) -> Question {
    let (text, mut detail) = match translator.and_then(|translator| translator.call(&asked.item_id)) {
        Some((title, changes)) => (title.to_owned(), changes.to_vec()),
        None => ("Edit files".to_owned(), Vec::new()),
    };
    detail.extend(lines(&[("grant root", asked.grant_root.as_deref())]));
    detail.extend(because(asked.reason.as_deref()));
    Question { call: Some(asked.item_id.clone()), text, detail, asked: Asked::Decision(Asking::FileChange) }
}

/// A request for more access, for this turn, shown as each path it would read or write and whether it would use the
/// network, or as Codex wrote it where Lithium cannot read it.
fn permissions(asked: &PermissionsApprovalParams) -> Question {
    let mut detail = match serde_json::from_value::<PermissionProfile>(asked.permissions.clone()) {
        Ok(profile) => grants(&profile),
        Err(_) => vec![format!("permissions: {}", asked.permissions)],
    };
    detail.extend(lines(&[("cwd", asked.cwd.as_deref())]));
    detail.extend(because(asked.reason.as_deref()));
    let text = "Let Codex have more access for this turn".to_owned();
    let asked_for = Asked::Permissions(asked.permissions.clone());
    Question { call: Some(asked.item_id.clone()), text, detail, asked: asked_for }
}

/// A tool server's request, in its own words, which [`unasked`] has found Lithium can allow, and which may be allowed
/// for the session where the server offers that.
fn elicitation(asked: &ElicitationParams) -> Question {
    let once = acceptance(asked, false).unwrap_or_else(|| elicited(ElicitationAction::Cancel, None, None));
    let session = offers_session(asked).then(|| acceptance(asked, true)).flatten();
    let text = match asked.message.as_deref().and_then(first_line) {
        Some(message) => message.to_owned(),
        None => format!("Allow the tool server {}", asked.server_name),
    };
    let detail = lines(&[("server", Some(&asked.server_name)), ("message", asked.message.as_deref())]);
    Question { call: None, text, detail, asked: Asked::Elicitation { once, session } }
}

/// Whether a tool server offers to keep allowing its request for the session, as T3 Code finds it does: by a value
/// of what it says of the request for keeping, or of a choice of its form, that speaks of the session.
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

/// Whether `text` speaks of the session, which then names allowing for the session.
fn for_session(text: &str) -> bool {
    text.to_lowercase().contains("session")
}

/// The values a form's field lets the user choose among.
fn choices(field: &Field) -> Vec<String> {
    match &field.one_of {
        Some(choices) => choices.iter().map(|choice| choice.value.clone()).collect(),
        None => field.choices.clone().unwrap_or_default(),
    }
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

/// The answer that allows a tool server's request once, or for the session if `session`, as T3 Code fills it in:
/// each field of its form with the choice that allows once, or that speaks of the session, or no to a field that
/// would keep the allowing for good, or else its default, saying for the session that it is kept for the session; or
/// `None` where Lithium cannot allow it, as a page to visit, a form whose required fields that leaves empty, or a
/// kind T3 Code does not answer.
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
