//! OSC 7501 describes programs inside a terminal. OSC 133 describes the shell around them.
//! Only the owning relay answers discovery, even when several clients are watching or none is.

use lithium_protocol::Bytes;
use serde::Deserialize;
use serde::de::value::{Error, StrDeserializer};

use lithium_protocol::{
    Foreground, ProgramKind as Kind, ProgramReport as Record, ProgramState as State, TerminalActivity,
};

#[derive(Default)]
pub(super) struct Reports {
    current: TerminalActivity,
    changed: bool,
}

const QUERY: &[u8] = b"\x1b]7501;?\x1b\\";
const MAX_RECORDS: usize = 64;

impl Reports {
    /// The screen hands on whole sequences. Keep discovery and reports out of both the byte stream to clients and
    /// the replay file. Replaying yesterday's status would make a new shell look busy.
    pub(super) fn observe(&mut self, bytes: &mut Vec<u8>, typed: &mut Vec<u8>) {
        let (mut next, mut from, mut kept) = (0, 0, 0);
        while let Some(offset) = bytes[next..].iter().position(|b| *b == 0x1b) {
            let start = next + offset;
            next = start + 1;
            let rest = &bytes[next..];
            if rest.starts_with(b"c") {
                self.current = TerminalActivity::default();
                self.changed = true;
                continue;
            }
            let Some(body) = rest.strip_prefix(b"]") else { continue };
            let Some(end) = body.iter().position(|b| matches!(b, 7 | 0x18 | 0x1a | 0x1b)) else { break };
            next += end + 1;
            // Even an interrupted resume report can contain private arguments. Leave a new escape for the next sequence.
            let resume = body.starts_with(b"7577;");
            let length = match &body[end..] {
                [7, ..] => 1,
                [0x1b, b'\\', ..] => 2,
                [0x1b, ..] if resume => 0,
                _ if resume => 1,
                _ => continue,
            };
            next += length;
            let body = &body[..end];
            if let Some(marker) = body.strip_prefix(b"133;") {
                self.mark(marker);
                self.changed = true;
            } else if let Some(pairs) = body.strip_prefix(b"7501;") {
                if pairs == b"?" {
                    if typed.len() + QUERY.len() <= super::TYPED_WAITING {
                        typed.extend_from_slice(QUERY);
                    }
                } else if next - start <= 4096
                    && let Ok(pairs) = str::from_utf8(pairs)
                {
                    self.report(pairs);
                }
            } else if !resume {
                continue;
            }
            bytes.copy_within(from..start, kept);
            kept += start - from;
            from = next;
        }
        if from > 0 {
            bytes.copy_within(from.., kept);
            bytes.truncate(kept + bytes.len() - from);
        }
    }

    pub(super) fn change(&mut self) -> Option<TerminalActivity> {
        std::mem::take(&mut self.changed).then(|| self.current.clone())
    }

    pub(super) fn ended(mut self) -> TerminalActivity {
        self.finish();
        self.current.shell = Foreground::Unknown;
        self.current
    }

    fn mark(&mut self, marker: &[u8]) {
        let mut fields = marker.split(|b| *b == b';');
        match fields.next() {
            Some(b"A") => {
                self.finish();
                if !matches!(self.current.shell, Foreground::Exited(_)) {
                    self.current.shell = Foreground::Prompt;
                }
            }
            Some(b"B") if matches!(self.current.shell, Foreground::Unknown) => self.current.shell = Foreground::Prompt,
            Some(b"C") => {
                // Keep a result through the prompt, until the user starts another command.
                self.current.records.retain(|record| !matches!(record.state, State::Done | State::Error));
                self.current.shell = Foreground::Running;
            }
            Some(b"D") => {
                let code = fields.next().and_then(|v| str::from_utf8(v).ok()?.parse().ok());
                self.current.shell = Foreground::Exited(code);
                self.finish();
            }
            _ => {}
        }
    }

    fn finish(&mut self) {
        self.current.records.retain(|record| matches!(record.state, State::Done | State::Error));
    }

    fn report(&mut self, pairs: &str) {
        let Some((id, record)) = parse(pairs) else { return };
        self.changed = true;
        self.current.records.retain(|old| {
            if old.id == id {
                return false;
            }
            record.is_some() || !(id.is_empty() || old.id.strip_prefix(id).is_some_and(|tail| tail.starts_with('/')))
        });
        if let Some(record) = record {
            if self.current.records.len() == MAX_RECORDS {
                self.current.records.remove(0);
            }
            self.current.records.push(record);
        }
    }
}

