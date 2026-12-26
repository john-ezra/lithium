//! How a view's keys are laid along its keys line, whichever app draws them: on one line, the least useful giving way
//! where room runs out; or broken over as few lines as hold them all, as evenly as that many allow. Each takes `wide`,
//! the width the app draws a run of hints at, in whatever unit it lays out by, the space around and between them
//! included.

use super::{Command, Hint, Keys, Shortcut, entry_of};

/// The hints as a keys line names them: a view's own action with a place under the leader by that place, as a command
/// is named by its own, while there is a leader.
pub fn named(mut hints: Vec<Hint>, keys: &Keys) -> Vec<Hint> {
    for hint in &mut hints {
        if keys.leader().is_some()
            && let Some((_, steps)) = hint.local_sequence
        {
            hint.key = keys.label(Shortcut::Led(steps)).into();
        }
    }
    hints
}

/// A row of keys a view names on lines of its own ends with the key to the keys view, which lists every one, where it
/// names any.
pub fn row(hints: &[Hint], keys: &Keys) -> Vec<Hint> {
    let more = (!hints.is_empty())
        .then(|| keys.hint(Command::Keys, entry_of(Command::Keys).hint, |command| command == Command::Keys))
        .flatten();
    hints.iter().cloned().chain(more).collect()
}

/// As many as fit `room` on one line, from the first, the most useful.
pub fn fitting(hints: &[Hint], room: usize, wide: impl Fn(&[&Hint]) -> usize) -> Vec<&Hint> {
    let mut kept: Vec<&Hint> = hints.iter().collect();
    while !kept.is_empty() && wide(&kept) > room {
        kept.pop();
    }
    kept
}

/// Broken as narrow as takes no more lines, so that the lines hold about as many keys each and the last is not left
/// with one or two. A hint wider than `room` has a line of its own, where the app cuts it.
pub fn wrapped(hints: &[Hint], room: usize, wide: impl Fn(&[&Hint]) -> usize) -> Vec<Vec<&Hint>> {
    let rows = broken(hints, room, usize::MAX, &wide).len();
    // A narrower line never takes fewer lines, so the narrowest that takes no more is found by halving.
    let (mut narrowest, mut wider) = (1, room);
    while narrowest < wider {
        let middle = narrowest + (wider - narrowest) / 2;
        match broken(hints, middle, usize::MAX, &wide).len() == rows {
            true => wider = middle,
            false => narrowest = middle + 1,
        }
    }
    broken(hints, wider, usize::MAX, &wide)
}

/// Each line as full as `room` allows, at most `rows` of them.
pub fn broken(hints: &[Hint], room: usize, rows: usize, wide: impl Fn(&[&Hint]) -> usize) -> Vec<Vec<&Hint>> {
    let mut lines: Vec<Vec<&Hint>> = Vec::new();
    for hint in hints {
        if let Some(last) = lines.last_mut() {
            last.push(hint);
            if wide(last) <= room {
                continue;
            }
            last.pop();
        }
        if lines.len() == rows {
            break;
        }
        lines.push(vec![hint]);
    }
    lines
}
