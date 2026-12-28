//! Columns are measured as the app's terminal draws the text.

pub use lithium_client::local::folder_as_shown;
use lithium_client::measure::Measure;
use opentui::input::strip_ansi_sequences;
use opentui::prelude::App;
use unicode_segmentation::UnicodeSegmentation;

/// A terminal measures in columns, for what the client library fits.
pub struct Columns<'a>(pub &'a App);

impl Measure for Columns<'_> {
    fn width(&self, text: &str) -> usize {
        columns(self.0, text)
    }

    fn cut(&self, text: &str, room: usize) -> String {
        cut_end(self.0, text, room)
    }

    fn chars(&self, count: usize) -> usize {
        count
    }
}

/// Printable ASCII bytes (`0x20..0x7f`) each occupy one column and never combine with adjacent characters.
#[inline]
fn is_printable_ascii_bytes(bytes: &[u8]) -> bool {
    bytes.iter().all(|byte| (0x20..0x7f).contains(byte))
}

#[inline]
fn is_printable_ascii(text: &str) -> bool {
    is_printable_ascii_bytes(text.as_bytes())
}

pub fn columns(app: &App, text: &str) -> usize {
    if is_printable_ascii(text) {
        return text.len();
    }
    let measured = app.session().context().text_width(text, app.width_method());
    // Text the terminal's own measure fails on is taken as a column a character.
    measured.map_or_else(|_| text.chars().count(), |width| width as usize)
}

pub fn cut_end(app: &App, text: &str, room: usize) -> String {
    if text.len() <= room {
        if is_printable_ascii(text) {
            return text.to_owned();
        }
    } else if is_printable_ascii_bytes(&text.as_bytes()[..room + 1]) {
        // The ellipsis takes a column.
        let Some(beside) = room.checked_sub(1) else {
            return String::new();
        };
        return format!("{}…", text[..beside].trim_end());
    }
    let Some(fits) = overflowing(app, text, room) else {
        return text.to_owned();
    };
    // The ellipsis takes a column.
    let Some(beside) = room.checked_sub(1) else {
        return String::new();
    };
    let trimmed = if fits.is_empty() || columns(app, fits) <= beside {
        fits
    } else {
        let mut end = fits.len();
        loop {
            let Some(prev) = cut_at_or_before(app, text, end.saturating_sub(1), 1) else {
                break "";
            };
            if columns(app, &text[..prev]) <= beside {
                break &text[..prev];
            }
            end = prev;
        }
    };
    format!("{}…", trimmed.trim_end())
}

