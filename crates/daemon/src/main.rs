use nullcode_protocol::{local_socket_path, log_panics_by_place_only};
use nullcoded::{Agents, Antigravity, Claude, LocalSocket, Store, TestAgent, serve, state_directory};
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
    let (claude, antigravity) = (Claude::installed(), Antigravity::installed());
    tokio::select! {
        result = serve(socket, store.clone(), agents(&claude, &antigravity)) => {
            let Err(error) = result;
            eprintln!("nullcoded: cannot read the stored threads: {error}");
            return ExitCode::FAILURE;
        }
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
    // Stopping goes in this order: no new client, as serving ends; every thread file the daemon changed written and
    // synced to disk as the store closes, after which nothing more is recorded; and only then the agents ended, so
    // that a turn they are cut off in reads back as cut off by the daemon stopping.
    let saved = store.close();
    let stopping = async { tokio::join!(claude.stop(), antigravity.stop()) };
    if tokio::time::timeout(STOPPED_WITHIN, stopping).await.is_err() {
        claude.kill_now();
        antigravity.kill_now();
        eprintln!("nullcoded: stopped without waiting any longer for its agents to end what they started");
        // Returning would wait for the runtime's tasks, which are what has not ended.
        std::process::exit(1);
    }
    if !saved {
        // Which changes the disk lacks has been said already, a line for each thread's file.
        eprintln!("nullcoded: stopped before every change it made was on disk");
        return ExitCode::FAILURE;
    }
    eprintln!("nullcoded: stopped");
    ExitCode::SUCCESS
}

/// The agents a client can start threads on, by name, the first also for a client that names none. Each provider is
/// registered here and nowhere else.
fn agents(claude: &Claude, antigravity: &Antigravity) -> Agents {
    let (claude, antigravity) = (claude.clone(), antigravity.clone());
    Agents::new()
        .register("claude", move |folder, session| Box::new(claude.agent(folder, session)))
        .register("antigravity", move |folder, session| Box::new(antigravity.agent(folder, session)))
        .register("test", |_, _| Box::new(TestAgent::default()))
}
