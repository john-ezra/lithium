//! A pipe opened to wait as it is read takes no write while a read waits, so Windows reads and writes it without
//! waiting, on a runtime of its own.

use super::{REFUSED, SOCKET, TOKEN, UNREACHED, failed};
use lithium_protocol::tools::{ToolsAnswer, ToolsHello};
use lithium_protocol::{decode, encode};
use std::process::ExitCode;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

pub fn bridge() -> ExitCode {
    match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime.block_on(bridged()),
        Err(_) => failed(UNREACHED),
    }
}

async fn bridged() -> ExitCode {
    let Some(socket) = std::env::var_os(SOCKET).filter(|socket| !socket.is_empty()) else {
        return failed(UNREACHED);
    };
    // A token that is no token is sent as none, which the daemon refuses as it does any wrong one.
    let token = std::env::var(TOKEN).ok().and_then(|token| token.parse().ok());
    let Ok(pipe) = lithium_local::connect_bridge(socket.as_ref()).await else {
        return failed(UNREACHED);
    };
    let (reading, mut writing) = lithium_local::split(pipe);
    let mut reading = BufReader::new(reading);
    let mut line = String::new();
    // The daemon's hello, which is of the thread protocol, and so not read.
    if !matches!(reading.read_line(&mut line).await, Ok(read) if read > 0) {
        return failed(UNREACHED);
    }
    if writing.write_all(&encode(&ToolsHello::current(token))).await.is_err() {
        return failed(UNREACHED);
    }
    line.clear();
    let answered = reading.read_line(&mut line).await.ok().and_then(|_| decode::<ToolsAnswer>(&line).ok());
    if !answered.is_some_and(|answer| answer.accepts()) {
        return failed(REFUSED);
    }
    // A pipe has no half to close, so the bridge ends as either side does.
    let (mut input, mut output) = (tokio::io::stdin(), tokio::io::stdout());
    tokio::select! {
        _ = relayed(&mut input, &mut writing) => {}
        _ = relayed(&mut reading, &mut output) => {}
    }
    ExitCode::SUCCESS
}

/// Flushes after each read, so that no message waits in `to`.
async fn relayed(from: &mut (impl AsyncRead + Unpin), to: &mut (impl AsyncWrite + Unpin)) -> std::io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let read = from.read(&mut buffer).await?;
        if read == 0 {
            return Ok(());
        }
        to.write_all(&buffer[..read]).await?;
        to.flush().await?;
    }
}
