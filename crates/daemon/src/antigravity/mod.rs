//! Antigravity, reached by speaking the Agent Client Protocol to `agy acp` over its standard input and output.
//! Lithium is the protocol's client: it opens a session in the thread's folder, sends each message as a prompt,
//! shows what Antigravity streams back, puts Antigravity's permission requests to the user, and passes on the
//! user's interrupt. It offers Antigravity nothing of its own to use but the daemon's tools: no reading or writing of
//! files and no terminals, so everything else Antigravity does it does itself, and asks permission for as its settings
//! say.

mod attach;
mod rpc;
mod subagents;
mod translate;
mod usage;
mod write;

use crate::accounts::{Launching, Setup};
use crate::agent::{
    Agent, Asker, Commander, EndedFuture, FromUser, Lister, OpenItem, Start, Turn, TurnFailed, TurnFuture, WakeFuture,
};
use crate::child::group::{Groups, Kept};
use crate::child::{ANSWER_WITHIN, Adapter, Awaited};
use crate::guidance::{Guidance, Tools};
use crate::tools::{Bridge, Issued, Server};
use agent_client_protocol_schema::ProtocolVersion;
use agent_client_protocol_schema::v1::{
    AuthenticateRequest, CancelNotification, EnvVariable, ErrorCode, InitializeRequest, LoadSessionRequest, McpServer,
    McpServerStdio, Meta, NewSessionRequest, PromptRequest, RequestId, RequestPermissionOutcome,
    RequestPermissionResponse, ResumeSessionRequest, SelectedPermissionOutcome, SetSessionConfigOptionRequest,
    SetSessionModeRequest,
};
use lithium_protocol::{Answer, CommandList, ItemId, Limit, Model, ModelList, Selection, Takes, TaskStatus, ThreadId};
use rpc::{Calls, Incoming, Refusal, Unreadable};
use serde::Serialize;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::broadcast;
use tokio::time::Instant;
use translate::{Configurable, Key, Levels, Step, Translator};
use write::Halted;

/// Starts an `agy acp`, or a stand-in for one, for a thread, or for none, as to write or to ask which models it offers,
/// in the folder given, holding what it is handed for as long as it runs, started as the account's setup says.
type Launch = dyn Fn(Option<ThreadId>, PathBuf, Option<Issued>, Setup) -> Pin<Box<dyn Future<Output = io::Result<Adapter>> + Send>>
    + Send
    + Sync;

/// How the daemon reaches Antigravity: how it starts `agy acp` for a thread, the bridge to the daemon's tools, if
/// Antigravity is offered them, and the models its sessions offer.
#[derive(Clone)]
pub struct Antigravity {
    launch: Arc<Launch>,
    groups: Groups,
    bridge: Option<Bridge>,
    /// The models the last session opened offered, which are the user's choice of models, and the account's setup it
    /// was started under: until one under the setup it has now has, they are asked of a session opened only to ask.
    models: Arc<Mutex<Option<Said>>>,
    /// Held while the models are asked, so that they are asked once at a time, with how the last ask failed, if it did.
    asking: Arc<tokio::sync::Mutex<Option<Failed>>>,
    /// The thinking each model offered when a session ran on it.
    levels: Levels,
    offered: Arc<Mutex<Offered>>,
    /// How the account's `agy` is started.
    launching: Launching,
    /// The program asked for the user's usage limits, as `agy usage --json` asks it, if it can be.
    usage: Option<&'static str>,
}

/// The models a session offered, the one a new session runs on unless told, if it said, and how its `agy` was started.
#[derive(Clone)]
struct Said {
    under: Setup,
    models: Vec<Model>,
    default: Option<String>,
}

/// An ask of the models that failed: of `agy` started as `setup` says, when, and why, for the user.
struct Failed {
    setup: Setup,
    at: Instant,
    reason: String,
}

/// The commands Antigravity's sessions offer, as each last said: by the folder of the session's thread, and those
/// the last to say offered, for a folder no session has said of yet, as T3 Code keeps them; and where to say each
/// folder whose commands a session has changed.
struct Offered {
    by_folder: HashMap<PathBuf, Vec<lithium_protocol::Command>>,
    last: Vec<lithium_protocol::Command>,
    changed: broadcast::Sender<PathBuf>,
}

impl Default for Offered {
    fn default() -> Self {
        // Only a folder's latest change counts, so a few unread are as good as many.
        let (changed, _) = broadcast::channel(16);
        Self { by_folder: HashMap::new(), last: Vec::new(), changed }
    }
}

/// The sign-in method of an account that signs in with an API key, as Antigravity names it.
const API_KEY: &str = "gemini-api-key";

/// The folder, in an account's own, that `agy` keeps its settings for the protocol in, as T3 Code names it.
const APP_DATA: &str = "antigravity-acp";

/// The variables of the daemon's environment that would sign `agy` in otherwise than as the account says, or point it
/// at another folder, which T3 Code takes out of the environment of an `agy` it starts in a profile of its own.
const NOT_THE_ACCOUNTS: &[&str] = &[
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GCLOUD_PROJECT",
    "CLOUDSDK_CORE_PROJECT",
    "AGY_ACP_CCPA_PROJECT",
    "AGY_ACP_ENABLE_OAUTH",
    "GEMINI_HOME",
    "AGY_ACP_FORCE_FILE_STORAGE",
    "AGY_CLI_DISABLE_AUTO_UPDATE",
];

/// Has `command` start `agy` as the account's `setup` says: in the daemon's environment under the account's
/// variables, or, for an account that signs in with an API key, as T3 Code starts it for that sign-in, in the
/// account's own folder in the state directory, told to sign in with the key, which it is handed in its environment
/// alone, so that the sign-in `agy` keeps in the user's own folder is neither read nor changed.
fn set_up(command: &mut Command, setup: &Setup) -> io::Result<()> {
    let mut environment = setup.environment(std::env::vars_os());
    if let Some(key) = &setup.key {
        let settings = setup.profile.join(APP_DATA);
        for folder in [&setup.profile, &settings] {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))?;
        }
        let method = format!("{{\"auth\":{{\"type\":\"{API_KEY}\"}}}}\n");
        crate::store::replace(&settings.join("settings.json"), method.as_bytes())?;
        environment.retain(|(name, _)| !NOT_THE_ACCOUNTS.iter().any(|taken| name == taken));
        environment.extend([
            ("GEMINI_API_KEY".into(), key.into()),
            ("GEMINI_HOME".into(), setup.profile.clone().into_os_string()),
            ("AGY_ACP_FORCE_FILE_STORAGE".into(), "1".into()),
            ("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into()),
        ]);
        command.arg("--gemini-dir").arg(&setup.profile).args(["--app-data-dir", APP_DATA]);
    }
    command.env_clear().envs(environment);
    Ok(())
}

/// How long `agy usage` may take, as long as T3 Code gives it.
const USAGE_WITHIN: Duration = Duration::from_secs(30);

