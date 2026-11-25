//! The Null Code daemon. It serves a thread to clients over a local socket, speaking `nullcode-protocol`, and
//! answers the thread's messages through an [`Agent`].
//!
//! Every change to a thread goes through the thread's record, which applies it and hands it to each connected
//! client in the same step. Agents report their turns through a [`Turn`], so the daemon handles every agent the
//! same way.

mod agent;
mod connection;
mod socket;
mod test_agent;
mod thread;

pub use agent::{Agent, OpenItem, Turn, TurnFuture};
pub use socket::LocalSocket;
pub use test_agent::{REPLY, TestAgent};

use nullcode_protocol::ThreadId;
use std::convert::Infallible;
use std::sync::Arc;
use thread::Thread;

/// Serves one thread answered by `agent` to every client that connects to `socket`, until the future is dropped,
/// which closes the socket. Must be polled inside a multi-threaded Tokio runtime.
pub async fn serve(socket: LocalSocket, agent: Box<dyn Agent>) -> Infallible {
    let thread = Arc::new(Thread::start(ThreadId(1), agent));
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
