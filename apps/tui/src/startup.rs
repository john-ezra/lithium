//! Only a terminal opening the app starts a daemon. Piped commands only connect.

use lithium_client::link::Link;
use std::io::{self, IsTerminal};
use std::path::Path;
use tokio::runtime::Runtime;

pub fn connect(runtime: &Runtime, socket: &Path, on: Option<&str>) -> Result<Link, Box<dyn std::error::Error>> {
    if io::stdin().is_terminal() && io::stdout().is_terminal() {
        return Ok(lithium_client::startup::connect(runtime, &socket.into(), on)?);
    }
    Ok(match on {
        Some(on) => runtime.block_on(Link::connect_on(socket, on))?,
        None => runtime.block_on(Link::connect(socket))?,
    })
}