/// The most of what `agy usage` prints that is read, far more than its report of two groups of buckets takes.
const USAGE_MOST: usize = 64 * 1024;

/// What `program`, started as `setup` says, says of the user's usage limits, as [`Antigravity::asker`] asks.
async fn limits(program: &'static str, groups: Groups, setup: Setup) -> Option<Vec<Limit>> {
    if setup.key.is_some() {
        return None;
    }
    let mut command = Command::new(program);
    command.args(["usage", "--json"]).current_dir(std::env::current_dir().ok()?);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    set_up(&mut command, &setup).ok()?;
    // Asked in the background, it is never to update itself, as T3 Code tells it for the same ask.
    command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    let started = groups.start_alone("Antigravity's agy usage", &mut command).ok()?;
    let kept = Kept { stdout: USAGE_MOST, stderr: 0 };
    let written = started.output_when(tokio::time::sleep(USAGE_WITHIN), kept).await.ok()?;
    (written.status.success() && !written.cut).then(|| usage::limits(&written.stdout))?
}

/// Why no models are listed for Antigravity, when it is not signed in.
const NOT_SIGNED_IN: &str = "Antigravity is not signed in, so it did not say which models it offers. Run `agy` in a \
                             terminal and sign in there, then look again.";

/// Why no models are listed for Antigravity, when its session to ask did not say them.
const UNSAID: &str = "Antigravity did not say which models it offers.";

/// How long an ask of the models may take, as long as T3 Code gives its refresh of them.
const ASK_WITHIN: Duration = Duration::from_secs(90);

/// Why no models are listed for Antigravity, when its session to ask took longer than [`ASK_WITHIN`], as T3 Code says.
const ASK_TIMED_OUT: &str = "Antigravity model refresh timed out. Try again or check Google sign-in.";

/// How long a failed ask of the models is answered as it failed rather than asked again, as long as T3 Code waits
/// after a failed refresh of a repository's branches.
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(30);

/// Why no models are listed for Antigravity, when its session to ask halted so.
fn unasked(halted: Halted) -> String {
    match halted {
        Halted::Unstarted(error) => format!("Antigravity would not start to say which models it offers: {error}"),
        Halted::SignIn => NOT_SIGNED_IN.to_owned(),
        Halted::Failed | Halted::Invalid | Halted::Asked(_) => UNSAID.to_owned(),
    }
}

/// `error`, from starting `command` in `folder`, in the user's words when it is that the program is not on the
/// daemon's `PATH`. Starting says only that something was not found, which may also be the folder.
fn unstarted(error: io::Error, command: &Command, folder: &Path) -> io::Error {
    let program = Path::new(command.as_std().get_program());
    if error.kind() == io::ErrorKind::NotFound && program.components().count() == 1 && folder.is_dir() {
        let missing = format!("`{}` was not found on the daemon's PATH.", program.display());
        return io::Error::new(io::ErrorKind::NotFound, missing);
    }
    error
}

impl Antigravity {
    /// Reaches Antigravity through whatever `launch` makes for a thread's folder, which speaks the protocol as
    /// `agy acp` does.
    pub fn new(launch: impl Fn(&Path) -> io::Result<Adapter> + Send + Sync + 'static) -> Self {
        // What `launch` makes has no process of its own to hold a token for, so any it is handed is dead at once.
        let launch = move |_, folder: PathBuf, _, _| -> Pin<Box<dyn Future<Output = _> + Send>> {
            let adapter = launch(&folder);
            Box::pin(async { adapter })
        };
        Self {
            launch: Arc::new(launch),
            groups: Groups::default(),
            bridge: None,
            models: Arc::default(),
            asking: Arc::default(),
            levels: Levels::default(),
            offered: Arc::default(),
            launching: Launching::default(),
            usage: None,
        }
    }

    /// Reaches Antigravity through processes started from the command `command` makes, each in the thread's folder
    /// and in the daemon's whole environment, as `agy` run there by the user would be, under the account's variables;
    /// or, for an account that signs in with an API key, as [`set_up`] says.
    pub fn spawning(command: impl Fn() -> Command + Send + Sync + 'static) -> Self {
        let groups = Groups::default();
        let launch = {
            let groups = groups.clone();
            move |thread, folder: PathBuf, issued, setup: Setup| -> Pin<Box<dyn Future<Output = _> + Send>> {
                let (mut command, groups) = (command(), groups.clone());
                command.current_dir(&folder);
                let set = set_up(&mut command, &setup);
                Box::pin(async move {
                    set?;
                    Adapter::spawn(&mut command, "Antigravity's agy", thread, &groups, issued)
                        .await
                        .map_err(|error| unstarted(error, &command, &folder))
                })
            }
        };
        let (models, levels, offered) = (Arc::default(), Levels::default(), Arc::default());
        Self {
            launch: Arc::new(launch),
            groups,
            bridge: None,
            models,
            asking: Arc::default(),
            levels,
            offered,
            launching: Launching::default(),
            usage: None,
        }
    }

    /// Offers Antigravity the daemon's tools, through `bridge`, which each session an `agy` opens, resumes, or loads
    /// starts as the tool server `lithium`, with a token made as the `agy` starts and live until its process group
    /// has ended. Only an `agy` [`Self::spawning`] starts holds its token, as what [`Self::new`] makes has no process
    /// of its own.
    pub fn offering(self, bridge: Bridge) -> Self {
        Self { bridge: Some(bridge), ..self }
    }

    /// This Antigravity, for an account whose `agy` is started as `launching` says at the time, which offers the
    /// models and commands its own sessions do.
    pub fn on(&self, launching: Launching) -> Self {
        let (models, asking, levels, offered) = (Arc::default(), Arc::default(), Levels::default(), Arc::default());
        Self { launching, models, asking, levels, offered, ..self.clone() }
    }

    /// How Antigravity lists the models it offers, as [`Self::models`] says, each with the thinking it offered when a
    /// session ran on it, as T3 Code shows a model's levels once a session has said them, and the one a new session
    /// runs on unless told as the one that runs where none is chosen, as T3 Code marks it its default.
    pub fn lister(&self) -> Lister {
        let antigravity = self.clone();
        Arc::new(move || {
            let antigravity = antigravity.clone();
            Box::pin(async move {
                let Said { models, default, .. } = match antigravity.models().await {
                    Ok(said) => said,
                    Err(reason) => return ModelList::Unavailable { reason },
                };
                let levels = antigravity.levels.lock().expect("the levels are consistent");
                let options: BTreeMap<_, _> = (models.iter())
                    .filter_map(|model| Some((model.id.clone(), vec![levels.get(&model.id)?.clone()?])))
                    .collect();
                let default = default.filter(|default| models.iter().any(|model| model.id == *default));
                ModelList::Listed { models, options, default, resolved: BTreeMap::new() }
            })
        })
    }

