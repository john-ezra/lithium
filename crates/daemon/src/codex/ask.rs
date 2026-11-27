//! How a request of Codex's is put to the user, and how the user's answer is said back. A request is shown by what it
//! asks itself, and every member of it that widens what allowing it grants is said in words. A request with a member
//! Null Code does not know how to show, or with nothing to show, is not put to the user: it is declined, since one
//! shown as something it may not be is worse than none.

use super::protocol::{
    ACTION_DESCRIBED, Access, ActionKind, Asking, CommandApprovalParams, CommandKind, Decision, DecisionResponse,
    FileChangeApprovalParams, FileSystemPath, NetworkContext, NetworkProtocol, PermissionProfile,
    PermissionsApprovalParams, PermissionsResponse, Scope, ServerRequest, SpecialPath,
};
use super::translate::{Translator, first_line};
use nullcode_protocol::Answer;
use serde_json::{Map, Value};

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

/// What the user is asked of `request`, a request of the turn `translator` translates, or why it is not shown, in
/// fixed words.
pub fn question(translator: &Translator, request: &ServerRequest) -> Result<Question, Unshown> {
    match request {
        ServerRequest::Command(asked) => command(translator, asked),
        ServerRequest::FileChange(asked) => file_change(translator, asked),
        ServerRequest::Permissions(asked) => permissions(asked),
    }
}

/// Why a request of a kind Null Code answers is not shown, in fixed words.
pub type Unshown = &'static str;

const UNKNOWN_MEMBER: Unshown = "it has a member Null Code does not know";

/// The members of every request that change nothing allowing it grants: Codex's ids for the conversation and the
/// turn, by which whose it is was judged before it was read, and when it was asked.
const PASSED_OVER: &[&str] = &["threadId", "turnId", "startedAtMs"];

/// The members of a request to run a command that change nothing allowing it grants: those of [`PASSED_OVER`], the
/// answers Codex would take, and offers that only answers Null Code never gives would take up.
const COMMAND_PASSED_OVER: &[&str] = &[
    "threadId",
    "turnId",
    "startedAtMs",
    "availableDecisions",
    "proposedExecpolicyAmendment",
    "proposedNetworkPolicyAmendments",
];

/// A request to run a command, or to send input to one running, shown by the command it names itself, and by the
/// host it would reach. Only a request about the call's own command, which names neither, is shown by the call's.
/// Its title is cut from what would run, and its detail holds the whole of it.
fn command(translator: &Translator, asked: &CommandApprovalParams) -> Result<Question, Unshown> {
    if asked.others.any_but(COMMAND_PASSED_OVER) {
        return Err(UNKNOWN_MEMBER);
    }
    let actions = asked.command_actions.as_deref().unwrap_or_default();
    if actions.iter().any(|action| action.kind == ActionKind::Other || action.others.any_but(&ACTION_DESCRIBED)) {
        return Err(UNKNOWN_MEMBER);
    }
    let reach = asked.network_approval_context.as_ref().map(reach).transpose()?;
    let action = match actions {
        [action] => Some(action.command.as_str()),
        _ => None,
    };
    let own = action.and_then(first_line).or_else(|| asked.command.as_deref().and_then(first_line));
    // What would run, whole, as the request gives it: its command, or else the one command Codex parsed out of it.
    let mut whole: Vec<String> =
        asked.command.as_deref().or(action).map(|command| format!("command: {command}")).into_iter().collect();
    let what = match asked.kind {
        CommandKind::WriteStdin => Some("Send input to a running command".to_owned()),
        CommandKind::Command => match own {
            Some(command) => Some(format!("Run {command}")),
            None if asked.approval_id.is_none() && reach.is_none() => {
                translator.call(&asked.item_id).map(|(title, call)| {
                    whole = call.to_vec();
                    title.to_owned()
                })
            }
            None => None,
        },
        CommandKind::Other => return Err("it is of a kind Null Code does not know"),
    };
    let text = match (what, &reach) {
        (Some(what), Some(reach)) => format!("{what}, reaching {reach}"),
        (Some(what), None) => what,
        (None, Some(reach)) => format!("Reach {reach}"),
        (None, None) => return Err("it does not say what it would run"),
    };
    let mut detail = whole;
    detail.extend(lines(&[
        ("cwd", asked.cwd.as_deref()),
        ("environment", asked.environment_id.as_deref()),
        ("network", reach.as_deref()),
    ]));
    detail.extend(because(asked.reason.as_deref()));
    Ok(Question { call: asked.item_id.clone(), text, detail, deliberate: false, asked: Asked::Decision })
}

/// The host a command would reach and how, in words.
fn reach(context: &NetworkContext) -> Result<String, Unshown> {
    if context.others.any_but(&[]) {
        return Err(UNKNOWN_MEMBER);
    }
    let protocol = match context.protocol {
        NetworkProtocol::Http => "HTTP",
        NetworkProtocol::Https => "HTTPS",
        NetworkProtocol::Socks5Tcp => "SOCKS5 over TCP",
        NetworkProtocol::Socks5Udp => "SOCKS5 over UDP",
        NetworkProtocol::Other => return Err("it names a protocol Null Code does not know"),
    };
    let host = shown(&context.host)?;
    Ok(format!("{host} over {protocol}"))
}

