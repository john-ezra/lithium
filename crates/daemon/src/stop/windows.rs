use std::io;
use tokio::signal::windows::{ctrl_break, ctrl_c};

/// Ready once the daemon is sent Ctrl-C or Ctrl-Break. Fails if either cannot be watched.
pub(crate) fn asked() -> io::Result<impl Future<Output = ()>> {
    let (mut interrupt, mut terminate) = (ctrl_c()?, ctrl_break()?);
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}