    /// The models the account's sessions offer: as the last session opened under the account's setup as it is now
    /// offered them, or else as [`Self::ask_models`] asks them, once at a time, which every list waiting on it is
    /// answered with, and not asked again for [`ASK_AGAIN_AFTER`] once it fails. The error says, for the user, why
    /// there are none.
    async fn models(&self) -> Result<Said, String> {
        let known = |setup: &Setup| match &*self.models.lock().expect("the models are consistent") {
            Some(said) if said.under == *setup => Some(said.clone()),
            _ => None,
        };
        if let Some(said) = known(&self.launching.now()) {
            return Ok(said);
        }
        let mut failed = self.asking.lock().await;
        let setup = self.launching.now();
        if let Some(said) = known(&setup) {
            return Ok(said);
        }
        let recent = failed.as_ref().filter(|failed| failed.setup == setup && failed.at.elapsed() < ASK_AGAIN_AFTER);
        if let Some(Failed { reason, .. }) = recent {
            return Err(reason.clone());
        }
        let asked = tokio::time::timeout(ASK_WITHIN, self.ask_models(setup.clone())).await;
        let asked = asked.unwrap_or_else(|_| Err(ASK_TIMED_OUT.to_owned()));
        *failed = asked.as_ref().err().map(|reason| Failed { setup, at: Instant::now(), reason: reason.clone() });
        asked
    }

    /// The models a session offers, as T3 Code refreshes Antigravity's: from an `agy` started as `setup` says only to
    /// ask, for no thread, in the daemon's own folder, which opens a session offered no tools and is sent no prompt,
    /// and is let go once it has said. They are kept as those of the last session opened. The error says, for the
    /// user, why there are none.
    async fn ask_models(&self, setup: Setup) -> Result<Said, String> {
        let here = std::env::current_dir().map_err(|_| UNSAID.to_owned())?;
        let (_helper, opened) = write::Helper::open(self, &here, setup.clone()).await.map_err(unasked)?;
        let mut config = Configurable::observing(Arc::clone(&self.levels));
        config.hear_answer(&opened);
        if config.models.is_empty() {
            return Err(UNSAID.to_owned());
        }
        let said = Said { under: setup, models: config.models, default: config.model };
        *self.models.lock().expect("the models are consistent") = Some(said.clone());
        Ok(said)
    }

    /// How Antigravity lists the commands it offers a message in a folder: as the last session of a thread in that
    /// folder said, or else as the last session to say said. It has no skills of its own to list, since T3 Code finds
    /// them only by reading Antigravity's own files.
    pub fn commander(&self) -> Commander {
        let offered = Arc::clone(&self.offered);
        Arc::new(move |folder| {
            let offered = offered.lock().expect("the commands offered are consistent");
            let commands = offered.by_folder.get(folder).unwrap_or(&offered.last).clone();
            Box::pin(std::future::ready(CommandList::Listed { commands, skills: Vec::new() }))
        })
    }

    /// The folders in which a session has changed the commands Antigravity offers, each as it says so.
    pub fn changed_commands(&self) -> broadcast::Receiver<PathBuf> {
        self.offered.lock().expect("the commands offered are consistent").changed.subscribe()
    }

    /// The `agy` on `PATH`, whose sign-in it uses.
    pub fn installed() -> Self {
        let agy = Self::spawning(|| {
            let mut agy = Command::new("agy");
            agy.arg("acp");
            agy
        });
        Self { usage: Some("agy"), ..agy }
    }

    /// How Antigravity is asked for the user's usage limits outside any turn, as T3 Code asks: by the account's own
    /// `agy usage --json`, in the daemon's own folder, under the account's variables, if this `agy` can be asked. An
    /// account that signs in with an API key, which no plan's limits apply to, is not asked, and says none.
    pub fn asker(&self) -> Option<Asker> {
        let (program, groups, launching) = (self.usage?, self.groups.clone(), self.launching.clone());
        Some(Arc::new(move || Box::pin(limits(program, groups.clone(), launching.now()))))
    }

    /// Starts no more processes, and ends every one this Antigravity started that is still running, and everything
    /// those started, asking them first, and returns once they have.
    pub async fn stop(&self) {
        self.groups.stop().await;
    }

    /// Kills every process this Antigravity started that has not been reaped, and everything in its group, at once.
    pub fn kill_now(&self) {
        self.groups.kill_all();
    }

    /// An agent for a thread whose folder is `folder`, an absolute path, resuming `kept`, the identifier of the
    /// thread's session, if it has one.
    pub fn agent(&self, folder: &Path, kept: Option<String>) -> AntigravityAgent {
        AntigravityAgent {
            antigravity: self.clone(),
            folder: folder.to_owned(),
            session: kept.filter(|session| !session.is_empty()),
            connection: None,
        }
    }
}

/// Antigravity, answering one thread in one session, whose identifier is kept in the thread's record, so that an
/// `agy` started again for the thread, by this daemon or a later one, resumes the same conversation.
pub struct AntigravityAgent {
    antigravity: Antigravity,
    folder: PathBuf,
    session: Option<String>,
    /// The `agy` of the last turn, kept only when that turn ended as Antigravity said it did, and read between turns
    /// until it ends.
    connection: Option<Connection>,
}

/// One `agy` with a session open in it.
struct Connection {
    adapter: Adapter,
    calls: Calls,
    session: String,
    /// What the session can be set to run on, and runs on.
    config: Configurable,
    /// What `agy` takes in a prompt besides text, as it said as it started.
    prompts: attach::Prompts,
    /// Whether this `agy` takes a prompt sent while a turn runs into that turn.
    steers: bool,
    /// The folder of the session's thread, and where the commands it offers are kept.
    folder: PathBuf,
    offered: Arc<Mutex<Offered>>,
}

/// How a turn fails when Antigravity is not signed in, which it says by refusing a call as the protocol says.
/// Signing in is the user's to do, in `agy` itself: Lithium starts none of its ways of signing in.
const SIGN_IN: &str = "Antigravity is not signed in, so it did not take this message. Run `agy` in a terminal and \
                       sign in there, then send the message again.";

/// How a turn fails when Antigravity refuses the prompt once it has begun to answer it, and so has taken the message.
const PARTWAY: &str = "Antigravity stopped partway through this turn.";

/// How a turn fails when Antigravity says it is not signed in once it has begun to answer the prompt.
const SIGNED_OUT_PARTWAY: &str = "Antigravity stopped partway through this turn because it is not signed in. Run `agy` \
                                  in a terminal and sign in there, then send your next message.";

/// How a turn fails when `agy` does not answer as the protocol says, before Lithium has sent it anything but the
/// opening of the protocol.
const UNFOLLOWABLE: &str = "Antigravity did not answer as the Agent Client Protocol says, so Lithium cannot follow \
                            it, and this message was not sent.";

/// How a turn fails when the session the thread had is gone, which the next message replaces.
const LOST: &str = "Antigravity no longer has this thread's session, so it did not take this message. Send it again \
                    to carry on in a new session, which will not know what was said before.";

/// What a turn whose session would not be set to run on what the user chose says Antigravity did.
const UNCHOSEN: &str = "would not run on the model or mode chosen";