/// Only a successfully parsed clear may remove a subtree.
fn parse(pairs: &str) -> Option<(&str, Option<Record>)> {
    let (mut id, mut state, mut kind, mut progress) = ("", "", None, None);
    let (mut app, mut title, mut message) = (None, None, None);
    for pair in pairs.split(':') {
        let Some((key, value)) = pair.split_once('=') else { continue };
        let (key, value) = (key.trim_ascii(), value.trim_ascii());
        if key.len() > 16 {
            return None;
        }
        if key == "id" {
            if value.len() > 128 || value.split('/').count() > 8 || !value.split('/').all(segment) {
                return None;
            }
            id = value;
            continue;
        }
        if key == "title" || key == "msg" {
            if key == "title" {
                title = Some(text(value, 192)?);
            } else {
                message = Some(text(value, 2048)?);
            }
            continue;
        }
        if !value.bytes().all(|b| token(b) || matches!(b, b',' | b'/' | b'=')) {
            continue;
        }
        match key {
            "state" => state = value,
            "kind" => {
                kind = match value {
                    "permission" => Some(Kind::Permission),
                    "question" => Some(Kind::Question),
                    "auth" => Some(Kind::Auth),
                    _ => None,
                }
            }
            "progress" => progress = value.parse::<u8>().ok().filter(|v| *v <= 100),
            "app" if value.len() > 32 => return None,
            "app" => app = segment(value).then(|| value.to_owned()),
            _ => {}
        }
    }
    let state = match state {
        "working" => State::Working,
        "blocked" => State::Blocked(kind),
        "done" => State::Done,
        "error" => State::Error,
        "idle" => State::Idle,
        "clear" => return Some((id, None)),
        _ => return None,
    };
    if !matches!(state, State::Working | State::Blocked(_)) {
        progress = None;
    }
    Some((id, Some(Record { id: id.to_owned(), state, app, title, message, progress })))
}

fn token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-')
}

fn segment(s: &str) -> bool {
    (1..=32).contains(&s.len()) && s.bytes().all(token)
}

fn text(value: &str, limit: usize) -> Option<String> {
    if value.len() > limit.div_ceil(3) * 4 {
        return None;
    }
    let mut padded = value.to_owned();
    if !padded.contains('=') {
        padded.extend(std::iter::repeat_n('=', (4 - value.len() % 4) % 4));
    }
    let bytes = Bytes::deserialize(StrDeserializer::<Error>::new(&padded)).ok()?;
    if bytes.0.len() > limit || bytes.base64() != padded {
        return None;
    }
    let mut decoded = String::from_utf8(bytes.0).ok()?;
    if decoded.chars().any(char::is_control) {
        return None;
    }
    // Disarm invisible formatting in the label without losing a valid state change.
    decoded.retain(
        |c| !matches!(c, '\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'),
    );
    Some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::screen::Screen;
    use lithium_protocol::TerminalSize;

    #[test]
    fn a_split_report_and_a_subtree_clear_cannot_lose_a_sibling_or_leak_into_replay() {
        let mut screen = Screen::new(TerminalSize { cols: 80, rows: 24 });
        let mut reports = Reports::default();
        let (mut sent, mut replies) = (Vec::new(), Vec::new());
        let input = concat!(
            "start\x1b]133;C;cmdline_url=test\x07\x1b]7501;?\x1b\\\x1b]7501;state=working:app=cargo\x07",
            "\x1b]7501;id=build/test:state=working\x07",
            "\x1b]7501;id=build2:state=blocked:kind=auth:msg=TG9nIGlu\x1b\\",
            "\x1b]7577;pid=42:argv=cGk=\x07\x1b]7577;pid=42:clear=1\x1b\\",
            "\x1b]7577;argv=cGk=\x18\x1b]7577;argv=cGk=",
            "\x1b]7501;state=clear:id=build\x07",
            "\x1b]7501;state=clear:msg=Cg==\x07",
            "\x1b]7501;id=:state=clear\x07end"
        );
        for byte in input.bytes() {
            let mut bytes = screen.feed(&[byte]);
            reports.observe(&mut bytes, &mut replies);
            sent.extend(bytes);
        }
        assert_eq!(sent, b"startend");
        assert_eq!(replies, QUERY);
        assert_eq!(reports.current.records.len(), 2);
        let last = reports.current.records.last().unwrap();
        assert_eq!(last.id, "build2");
        assert_eq!(last.state, State::Blocked(Some(Kind::Auth)));
        assert_eq!(last.message.as_deref(), Some("Log in"));
    }
}
