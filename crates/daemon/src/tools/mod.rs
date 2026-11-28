//! The tools the daemon serves its agents' programs, so that an agent can act on the daemon, as by delegating a task
//! to another agent. A provider's program starts the daemon's bridge, `nullcoded tools`, as one of its tool servers,
//! with the socket and a [`ToolsToken`] in its environment; the bridge opens a tools connection to the daemon's
//! socket, as [`nullcode_protocol::tools`] says, and passes the Model Context Protocol through it unchanged, which
//! this module speaks.
//!
//! A token is made each time an agent starts a program of a thread's, and is held only in the daemon's memory, and
//! there only as its hash. It names the thread, and lives exactly as long as what [`Bridge::issue`] returns with it is
//! held, which a program's process group holds until it has ended: then the token is refused, and every connection
//! opened with it is let go, a call in flight unanswered. Beyond the token, a connection is checked only as every
//! connection to the socket is, for being of the user's own account.
//!
//! Each call is checked as it starts for a turn of the calling thread that runs, one the agent began by itself
//! included, and refused in words for the program otherwise; one that outlives its turn is still answered. Nothing
//! here knows which provider's program calls.

mod bridge;
mod capabilities;
mod mcp;

pub use bridge::bridge;

use crate::connection::{Lines, Writer};
use crate::daemon::Daemon;
use nullcode_protocol::ThreadId;
use nullcode_protocol::tools::{TOOLS_VERSION, ToolsAnswer, ToolsHello, ToolsToken};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio::task::{AbortHandle, JoinSet};

/// The longest line of a tools connection the daemon reads, its newline aside: far beyond any call of the daemon's
/// tools, the longest of which carries a task's text. A longer line ends the connection.
const LINE_MOST: usize = 1 << 20;

/// How many calls of one connection may be in flight at once. Beyond that the daemon reads no more of the connection
/// until one is answered.
const CALLS_IN_FLIGHT: usize = 16;

/// The tokens the daemon has issued that are still live, each by its hash.
#[derive(Clone, Default)]
pub struct Tools(Arc<Mutex<HashMap<[u8; 32], Grant>>>);

/// What a live token grants: calls for its thread, until it is revoked, which every connection opened with it hears.
struct Grant {
    thread: ThreadId,
    /// Dropped as the token is revoked, which every receiver hears.
    revoked: watch::Sender<()>,
}

impl Tools {
    fn grants(&self) -> MutexGuard<'_, HashMap<[u8; 32], Grant>> {
        self.0.lock().expect("the tools' grants are consistent")
    }

    /// A new token for the program of `thread` about to start, live for as long as the [`Issued`] is held.
    fn issue(&self, thread: ThreadId) -> io::Result<(ToolsToken, Issued)> {
        let token = ToolsToken::new()?;
        let key = key(&token);
        let (revoked, _) = watch::channel(());
        self.grants().insert(key, Grant { thread, revoked });
        Ok((token, Issued { tools: self.clone(), key }))
    }

    /// What `token` grants, if it is live.
    fn granted(&self, token: &ToolsToken) -> Option<Granted> {
        let grants = self.grants();
        let grant = grants.get(&key(token))?;
        Some(Granted { thread: grant.thread, revoked: grant.revoked.subscribe() })
    }
}

/// What a token is held by: its SHA-256 hash, so that the daemon's memory holds no token it could give away.
fn key(token: &ToolsToken) -> [u8; 32] {
    Sha256::digest(token.bytes()).into()
}

/// A token's life: it is revoked as this is dropped.
pub(crate) struct Issued {
    tools: Tools,
    key: [u8; 32],
}

impl Drop for Issued {
    fn drop(&mut self) {
        self.tools.grants().remove(&self.key);
    }
}

/// A live token, as a connection opened with it holds it.
struct Granted {
    thread: ThreadId,
    revoked: watch::Receiver<()>,
}

impl Granted {
    /// Returns once the token has been revoked.
    async fn revoked(&mut self) {
        while self.revoked.changed().await.is_ok() {}
    }
}

/// How an agent's program reaches the daemon's tools: the bridge, which is the daemon's own executable, `program`,
/// run in its tools mode, and the daemon's socket, at an absolute path.
#[derive(Clone)]
pub struct Bridge {
    tools: Tools,
    program: String,
    socket: String,
}

impl Bridge {
    /// The bridge to the `tools` of the daemon at `socket`, run from `program`, both of which must be valid UTF-8, as
    /// a provider's program takes them, and `socket` absolute, as the program runs in a thread's folder.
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

    /// The tool server for a program of `thread` about to start, with a new token, live for as long as the
    /// [`Issued`] is held.
    pub(crate) fn issue(&self, thread: ThreadId) -> io::Result<(Server, Issued)> {
        let (token, issued) = self.tools.issue(thread)?;
        let env = vec![(SOCKET, self.socket.clone()), (TOKEN, token.to_string())];
        Ok((Server { command: self.program.clone(), args: vec![MODE], env }, issued))
    }
}

/// The argument that has the daemon's executable run as the bridge.
pub const MODE: &str = "tools";

/// The bridge's environment: the daemon's socket, and the token.
const SOCKET: &str = "NULLCODE_SOCKET";
const TOKEN: &str = "NULLCODE_TOOLS";

/// A tool server as a provider's program is to start it: `command` with `args`, its environment holding `env` too.
pub(crate) struct Server {
    pub command: String,
    pub args: Vec<&'static str>,
    pub env: Vec<(&'static str, String)>,
}

/// Serves a tools connection, whose bridge opened it with `hello`, until either side closes it or its token is
/// revoked: refused, having read nothing more, unless the hello is of this version and its token is live.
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
    let granted = hello.token.filter(|_| hello.tools == TOOLS_VERSION).and_then(|token| daemon.tools().granted(&token));
    let Some(mut granted) = granted else {
        eprintln!("nullcoded: refused a tools connection whose token is not live");
        return writer.send(&ToolsAnswer::current(false)).await;
    };
    writer.send(&ToolsAnswer::current(true)).await?;
    let caller = Caller { daemon: daemon.clone(), thread: granted.thread };
    let mut calls: JoinSet<(mcp::Id, Value)> = JoinSet::new();
    let mut in_flight: HashMap<mcp::Id, AbortHandle> = HashMap::new();
    loop {
        tokio::select! {
            () = granted.revoked() => return Ok(()),
            Some(answered) = calls.join_next() => {
                // A call cancelled is not answered.
                if let Ok((id, answer)) = answered {
                    in_flight.remove(&id);
                    writer.send(&answer).await?;
                }
            }
            line = lines.next_line_within(LINE_MOST), if calls.len() < CALLS_IN_FLIGHT => {
                let Some(line) = line? else { return Ok(()) };
                match mcp::read(&line) {
                    mcp::Incoming::Answer(answer) => writer.send(&answer).await?,
                    mcp::Incoming::Call { id, tool, arguments } => {
                        let calling = mcp::call(caller.clone(), id.clone(), tool, arguments);
                        in_flight.insert(id, calls.spawn(calling));
                    }
                    mcp::Incoming::Cancelled(id) => {
                        if let Some(call) = in_flight.remove(&id) {
                            call.abort();
                        }
                    }
                    mcp::Incoming::Nothing => {}
                }
            }
        }
    }
}

/// The thread a call comes from, and the daemon that serves it.
#[derive(Clone)]
struct Caller {
    daemon: Arc<Daemon>,
    thread: ThreadId,
}