/// How a turn fails when the user interrupts it before the message is sent.
const INTERRUPTED: &str = "Interrupted before this message was sent.";

/// How a turn fails when `agy` stops before it is sent the message.
const NOT_SENT: &str = "Antigravity stopped before it was sent this message, so it did not reach Antigravity.";

/// How a turn fails when `agy` stops after it was sent the message.
const STOPPED: &str = "Antigravity stopped before the turn finished.";

/// Why a call made before the message was sent got no result.
enum Unanswered {
    Refused(Refusal),
    /// `agy`'s output ended first.
    Stopped,
    /// The user interrupted the turn first.
    Interrupted,
    /// No answer came within [`ANSWER_WITHIN`] of the call.
    Late,
}

impl Connection {
    /// Sends a call of `method`, and reads what `agy` writes until it answers, which it owes at once, answering
    /// whatever it asks meanwhile, since no turn is yet asking the user anything, and dropping what it tells, as the
    /// history a loaded session replays, which the thread already shows.
    async fn call(
        &mut self,
        method: &'static str,
        params: impl Serialize,
        turn: &mut Turn,
    ) -> Result<Box<RawValue>, Unanswered> {
        let (id, line) = self.calls.call(method, params);
        let owed = self.adapter.ask(&line);
        loop {
            let awaited = tokio::select! {
                awaited = self.adapter.awaiting(Some(&owed)) => awaited,
                action = turn.from_user() => match action {
                    FromUser::Interrupt => return Err(Unanswered::Interrupted),
                    FromUser::Answer { .. } | FromUser::Reply { .. } | FromUser::Steer(_) => continue,
                },
            };
            let line = match awaited {
                Awaited::Line(line) => line,
                Awaited::Ended => return Err(Unanswered::Stopped),
                Awaited::Late => return Err(Unanswered::Late),
            };
            match self.calls.read(&line) {
                Ok(Incoming::Answer { id: answered, outcome, .. }) if answered == id => {
                    return outcome.map_err(Unanswered::Refused);
                }
                incoming => self.unasked(incoming),
            }
        }
    }

    /// Acts on a line `agy` wrote while no turn could ask the user anything: before the message was sent, or between
    /// turns.
    fn unasked(&mut self, incoming: Result<Incoming, Unreadable>) {
        match incoming {
            Ok(Incoming::Request { id, method, .. }) if method == "session/request_permission" => {
                eprintln!("lithiumd: answered as cancelled a permission request Antigravity made while no turn ran");
                self.adapter.send(&rpc::reply(id, cancelled()));
            }
            Ok(Incoming::Request { id, .. }) => {
                eprintln!("lithiumd: refused a request of Antigravity's for a method Lithium does not serve");
                self.adapter.send(&rpc::refuse(id));
            }
            Ok(Incoming::Notification { method, params }) if method == "session/update" => {
                self.hear_update(params.as_deref());
            }
            Ok(Incoming::Notification { .. }) => {}
            Ok(Incoming::Answer { .. } | Incoming::Stray) => {
                eprintln!("lithiumd: skipped an answer from Antigravity to no call Lithium awaits");
            }
            Err(Unreadable) => eprintln!("lithiumd: skipped a line from Antigravity that is not a JSON-RPC message"),
        }
    }

    /// Takes what the parameters of a `session/update` notification say of the session, keeping the commands it
    /// offers, if they say, and saying so if they changed.
    fn hear_update(&mut self, params: Option<&RawValue>) {
        self.config.hear_update(&self.session, params);
        if let Some(commands) = self.config.commands.take() {
            let mut offered = self.offered.lock().expect("the commands offered are consistent");
            let changed = offered.by_folder.get(&self.folder) != Some(&commands);
            offered.by_folder.insert(self.folder.clone(), commands.clone());
            offered.last = commands;
            if changed {
                let _ = offered.changed.send(self.folder.clone());
            }
        }
    }

    /// Sets the session to run on `selection`, as T3 Code sets it: its mode, as [`translate::mode_for`] says, the
    /// model, if one is chosen, and then its thinking, if one is chosen that the model offers. Each is set only where
    /// the session runs on something else. The thread then runs on
    /// what Antigravity last said the session runs on, which may have changed between turns.
    async fn choose(&mut self, selection: &Selection, turn: &mut Turn) -> Result<(), Unanswered> {
        let mode = translate::mode_for(selection, &self.config.modes);
        let settable = self.config.mode_option.is_some() || !self.config.modes.is_empty();
        if settable && self.config.mode.as_ref() != Some(&mode) {
            let answered = match self.config.mode_option.clone() {
                Some(option) => {
                    let set = SetSessionConfigOptionRequest::new(self.session.clone(), option, mode.as_str());
                    self.call("session/set_config_option", set, turn).await?
                }
                None => {
                    let set = SetSessionModeRequest::new(self.session.clone(), mode.clone());
                    self.call("session/set_mode", set, turn).await?
                }
            };
            self.config.mode = Some(mode);
            self.config.hear_answer(&answered);
        }
        if let Some(Model { id, .. }) = &selection.model
            && self.config.model.as_ref() != Some(id)
        {
            let option = self.config.model_option.clone().unwrap_or_else(|| "model".to_owned());
            let set = SetSessionConfigOptionRequest::new(self.session.clone(), option, id.as_str());
            let answered = self.call("session/set_config_option", set, turn).await?;
            self.config.model = Some(id.clone());
            self.config.hear_answer(&answered);
        }
        // A value Antigravity refuses as invalid is passed over, leaving the session at its own, as T3 Code does.
        if let Some((option, level)) = self.config.thinking_chosen(&selection.options) {
            let set = SetSessionConfigOptionRequest::new(self.session.clone(), option, level.as_str());
            match self.call("session/set_config_option", set, turn).await {
                Ok(answered) => self.config.hear_answer(&answered),
                Err(Unanswered::Refused(Refusal { code: ErrorCode::InvalidParams, .. })) => {
                    eprintln!("lithiumd: Antigravity refused the thinking level chosen, and runs at its own");
                }
                Err(unanswered) => return Err(unanswered),
            }
        }
        turn.settings(self.config.settings());
        Ok(())
    }

    /// Sends `text` as a prompt in the session, writes it whole, and returns the call's id; or `None` if `agy` ends
    /// first, so that the prompt did not reach it. The prompt's answer is the model's work, which may take as long as
    /// the work does, so only the user's interrupt ends the wait, which needs no more than that `agy` is let go.
    async fn prompt(&mut self, text: &str, turn: &mut Turn) -> Result<Option<i64>, TurnFailed> {
        let blocks = attach::prompt(text, turn.attachments(), self.prompts).await?;
        let prompt = PromptRequest::new(self.session.clone(), blocks);
        let (id, line) = self.calls.call("session/prompt", prompt);
        self.adapter.send(&line);
        loop {
            let written = tokio::select! {
                written = self.adapter.write_out() => written,
                action = turn.from_user() => match action {
                    FromUser::Interrupt => return Err(TurnFailed(INTERRUPTED.to_owned())),
                    // The turn has asked nothing yet, so no answer or reply comes; were one to, the wait goes on. Nor
                    // has it taken up the message, so no message is sent into it.
                    FromUser::Answer { .. } | FromUser::Reply { .. } | FromUser::Steer(_) => continue,
                },
            };
            return Ok(written.ok().map(|()| id));
        }
    }
}

