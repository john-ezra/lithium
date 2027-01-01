//! Every change to a thread goes through the thread's record, which applies it, appends it to the thread's file in the
//! [`Store`], and hands it to each connected client in the same step, so a daemon that stops comes back with every
//! thread. Agents report their turns through a [`Turn`], so the daemon never asks which agent it holds.

mod account;
mod accounts;
mod adding;
mod agent;
mod agents;
mod antigravity;
mod attachments;
mod awake;
mod browse;
mod checkpoint;
mod child;
mod claude;
mod codex;
mod connection;
mod daemon;
mod delegation;
mod doctor;
mod files;
mod git;
mod git_actions;
mod github;
mod goal;
mod guidance;
mod handoff;
mod head;
mod jsonrpc;
mod limits;
mod linear;
mod local_daemon;
mod machines;
mod naming;
mod projects;
#[cfg(unix)]
mod provider_preferences;
mod proxies;
mod pull_requests;
mod remembered;
mod rereads;
mod schedules;
mod scratch;
mod search;
mod secrets;
mod service;
mod setup;
mod skills;
mod store;
mod subagents;
mod sync;
mod tailscale;
mod terminal;
mod test_agent;
mod thread;
mod tools;
mod uninstall;
mod usage;
mod viewer;
mod watch;
mod workflows;
mod writer;

pub use accounts::{LaunchSetup, Provider, ProviderParts, Setup, StandardSpeed};
pub use agent::{
    Agent, Background, Commander, CommandsFuture, Constructor, Conversation, EndedFuture, Fork, FromUser, GoesOn,
    ItemInput, ListFuture, Lister, NotRewound, OpenItem, RewindFuture, Turn, TurnFailed, TurnFuture, TurnStart,
    WakeFuture, end_on_panics_outside_agents,
};
pub use agents::Agents;
pub use antigravity::{Antigravity, AntigravityAgent};
pub use attachments::Attached;
pub use child::Adapter;
pub use claude::{Claude, ClaudeAgent};
pub use codex::{Codex, CodexAgent};
pub use doctor::{COMMAND as DOCTOR_COMMAND, command as doctor};
pub use git::Git;
pub use git::SETTINGS as GIT_SETTINGS;
use git::private_files;
pub use lithium_local::LocalSocket;
pub use machines::{ListenAddress, listen_addresses, pair};
pub use service::{
    COMMAND as SERVICE_COMMAND, LOGIN, command as service, end_with_app, name_this_program_anew, restart_requested,
    start_if_enabled, stop_requested, take_login_environment,
};
pub use store::{Store, VERSION as THREAD_VERSION, read_thread};
pub use terminal::Terminals;
pub use test_agent::{REPLY, TestAgent};
pub(crate) use thread::private_prompt;
pub use tools::{Bridge, MODE as TOOLS_MODE, Tools, bridge};
pub use uninstall::{COMMAND as UNINSTALL_COMMAND, command as uninstall};
pub use writer::{WriteFn, WriteFuture, WriteInput, claude as claude_writer, codex as codex_writer};

use connection::Caller;
use daemon::Daemon;
use std::convert::Infallible;
use std::io;
use std::sync::Arc;

/// An embedded daemon can run without making power requests on its host.
pub enum SleepRequests {
    System,
    Disabled,
}

/// Runs until the future is dropped, which closes the socket. Other machines may reach it while the user's setting lets
/// them, or, until he has set it, while `listen` names any place; a port of 0 is one the system picks, and an empty
/// `listen` means this machine's Tailscale address. The error is the failure to list the stored threads. Must be polled
/// inside a multi-threaded Tokio runtime.
pub async fn serve(
    socket: LocalSocket,
    store: Store,
    agents: Agents,
    git: Git,
    terminals: Terminals,
    listen: Vec<ListenAddress>,
    sleep: SleepRequests,
) -> io::Result<Infallible> {
    let daemon = Arc::new(Daemon::open(store, agents, git, terminals)?);
    daemon.workflows().serve(&daemon);
    if let Err(error) = daemon.linear().upgrade(&daemon).await {
        eprintln!("lithiumd: upgrading Linear settings failed: {error}");
    }
    daemon.set_up_again();
    // Dropped with the future, which stops the scheduled tasks from running.
    let mut scheduling = tokio::task::JoinSet::new();
    scheduling.spawn(schedules::keep(daemon.clone()));
    // Dropped with the future, which stops the listening and the exchanges with the other members of the group.
    let mut listening = tokio::task::JoinSet::new();
    // Held here, so that waiting for a link never ends for want of a listener.
    let (linked, mut links) = tokio::sync::mpsc::unbounded_channel();
    listening.spawn(daemon.machines.keep_listening(listen, linked.clone()));
    listening.spawn(daemon.machines.keep_exchanging());
    listening.spawn(daemon.machines.clone().watch_catalogue(Arc::downgrade(&daemon)));
    let mut watching = tokio::task::JoinSet::new();
    if matches!(sleep, SleepRequests::System) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        watching.spawn(awake::run(daemon.clone()));
    }
    watching.spawn(daemon.projects().clone().watch_folders());
    watching.spawn(daemon.machines.clone().watch_environments());
    watching.spawn(daemon.machines.clone().watch_native_skills());
    watching.spawn(watch::run(daemon.clone()));
    watching.spawn(sync::run(daemon.clone()));
    watching.spawn(limits::run(daemon.clone()));
    watching.spawn(agents::list_ahead(daemon.clone()));
    watching.spawn(proxies::run(daemon.clone()));
    watching.spawn(accounts::detect(daemon.clone()));
    if let Some(heard) = daemon.take_subagents() {
        watching.spawn(subagents::run(daemon.clone(), heard));
    }
    loop {
        tokio::select! {
            accepted = socket.accept() => match accepted {
                Ok(stream) => {
                    let daemon = daemon.clone();
                    client(async move { connection::serve(stream, &daemon, Caller::Local).await });
                }
                Err(error) => {
                    eprintln!("lithiumd: accepting a client failed: {error}");
                    // Such failures, like running out of file descriptors, last a while; do not spin on them.
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            },
            Some(channel) = links.recv() => {
                let daemon = daemon.clone();
                client(async move { channel.serve(&daemon).await });
            }
        }
    }
}

fn client(serving: impl Future<Output = io::Result<()>> + Send + 'static) {
    tokio::spawn(async move {
        if let Err(error) = serving.await {
            eprintln!("lithiumd: a client connection failed: {error}");
        }
    });
}
