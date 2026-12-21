//! What the interface says of the threads a daemon has on disk and does not list, so that none goes missing unsaid. The
//! words are the client library's.

use crate::fit::one_line;
use lithium_client::data::ThreadNotLoaded;
use opentui::prelude::App;

/// `home` is the one folders are shown from, and `machine` the name of the daemon's machine where it is not this one.
pub fn message(app: &App, not_loaded: &[ThreadNotLoaded], home: Option<&str>, machine: Option<&str>) -> Option<String> {
    lithium_client::down::not_loaded(not_loaded, home, machine).map(|said| one_line(app, &said))
}