/// The daemon's tools as `agy` is to start them for a session: `tools` as the server `lithium`.
fn mcp_server(tools: &Server) -> McpServer {
    let env = tools.env.iter().map(|(name, value)| EnvVariable::new(*name, value)).collect();
    let args = tools.args.iter().map(|arg| (*arg).to_owned()).collect();
    McpServer::Stdio(McpServerStdio::new(TOOL_SERVER, &tools.command).args(args).env(env))
}

/// The name Antigravity knows the daemon's tool server by.
const TOOL_SERVER: &str = "lithium";

/// What a session is opened with to have `agy` add Lithium's guidance to the session's own prompt, where it stays
/// through a compaction: all of it, where T3 Code has only how to link pull requests added and sends the rest with the
/// user's message. `tools` says whether the daemon's tools are attached to the session. It names no model, since the
/// session's prompt is set as the session opens and the user may change the model after.
fn appending(tools: Tools) -> Meta {
    let guidance = Guidance { harness: "Antigravity", model: None, effort: None, tools }.text();
    Meta::from_iter([("antigravity".to_owned(), serde_json::json!({"systemPrompt": {"append": guidance}}))])
}

/// The answer to a permission request that allows nothing, as the protocol answers one whose turn is cancelled.
fn cancelled() -> RequestPermissionResponse {
    RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled)
}

/// The answer to a permission request that picks the option `option`, or else allows nothing.
fn chosen(option: Option<String>) -> RequestPermissionResponse {
    match option {
        Some(option) => {
            RequestPermissionResponse::new(RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option)))
        }
        None => {
            eprintln!("lithiumd: answered as cancelled a permission request that offered no option for the answer");
            cancelled()
        }
    }
}

/// A permission request put to the user: the request's id, and the options that allow once, allow always, and
/// reject once.
struct Open {
    request: RequestId,
    allow_once: Option<String>,
    allow_always: Option<String>,
    reject_once: Option<String>,
}

impl AntigravityAgent {
    /// A connection that has been written the prompt `text` whole, and the prompt's id, its session set to run on what
    /// the user chose: the one kept from the last turn, unless it is found to have ended, or else a new one, which
    /// resumes the session if there is one. The prompt is written whole once, whichever it is.
    async fn deliver(&mut self, text: &str, turn: &mut Turn) -> Result<(Connection, i64), TurnFailed> {
        let selection = turn.selection();
        if let Some(mut connection) = self.connection.take() {
            match connection.choose(&selection, turn).await {
                Ok(()) => {
                    if let Err(failed) = turn.handing_over() {
                        self.connection = Some(connection);
                        return Err(failed);
                    }
                    if let Some(prompt) = connection.prompt(text, turn).await? {
                        return Ok((connection, prompt));
                    }
                }
                Err(Unanswered::Stopped) => {}
                Err(unanswered) => {
                    // One that did not answer in time is let go.
                    let late = matches!(unanswered, Unanswered::Late);
                    let failed = Self::unanswered(&mut connection, unanswered, UNCHOSEN).await;
                    if !late {
                        self.connection = Some(connection);
                    }
                    return Err(failed);
                }
            }
        }
        let mut connection = self.connect(turn).await?;
        if let Err(unanswered) = connection.choose(&selection, turn).await {
            return Err(Self::unanswered(&mut connection, unanswered, UNCHOSEN).await);
        }
        turn.handing_over()?;
        match connection.prompt(text, turn).await? {
            Some(prompt) => Ok((connection, prompt)),
            None => Err(TurnFailed(connection.adapter.stopped(Some(NOT_SENT.to_owned())).await)),
        }
    }

    /// Starts `agy`, agrees how to speak the protocol with it, and opens the thread's session in it: a new one, kept
    /// for the thread, or else the thread's own, resumed.
    async fn connect(&mut self, turn: &mut Turn) -> Result<Connection, TurnFailed> {
        let would_not_start = |error: io::Error| TurnFailed(format!("Antigravity would not start: {error}"));
        let issued = self.antigravity.bridge.as_ref().map(|bridge| bridge.issue(turn.thread())).transpose();
        let (tools, issued) = issued.map_err(would_not_start)?.unzip();
        let servers: Vec<McpServer> = tools.iter().map(mcp_server).collect();
        let tools = if tools.is_some() { Tools::Attached } else { Tools::Absent };
        let setup = self.antigravity.launching.now();
        let keyed = setup.key.is_some();
        let adapter = (self.antigravity.launch)(Some(turn.thread()), self.folder.clone(), issued, setup.clone())
            .await
            .map_err(would_not_start)?;
        let mut connection = Connection {
            adapter,
            calls: Calls::default(),
            session: String::new(),
            config: Configurable::observing(Arc::clone(&self.antigravity.levels)),
            prompts: attach::Prompts::default(),
            steers: false,
            folder: self.folder.clone(),
            offered: Arc::clone(&self.antigravity.offered),
        };
        let initialized = match connection.call("initialize", InitializeRequest::new(ProtocolVersion::V1), turn).await {
            Ok(result) => result,
            Err(unanswered) => return Err(Self::unanswered(&mut connection, unanswered, "would not start").await),
        };
        let agreed = match translate::initialized(&initialized) {
            Some(agreed) if agreed.version == 1 => agreed,
            Some(agreed) => {
                return Err(TurnFailed(format!(
                    "Antigravity speaks version {} of the Agent Client Protocol, and Lithium speaks only version \
                     1, so this message was not sent.",
                    agreed.version
                )));
            }
            None => return Err(TurnFailed(UNFOLLOWABLE.to_owned())),
        };
        connection.prompts = agreed.prompts;
        connection.steers = agreed.steers;
        // An `agy` that adds nothing to a session's prompt is told nothing of Lithium.
        let appended = agreed.appends.then(|| appending(tools));
        if keyed {
            let signing_in = connection.call("authenticate", AuthenticateRequest::new(API_KEY), turn).await;
            if let Err(unanswered) = signing_in {
                let failed = "could not authenticate with the configured credentials";
                return Err(Self::unanswered(&mut connection, unanswered, failed).await);
            }
        }
        let Some(session) = self.session.clone() else {
            let params = NewSessionRequest::new(self.folder.clone()).mcp_servers(servers).meta(appended);
            let opened = match connection.call("session/new", params, turn).await {
                Ok(result) => result,
                Err(unanswered) => {
                    return Err(Self::unanswered(&mut connection, unanswered, "would not open a session").await);
                }
            };
            let Some(session) = translate::opened(&opened) else {
                return Err(TurnFailed(UNFOLLOWABLE.to_owned()));
            };
            turn.keep(&session);
            self.hear_opened(&mut connection, &opened, &setup, true, turn);
            self.session = Some(session.clone());
            connection.session = session;
            return Ok(connection);
        };
        let resumed = if agreed.resume {
            connection
                .call(
                    "session/resume",
                    ResumeSessionRequest::new(session.clone(), self.folder.clone()).mcp_servers(servers).meta(appended),
                    turn,
                )
                .await
        } else if agreed.load {
            let params =
                LoadSessionRequest::new(session.clone(), self.folder.clone()).mcp_servers(servers).meta(appended);
            connection.call("session/load", params, turn).await
        } else {
            return Err(self.lost(turn));
        };
        match resumed {
            Ok(resumed) => {
                self.hear_opened(&mut connection, &resumed, &setup, false, turn);
                connection.session = session;
                Ok(connection)
            }
            Err(Unanswered::Refused(Refusal { code: ErrorCode::ResourceNotFound, .. })) => Err(self.lost(turn)),
            Err(unanswered) => {
                Err(Self::unanswered(&mut connection, unanswered, "could not resume this thread's session").await)
            }
        }
    }

