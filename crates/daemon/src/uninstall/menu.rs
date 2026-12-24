use std::io::{self, BufRead, Read, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Key {
    Up,
    Down,
    Space,
    Enter,
    Escape,
    Cancel,
    Letter(char),
    Erase,
    Other,
}

pub(super) struct Menu {
    saved: libc::termios,
    size: (usize, usize),
    too_small: bool,
    offset: usize,
    more: bool,
}

impl Menu {
    pub(super) fn open() -> Result<Self, String> {
        // SAFETY: termios is integer fields and arrays. tcgetattr fills it before use.
        let mut saved = unsafe { std::mem::zeroed::<libc::termios>() };
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut saved) } == -1 {
            return Err(io::Error::last_os_error().to_string());
        }
        let mut keys = saved;
        // Read Ctrl+C as a key so cancellation also restores the terminal.
        keys.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
        keys.c_iflag &= !(libc::ICRNL | libc::INLCR | libc::IGNCR | libc::IXON);
        keys.c_oflag &= !libc::OPOST;
        keys.c_cc[libc::VMIN] = 0;
        keys.c_cc[libc::VTIME] = 1;
        settings(&keys)?;
        let menu = Self { saved, size: (0, 0), too_small: true, offset: 0, more: false };
        show("\x1b[?1049h\x1b[?25l\x1b[?2004h")?;
        Ok(menu)
    }

    pub(super) fn draw(&mut self, lines: &[String], focus: usize) -> Result<(), String> {
        self.size = size()?;
        let (height, columns) = self.size;
        let width = columns.saturating_sub(2).max(4);
        let mut rows = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            // A name or path must not send terminal commands. Budgeting bytes also leaves room for wide glyphs.
            let plain = line.replace(char::is_control, "�");
            let mut rest = plain.as_str();
            while rest.len() > width {
                let end = rest.floor_char_boundary(width);
                let cut = rest[..end].rfind(' ').filter(|&n| n > width / 2).unwrap_or(end);
                rows.push((index, rest[..cut].to_owned()));
                rest = rest[cut..].trim_start();
            }
            rows.push((index, rest.to_owned()));
        }

        // Pin the title and the last line of controls, scrolling only what lies between them.
        let (title, rest) = rows.split_at(rows.partition_point(|(index, _)| *index == 0));
        let (body, hints) = rest.split_at(rest.partition_point(|(index, _)| *index + 1 < lines.len()));
        let room = height.saturating_sub(title.len() + hints.len());
        self.too_small = columns < 20 || room == 0;
        if self.too_small {
            return show("\x1b[H\x1b[JResize or Q to quit");
        }
        let cursor = body.partition_point(|(index, _)| *index < focus);
        let count = body[cursor..].partition_point(|(index, _)| *index == focus);
        // A single wrapped name can be taller than the space between the title and the controls.
        self.offset = self.offset.min(count.saturating_sub(room));
        self.more = self.offset + room < count;
        let start =
            (cursor + self.offset).saturating_sub(room.saturating_sub(count) / 2).min(body.len().saturating_sub(room));
        let mut screen = String::from("\x1b[H\x1b[J");
        for (row, (index, text)) in title.iter().chain(body.iter().skip(start).take(room)).chain(hints).enumerate() {
            if row != 0 {
                screen.push_str("\r\n");
            }
            screen.push_str("  ");
            if *index == 0 || *index == focus {
                screen.push_str("\x1b[1m");
                screen.push_str(text);
                screen.push_str("\x1b[0m");
            } else {
                screen.push_str(text);
            }
        }
        show(&screen)
    }

    pub(super) fn key(&mut self) -> Result<Key, String> {
        let mut input = io::stdin().lock();
        let mut pasting = false;
        loop {
            let bytes = input.fill_buf().map_err(|error| error.to_string())?;
            let Some(&first) = bytes.first() else {
                if !pasting && size()? != self.size {
                    return Ok(Key::Other);
                }
                continue;
            };
            // Without bracketed paste a run of plain text must not answer several prompts.
            let plain = bytes.iter().position(|b| matches!(b, 3 | 4 | 27)).unwrap_or(bytes.len());
            if plain > 1 && !matches!(&bytes[..plain], [b'y' | b'Y' | b'n' | b'N' | b'q' | b'Q', b'\r' | b'\n']) {
                input.consume(plain);
                continue;
            }
            input.consume(1);
            let key = match first {
                3 | 4 | b'q' | b'Q' => Key::Cancel,
                b' ' => Key::Space,
                b'\r' | b'\n' => Key::Enter,
                8 | 127 => Key::Erase,
                b'!'..=b'~' => Key::Letter(first.to_ascii_lowercase().into()),
                27 => match escape(&mut input)?.as_slice() {
                    b"" => Key::Escape,
                    b"[A" | b"[D" | b"OA" | b"OD" => Key::Up,
                    b"[B" | b"[C" | b"OB" | b"OC" => Key::Down,
                    b"[200~" => {
                        pasting = true;
                        continue;
                    }
                    b"[201~" => {
                        pasting = false;
                        continue;
                    }
                    _ => continue,
                },
                _ => continue,
            };
            if pasting || (self.too_small && !matches!(key, Key::Cancel)) {
                continue;
            }
            match key {
                Key::Down if self.more => self.offset += 1,
                Key::Up if self.offset > 0 => self.offset -= 1,
                _ => {
                    self.offset = 0;
                    return Ok(key);
                }
            }
            return Ok(Key::Other);
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        let _ = settings(&self.saved);
        let _ = show("\x1b[?2004l\x1b[?25h\x1b[?1049l");
    }
}

fn settings(mode: &libc::termios) -> Result<(), String> {
    // SAFETY: mode points to settings obtained from this terminal.
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, mode) } == -1 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}

fn size() -> Result<(usize, usize), String> {
    let mut size = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCGWINSZ writes a winsize to the supplied pointer.
    if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) } == -1 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(match (size.ws_row, size.ws_col) {
        (0, _) | (_, 0) => (24, 80),
        (rows, cols) => (rows.into(), cols.into()),
    })
}

fn show(screen: &str) -> Result<(), String> {
    let mut out = io::stdout().lock();
    out.write_all(screen.as_bytes()).and_then(|_| out.flush()).map_err(|error| error.to_string())
}

// A tenth of a second (VTIME) distinguishes a lone Escape from a cursor key, and lets us notice a resize.
fn escape(input: &mut impl Read) -> Result<Vec<u8>, String> {
    let mut sequence = Vec::new();
    let mut byte = [0];
    while sequence.len() < 16 && input.read(&mut byte).map_err(|error| error.to_string())? != 0 {
        sequence.push(byte[0]);
        if sequence.len() == 1 && matches!(byte[0], b'[' | b'O') {
            continue;
        }
        if sequence.len() == 1 || byte[0] >= 0x40 {
            break;
        }
    }
    Ok(sequence)
}