/// A request to edit files, shown by the call that makes the edit, and by the folder it asks to write anything under
/// for the rest of the session, which grants more than the edit and so must be allowed deliberately.
fn file_change(translator: &Translator, asked: &FileChangeApprovalParams) -> Result<Question, Unshown> {
    if asked.others.any_but(PASSED_OVER) {
        return Err(UNKNOWN_MEMBER);
    }
    let root = asked.grant_root.as_deref().map(shown).transpose()?;
    let (mut text, mut detail) = match translator.call(&asked.item_id) {
        Some((title, changes)) => (Some(title.to_owned()), changes.to_vec()),
        None => (None, Vec::new()),
    };
    if let Some(root) = root {
        text = Some(match text {
            Some(title) => format!("{title}, and write anything under {root} for the rest of this session"),
            None => format!("Write anything under {root} for the rest of this session"),
        });
        detail.push(format!("for the rest of this session: write anything under {root}"));
    }
    let Some(text) = text else { return Err("it does not say what it would change") };
    detail.extend(because(asked.reason.as_deref()));
    let deliberate = root.is_some();
    Ok(Question { call: asked.item_id.clone(), text, detail, deliberate, asked: Asked::Decision })
}

/// A request for more access, shown as each thing it lets Codex do, for this turn; since that is more than one
/// action, it must be allowed deliberately.
fn permissions(asked: &PermissionsApprovalParams) -> Result<Question, Unshown> {
    if asked.others.any_but(PASSED_OVER) {
        return Err(UNKNOWN_MEMBER);
    }
    let unshown = "it asks for access Null Code does not know how to show";
    let profile: PermissionProfile = serde_json::from_value(asked.permissions.clone()).map_err(|_| unshown)?;
    let mut grants = Vec::new();
    if profile.network.as_ref().and_then(|network| network.enabled) == Some(true) {
        grants.push("use the network".to_owned());
    }
    let mut depth = None;
    if let Some(files) = &profile.file_system {
        for (access, paths) in [(Access::Read, &files.read), (Access::Write, &files.write)] {
            for path in paths.iter().flatten() {
                grants.push(format!("{} {}", may(access), shown(path)?));
            }
        }
        for entry in files.entries.iter().flatten() {
            grants.push(format!("{} {}", may(entry.access), place(&entry.path)?));
        }
        depth = files.glob_scan_max_depth;
    }
    let Some((last, first)) = grants.split_last() else {
        return Err("it asks for nothing");
    };
    let listed = match first {
        [] => last.clone(),
        first => format!("{} and {last}", first.join(", ")),
    };
    let mut detail = vec!["Codex may, for this turn:".to_owned()];
    detail.extend(grants.iter().map(|grant| format!("- {grant}")));
    detail.extend(depth.map(|depth| format!("looking for matching files at most {depth} folders deep")));
    detail.extend(lines(&[("cwd", asked.cwd.as_deref()), ("environment", asked.environment_id.as_deref())]));
    detail.extend(because(asked.reason.as_deref()));
    let text = format!("Let Codex {listed} for this turn");
    let asked_for = Asked::Permissions(asked.permissions.clone());
    Ok(Question { call: asked.item_id.clone(), text, detail, deliberate: true, asked: asked_for })
}

/// What access lets Codex do, in words.
fn may(access: Access) -> &'static str {
    match access {
        Access::Read => "read",
        Access::Write => "write",
        Access::Deny => "not read or write",
    }
}

/// Where access is to, in words.
fn place(path: &FileSystemPath) -> Result<String, Unshown> {
    Ok(match path {
        FileSystemPath::Path { path } => shown(path)?.to_owned(),
        FileSystemPath::GlobPattern { pattern } => format!("anything matching {}", shown(pattern)?),
        FileSystemPath::Special { value } => match value {
            SpecialPath::Root => "every file on this computer".to_owned(),
            SpecialPath::Minimal => "the system files every command needs".to_owned(),
            SpecialPath::ProjectRoots { subpath: None } => "the project's folders".to_owned(),
            SpecialPath::ProjectRoots { subpath: Some(subpath) } => {
                format!("{} in each of the project's folders", shown(subpath)?)
            }
            SpecialPath::Tmpdir => "the temporary folder".to_owned(),
            SpecialPath::SlashTmp => "/tmp".to_owned(),
        },
    })
}

/// `text`, a path or name Codex gave, if it can be shown as it is: on one line, with something on it.
fn shown(text: &str) -> Result<&str, Unshown> {
    match first_line(text) {
        Some(line) if line == text => Ok(text),
        _ => Err("it names a path or host Null Code cannot show on one line"),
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