    /// Takes what `opened`, the result of opening the session in `connection`, started as `setup` says, says it can
    /// be set to run on, which the thread runs on, and the models it offers, which are the user's choice from then on.
    /// Only a session `new`, not resumed, runs on the model a session runs on unless told, as T3 Code takes it.
    fn hear_opened(&self, connection: &mut Connection, opened: &RawValue, setup: &Setup, new: bool, turn: &mut Turn) {
        connection.config.hear_answer(opened);
        turn.settings(connection.config.settings());
        if !connection.config.models.is_empty() {
            let mut known = self.antigravity.models.lock().expect("the models are consistent");
            let default = if new {
                connection.config.model.clone()
            } else {
                known.as_ref().filter(|said| said.under == *setup).and_then(|said| said.default.clone())
            };
            *known = Some(Said { under: setup.clone(), models: connection.config.models.clone(), default });
        }
    }

    /// Why the turn failed when a call made before the message was sent went unanswered, in words for the user.
    async fn unanswered(connection: &mut Connection, unanswered: Unanswered, failed: &str) -> TurnFailed {
        TurnFailed(match unanswered {
            Unanswered::Refused(Refusal { code: ErrorCode::AuthRequired, .. }) => SIGN_IN.to_owned(),
            Unanswered::Refused(Refusal { message, .. }) => {
                format!("Antigravity {failed}, so this message was not sent. It said: {message}")
            }
            Unanswered::Stopped => connection.adapter.stopped(Some(NOT_SENT.to_owned())).await,
            Unanswered::Interrupted => INTERRUPTED.to_owned(),
            Unanswered::Late => format!(
                "Antigravity did not answer for {} seconds as it started, so Lithium stopped it, and this message \
                 was not sent.",
                ANSWER_WITHIN.as_secs()
            ),
        })
    }

    /// Forgets the thread's session, which Antigravity no longer has or cannot resume, so that the next message opens
    /// a new one.
    fn lost(&mut self, turn: &mut Turn) -> TurnFailed {
        self.session = None;
        turn.keep("");
        TurnFailed(LOST.to_owned())
    }

    /// Reports the turn that answers the prompt `prompt` until Antigravity answers it, which keeps `agy` for the
    /// next turn, or `agy` stops, passing on the user's interrupt and answers, and the messages they send into the
    /// turn, each as a prompt of its own, as T3 Code sends one, whose answer then ends the turn in place of the last's.
    /// Until then `agy` is this future's alone, so that dropping the future ends it.
    async fn follow(&mut self, mut connection: Connection, mut prompt: i64, turn: &mut Turn) -> Result<(), TurnFailed> {
        let mut translator = Translator::new(&connection.session);
        let mut natives = subagents::Natives::new(turn.subagents());
        let mut items = HashMap::new();
        let mut asked: HashMap<ItemId, Open> = HashMap::new();
        // The prompts a message sent into the turn took the place of, whose answers end nothing.
        let mut superseded = Vec::new();
        // Whether Antigravity has begun to answer, and so has taken the message.
        let mut taken = false;
        let mut interrupted = false;
        loop {
            let line = tokio::select! {
                line = connection.adapter.line() => line,
                action = turn.from_user() => {
                    match action {
                        FromUser::Interrupt if !interrupted => {
                            interrupted = true;
                            natives.stop();
                            let cancel = CancelNotification::new(connection.session.clone());
                            connection.adapter.send(&rpc::notify("session/cancel", cancel));
                            // As the protocol says a client cancelling a turn answers what it was asked.
                            for (_, open) in asked.drain() {
                                connection.adapter.send(&rpc::reply(open.request, cancelled()));
                            }
                        }
                        FromUser::Interrupt => {}
                        FromUser::Answer { request, answer } => {
                            if let Some(open) = asked.remove(&request) {
                                // As T3 Code answers it: allowing for the session is Antigravity's allowing always,
                                // which Antigravity keeps for the rest of the thread.
                                let option = match answer {
                                    Answer::Allow => open.allow_once,
                                    Answer::AllowForSession => open.allow_always.or(open.allow_once),
                                    Answer::Deny | Answer::DenyWith(_) => open.reject_once,
                                };
                                connection.adapter.send(&rpc::reply(open.request, chosen(option)));
                            }
                        }
                        // Antigravity asks the user no questions, so none is replied to.
                        FromUser::Reply { .. } => {}
                        FromUser::Steer(message) if connection.steers && !interrupted => {
                            if let Some(message) = turn.steer(message) {
                                apply(translator.steered(), turn, &mut items, &mut natives, &mut taken).await;
                                let attached = turn.attached(&message.attachments);
                                let blocks = attach::prompt(&message.text, &attached, connection.prompts).await?;
                                let (id, line) = connection
                                    .calls
                                    .call("session/prompt", PromptRequest::new(connection.session.clone(), blocks));
                                connection.adapter.send(&line);
                                superseded.push(std::mem::replace(&mut prompt, id));
                            }
                        }
                        // One this `agy` would not take into the turn waits for a turn of its own.
                        FromUser::Steer(_) => {}
                    }
                    continue;
                }
            };
            let line = match line {
                Ok(Some(line)) => line,
                Ok(None) | Err(_) => {
                    return Err(TurnFailed(connection.adapter.stopped(Some(STOPPED.to_owned())).await));
                }
            };
            match connection.calls.read(&line) {
                Ok(Incoming::Answer { id, outcome, .. }) if id == prompt => {
                    for (_, open) in asked {
                        eprintln!(
                            "lithiumd: answered as cancelled a permission request still open as Antigravity's turn ended"
                        );
                        connection.adapter.send(&rpc::reply(open.request, cancelled()));
                    }
                    let ended = match outcome {
                        Ok(result) => translate::turn_ended(&result).map_err(|why| {
                            if why == translate::UNKNOWN_REASON {
                                eprintln!("lithiumd: Antigravity ended a turn for a reason Lithium does not know");
                            }
                            TurnFailed(why.to_owned())
                        }),
                        // Before anything of the turn, the session is gone, so the next message opens another in a new
                        // `agy`. After, the protocol's use of the code for other resources leaves it an ordinary failure.
                        Err(Refusal { code: ErrorCode::ResourceNotFound, .. }) if !taken => return Err(self.lost(turn)),
                        // Whether this `agy` would see a sign-in made since in another, the protocol does not say, so
                        // the next message goes to a new one, which reads the sign-in as it starts.
                        Err(Refusal { code: ErrorCode::AuthRequired, .. }) => {
                            return Err(TurnFailed(if taken { SIGNED_OUT_PARTWAY } else { SIGN_IN }.to_owned()));
                        }
                        Err(Refusal { message, .. }) if taken => {
                            Err(TurnFailed(format!("{PARTWAY} It said: {message}")))
                        }
                        Err(Refusal { message, .. }) => Err(TurnFailed(format!("Antigravity failed: {message}"))),
                    };
                    self.connection = Some(connection);
                    // What streamed of a turn that did not end well never finished, and fails with it.
                    if ended.is_ok() {
                        apply(translator.end(), turn, &mut items, &mut natives, &mut taken).await;
                    }
                    match &ended {
                        Ok(()) => natives.end(TaskStatus::Completed, ""),
                        Err(TurnFailed(why)) => natives.end(TaskStatus::Failed, why),
                    }
                    return ended;
                }
                Ok(Incoming::Notification { method, params }) if method == "session/update" => {
                    connection.hear_update(params.as_deref());
                    turn.settings(connection.config.settings());
                    apply(translator.update(params.as_deref()), turn, &mut items, &mut natives, &mut taken).await;
                }
                Ok(Incoming::Notification { .. }) => {
                    eprintln!("lithiumd: skipped a notification from Antigravity of a method Lithium does not know");
                }
                Ok(Incoming::Request { id, method, params }) if method == "session/request_permission" => {
                    let request = match translator.permission(params.as_deref()) {
                        Ok(request) => request,
                        Err(what) => {
                            eprintln!("lithiumd: answered as cancelled {what} from Antigravity");
                            connection.adapter.send(&rpc::reply(id, cancelled()));
                            continue;
                        }
                    };
                    taken = true;
                    turn.taken_up();
                    if !interrupted
                        && translate::allowed_unasked(turn.selection().mode, request.kind.as_deref(), request.ours)
                    {
                        connection.adapter.send(&rpc::reply(id, chosen(request.allow_once)));
                        continue;
                    }
                    let call = request.call.and_then(|call| items.get(&call));
                    let takes = Takes { session: request.allow_always.is_some(), words: false };
                    let item = turn.ask(&request.text, call, Some(&request.detail), takes).await;
                    if interrupted {
                        connection.adapter.send(&rpc::reply(id, cancelled()));
                    } else {
                        let translate::Asked { allow_once, allow_always, reject_once, .. } = request;
                        asked.insert(item.id(), Open { request: id, allow_once, allow_always, reject_once });
                    }
                }
                Ok(Incoming::Request { id, .. }) => {
                    eprintln!("lithiumd: refused a request of Antigravity's for a method Lithium does not serve");
                    connection.adapter.send(&rpc::refuse(id));
                }
                Ok(Incoming::Answer { id, .. }) if superseded.contains(&id) => {}
                Ok(Incoming::Answer { .. } | Incoming::Stray) => {
                    eprintln!("lithiumd: skipped an answer from Antigravity to no call Lithium awaits");
                }
                Err(Unreadable) => {
                    eprintln!("lithiumd: skipped a line from Antigravity that is not a JSON-RPC message");
                }
            }
        }
    }
}