/// Cut at its start so that its end stays: the end of a path is what tells one folder from another.
pub fn cut_start(app: &App, text: &str, room: usize) -> String {
    if is_printable_ascii(text) {
        if text.len() <= room {
            return text.to_owned();
        }
        // The ellipsis takes a column.
        let Some(beside) = room.checked_sub(1) else {
            return String::new();
        };
        return format!("…{}", &text[text.len() - beside..]);
    }
    // The ellipsis takes a column.
    let Some(beside) = room.checked_sub(1) else {
        return if columns(app, text) == 0 { text.to_owned() } else { String::new() };
    };
    let len = text.len();
    let mut hi_room = len;
    let mut hi_beside = len;
    let mut lo_beside = None;
    let mut step = room.max(1);
    while hi_room > 0 {
        let target = hi_room.saturating_sub(step);
        let probe = if target == 0 { 0 } else { cut_at_or_before(app, text, target, 1).unwrap_or(0) };
        let width = columns(app, &text[probe..]);
        if width <= beside {
            hi_beside = probe;
        }
        if width <= room {
            if probe == 0 {
                return text.to_owned();
            }
            hi_room = probe;
            step = step.saturating_mul(2);
        } else {
            lo_beside = Some(probe);
            break;
        }
    }
    let mut lo = lo_beside.unwrap_or(0);
    let mut hi = hi_beside;
    if hi_room > lo && hi_room < hi {
        lo = hi_room;
    }
    while let Some(mid) = mid_cut(app, text, lo, hi) {
        if columns(app, &text[mid..]) <= beside {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    format!("…{}", &text[hi..])
}

/// Its first character, with whatever belongs to it, and the ellipsis; or the whole of it, if that is no wider.
pub fn least(app: &App, text: &str) -> usize {
    if is_printable_ascii(text) {
        return text.len().min(2);
    }
    let whole = columns(app, text);
    cuts(app, text).next().map_or(whole, |at| whole.min(columns(app, &text[..at]) + 1))
}

/// A character that takes no column, such as a combining mark, a variation selector, or a joiner, belongs with the one
/// before it; parted from it, it would attach to whatever came before instead, which it can make wider.
fn cuts<'a>(app: &'a App, text: &'a str) -> impl DoubleEndedIterator<Item = usize> + 'a {
    text.char_indices().filter(|&(at, char)| at > 0 && own_column(app, char)).map(|(at, _)| at)
}

#[inline]
fn own_column(app: &App, char: char) -> bool {
    if (' '..='~').contains(&char) {
        return true;
    }
    columns(app, char.encode_utf8(&mut [0; 4])) > 0
}

/// First valid cut in `from..limit` (with `limit <= text.len()` and `text.is_char_boundary(limit)`).
fn cut_at_or_after(app: &App, text: &str, from: usize, limit: usize) -> Option<usize> {
    if text.is_empty() || from >= limit {
        return None;
    }
    let start = text.ceil_char_boundary(from.max(1));
    if start >= limit {
        return None;
    }
    for (rel, ch) in text[start..limit].char_indices() {
        if own_column(app, ch) {
            return Some(start + rel);
        }
    }
    None
}

/// Last valid cut in `min..=at` (with `min >= 1`).
fn cut_at_or_before(app: &App, text: &str, at: usize, min: usize) -> Option<usize> {
    if text.is_empty() || min >= text.len() {
        return None;
    }
    let min = text.ceil_char_boundary(min.max(1));
    let end = text.floor_char_boundary(at.min(text.len().saturating_sub(1)));
    if end < min {
        return None;
    }
    let slice_end = end + text[end..].chars().next()?.len_utf8();
    for (rel, ch) in text[min..slice_end].char_indices().rev() {
        if own_column(app, ch) {
            return Some(min + rel);
        }
    }
    None
}

/// A valid cut strictly inside `(lo, hi)`, near its midpoint, or `None` if no cut exists there.
fn mid_cut(app: &App, text: &str, lo: usize, hi: usize) -> Option<usize> {
    if lo + 1 >= hi {
        return None;
    }
    let mid = lo + (hi - lo) / 2;
    cut_at_or_after(app, text, mid.max(lo + 1), hi)
        .or_else(|| cut_at_or_before(app, text, mid.saturating_sub(1), lo + 1))
}

/// The longest start of `text` that [`cuts`] allows and that fits `room`, when the whole of it does not. Measures no
/// further than the first start that is too wide, so that each row of a long line costs no more than one of a short.
fn overflowing<'a>(app: &App, text: &'a str, room: usize) -> Option<&'a str> {
    if text.len() <= room {
        if is_printable_ascii(text) {
            return None;
        }
    } else if is_printable_ascii_bytes(&text.as_bytes()[..room + 1]) {
        return Some(&text[..room]);
    }
    let mut lo = 0;
    let mut hi = None;
    let mut step = room.max(1);
    while lo < text.len() {
        let target = lo.saturating_add(step);
        let probe = if target >= text.len() {
            text.len()
        } else {
            cut_at_or_after(app, text, target, text.len()).unwrap_or(text.len())
        };
        if columns(app, &text[..probe]) > room {
            hi = Some(probe);
            break;
        }
        if probe == text.len() {
            return None;
        }
        lo = probe;
        step = step.saturating_mul(2);
    }
    let mut hi = hi?;
    while let Some(mid) = mid_cut(app, text, lo, hi) {
        if columns(app, &text[..mid]) <= room {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(&text[..lo])
}

/// Each escape sequence ends by its line's end at the latest.
pub fn printable(text: &str) -> String {
    if text.bytes().all(|byte| byte == b'\n' || (0x20..0x7f).contains(&byte)) {
        return text.to_owned();
    }
    text.split('\n').map(|line| as_left(&strip_ansi_sequences(line))).collect::<Vec<_>>().join("\n")
}

/// A carriage return goes back to the line's start, where what follows writes over what was there; a tab is four
/// spaces; other control characters show nothing.
fn as_left(line: &str) -> String {
    let (mut shown, mut column) = (Vec::with_capacity(line.len()), 0);
    for char in line.chars() {
        let written: &[char] = match char {
            '\r' => {
                column = 0;
                &[]
            }
            '\t' => &[' '; 4],
            char if char.is_control() => &[],
            _ => &[char],
        };
        for &char in written {
            match shown.get_mut(column) {
                Some(there) => *there = char,
                None => shown.push(char),
            }
            column += 1;
        }
    }
    shown.into_iter().collect()
}

pub fn printable_line(text: &str) -> String {
    printable(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Each word starts with a character that takes a column of its own: what comes before that, such as a combining mark,
/// would attach to whatever shows before the word, which it can make wider than it measures.
pub fn one_line(app: &App, text: &str) -> String {
    if is_printable_ascii(text) {
        if !text.starts_with(' ') && !text.ends_with(' ') && !text.contains("  ") {
            return text.to_owned();
        }
        return text.split(' ').filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    }
    let line = printable_line(text);
    if is_printable_ascii(&line) {
        return line;
    }
    let words = line.split(' ').map(|word| word.trim_start_matches(|char| !own_column(app, char)));
    words.filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// If nothing of it shows, words that say so, so that the words around it still say something true.
pub fn shown_reason(app: &App, reason: &str) -> String {
    lithium_client::message_box::not_taken::reason(one_line(app, reason))
}

/// As [`printable`] leaves it, so that it is measured as it shows. Broken between words or after a slash in one, as a
/// path reads best.
pub fn wrapped(app: &App, text: &str, room: usize) -> Vec<String> {
    if room == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for paragraph in printable(text).split('\n') {
        let mut line = String::new();
        for word in paragraph.split(' ').filter(|word| !word.is_empty()) {
            let mut space = if line.is_empty() { "" } else { " " };
            for piece in word.split_inclusive('/') {
                let longer = format!("{line}{space}{piece}");
                space = "";
                if columns(app, &longer) <= room {
                    line = longer;
                    continue;
                }
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                let mut rest = piece;
                while let Some(filled) = overflowing(app, rest, room) {
                    // A character wider than the line goes on a line of its own, with what belongs to it, where the
                    // row clips it.
                    let filled =
                        if filled.is_empty() { &rest[..cuts(app, rest).next().unwrap_or(rest.len())] } else { filled };
                    lines.push(filled.to_owned());
                    rest = &rest[filled.len()..];
                }
                line = rest.to_owned();
            }
        }
        lines.push(line);
    }
    lines
}

pub fn wrapped_within(app: &App, text: &str, room: usize, rows: usize) -> Vec<String> {
    let mut lines = wrapped(app, text, room);
    if lines.len() > rows {
        let rest = lines.split_off(rows.saturating_sub(1)).join(" ");
        if rows > 0 {
            lines.push(cut_end(app, &rest, room));
        }
    }
    lines
}

/// As a browser wraps text whose spaces all count: each piece ends at the last word that fits, the spaces after it
/// going with the break.
pub fn pre_wrapped(app: &App, line: &str, room: usize) -> Vec<String> {
    let room = room.max(1);
    if is_printable_ascii(line) {
        let mut pieces = Vec::with_capacity(line.len() / room + 1);
        let mut rest = line;
        while rest.len() > room {
            let bytes = rest.as_bytes();
            let split = (1..=room).rev().find(|&at| bytes[at] == b' ' && bytes[at - 1] != b' ');
            match split {
                Some(at) => {
                    pieces.push(rest[..at].to_owned());
                    rest = rest[at..].trim_start_matches(' ');
                }
                None => {
                    pieces.push(rest[..room].to_owned());
                    rest = &rest[room..];
                }
            }
        }
        if pieces.is_empty() || !rest.is_empty() {
            pieces.push(rest.to_owned());
        }
        return pieces;
    }
    let (mut pieces, mut rest) = (Vec::new(), line);
    while let Some(fits) = overflowing(app, rest, room) {
        // A character wider than the line goes in a piece of its own, where the row clips it.
        let fits = if fits.is_empty() { &rest[..cuts(app, rest).next().unwrap_or(rest.len())] } else { fits };
        let word_ends = |at: &usize| rest[*at..].starts_with(' ') && !fits[..*at].ends_with(' ');
        match (1..=fits.len()).rev().filter(|at| fits.is_char_boundary(*at)).find(word_ends) {
            Some(at) => {
                pieces.push(rest[..at].to_owned());
                rest = rest[at..].trim_start_matches(' ');
            }
            None => {
                pieces.push(fits.to_owned());
                rest = &rest[fits.len()..];
            }
        }
    }
    if pieces.is_empty() || !rest.is_empty() {
        pieces.push(rest.to_owned());
    }
    pieces
}

/// At least one piece, empty for an empty line, and a character wider than `room` alone in one, where the row clips it.
pub fn broken(app: &App, line: &str, room: usize) -> Vec<String> {
    let room = room.max(1);
    if line.is_ascii() {
        let pieces = line.as_bytes().chunks(room).map(|piece| String::from_utf8_lossy(piece).into_owned());
        let pieces: Vec<String> = pieces.collect();
        return if pieces.is_empty() { vec![String::new()] } else { pieces };
    }
    let (mut pieces, mut piece, mut taken) = (Vec::new(), String::new(), 0);
    // Measure joined characters together so the row count agrees with OpenTUI's character wrapping.
    for character in line.graphemes(true) {
        let wide = columns(app, character);
        if taken + wide > room && !piece.is_empty() {
            pieces.push(std::mem::take(&mut piece));
            taken = 0;
        }
        piece.push_str(character);
        taken += wide;
    }
    pieces.push(piece);
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentui::testing::TestApp;

    #[test]
    fn a_text_from_outside_is_one_line_of_its_words_each_starting_with_a_character_of_its_own() {
        let app = TestApp::new(80, 24);
        let cases = [
            ("Fix the flaky test", "Fix the flaky test"),
            ("  foo   bar  ", "foo bar"),
            ("foo\n", "foo"),
            ("\nfoo", "foo"),
            ("foo\n\n\nbar", "foo bar"),
            ("\n \tfoo \r\n bar  \n", "foo bar"),
            ("\x07", ""),
            ("\x1b[31m\x1b[0m", ""),
            ("\u{FE0F}x", "x"),
            ("a \u{0301}b \u{200D}c", "a b c"),
            ("a \u{FE0F} b", "a b"),
            ("caf\u{0065}\u{0301} \u{2764}\u{FE0F}", "caf\u{0065}\u{0301} \u{2764}\u{FE0F}"),
        ];
        for (text, expected) in cases {
            assert_eq!(one_line(&app, text), expected, "{text:?}");
        }
    }

    #[test]
    fn a_cut_never_parts_a_character_from_what_belongs_to_it() {
        let app = TestApp::new(80, 24);

        assert_eq!(cut_start(&app, "ab\u{FE0F}cd", 3), "…cd");
        assert_eq!(cut_end(&app, "\u{2764}\u{FE0F}abc", 3), "\u{2764}\u{FE0F}…");
        assert_eq!(least(&app, "修复套接字"), 3);
        assert_eq!(least(&app, "x"), 1);
        assert_eq!(least(&app, "\u{2764}\u{FE0F}abc"), 3);
        for text in
            ["ab\u{FE0F}cd\u{FE0F}ef", "e\u{0301}e\u{0301}e\u{0301}e\u{0301}", "\u{2764}\u{FE0F}\u{2764}\u{FE0F}x"]
        {
            for room in 0..12 {
                assert!(columns(&app, &cut_end(&app, text, room)) <= room, "{text:?} {room}");
                assert!(columns(&app, &cut_start(&app, text, room)) <= room, "{text:?} {room}");
            }
        }
    }

    #[test]
    fn text_from_a_tool_reads_as_a_terminal_would_leave_it() {
        let cases = [
            ("foo\r\r\nbar\r", "foo\nbar"),
            ("50%\r100%", "100%"),
            ("abcdef\rxy", "xycdef"),
            ("a\tb\r\n", "a    b\n"),
            ("cut \x1b[31\nnext", "cut \nnext"),
            ("title \x1b]0;unfinished\nnext", "title \nnext"),
            ("\x1b]0;title\x07\x1b]8;;https://example.com\x1b\\link", "link"),
            ("\x1b(Bcharset", "charset"),
            ("\x1bPq#0;2;0;0;0\x1b\\device", "device"),
            ("\u{9b}31mone byte\u{9b}0m", "one byte"),
            ("\u{9d}0;title\u{9c}osc", "osc"),
            ("bell\x07 and nul\0", "bell and nul"),
        ];
        for (written, read) in cases {
            assert_eq!(printable(written), read, "{written:?}");
        }
    }

    #[test]
    fn a_line_of_code_is_broken_into_full_pieces_keeping_every_space() {
        let app = TestApp::new(80, 24);

        for room in 1..12 {
            for line in ["    let x = 1;", "  fn main() { 修复 🚀 }", "x\u{FE0F}y  z", "e\u{0301}e\u{0301}e\u{0301}"]
            {
                let pieces = broken(&app, line, room);
                assert_eq!(pieces.concat(), line);
                assert!(pieces.iter().all(|piece| columns(&app, piece) <= room.max(2)), "{line:?} {room}");
            }
        }
    }

    #[test]
    fn fast_paths_and_binary_search_match_linear_reference() {
        let app = TestApp::new(120, 30);

        // Reference implementation matching the original linear algorithms.
        let ref_columns = |text: &str| -> usize {
            app.session()
                .context()
                .text_width(text, app.width_method())
                .map_or_else(|_| text.chars().count(), |w| w as usize)
        };
        let ref_own = |c: char| ref_columns(c.encode_utf8(&mut [0; 4])) > 0;
        let ref_cuts = |text: &str| -> Vec<usize> {
            text.char_indices().filter(|&(at, c)| at > 0 && ref_own(c)).map(|(at, _)| at).collect()
        };
        let ref_cut_end = |text: &str, room: usize| -> String {
            if ref_columns(text) <= room {
                return text.to_owned();
            }
            let Some(beside) = room.checked_sub(1) else {
                return String::new();
            };
            let longest = ref_cuts(text)
                .into_iter()
                .map(|at| &text[..at])
                .take_while(|piece| ref_columns(piece) <= beside)
                .last()
                .unwrap_or_default();
            format!("{}…", longest.trim_end())
        };
        let ref_cut_start = |text: &str, room: usize| -> String {
            if ref_columns(text) <= room {
                return text.to_owned();
            }
            let Some(beside) = room.checked_sub(1) else {
                return String::new();
            };
            let longest = ref_cuts(text)
                .into_iter()
                .rev()
                .map(|at| &text[at..])
                .take_while(|piece| ref_columns(piece) <= beside)
                .last()
                .unwrap_or_default();
            format!("…{longest}")
        };
        fn ref_overflowing<'a>(app: &App, text: &'a str, room: usize) -> Option<&'a str> {
            let ref_columns = |s: &str| -> usize {
                app.session()
                    .context()
                    .text_width(s, app.width_method())
                    .map_or_else(|_| s.chars().count(), |w| w as usize)
            };
            let ref_own = |c: char| ref_columns(c.encode_utf8(&mut [0; 4])) > 0;
            let mut fits = "";
            for (at, c) in text.char_indices() {
                if at > 0 && ref_own(c) {
                    if ref_columns(&text[..at]) > room {
                        return Some(fits);
                    }
                    fits = &text[..at];
                }
            }
            (ref_columns(text) > room).then_some(fits)
        }
        let ref_pre_wrapped = |line: &str, room: usize| -> Vec<String> {
            let room = room.max(1);
            let (mut pieces, mut rest) = (Vec::new(), line);
            while let Some(fits) = ref_overflowing(&app, rest, room) {
                let fits = if fits.is_empty() {
                    &rest[..ref_cuts(rest).into_iter().next().unwrap_or(rest.len())]
                } else {
                    fits
                };
                let word_ends = |at: &usize| rest[*at..].starts_with(' ') && !fits[..*at].ends_with(' ');
                match (1..=fits.len()).rev().filter(|at| fits.is_char_boundary(*at)).find(word_ends) {
                    Some(at) => {
                        pieces.push(rest[..at].to_owned());
                        rest = rest[at..].trim_start_matches(' ');
                    }
                    None => {
                        pieces.push(fits.to_owned());
                        rest = &rest[fits.len()..];
                    }
                }
            }
            if pieces.is_empty() || !rest.is_empty() {
                pieces.push(rest.to_owned());
            }
            pieces
        };

        // Every byte 0x00..=0x7f must agree with OpenTUI's text_width.
        for b in 0x00u8..=0x7f {
            let buf = [b];
            let s = std::str::from_utf8(&buf).unwrap();
            assert_eq!(columns(&app, s), ref_columns(s), "byte 0x{b:02x}");
            if (0x20..0x7f).contains(&b) {
                assert_eq!(columns(&app, s), 1, "printable byte 0x{b:02x}");
            }
        }

        let long_ascii = "word ".repeat(60);
        let long_unicode = "Fix \u{2013} 修复套接字 🚀 caf\u{0065}\u{0301} “quoted” … ".repeat(12);
        let cases: &[&str] = &[
            "",
            "a",
            " ",
            "   ",
            "hello world",
            "   leading and  double   spaces  ",
            "abcdefghij",
            "a\x07b",
            "\x07",
            "\x7f",
            "a\x7fb",
            "\x1b[31mred\x1b[0m",
            "\u{0301}",
            "a\u{0301}",
            "a\u{0301}b",
            "a\u{0301}\u{0308}bc\u{0301}",
            "e\u{0301}e\u{0301}e\u{0301}e\u{0301}",
            "ab\u{FE0F}cd\u{FE0F}ef",
            "\u{2764}\u{FE0F}abc",
            "\u{231A}\u{FE0E}abc",
            "\u{FE0F}x",
            "修",
            "修复套接字",
            "修a修b修",
            "👨\u{200D}👩\u{200D}👧\u{200D}👦abc",
            "🏳\u{FE0F}\u{200D}🌈xyz",
            "🇺🇸🇯🇵🇬🇧",
            "aaaaa\u{0301}bbbbb",
            "ab   cd",
            "     world",
            &long_ascii,
            &long_unicode,
        ];

        for &text in cases {
            assert_eq!(columns(&app, text), ref_columns(text), "columns {text:?}");
            let ref_least = {
                let whole = ref_columns(text);
                ref_cuts(text).into_iter().next().map_or(whole, |at| whole.min(ref_columns(&text[..at]) + 1))
            };
            assert_eq!(least(&app, text), ref_least, "least {text:?}");
            for room in (0..=30).chain([60, 100]) {
                assert_eq!(cut_end(&app, text, room), ref_cut_end(text, room), "cut_end {text:?} room={room}");
                assert_eq!(cut_start(&app, text, room), ref_cut_start(text, room), "cut_start {text:?} room={room}");
                assert_eq!(
                    overflowing(&app, text, room),
                    ref_overflowing(&app, text, room),
                    "overflowing {text:?} room={room}"
                );
                assert_eq!(
                    pre_wrapped(&app, text, room),
                    ref_pre_wrapped(text, room),
                    "pre_wrapped {text:?} room={room}"
                );
            }
        }
    }
}
