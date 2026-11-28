//! How a request of Codex's is put to the user, and how the user's answer is said back. A request is shown by what it
//! asks: the command and where it runs and what it would reach, the files an edit changes and the folder it would
//! write under, or the access asked for, with Codex's reason.

use super::protocol::{
    Access, Asking, CommandApprovalParams, Decision, DecisionResponse, FileChangeApprovalParams, FileSystemPath,
    PermissionProfile, PermissionsApprovalParams, PermissionsResponse, Scope, ServerRequest, SpecialPath,
};
use super::translate::{Translator, first_line};
use nullcode_protocol::Answer;
use serde_json::{Map, Value};
use std::collections::HashSet;

/// A request put to the user.
pub struct Question {
    /// Codex's id for the tool call the request is of.
    pub call: String,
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
        }
    }
}

/// The result that answers a request of the kind `kind` as denied, which needs nothing else of the request.
pub fn denial(kind: Asking) -> Value {
    let asked = match kind {
        Asking::Command | Asking::FileChange => Asked::Decision,
        Asking::Permissions => Asked::Permissions(Value::Null),
    };
    asked.result(Answer::Deny)
}

/// What the user is asked of `request`, a request of the turn `translator` translates.
pub fn question(translator: &Translator, request: &ServerRequest) -> Question {
    match request {
        ServerRequest::Command(asked) => command(translator, asked),
        ServerRequest::FileChange(asked) => file_change(translator, asked),
        ServerRequest::Permissions(asked) => permissions(asked),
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
    Question { call: asked.item_id.clone(), text, detail, deliberate: false, asked: Asked::Decision }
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
    Question { call: asked.item_id.clone(), text, detail, deliberate, asked: Asked::Decision }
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
    Question { call: asked.item_id.clone(), text, detail, deliberate: true, asked: asked_for }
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