/// Makes the changes to the turn that `steps` call for, telling `natives` of the subagents they say of, and noting in
/// `taken` whether any answers the message, which takes it up.
async fn apply(
    steps: Vec<Step>,
    turn: &mut Turn,
    items: &mut HashMap<Key, OpenItem>,
    natives: &mut subagents::Natives,
    taken: &mut bool,
) {
    for step in steps {
        if step.answers() {
            *taken = true;
            turn.taken_up();
        }
        match step {
            Step::Start { key, kind, text } => {
                items.insert(key, turn.start_item(kind, &text));
            }
            Step::Append { key, text } => {
                if let Some(item) = items.get(&key) {
                    turn.append(item, &text);
                }
            }
            Step::Input { key, given } => {
                if let Some(item) = items.get(&key) {
                    turn.give_input(item, given).await;
                }
            }
            Step::Complete { key } => {
                if let Some(item) = items.remove(&key) {
                    turn.complete(item);
                }
            }
            Step::Fail { key } => {
                if let Some(item) = items.remove(&key) {
                    turn.fail(item);
                }
            }
            Step::Attach { key, media_type, content } => {
                if let Some(item) = items.get(&key)
                    && let Err(error) = turn.attach(item, &media_type, content).await
                {
                    let missing = format!("The daemon could not keep this {media_type}: {error}");
                    let _ = turn.attach(item, "text/plain", missing.into_bytes()).await;
                }
            }
            Step::Skipped(what) => eprintln!("lithiumd: skipped {what} from Antigravity"),
            Step::Context(context) => turn.context(context),
            Step::Launched { call, launch } => natives.start(call, launch),
            Step::LaunchFailed { call, why } => natives.failed(&call, why),
        }
    }
}

impl Agent for AntigravityAgent {
    /// Antigravity tells of the limits on its plan only as `agy usage` is asked, outside any turn.
    fn hears_limits(&self) -> bool {
        self.antigravity.usage.is_some()
    }

