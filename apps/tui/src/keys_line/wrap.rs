//! Fit the terminal's action labels to the available columns.

use super::Hint;

/// Broken as narrow as takes no more lines, so that the lines hold about as many actions each and the last is not left
/// with one or two. A hint wider than `room` has a line of its own, where the app cuts it.
pub(super) fn wrapped(hints: &[Hint], room: usize, wide: impl Fn(&[&Hint]) -> usize) -> Vec<Vec<&Hint>> {
    let rows = broken(hints, room, &wide).len();
    // A narrower line never takes fewer lines, so the narrowest that takes no more is found by halving.
    let (mut narrowest, mut wider) = (1, room);
    while narrowest < wider {
        let middle = narrowest + (wider - narrowest) / 2;
        match broken(hints, middle, &wide).len() == rows {
            true => wider = middle,
            false => narrowest = middle + 1,
        }
    }
    broken(hints, wider, &wide)
}

/// Each line as full as `room` allows.
fn broken(hints: &[Hint], room: usize, wide: impl Fn(&[&Hint]) -> usize) -> Vec<Vec<&Hint>> {
    let mut lines: Vec<Vec<&Hint>> = Vec::new();
    for hint in hints {
        if let Some(last) = lines.last_mut() {
            last.push(hint);
            if wide(last) <= room {
                continue;
            }
            last.pop();
        }
        lines.push(vec![hint]);
    }
    lines
}
