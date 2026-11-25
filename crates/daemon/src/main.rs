use nullcode_protocol::local_socket_path;
use nullcoded::{LocalSocket, TestAgent, serve};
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
        never = serve(socket, Box::new(TestAgent::default())) => match never {},
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
    eprintln!("nullcoded: stopped");
    ExitCode::SUCCESS
}
