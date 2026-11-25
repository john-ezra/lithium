mod link;
mod screen;

use link::Link;
use nullcode_protocol::local_socket_path;
use opentui::prelude::*;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("nullcode: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    // The interface owns the runtime and enters it, so the app's own tasks run on it too.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    let _entered = runtime.enter();
    // Connecting before the app takes the terminal leaves any failure readable in the shell.
    let link = runtime.block_on(Link::connect(&local_socket_path()))?;

    let app = App::new(AppOptions::default().with_title("Null Code"))?;
    let (thread, outbox) = link.start(app.proxy());
    screen::build(&app, thread, move |message| {
        // A closed outbox means the link is gone, and the screen already says so.
        let _ = outbox.send(message);
    });
    app.run()?;
    Ok(())
}