    fn ended(&self, thread: ThreadId) -> EndedFuture {
        let groups = self.antigravity.groups.clone();
        Box::pin(async move { groups.end_all_of(thread).await })
    }

    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            // Antigravity starts no turn by itself, so the thread never hands it one.
            let Start::Message(text) = start else {
                return Ok(());
            };
            let (connection, prompt) = self.deliver(text, turn).await?;
            self.follow(connection, prompt, turn).await
        })
    }

    /// Antigravity starts no turn by itself, so this never returns. It reads the kept `agy` between turns, which
    /// writes what was sent to it, such as the answer to a request still open as the last turn ended, answers what
    /// it asks as no turn can, and lets it go once its output ends. Dropped, it loses nothing.
    fn wake(&mut self) -> WakeFuture<'_> {
        Box::pin(async move {
            loop {
                let Some(connection) = &mut self.connection else {
                    return std::future::pending().await;
                };
                match connection.adapter.line().await {
                    Ok(Some(line)) => {
                        let incoming = connection.calls.read(&line);
                        connection.unasked(incoming);
                    }
                    Ok(None) | Err(_) => self.connection = None,
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{Started, answered_within, ended, items, started};
    use crate::child::tests::{LONGER_THAN_THE_PIPE, Script, deaf_after, playing};
    use crate::thread::Sent;
    use lithium_protocol::ItemKind::{self, Failure, Interruption, UserMessage};
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// `agy`'s answer to `initialize`, the first call, agreeing on version 1 of the protocol.
    const INITIALIZED: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"protocolVersion\":1}}\n";

    /// `agy`'s answer to `session/new`, the second call, opening the session "session".
    const OPENED: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"sessionId\":\"session\"}}\n";

    /// `agy`'s answer to `session/prompt`, the third call, ending the turn as it should.
    const ENDED: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"stopReason\":\"end_turn\"}}\n";

    /// An Antigravity whose one `agy` plays `script`, as [`playing`] says, noting in `sent` the lines it is sent, and
    /// counting in `let_go` each the daemon lets go.
    fn agy(script: Script, sent: &Arc<Mutex<Vec<Vec<String>>>>, let_go: &Arc<AtomicUsize>) -> AntigravityAgent {
        let launch = playing("Antigravity's agy", vec![script], Arc::clone(sent), Arc::clone(let_go));
        Antigravity::new(move |_| launch()).agent(Path::new("/"), None)
    }

    /// The conversation once the message "First" has been answered, which must be within twice the time an answer
    /// owed has, and how long that took, noting in `sent` the lines `agy` was sent.
    async fn answered_noting(
        script: Script,
        sent: &Arc<Mutex<Vec<Vec<String>>>>,
    ) -> (Vec<(ItemKind, String)>, Duration) {
        let agent = agy(script, sent, &Arc::default());
        answered_within(Box::new(agent), ANSWER_WITHIN * 2).await.expect("the turn never ended")
    }

    /// `agy` owes at once the answer to each call made before the prompt, so one that has not come once it is due will
    /// not come: the turn ends then, without waiting on the user, saying the message was not sent, and `agy` is let go.
    #[tokio::test(start_paused = true)]
    async fn an_answer_agy_owes_that_has_not_come_when_due_ends_the_turn_before_the_message_is_sent() {
        let let_go = Arc::default();
        let agent = agy(Script { writes: vec![INITIALIZED.to_vec()], closing: false }, &Arc::default(), &let_go);

        let conversation = answered_within(Box::new(agent), ANSWER_WITHIN * 2).await;

        let (items, took) = conversation.expect("the turn never ended");
        let why = "Antigravity did not answer for 60 seconds as it started, so Lithium stopped it, and this message \
                   was not sent.";
        let expected = [(UserMessage, "First".to_owned()), (Failure, why.to_owned())];
        assert_eq!((items, took), (expected.to_vec(), ANSWER_WITHIN));
        let counted = async {
            while let_go.load(Ordering::SeqCst) < 1 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(1), counted).await.expect("agy was not let go");
    }

    /// Antigravity can be chosen on a daemon that has just started, before any thread of it has run: it lists the
    /// models a session opened only to ask offers, which is sent no prompt.
    #[tokio::test(start_paused = true)]
    async fn before_any_thread_has_run_it_lists_the_models_a_session_opened_to_ask_offers() {
        let model = |id: &str| json!({"value": id, "name": id.to_uppercase()});
        let options = [json!({
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": "one",
            "options": [model("one"), model("two")],
        })];
        let result = json!({"sessionId": "asked", "configOptions": options});
        let opened = format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "result": result}));
        let sent = Arc::default();
        let script = Script { writes: vec![INITIALIZED.to_vec(), opened.into_bytes()], closing: false };
        let launch = playing("Antigravity's agy", vec![script], Arc::clone(&sent), Arc::default());

        let listed = Antigravity::new(move |_| launch()).lister()().await;

        let ModelList::Listed { models, default, .. } = &listed else { panic!("{listed:?}") };
        let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!((ids, default.as_deref()), (vec!["one", "two"], Some("one")));
        let sent = sent.lock().unwrap();
        assert!(sent[0].iter().all(|line| !line.contains("session/prompt")), "{sent:?}");
    }

    /// An Antigravity whose `agy` answers its first calls with `writes` and then reads nothing more, as [`deaf_after`]
    /// says, counting in `let_go` each the daemon lets go.
    fn deaf(writes: Vec<Vec<u8>>, let_go: &Arc<AtomicUsize>) -> AntigravityAgent {
        let launch = deaf_after("Antigravity's agy", writes, Arc::clone(let_go));
        Antigravity::new(move |_| launch()).agent(Path::new("/"), None)
    }

    /// Returns once `let_go` counts one, or fails the test if it has not within a second.
    async fn let_go_of(let_go: &AtomicUsize) {
        let counted = async {
            while let_go.load(Ordering::SeqCst) < 1 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(1), counted).await.expect("agy was not let go");
    }

    /// The user can interrupt a turn while its message is still being written to `agy`, and the turn ends at once:
    /// `agy` has not read all of the message, so it has no turn to cancel, and it is let go.
    #[tokio::test(start_paused = true)]
    async fn an_interrupt_while_the_message_is_written_ends_the_turn_at_once() {
        let let_go = Arc::default();
        let agent = deaf(vec![INITIALIZED.to_vec(), OPENED.to_vec()], &let_go);
        let Started { _directory, thread, mut events, .. } = started(Box::new(agent));

        thread.send(Sent::typed(LONGER_THAN_THE_PIPE.to_owned())).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        thread.interrupt(lithium_protocol::ItemId(0));
        let in_time = tokio::time::timeout(Duration::from_secs(1), ended(&mut events)).await;

        assert!(in_time.is_ok(), "the interrupt did not end the turn");
        let_go_of(&let_go).await;
        let expected = [(UserMessage, LONGER_THAN_THE_PIPE), (Interruption, "You interrupted this turn.")];
        assert_eq!(items(&thread), expected.map(|(kind, text)| (kind, text.to_owned())));
    }

    /// The Agent Client Protocol's ids include `null`: a request with that id is a request, which Lithium answers by
    /// it, refusing what it does not serve, and an error with that id answers a request whose id could not be read,
    /// which is none Lithium made, since it numbers every call, so it is passed over, and the call's answer is
    /// still awaited.
    #[tokio::test(start_paused = true)]
    async fn a_null_id_from_agy_names_a_request_answered_by_it_or_an_error_answering_no_call() {
        let asked = br#"{"jsonrpc":"2.0","id":null,"method":"fs/read_text_file","params":{"path":"/x"}}"#;
        let failed = br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}"#;
        let first = [asked.as_slice(), b"\n", failed.as_slice(), b"\n", INITIALIZED].concat();
        let sent = Arc::default();

        let (items, took) =
            answered_noting(Script { writes: vec![first, OPENED.to_vec(), ENDED.to_vec()], closing: false }, &sent)
                .await;

        assert_eq!(items, [(UserMessage, "First".to_owned())]);
        assert!(took < ANSWER_WITHIN, "{took:?}");
        let refused = json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32601, "message": "Method not found"}});
        let sent: Vec<Value> = sent.lock().unwrap()[0].iter().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert!(sent.contains(&refused), "{sent:?}");
    }
}
