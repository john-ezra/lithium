//! Fitting text into the columns the screen has for it, measured as the app's terminal draws it.

use opentui::input::strip_ansi_sequences;
use opentui::prelude::App;

/// How many columns `text` takes in `app`'s terminal.
pub fn columns(app: &App, text: &str) -> usize {
    let measured = app.session().context().text_width(text, app.width_method());
    // Text the terminal's own measure fails on is taken as a column a character.
    measured.map_or_else(|_| text.chars().count(), |width| width as usize)
}

/// `text` in at most `room` of `app`'s columns, cut at its end, which an ellipsis then marks, if it is longer.
pub fn cut_end(app: &App, text: &str, room: usize) -> String {
    if columns(app, text) <= room {
        return text.to_owned();
    }
    // The room beside the ellipsis, which takes a column.
    let Some(beside) = room.checked_sub(1) else {
        return String::new();
    };
    let starts = text.char_indices().skip(1).map(|(at, _)| &text[..at]);
    format!("{}…", longest(app, starts, beside).trim_end())
}

/// `text` in at most `room` of `app`'s columns, cut at its start, which an ellipsis then marks, if it is longer, so
/// that its end stays: the end of a path is what tells one folder from another.
pub fn cut_start(app: &App, text: &str, room: usize) -> String {
    if columns(app, text) <= room {
        return text.to_owned();
    }
    // The room beside the ellipsis, which takes a column.
    let Some(beside) = room.checked_sub(1) else {
        return String::new();
    };
    let ends = text.char_indices().rev().map(|(at, _)| &text[at..]);
    format!("…{}", longest(app, ends, beside))
}

/// The longest of `pieces`, each a character longer than the last, that fits in `room` of `app`'s columns.
fn longest<'a>(app: &App, pieces: impl Iterator<Item = &'a str>, room: usize) -> &'a str {
    pieces.take_while(|piece| columns(app, piece) <= room).last().unwrap_or_default()
}

/// `text` as a terminal would leave it to read: without its escape sequences, each of which ends by its line's end
/// at the latest, and each line as [`as_left`] leaves it.
pub fn printable(text: &str) -> String {
    text.split('\n').map(|line| as_left(&strip_ansi_sequences(line))).collect::<Vec<_>>().join("\n")
}

/// `line`, of no escape sequences, as a terminal leaves it: a carriage return goes back to the line's start, where
/// what follows writes over what was there, a tab is four spaces, and other control characters show nothing.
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

/// `text`, from outside, as one printable line, for what shows a name or a title in a row of its own: as
/// [`printable`] leaves it, each line break a space.
pub fn one_line(text: &str) -> String {
    printable(text).replace('\n', " ")
}

/// `folder` as the user knows it: the home directory, `home`, as `~`.
pub fn folder_as_shown(folder: &str, home: Option<&str>) -> String {
    // A home of only slashes is the root, from which folders show as they are rather than from a `~`.
    let home = home.map(|home| home.trim_end_matches('/')).filter(|home| !home.is_empty());
    match home.and_then(|home| folder.strip_prefix(home)) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => folder.to_owned(),
    }
}

