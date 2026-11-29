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
    let starts = cuts(app, text).map(|at| &text[..at]);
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
    let ends = cuts(app, text).rev().map(|at| &text[at..]);
    format!("…{}", longest(app, ends, beside))
}

/// The fewest columns of `app` that `text` shows in, cut at its end: its first character, with whatever belongs to
/// it, and the ellipsis; or the whole of it, if that is no wider.
pub fn least(app: &App, text: &str) -> usize {
    let whole = columns(app, text);
    cuts(app, text).next().map_or(whole, |at| whole.min(columns(app, &text[..at]) + 1))
}

/// Where `text` may be cut: before each of its characters, but the first, that takes a column of `app`'s of its
/// own. One that takes none, such as a combining mark, a variation selector, or a joiner, belongs with the character
/// before it, and parted from it would attach to whatever came before it instead, which it can make wider.
fn cuts<'a>(app: &'a App, text: &'a str) -> impl DoubleEndedIterator<Item = usize> + 'a {
    text.char_indices().filter(|&(at, char)| at > 0 && own_column(app, char)).map(|(at, _)| at)
}

/// Whether `char` takes a column of `app`'s of its own.
fn own_column(app: &App, char: char) -> bool {
    columns(app, char.encode_utf8(&mut [0; 4])) > 0
}

/// The longest of `pieces`, each longer than the last, that fits in `room` of `app`'s columns.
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

