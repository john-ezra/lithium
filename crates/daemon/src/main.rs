use nullcode_protocol::{local_socket_path, log_panics_by_place_only};
use nullcoded::{Agents, Claude, LocalSocket, Store, TestAgent, serve, state_directory};
use std::process::ExitCode;
use tokio::signal::unix::{SignalKind, signal};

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
    let claude = Claude::installed();
    tokio::select! {
        result = serve(socket, store.clone(), agents(&claude)) => {
            let Err(error) = result;
            eprintln!("nullcoded: cannot read the stored threads: {error}");
            return ExitCode::FAILURE;
        }
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
    store.close();
    claude.stop().await;
    eprintln!("nullcoded: stopped");
    ExitCode::SUCCESS
}

/// The agents a client can start threads on, by name, the first also for a client that names none. Each provider is
/// registered here and nowhere else.
fn agents(claude: &Claude) -> Agents {
    let claude = claude.clone();
    Agents::new()
        .register("claude", move |folder, session| Box::new(claude.agent(folder, session)))
        .register("test", |_, _| Box::new(TestAgent::default()))
}