/// `text` in lines of at most `room` columns: broken where it breaks, and else between words or after a slash in
/// one, as a path reads best, a piece too long for a line in pieces that fill it.
pub fn wrapped(app: &App, text: &str, room: usize) -> Vec<String> {
    if room == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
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
                while columns(app, rest) > room {
                    let filled = longest(app, rest.char_indices().skip(1).map(|(at, _)| &rest[..at]), room);
                    // A character wider than the line goes on a line of its own, where the row clips it.
                    let filled =
                        if filled.is_empty() { &rest[..rest.chars().next().map_or(0, char::len_utf8)] } else { filled };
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

/// `text` as [`wrapped`] breaks it into lines of `room` columns, but in at most `rows` of them, the last cut where it
/// runs on, which an ellipsis then marks.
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

/// `hints`, the most important first, joined in a title that takes at most `room` of `app`'s columns: as many as
/// fit, dropped from the least important end.
pub fn fitted(app: &App, hints: &[&str], room: usize) -> String {
    (1..=hints.len())
        .rev()
        .map(|kept| format!(" {} ", hints[..kept].join(" · ")))
        .find(|title| columns(app, title) <= room)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentui::testing::TestApp;

    #[test]
    fn a_text_too_long_is_cut_at_its_end_or_its_start_and_an_ellipsis_marks_the_cut() {
        let app = TestApp::new(80, 24);

        assert_eq!(cut_end(&app, "Fix the flaky test", 18), "Fix the flaky test");
        assert_eq!(cut_end(&app, "Fix the flaky test", 10), "Fix the f…");
        assert_eq!(cut_end(&app, "Fix the flaky test", 9), "Fix the…");
        assert_eq!(cut_end(&app, "Fix the flaky test", 1), "…");
        assert_eq!(cut_start(&app, "/home/someone/projects/nullcode", 31), "/home/someone/projects/nullcode");
        assert_eq!(cut_start(&app, "/home/someone/projects/nullcode", 12), "…ts/nullcode");
        assert_eq!(cut_start(&app, "/home/someone/projects/nullcode", 1), "…");
        for room in 0..40 {
            assert!(columns(&app, &cut_end(&app, "Fix the flaky test", room)) <= room);
            assert!(columns(&app, &cut_start(&app, "/home/someone/projects/nullcode", room)) <= room);
        }
    }

    /// A wide character, such as one of Chinese or an emoji, takes two columns, as the terminal draws it.
    #[test]
    fn a_text_of_wide_characters_is_measured_and_cut_by_the_columns_the_terminal_draws_it_in() {
        let app = TestApp::new(80, 24);

        assert_eq!(columns(&app, "修复 🚀"), 7);
        assert_eq!(cut_end(&app, "修复套接字模块", 6), "修复…");
        assert_eq!(cut_start(&app, "~/项目/代码", 6), "…/代码");
        assert_eq!(fitted(&app, &["🚀 launch", "esc back"], 12), " 🚀 launch ");
        for room in 0..20 {
            assert!(columns(&app, &cut_end(&app, "修复套接字模块 🚀🚀", room)) <= room);
            assert!(columns(&app, &cut_start(&app, "🚀🚀 ~/项目/代码", room)) <= room);
        }
    }

    /// What a tool wrote reads as a terminal would leave it: a carriage return goes back to the start of its line,
    /// where only what follows writes over what was there; an escape sequence in any of its forms goes, payload and
    /// all; and one left unfinished ends with its line, never taking the next.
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
    fn a_text_is_wrapped_between_words_and_after_slashes_into_lines_that_fit_and_cut_where_it_has_too_few() {
        let app = TestApp::new(80, 24);
        let reason = "Cannot open it: this daemon has no thread by that number";

        assert_eq!(wrapped(&app, reason, 28), ["Cannot open it: this daemon", "has no thread by that number"]);
        assert_eq!(wrapped(&app, "one\ntwo  three", 20), ["one", "two three"]);
        assert_eq!(wrapped(&app, "/a/very/long/path/name", 8), ["/a/very/", "long/", "path/", "name"]);
        let request = "? Write /home/someone/project/notes.txt";
        assert_eq!(wrapped(&app, request, 25), ["? Write /home/someone/", "project/notes.txt"]);
        assert_eq!(wrapped(&app, "abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrapped(&app, "修复套接字", 4), ["修复", "套接", "字"]);
        assert_eq!(wrapped_within(&app, reason, 28, 1), ["Cannot open it: this daemon…"]);
        assert_eq!(wrapped_within(&app, reason, 28, 5), wrapped(&app, reason, 28));
        assert!(wrapped_within(&app, reason, 28, 0).is_empty());
        for room in 1..30 {
            assert!(wrapped(&app, reason, room).iter().all(|line| columns(&app, line) <= room), "{room}");
        }
    }

    #[test]
    fn a_folder_in_the_home_directory_shows_from_a_tilde_and_any_other_as_it_is() {
        let home = Some("/home/someone");

        assert_eq!(folder_as_shown("/home/someone/project", home), "~/project");
        assert_eq!(folder_as_shown("/home/someone", home), "~");
        assert_eq!(folder_as_shown("/home/someone-else/project", home), "/home/someone-else/project");
        assert_eq!(folder_as_shown("/srv/project", home), "/srv/project");
        assert_eq!(folder_as_shown("/srv/project", Some("/")), "/srv/project");
        assert_eq!(folder_as_shown("/srv/project", None), "/srv/project");
        assert_eq!(folder_as_shown("/home/someone/project", Some("/home/someone/")), "~/project");
        assert_eq!(folder_as_shown("/home/someone", Some("/home/someone//")), "~");
    }
}