/// `text`, from outside, as one printable line wherever it is written: as [`printable`] leaves it, in its words,
/// each parted from the next by one space, whatever white space or line breaks parted them, with nothing before the
/// first or after the last.
pub fn printable_line(text: &str) -> String {
    printable(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text`, from outside, as one printable line, for what shows a name or a title in a row of its own: as
/// [`printable_line`] leaves it, each word starting with a character that takes a column of its own: what comes
/// before that, such as a combining mark or a variation selector, has nothing of its own to attach to, and would
/// attach to whatever shows before the word, which it can make wider than it measures.
pub fn one_line(app: &App, text: &str) -> String {
    let line = printable_line(text);
    let words = line.split(' ').map(|word| word.trim_start_matches(|char| !own_column(app, char)));
    words.filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// `reason`, a reason from outside put in the interface's own words, as [`one_line`] leaves it, or, if nothing of it
/// shows, words that say so, so that the words around it still say something true.
pub fn shown_reason(app: &App, reason: &str) -> String {
    match one_line(app, reason) {
        reason if reason.is_empty() => "the reason given shows as nothing".to_owned(),
        reason => reason,
    }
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

/// `text` in lines of at most `room` columns: as [`printable`] leaves it, so that it is measured as it shows, broken
/// where it breaks, and else between words or after a slash in one, as a path reads best, a piece too long for a line
/// in pieces that fill it.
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
                while columns(app, rest) > room {
                    let filled = longest(app, cuts(app, rest).map(|at| &rest[..at]), room);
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

/// `line`, of no line break and as [`printable`] leaves it, in pieces of at most `room` columns, as a browser wraps text
/// whose spaces all count, as T3 Code shows a tool's output: each piece ends at the last word that fits, the spaces
/// after it going with the break, and a word longer than `room` is broken as [`broken`] breaks it.
pub fn pre_wrapped(app: &App, line: &str, room: usize) -> Vec<String> {
    let room = room.max(1);
    let (mut pieces, mut rest) = (Vec::new(), line);
    while columns(app, rest) > room {
        let fits = longest(app, cuts(app, rest).map(|at| &rest[..at]), room);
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

/// `line`, of no line break and as [`printable`] leaves it, in pieces of at most `room` columns, each as full as it
/// can be, broken wherever a character starts, as code reads, whose spaces all count: at least one piece, empty for an
/// empty line, and a character wider than `room` alone in one, where the row clips it.
pub fn broken(app: &App, line: &str, room: usize) -> Vec<String> {
    let room = room.max(1);
    if line.is_ascii() {
        let pieces = line.as_bytes().chunks(room).map(|piece| String::from_utf8_lossy(piece).into_owned());
        let pieces: Vec<String> = pieces.collect();
        return if pieces.is_empty() { vec![String::new()] } else { pieces };
    }
    let (mut pieces, mut piece, mut taken) = (Vec::new(), String::new(), 0);
    let starts = cuts(app, line).chain([line.len()]);
    let mut from = 0;
    for to in starts {
        let character = &line[from..to];
        from = to;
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

/// `hints`, the most important first, joined in a title that takes at most `room` of `app`'s columns: as many as
/// fit, dropped from the least important end.
pub fn fitted(app: &App, hints: &[&str], room: usize) -> String {
    (1..=hints.len())
        .rev()
        .map(|kept| format!(" {} ", hints[..kept].join(" · ")))
        .find(|title| columns(app, title) <= room)
        .unwrap_or_default()
}

/// `hints`, the most important first, in lines of at most `room` of `app`'s columns, each hint whole on its line and
/// set off as [`fitted`] sets them off, in at most `rows` lines: those the lines have no room for are dropped from the
/// least important end, and a hint too long for a line alone is cut to it.
pub fn fitted_lines(app: &App, hints: &[&str], room: usize, rows: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for hint in hints {
        if let Some(last) = lines.last_mut() {
            let longer = format!("{last} · {hint}");
            if columns(app, &longer) < room {
                *last = longer;
                continue;
            }
        }
        if lines.len() == rows {
            break;
        }
        lines.push(format!(" {}", cut_end(app, hint, room.saturating_sub(2))));
    }
    lines
}

/// `hints`, as [`fitted`] joins them, but where they do not all fit, those that yield give way first, the last of them
/// first, so that the keys that matter most keep their place however many come before them.
pub fn fitted_yielding(app: &App, mut hints: Vec<(String, bool)>, room: usize) -> String {
    fn named(hints: &[(String, bool)]) -> Vec<&str> {
        hints.iter().map(|(hint, _)| hint.as_str()).collect()
    }
    let fits = |hints: &[(String, bool)]| columns(app, &format!(" {} ", named(hints).join(" · "))) <= room;
    while !fits(&hints)
        && let Some(last) = hints.iter().rposition(|(_, yields)| *yields)
    {
        hints.remove(last);
    }
    fitted(app, &named(&hints), room)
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

    /// A name or a title from outside shows as one line of its words, parted by one space each, whatever parted
    /// them, with nothing before or after them, and none of them starting with what attaches to a character before.
    #[test]
    fn a_text_from_outside_is_one_line_of_its_words_each_starting_with_a_character_of_its_own() {
        let app = TestApp::new(80, 24);
        let cases = [
            ("Fix the flaky test", "Fix the flaky test"),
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

    /// A character that takes no column of its own, such as a variation selector, stays with the one before it when
    /// a text is cut, so that it never follows the ellipsis, where it would widen it.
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
        assert_eq!(wrapped(&app, "a\tb \x1b]0;payload\x07c\r\nd", 20), ["a b c", "d"]);
        assert_eq!(wrapped_within(&app, reason, 28, 1), ["Cannot open it: this daemon…"]);
        assert_eq!(wrapped_within(&app, reason, 28, 5), wrapped(&app, reason, 28));
        assert!(wrapped_within(&app, reason, 28, 0).is_empty());
        for room in 1..30 {
            assert!(wrapped(&app, reason, room).iter().all(|line| columns(&app, line) <= room), "{room}");
        }
    }

    /// A line of code is broken where it reaches the end of its room, wherever that is, with every space kept, and a
    /// character is never parted from what belongs to it.
    #[test]
    fn a_line_of_code_is_broken_into_full_pieces_keeping_every_space() {
        let app = TestApp::new(80, 24);

        assert_eq!(broken(&app, "    let x = 1;", 6), ["    le", "t x = ", "1;"]);
        assert_eq!(broken(&app, "", 6), [""]);
        assert_eq!(broken(&app, "修复套接字", 4), ["修复", "套接", "字"]);
        assert_eq!(broken(&app, "a修", 2), ["a", "修"]);
        assert_eq!(broken(&app, "e\u{0301}e\u{0301}e\u{0301}", 2), ["e\u{0301}e\u{0301}", "e\u{0301}"]);
        assert_eq!(broken(&app, "修", 1), ["修"]);
        for room in 1..12 {
            for line in ["  fn main() { 修复 🚀 }", "x\u{FE0F}y  z"] {
                let pieces = broken(&app, line, room);
                assert_eq!(pieces.concat(), line);
                assert!(pieces.iter().all(|piece| columns(&app, piece) <= room.max(2)), "{line:?} {room}");
            }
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
