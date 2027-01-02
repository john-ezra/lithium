//! A token is held only in the daemon's memory, as its hash, and lives exactly as long as what [`Bridge::issue`]
//! returns with it is held, which the program's process group holds until it has ended. Beyond the token, a connection
//! is checked only as every connection to the socket is, for being of the user's own account. Nothing here knows which
//! provider's program calls.

mod answer;
mod arguments;
mod background;
mod bridge;
mod browser;
mod capabilities;
mod delegate;
mod environments;
mod issues;
mod launch;
mod links;
mod mcp;
mod project_environment;
mod pull_requests;
mod queue;
mod schedule;
mod send;
mod target;
mod threads;
mod watching;
mod workflow;

pub use bridge::bridge;
pub(crate) use mcp::reading;

use crate::connection::{Lines, Writer};
use crate::daemon::Daemon;
use crate::delegation::{self, mode_name};
use crate::thread::Thread;
use lithium_protocol::tools::{TOOLS_VERSION, ToolsAnswer, ToolsHello, ToolsToken};
use lithium_protocol::{Selection, SendId, ThreadId, WORKFLOW_AGENT};
use mcp::{Failure, NOT_ACTIVE, StartedBy};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use target::Target;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinSet;

#[derive(Clone, Default)]
pub struct Tools {
    grants: Arc<Mutex<HashMap<[u8; 32], ThreadId>>>,
    launches: Arc<Mutex<HashMap<(ThreadId, String), Launch>>>,
}

#[derive(Clone, Copy)]
struct Launch {
    start: SendId,
    message: SendId,
}

impl Tools {
    fn grants(&self) -> MutexGuard<'_, HashMap<[u8; 32], ThreadId>> {
        self.grants.lock().expect("the tools' grants are consistent")
    }

    /// A call made again with the same `key` while the daemon runs reuses the first call's ids, so that it finds the
    /// thread it started.
    fn launch(&self, caller: ThreadId, key: Option<String>) -> io::Result<Launch> {
        let new = || Ok(Launch { start: SendId::new()?, message: SendId::new()? });
        let Some(key) = key else { return new() };
        let mut launches = self.launches.lock().expect("the tools' launches are consistent");
        if let Some(launch) = launches.get(&(caller, key.clone())) {
            return Ok(*launch);
        }
        let launch = new()?;
        launches.insert((caller, key), launch);
        Ok(launch)
    }

    fn issue(&self, thread: ThreadId) -> io::Result<(ToolsToken, ToolToken)> {
        let token = ToolsToken::new()?;
        let key = key(&token);
        self.grants().insert(key, thread);
        Ok((token, ToolToken { tools: self.clone(), key }))
    }

    fn thread(&self, key: &[u8; 32]) -> Option<ThreadId> {
        self.grants().get(key).copied()
    }
}

/// Its SHA-256 hash, so that the daemon's memory holds no token it could give away.
fn key(token: &ToolsToken) -> [u8; 32] {
    Sha256::digest(token.bytes()).into()
}

/// The token is revoked as this is dropped.
pub(crate) struct ToolToken {
    tools: Tools,
    key: [u8; 32],
}

impl Drop for ToolToken {
    fn drop(&mut self) {
        self.tools.grants().remove(&self.key);
    }
}

#[derive(Clone)]
pub struct Bridge {
    tools: Tools,
    program: String,
    socket: String,
}

impl Bridge {
    /// Both must be valid UTF-8, as a provider's program takes them, and `socket` absolute, as the program runs in a
    /// thread's folder.
    pub fn new(tools: Tools, program: PathBuf, socket: PathBuf) -> io::Result<Self> {
        if !socket.is_absolute() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the socket's path is not absolute"));
        }
        let text = |path: PathBuf, what: &str| {
            path.into_os_string().into_string().map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, what))
        };
        let program = text(program, "the bridge's path is not UTF-8")?;
        let socket = text(socket, "the socket's path is not UTF-8")?;
        Ok(Self { tools, program, socket })
    }

    pub(crate) fn issue(&self, thread: ThreadId) -> io::Result<(Server, ToolToken)> {
        let (token, issued) = self.tools.issue(thread)?;
        let env = vec![(SOCKET, self.socket.clone()), (TOKEN, token.to_string())];
        Ok((Server { command: self.program.clone(), args: vec![MODE], env }, issued))
    }
}

pub const MODE: &str = "tools";

const SOCKET: &str = "LITHIUM_SOCKET";
const TOKEN: &str = "LITHIUM_TOOLS";

