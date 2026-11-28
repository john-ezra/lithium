//! The tools the daemon serves its agents' programs, so that an agent can act on the daemon, as by delegating a task
//! to another agent. A provider's program starts the daemon's bridge, `nullcoded tools`, as one of its tool servers,
//! with the socket and a [`ToolsToken`] in its environment; the bridge opens a tools connection to the daemon's
//! socket, as [`nullcode_protocol::tools`] says, and passes the Model Context Protocol through it unchanged, which
//! this module speaks.
//!
//! A token is made each time an agent starts a program of a thread's, and is held only in the daemon's memory, and
//! there only as its hash. It names the thread, and lives exactly as long as what [`Bridge::issue`] returns with it is
//! held, which a program's process group holds until it has ended: then the token is refused, and a connection opened
//! with it is let go at the next line it sends. Beyond the token, a connection is checked only as every connection to
//! the socket is, for being of the user's own account, and read only as a client's is.
//!
//! Each call of a tool that acts is checked as it starts for a turn of the calling thread that runs, one the agent
//! began by itself included, and refused in words for the program otherwise; one that outlives its turn is still
//! answered. A tool that only reads is answered whether or not a turn runs. Nothing
//! here knows which provider's program calls.

mod bridge;
mod capabilities;
mod delegate;
mod links;
mod mcp;
mod pull_requests;
mod schedule;
mod send;
mod watching;

pub use bridge::bridge;
pub(crate) use mcp::serves;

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
use tokio::task::JoinSet;

/// The tokens the daemon has issued that are still live, each by its hash, with the thread it was issued for.
#[derive(Clone, Default)]
pub struct Tools(Arc<Mutex<HashMap<[u8; 32], ThreadId>>>);

impl Tools {
    fn grants(&self) -> MutexGuard<'_, HashMap<[u8; 32], ThreadId>> {
        self.0.lock().expect("the tools' grants are consistent")
    }

    /// A new token for the program of `thread` about to start, live for as long as the [`Issued`] is held.
    fn issue(&self, thread: ThreadId) -> io::Result<(ToolsToken, Issued)> {
        let token = ToolsToken::new()?;
        let key = key(&token);
        self.grants().insert(key, thread);
        Ok((token, Issued { tools: self.clone(), key }))
    }

    /// The thread the token whose hash is `key` was issued for, if it is live.
    fn thread(&self, key: &[u8; 32]) -> Option<ThreadId> {
        self.grants().get(key).copied()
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
    let key = hello.token.filter(|_| hello.tools == TOOLS_VERSION).map(|token| key(&token));
    let Some((key, thread)) = key.and_then(|key| Some((key, daemon.tools().thread(&key)?))) else {
        return writer.send(&ToolsAnswer::current(false)).await;
    };
    writer.send(&ToolsAnswer::current(true)).await?;
    let caller = Caller { daemon: daemon.clone(), thread };
    let child = daemon.thread(thread).is_some_and(|thread| thread.delegated_from().is_some());
    // Each call answered once it is done, so that one that waits holds up no other.
    let mut calls: JoinSet<Value> = JoinSet::new();
    loop {
        tokio::select! {
            Some(answered) = calls.join_next() => {
                if let Ok(answer) = answered {
                    writer.send(&answer).await?;
                }
            }
            line = lines.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                if daemon.tools().thread(&key).is_none() {
                    return Ok(());
                }
                match mcp::read(&line, child) {
                    mcp::Incoming::Answer(answer) => writer.send(&answer).await?,
                    mcp::Incoming::Call { id, tool, arguments } => {
                        calls.spawn(mcp::call(caller.clone(), id, tool, arguments));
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
