//! A program the user watches while it runs: the last lines it printed, told as it prints them, and an end to it when
//! they ask.

use super::group::{RunningGroup, ending_signal, output_pipe, take_waiting};
use std::io;
use std::pin::pin;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::Instant;

/// How many of the last lines printed are shown, each cut to [`PRINTED_LINE`] characters.
const PRINTED_LINES: usize = 4;
const PRINTED_LINE: usize = 400;

/// The end of what it printed, where a program fails, is kept past this.
const KEPT: usize = 1 << 20;

/// So that a program printing without pause does not send its clients a change for every write.
const PRINTED_EVERY: Duration = Duration::from_millis(200);

/// Whether the user has asked for work of several steps to stop, which each step hears.
#[derive(Clone)]
pub(crate) struct Stopping(watch::Receiver<bool>);

impl Stopping {
    /// Asked by sending `true`.
    pub(crate) fn new() -> (watch::Sender<bool>, Self) {
        let (ask, asked) = watch::channel(false);
        (ask, Self(asked))
    }

    /// For work no one can stop.
    pub(crate) fn never() -> Self {
        Self::new().1
    }

    pub(crate) fn is_asked(&self) -> bool {
        *self.0.borrow()
    }

    pub(crate) async fn asked(&self) {
        if self.0.clone().wait_for(|asked| *asked).await.is_err() {
            std::future::pending().await
        }
    }
}

/// Returns once the program `start` runs has exited, or been ended as `asked` is ready, with what it printed until
/// then on either of its outputs.
pub(crate) async fn watched(
    mut command: Command,
    start: impl FnOnce(&mut Command) -> io::Result<RunningGroup>,
    asked: impl Future,
    mut say: impl FnMut(Vec<String>),
) -> io::Result<(ExitStatus, OutputTail)> {
    let (writer, mut reader) = output_pipe().await?;
    command.stdin(Stdio::null()).stdout(Stdio::from(writer.try_clone()?)).stderr(Stdio::from(writer));
    let started = start(&mut command);
    // Its copies of the pipe's end close here, so that the pipe ends once the program's processes have.
    drop(command);
    let mut ending = pin!(started?.end_when(asked));
    let (mut printed, mut chunk) = (OutputTail::default(), vec![0_u8; 64 * 1024]);
    let (mut reading, mut said_at) = (true, Instant::now());
    let status = loop {
        let due = said_at + PRINTED_EVERY;
        tokio::select! {
            status = &mut ending => break status?,
            read = reader.read(&mut chunk), if reading => match read {
                Ok(0) | Err(_) => reading = false,
                Ok(read) => printed.take(&chunk[..read]),
            },
            () = tokio::time::sleep_until(due), if printed.unsaid => {
                say(printed.lines());
                printed.unsaid = false;
                said_at = Instant::now();
            }
        }
    };
    // What it wrote before exiting, without waiting for a process it left behind to close the pipe.
    let _ = take_waiting(&mut reader, |read| {
        printed.take(read);
        true
    })
    .await;
    Ok((status, printed))
}

/// How the program ended, where that was not well, as the end of a sentence about it.
pub(crate) fn failure(status: ExitStatus) -> Option<String> {
    match (status.code(), ending_signal(status)) {
        (Some(0), _) => None,
        (Some(code), _) => Some(format!("exited with {code}")),
        (None, Some(signal)) => Some(format!("was ended by signal {signal}")),
        (None, None) => Some("ended without an exit status".to_owned()),
    }
}

/// The last [`KEPT`] bytes of what the program printed, and how much came before them.
#[derive(Default)]
pub(crate) struct OutputTail {
    kept: Vec<u8>,
    dropped: usize,
    unsaid: bool,
}

impl OutputTail {
    fn take(&mut self, bytes: &[u8]) {
        self.kept.extend_from_slice(bytes);
        if self.kept.len() > KEPT {
            let over = self.kept.len() - KEPT;
            self.kept.drain(..over);
            self.dropped += over;
        }
        self.unsaid = true;
    }

    /// A carriage return redraws a line in place, as a progress bar does, so it ends a line as a newline does. A line
    /// that is only terminal control, as an installer prints even with colour off, takes no place.
    pub(crate) fn lines(&self) -> Vec<String> {
        let text = without_terminal_control(&String::from_utf8_lossy(&self.kept));
        let lines = text.split(['\n', '\r']).map(str::trim_end).filter(|line| !line.is_empty());
        let mut last: Vec<String> = lines.rev().take(PRINTED_LINES).map(|line| cut(line, PRINTED_LINE)).collect();
        last.reverse();
        last
    }

    pub(crate) fn whole(self) -> Vec<u8> {
        match self.dropped {
            0 => self.kept,
            dropped => {
                let mut whole = format!("[{dropped} bytes printed before this were not kept]\n").into_bytes();
                whole.extend(self.kept);
                whole
            }
        }
    }
}

/// Takes out escape sequences, one cut off at the end included, and every control character but a tab and the ends of
/// lines.
pub(crate) fn without_terminal_control(text: &str) -> String {
    let (mut kept, mut chars) = (String::with_capacity(text.len()), text.chars().peekable());
    while let Some(char) = chars.next() {
        match char {
            ESCAPE if chars.next_if_eq(&'[').is_some() => {
                skip(&mut chars, |char| ('0'..='?').contains(&char));
                skip(&mut chars, |char| (' '..='/').contains(&char));
                chars.next_if(|char| ('@'..='~').contains(char));
            }
            // Ended by a bell, or by an escape and a backslash.
            ESCAPE if chars.next_if_eq(&']').is_some() => {
                skip(&mut chars, |char| char != BELL && char != ESCAPE);
                if chars.next_if_eq(&BELL).is_none() && chars.next_if_eq(&ESCAPE).is_some() {
                    chars.next_if_eq(&'\\');
                }
            }
            ESCAPE => {
                skip(&mut chars, |char| (' '..='/').contains(&char));
                chars.next_if(|char| ('0'..='~').contains(char));
            }
            '\t' | '\n' | '\r' => kept.push(char),
            char if char.is_control() => {}
            char => kept.push(char),
        }
    }
    kept
}

const ESCAPE: char = '\u{1b}';
const BELL: char = '\u{7}';

fn skip(chars: &mut std::iter::Peekable<std::str::Chars>, within: impl Fn(char) -> bool) {
    while chars.next_if(|char| within(*char)).is_some() {}
}

fn cut(line: &str, most: usize) -> String {
    match line.char_indices().nth(most) {
        Some((at, _)) => line[..at].to_owned(),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::child::group::Groups;

    /// A program that prints and exits at once is the common one, as `git rev-parse HEAD` is. Its exit is often heard
    /// before the runtime has heard that its pipe holds what it printed, so several are run: one alone would mostly
    /// pass with the output lost.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_a_program_prints_just_before_it_exits_is_kept() {
        let groups = Groups::default();
        let runs = (0..40).map(|_| {
            let groups = groups.clone();
            tokio::spawn(async move {
                let mut command = Command::new(lithium_testing::sh());
                command.arg("-c").arg("sleep 0.05; echo finished");
                let start = |command: &mut Command| groups.start_session_of(None, "a test's command", command);
                let (_, printed) = watched(command, start, std::future::pending::<()>(), |_| {}).await.unwrap();
                printed.whole()
            })
        });
        let mut lost = 0;
        for run in runs.collect::<Vec<_>>() {
            lost += usize::from(run.await.unwrap() != b"finished\n");
        }
        assert_eq!(lost, 0, "of 40 programs, so many had printed nothing by what was kept");
    }
}