pub(crate) struct Server {
    pub command: String,
    pub args: Vec<&'static str>,
    pub env: Vec<(&'static str, String)>,
}

/// The connection is refused, having read nothing more, unless the hello is of this version and its token is live.
pub(crate) async fn serve<R, W>(
    hello: ToolsHello,
    mut lines: Lines<R>,
    mut writer: Writer<W>,
    daemon: &Arc<Daemon>,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let key = hello.token.filter(|_| hello.tools == TOOLS_VERSION).map(|token| key(&token));
    let Some((key, thread)) = key.and_then(|key| Some((key, daemon.agents().tools().thread(&key)?))) else {
        return writer.send(&ToolsAnswer::current(false)).await;
    };
    writer.send(&ToolsAnswer::current(true)).await?;
    let caller = Caller { daemon: daemon.clone(), thread };
    let served = daemon.served(thread);
    let started = match served.as_ref().and_then(|served| served.thread.delegated_from()) {
        // No thread here started the agent of a workflow that runs on another machine.
        None if served.is_some_and(|served| served.origin.for_workflow) => StartedBy::Workflow,
        None => StartedBy::User,
        Some(from) => match daemon.thread(from.thread) {
            Some(parent) if parent.runs_on().0 == WORKFLOW_AGENT => StartedBy::Workflow,
            _ => StartedBy::Agent,
        },
    };
    // Each call answered once it is done, so that one that waits holds up no other.
    let mut calls: JoinSet<Value> = JoinSet::new();
    // Whether the program was last told of Linear's tools, once it has asked for the list. One that asks again when
    // told the list changed follows its project's teams; one that does not keeps the list it started with until the
    // thread's agent next starts it.
    let mut told: Option<bool> = None;
    // Linear's changes are among the group's, the rest of which change nothing here.
    let mut changes = daemon.machines.follow();
    loop {
        tokio::select! {
            Some(answered) = calls.join_next() => {
                if let Ok(answer) = answered {
                    writer.send(&answer).await?;
                }
            }
            Ok(()) = changes.changed() => {
                if let Some(before) = told
                    && issues::tracked(&caller).await != before
                {
                    told = Some(!before);
                    writer.send(&mcp::list_changed()).await?;
                }
            }
            line = lines.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                if daemon.agents().tools().thread(&key).is_none() {
                    return Ok(());
                }
                match mcp::read(&line, started) {
                    mcp::Incoming::Answer(answer) => writer.send(&answer).await?,
                    mcp::Incoming::List(id) => {
                        let linear = issues::tracked(&caller).await;
                        told = Some(linear);
                        writer.send(&mcp::list(&id, started, linear)).await?;
                    }
                    mcp::Incoming::Call { id, tool, arguments } => {
                        calls.spawn(mcp::call(caller.clone(), id, tool, arguments));
                    }
                    mcp::Incoming::Nothing => {}
                }
            }
        }
    }
}

#[derive(Clone)]
struct Caller {
    daemon: Arc<Daemon>,
    thread: ThreadId,
}

impl Caller {
    fn own(&self) -> Result<Arc<Thread>, Failure> {
        self.daemon.thread(self.thread).ok_or_else(Self::gone)
    }

    fn gone() -> Failure {
        Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() }
    }

    fn held(&self) -> Result<Selection, Failure> {
        Ok(self.own()?.selection().unwrap_or_default())
    }

    fn thread(&self, id: ThreadId) -> Result<Arc<Thread>, Failure> {
        let not_found = || Failure { code: "thread_not_found", message: format!("Lithium has no thread {}.", id.0) };
        self.daemon.thread(id).ok_or_else(not_found)
    }

    fn acting_on(&self, id: ThreadId) -> Result<Arc<Thread>, Failure> {
        let thread = self.thread(id)?;
        self.within(&format!("thread {}", id.0), thread.selection())?;
        Ok(thread)
    }

    /// The thread `id` names on this machine, or on the one `machine` names.
    async fn target(&self, id: ThreadId, machine: Option<&str>) -> Result<Target, Failure> {
        Target::of(self, id, machine).await
    }

    /// As [`Self::target`], for a call that changes the thread, which the same rule holds for on either machine. A
    /// message waiting there with modes of its own is what the thread runs in next, so the rule holds for it too.
    async fn acting_at(&self, id: ThreadId, machine: Option<&str>) -> Result<Target, Failure> {
        let target = self.target(id, machine).await?;
        let named = target.named();
        let (runs_in, next) = target.glance(|thread| {
            let next: Vec<Selection> = thread.waiting.iter().filter_map(|message| message.selection.clone()).collect();
            (thread.selection.clone(), next)
        })?;
        self.within(&named, runs_in)?;
        for waiting in next {
            self.within(&format!("a message waiting in {named}"), Some(waiting))?;
        }
        Ok(target)
    }

    /// An agent acts only on a thread whose modes are within its own.
    fn within(&self, named: &str, target: Option<Selection>) -> Result<(), Failure> {
        let (held, target) = (self.held()?, target.unwrap_or_default());
        let Err(refusal) = delegation::within(&held, target.mode, target.plan) else { return Ok(()) };
        let message = format!(
            "Nothing was done: {named} runs in {}{}, broader than this thread's {}{}. The user can act on it directly.",
            mode_name(target.mode),
            if target.plan { " with plan" } else { "" },
            mode_name(held.mode),
            if held.plan { " with plan" } else { "" },
        );
        Err(Failure { code: refusal.code, message })
    }
}
