//! What the user is told when what they sent from the box did not take: a message the daemon refused or never showed
//! it took, a new thread it would not make, an edit of a waiting message it did not make. The library has already put
//! the words back, in the box or, of a command, apart from it; each app shows the box as the library holds it and says
//! one of these, with the reason as it shows reasons.

use crate::daemons::NotChanged;
use crate::goal;

/// Said where the link dropped for good with something sent that the daemon had yet to show it took.
pub const GAVE_UP: &str = "The connection dropped before the send was confirmed. The daemon may or may not have it, so check the thread before trying again.";

/// Of a message the daemon refused. `refused` is the box's refused command, which a `/goal` objective may be.
pub fn not_kept(reason: &str, refused: Option<&str>) -> String {
    put_back(&format!("The daemon could not keep the send: {reason}"), refused)
}

/// Of what was sent that the daemon had yet to show it took as the link dropped for good.
pub fn given_up(refused: Option<&str>) -> String {
    put_back(GAVE_UP, refused)
}

/// Of a new thread the daemon would not make, its first message back in the new thread's box.
pub fn not_started(reason: &str, refused: Option<&str>) -> String {
    put_back(&format!("Cannot start the thread: {reason}"), refused)
}

/// Of an edit or removal of a waiting message the daemon did not make, with its reason as the app shows it.
pub fn not_changed(not_changed: &NotChanged, shown: impl Fn(&str) -> String) -> String {
    match not_changed {
        NotChanged::Edit(reason) => format!("{}. The edit is back in the box.", shown(reason)),
        NotChanged::Removal(reason) => format!("Not removed: {}.", shown(reason)),
    }
}

/// A reason given, put on one line as the app shows text from outside, or where nothing of it shows, words that say so,
/// so that the words around it still say something true.
pub fn reason(one_line: String) -> String {
    match one_line.is_empty() {
        true => "the reason given shows as nothing".to_owned(),
        false => one_line,
    }
}

/// A `/goal` objective refused is kept apart from the box, where the Goal dialog offers it again.
fn put_back(why: &str, refused: Option<&str>) -> String {
    match goal::refused(refused) {
        Some(_) => format!("{why} Reopen Goal to recover the objective."),
        None => why.to_owned(),
    }
}
