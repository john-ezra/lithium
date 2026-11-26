use nullcode_protocol::local_socket_path;
use nullcoded::{Agents, Claude, LocalSocket, TestAgent, serve};
use std::process::ExitCode;
use tokio::signal::unix::{SignalKind, signal};

#[tokio::main]
async fn main() -> ExitCode {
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
    tokio::select! {
        never = serve(socket, agents()) => match never {},
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
    eprintln!("nullcoded: stopped");
    ExitCode::SUCCESS
}

/// The agents a client can start threads on, by name. Each provider is registered here and nowhere else.
fn agents() -> Agents {
    let claude = Claude::installed();
    Agents::new()
        .register("claude", move |folder| Box::new(claude.agent(folder)))
        .register("test", |_| Box::new(TestAgent::default()))
}
