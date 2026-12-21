use std::io;
use tokio::signal::unix::{SignalKind, signal};

/// Ready once the daemon is interrupted or terminated. Fails if either cannot be watched.
pub(crate) fn asked() -> io::Result<impl Future<Output = ()>> {
    let (mut interrupt, mut terminate) = (signal(SignalKind::interrupt())?, signal(SignalKind::terminate())?);
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}
