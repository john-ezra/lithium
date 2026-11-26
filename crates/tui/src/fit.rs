//! Fitting text into the columns the screen has for it, measured as the app's terminal draws it.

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
