//! A program the user watches while it runs: the last lines it printed, told as it prints them, and an end to it when
//! they ask.

use super::group::{RunningGroup, ending_signal, output_pipe};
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
    while let Ok(read) = reader.try_read(&mut chunk) {
        if read == 0 {
            break;
        }
        printed.take(&chunk[..read]);
    }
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
    start: usize,
    dropped: usize,
    /// Absolute byte offset of the ESC in the last `\x1b]` seen, if any.
    last_osc_open: Option<u64>,
    unsaid: bool,
}

impl OutputTail {
    fn tail(&self) -> &[u8] {
        &self.kept[self.start..]
    }

    fn take(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            self.unsaid = true;
            return;
        }
        if bytes.len() >= KEPT {
            let over = bytes.len() - KEPT;
            self.dropped += self.tail().len() + over;
            self.kept.clear();
            self.start = 0;
            let kept = &bytes[over..];
            self.kept.extend_from_slice(kept);
            self.last_osc_open = None;
            self.scan_osc(false, self.dropped as u64, kept);
        } else {
            let prev_esc = self.tail().last() == Some(&b'\x1b');
            let base = self.dropped as u64 + self.tail().len() as u64;
            self.scan_osc(prev_esc, base, bytes);
            // Cut back only once it holds twice what it keeps, so each byte is moved at most once on average.
            if self.kept.len() + bytes.len() > KEPT * 2 {
                let len = self.tail().len();
                self.kept.copy_within(self.start.., 0);
                self.kept.truncate(len);
                self.start = 0;
            }
            self.kept.extend_from_slice(bytes);
            let len = self.tail().len();
            if len > KEPT {
                let over = len - KEPT;
                self.start += over;
                self.dropped += over;
            }
        }
        self.unsaid = true;
    }

    fn scan_osc(&mut self, prev_esc: bool, base: u64, bytes: &[u8]) {
        if prev_esc && bytes.first() == Some(&b']') {
            self.last_osc_open = Some(base - 1);
        }
        let mut offset = 0;
        while let Some(rel) = bytes[offset..].iter().position(|&b| b == b'\x1b') {
            let at = offset + rel;
            if bytes.get(at + 1) == Some(&b']') {
                self.last_osc_open = Some(base + at as u64);
            }
            offset = at + 1;
        }
    }

    /// Whether `self.tail()[..pos]` can leave [`without_terminal_control`] inside an OSC sequence.
    /// Callers pass a `pos` immediately after `\n` or `\r`, which neither CSI nor single-ESC sequences can cross.
    fn may_open_osc_before(&self, pos: usize) -> bool {
        let Some(open) = self.last_osc_open else {
            return false;
        };
        if open < self.dropped as u64 {
            return false;
        }
        may_open_osc(&self.tail()[..pos])
    }

    /// A carriage return redraws a line in place, as a progress bar does, so it ends a line as a newline does. A line
    /// that is only terminal control, as an installer prints even with colour off, takes no place.
    pub(crate) fn lines(&self) -> Vec<String> {
        let tail = self.tail();
        if tail.is_empty() {
            return Vec::new();
        }
        const WINDOWS: [usize; 3] = [8 * 1024, 32 * 1024, 128 * 1024];
        for window in WINDOWS {
            if tail.len() <= window {
                break;
            }
            let raw_start = tail.len() - window;
            let Some(rel) = tail[raw_start..].iter().position(|&b| b == b'\n' || b == b'\r') else {
                continue;
            };
            let pos = raw_start + rel + 1;
            if self.may_open_osc_before(pos) {
                continue;
            }
            let lines = last_lines(&tail[pos..]);
            if lines.len() == PRINTED_LINES {
                return lines;
            }
        }
        last_lines(tail)
    }

    pub(crate) fn whole(self) -> Vec<u8> {
        match self.dropped {
            0 => {
                debug_assert_eq!(self.start, 0);
                self.kept
            }
            dropped => {
                let prefix = format!("[{dropped} bytes printed before this were not kept]\n");
                let tail = self.tail();
                let mut whole = Vec::with_capacity(prefix.len() + tail.len());
                whole.extend_from_slice(prefix.as_bytes());
                whole.extend_from_slice(tail);
                whole
            }
        }
    }
}

fn may_open_osc(before: &[u8]) -> bool {
    for (i, &byte) in before.iter().enumerate().rev() {
        if byte == b'\x07' {
            return false;
        }
        if byte == b'\x1b' {
            return before.get(i + 1) == Some(&b']');
        }
    }
    false
}

fn last_lines(bytes: &[u8]) -> Vec<String> {
    let text = without_terminal_control(&String::from_utf8_lossy(bytes));
    let lines = text.split(['\n', '\r']).map(str::trim_end).filter(|line| !line.is_empty());
    let mut last: Vec<String> = lines.rev().take(PRINTED_LINES).map(|line| cut(line, PRINTED_LINE)).collect();
    last.reverse();
    last
}

/// Takes out escape sequences, one cut off at the end included, and every control character but a tab and the ends of
/// lines.
fn without_terminal_control(text: &str) -> String {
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

    #[test]
    fn output_tail_matches_full_scan_across_compaction_windows_and_osc_escapes() {
        // Overflow KEPT across multiple compactions and check whole() matches the exact last KEPT bytes.
        let mut tail = OutputTail::default();
        let mut raw = Vec::new();
        let pad = "x".repeat(400);
        for i in 0..6000 {
            let line = format!("\x1b[32mline {i:04} {pad}\x1b[0m\n");
            tail.take(line.as_bytes());
            raw.extend_from_slice(line.as_bytes());
        }
        assert!(raw.len() > KEPT * 2);
        assert_eq!(tail.lines(), last_lines(&raw[raw.len() - KEPT..]));
        let whole = tail.whole();
        let dropped = raw.len() - KEPT;
        let expected_prefix = format!("[{dropped} bytes printed before this were not kept]\n");
        assert!(whole.starts_with(expected_prefix.as_bytes()));
        assert_eq!(&whole[expected_prefix.len()..], &raw[dropped..]);

        // Unclosed OSC split across chunks before the 8 KiB window must swallow everything after it.
        let mut tail = OutputTail::default();
        tail.take(b"kept one\nkept two\nkept three\nkept four\n\x1b");
        tail.take(b"]0;unclosed title\n");
        let filler = "swallowed line\n".repeat(700);
        tail.take(filler.as_bytes());
        assert_eq!(tail.lines(), last_lines(tail.tail()));
        assert_eq!(tail.lines(), ["kept one", "kept two", "kept three", "kept four"]);

        // Closed OSC before the 8 KiB window must not hide lines that follow it.
        let mut tail = OutputTail::default();
        tail.take(b"old\n\x1b]0;closed title\x07\n");
        for i in 0..600 {
            tail.take(format!("after {i}\n").as_bytes());
        }
        assert_eq!(tail.lines(), last_lines(tail.tail()));
        assert_eq!(tail.lines(), ["after 596", "after 597", "after 598", "after 599"]);

        // Lines longer than the initial 8 KiB window plus invalid UTF-8 around line breaks.
        let mut tail = OutputTail::default();
        let mut long = b"a\nb\n\xff\nc".to_vec();
        long.extend_from_slice("x".repeat(10_000).as_bytes());
        long.push(b'\n');
        long.extend_from_slice("y".repeat(10_000).as_bytes());
        long.push(b'\n');
        tail.take(&long);
        assert_eq!(tail.lines(), last_lines(tail.tail()));
    }
}
