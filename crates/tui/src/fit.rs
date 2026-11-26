//! Fitting text into the columns the screen has for it.
//!
//! Each character is taken as one column. Text of wider characters runs past its room, where the row it is in clips
//! it, so a frame never breaks, though such a text may lose the end that fitting meant to keep.

/// How many columns `text` takes.
pub fn columns(text: &str) -> usize {
    text.chars().count()
}

/// `text` in at most `room` columns, cut at its end, which an ellipsis then marks, if it is longer.
pub fn cut_end(text: &str, room: usize) -> String {
    if columns(text) <= room {
        return text.to_owned();
    }
    let kept: String = text.chars().take(room.saturating_sub(1)).collect();
    if room == 0 { kept } else { format!("{}…", kept.trim_end()) }
}

/// `text` in at most `room` columns, cut at its start, which an ellipsis then marks, if it is longer, so that its end
/// stays: the end of a path is what tells one folder from another.
pub fn cut_start(text: &str, room: usize) -> String {
    let length = columns(text);
    if length <= room {
        return text.to_owned();
    }
    let kept: String = text.chars().skip(length + 1 - room.max(1)).collect();
    if room == 0 { kept } else { format!("…{kept}") }
}

/// `folder` as the user knows it: the home directory, `home`, as `~`.
pub fn folder_as_shown(folder: &str, home: Option<&str>) -> String {
    match home.filter(|home| !home.is_empty() && *home != "/").and_then(|home| folder.strip_prefix(home)) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => folder.to_owned(),
    }
}

/// `hints`, the most important first, joined in a title that takes at most `room` columns: as many as fit, dropped
/// from the least important end.
pub fn fitted(hints: &[&str], room: usize) -> String {
    (1..=hints.len())
        .rev()
        .map(|kept| format!(" {} ", hints[..kept].join(" · ")))
        .find(|title| columns(title) <= room)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_too_long_is_cut_at_its_end_or_its_start_and_an_ellipsis_marks_the_cut() {
        assert_eq!(cut_end("Fix the flaky test", 18), "Fix the flaky test");
        assert_eq!(cut_end("Fix the flaky test", 10), "Fix the f…");
        assert_eq!(cut_end("Fix the flaky test", 9), "Fix the…");
        assert_eq!(cut_end("Fix the flaky test", 1), "…");
        assert_eq!(cut_start("/home/someone/projects/nullcode", 31), "/home/someone/projects/nullcode");
        assert_eq!(cut_start("/home/someone/projects/nullcode", 12), "…ts/nullcode");
        assert_eq!(cut_start("/home/someone/projects/nullcode", 1), "…");
        for room in 0..40 {
            assert!(columns(&cut_end("Fix the flaky test", room)) <= room.max(1));
            assert!(columns(&cut_start("/home/someone/projects/nullcode", room)) <= room.max(1));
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
    }
}
