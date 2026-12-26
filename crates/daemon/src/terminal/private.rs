//! A single program on a terminal with one reader, no thread, history file, or shell. Only the current screen
//! leaves the relay, as plain text. Dropping the stream that owns the program ends its session.

use super::{Master, READ_AT_ONCE, RunningRelay, Terminals, WakePipe, pty, screen, write};
use lithium_protocol::{Bytes, TerminalSize};
use std::io::{self, Read};
use std::pin::Pin;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use tokio::process::Command;
use tokio::sync::watch;

const SIZE: TerminalSize = TerminalSize { cols: 74, rows: 32 };

pub(crate) struct PrivateInput {
    send: Option<SyncSender<Bytes>>,
    wake: Arc<WakePipe>,
}

impl PrivateInput {
    pub(crate) fn type_in(&self, bytes: Bytes) -> bool {
        if bytes.0.len() > READ_AT_ONCE || self.send.as_ref().is_none_or(|send| send.try_send(bytes).is_err()) {
            return false;
        }
        self.wake.wake();
        true
    }
}

impl Drop for PrivateInput {
    fn drop(&mut self) {
        self.send = None;
        self.wake.wake();
    }
}

pub(crate) struct PrivateTerminal {
    screen: watch::Receiver<String>,
    exited: Pin<Box<dyn Future<Output = io::Result<ExitStatus>> + Send>>,
}

impl PrivateTerminal {
    pub(super) fn start(terminals: &Terminals, command: Command) -> io::Result<(PrivateInput, Self)> {
        let (master, program) = pty::start(pty::open(SIZE)?, &terminals.groups, None, "a provider login", command)?;
        let wake = Arc::new(WakePipe::new()?);
        let (send, typed) = mpsc::sync_channel(64);
        let input = PrivateInput { send: Some(send), wake: wake.clone() };
        let (show, screen) = watch::channel(String::new());
        let running = RunningRelay::new(&terminals.relays);
        std::thread::Builder::new().name("lithiumd-login".to_owned()).spawn(move || {
            relay(master, &wake, typed, show);
            drop(running);
        })?;
        let exited = Box::pin(program.end_when(std::future::pending::<()>()));
        Ok((input, Self { screen, exited }))
    }

    /// A closed terminal alone cannot say whether the program succeeded.
    pub(crate) async fn next(&mut self) -> io::Result<Option<String>> {
        let status = tokio::select! {
            changed = self.screen.changed() => match changed {
                Ok(()) => return Ok(Some(self.screen.borrow_and_update().clone())),
                Err(_) => (&mut self.exited).await?,
            },
            status = &mut self.exited => status?,
        };
        if status.success() { Ok(None) } else { Err(io::Error::other("login did not complete")) }
    }
}

fn relay(master: Master, wake: &WakePipe, typed: Receiver<Bytes>, show: watch::Sender<String>) {
    let (rows, cols) = screen::dimensions(SIZE);
    let mut parser = vt100::Parser::new(rows, cols, 0);
    let mut sending = Vec::new();
    let mut bytes = vec![0; READ_AT_ONCE];
    loop {
        if sending.is_empty() {
            match typed.try_recv() {
                Ok(bytes) => sending = bytes.0,
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => break,
            }
        }
        let Ok(ready) = pty::wait(Some(&master), !sending.is_empty(), wake, None) else { break };
        if ready.read {
            let count = match (&master).read(&mut bytes) {
                Err(error) if matches!(error.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => {
                    continue;
                }
                Ok(0) | Err(_) => break,
                Ok(count) => count,
            };
            bytes.truncate(count);
            parser.process(&bytes);
            pty::answer(&master, &mut bytes, parser.screen().cursor_position(), &mut sending);
            bytes.resize(READ_AT_ONCE, 0);
            // Plain contents rejoin soft-wrapped links and cannot execute the provider's terminal instructions.
            if show.send(parser.screen().contents()).is_err() {
                break;
            }
        }
        if ready.write {
            write(&mut sending, &master);
        }
    }
}
