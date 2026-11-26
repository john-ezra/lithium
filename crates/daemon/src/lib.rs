//! The Null Code daemon. It serves a thread to clients over a local socket, speaking `nullcode-protocol`, and
//! answers the thread's messages through an [`Agent`].
//!
//! Every change to a thread goes through the thread's record, which applies it, appends it to the thread's file in
//! the [`Store`], and hands it to each connected client in the same step. Agents report their turns through a [`Turn`], so the daemon handles every agent the
//! same way.

mod agent;
mod connection;
mod socket;
mod store;
mod test_agent;
mod thread;

pub use agent::{Agent, OpenItem, Turn, TurnFuture};
pub use socket::LocalSocket;
pub use store::{LoadError, Store, state_directory};
pub use test_agent::{REPLY, TestAgent};

use std::convert::Infallible;
use std::io;
use std::sync::Arc;
use store::StoredThread;
use thread::Thread;

/// Serves one thread answered by `agent` to every client that connects to `socket`, until the future is dropped,
/// which closes the socket. The thread is the newest in `store` that `agent` answers, or a new one when there is
/// none; the error is the failure to start a new one. Must be polled inside a multi-threaded Tokio runtime.
pub async fn serve(socket: LocalSocket, store: Store, agent: Box<dyn Agent>) -> io::Result<Infallible> {
    let stored = match newest_thread_of(&store, agent.name())? {
        Some(stored) => stored,
        None => store.create(agent.name())?,
    };
    let thread = Arc::new(Thread::start(stored, store, agent));
    loop {
        match socket.accept().await {
            Ok(stream) => {
                let thread = thread.clone();
                tokio::spawn(async move {
                    if let Err(error) = connection::serve(stream, &thread).await {
                        eprintln!("nullcoded: a client connection failed: {error}");
                    }
                });
            }
            Err(error) => {
                eprintln!("nullcoded: accepting a client failed: {error}");
                // Such failures, like running out of file descriptors, last a while; do not spin on them.
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

/// The newest thread in `store` that the agent named `agent` answers. A thread file that cannot be read is reported
/// on stderr and passed over.
fn newest_thread_of(store: &Store, agent: &str) -> io::Result<Option<StoredThread>> {
    for id in store.thread_ids()?.into_iter().rev() {
        match store.load(id) {
            Ok(stored) if stored.thread.agent == agent => return Ok(Some(stored)),
            Ok(_) => {}
            Err(error) => eprintln!("nullcoded: {error}"),
        }
    }
    Ok(None)
}
