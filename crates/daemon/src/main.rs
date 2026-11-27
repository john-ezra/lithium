use nullcode_protocol::{local_socket_path, log_panics_by_place_only};
use nullcoded::{Agents, Antigravity, Claude, Codex, LocalSocket, Store, TestAgent, serve, state_directory};
use std::process::ExitCode;
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};

/// The longest a daemon that is stopping waits for its agents to end what they started. Each ending is bounded on its
/// own, well within this; this bounds whatever no one foresaw.
const STOPPED_WITHIN: Duration = Duration::from_secs(10);

#[tokio::main]
async fn main() -> ExitCode {
    log_panics_by_place_only("nullcoded");
    let store = match state_directory().and_then(|directory| Ok((Store::open(&directory)?, directory))) {
        Ok((store, directory)) => {
            eprintln!("nullcoded: keeping state in {}", directory.display());
            store
        }
        Err(error) => {
            eprintln!("nullcoded: cannot open the state directory: {error}");
            return ExitCode::FAILURE;
        }
    };
    let path = local_socket_path();
    let socket = match LocalSocket::bind(&path) {
        Ok(socket) => socket,
        Err(error) => {
            eprintln!("nullcoded: cannot listen at {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    eprintln!("nullcoded: listening at {}", path.display());
    let (Ok(mut interrupt), Ok(mut terminate)) = (signal(SignalKind::interrupt()), signal(SignalKind::terminate()))
    else {
        eprintln!("nullcoded: cannot watch for signals");
        return ExitCode::FAILURE;
    };
    let (claude, codex, antigravity) = (Claude::installed(), Codex::installed(), Antigravity::installed());
    tokio::select! {
        result = serve(socket, store.clone(), agents(&claude, &codex, &antigravity)) => {
            let Err(error) = result;
            eprintln!("nullcoded: cannot read the stored threads: {error}");
            return ExitCode::FAILURE;
        }
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
    // Stopping goes in this order: no new client, as serving ends; every thread's file written and synced to disk as
    // the store closes, after which nothing more is recorded; and only then the agents ended, so that a turn they are
    // cut off in reads back as cut off by the daemon stopping.
    store.close();
    let stopping = async { tokio::join!(claude.stop(), codex.stop(), antigravity.stop()) };
    if tokio::time::timeout(STOPPED_WITHIN, stopping).await.is_err() {
        claude.kill_now();
        codex.kill_now();
        antigravity.kill_now();
        eprintln!("nullcoded: stopped without waiting any longer for its agents to end what they started");
        // Returning would wait for the runtime's tasks, which are what has not ended.
        std::process::exit(1);
    }
    eprintln!("nullcoded: stopped");
    ExitCode::SUCCESS
}

/// The agents a client can start threads on, by name, the first also for a client that names none. Each provider is
/// registered here and nowhere else.
fn agents(claude: &Claude, codex: &Codex, antigravity: &Antigravity) -> Agents {
    let (claude, codex, antigravity) = (claude.clone(), codex.clone(), antigravity.clone());
    Agents::new()
        .register("claude", move |folder, session| Box::new(claude.agent(folder, session)))
        .register("codex", move |folder, conversation| Box::new(codex.agent(folder, conversation)))
        .register("antigravity", move |folder, session| Box::new(antigravity.agent(folder, session)))
        .register("test", |_, _| Box::new(TestAgent::default()))
}
