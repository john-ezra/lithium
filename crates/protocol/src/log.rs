//! What the daemon and its clients write to stderr, their log, which holds no conversation content.

use std::backtrace::{Backtrace, BacktraceStatus};

/// Has every later panic logged as `program` and where it happened, never by its message, which may be formatted
/// from anything the program had in hand, and with a backtrace when the environment asks for one. A hook set after
/// this one, such as one that restores the terminal first, still reaches it.
pub fn log_panics_by_place_only(program: &'static str) {
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map_or_else(|| "an unknown place".to_owned(), ToString::to_string);
        let backtrace = Backtrace::capture();
        let backtrace = match backtrace.status() {
            BacktraceStatus::Captured => format!("\n{backtrace}"),
            _ => String::new(),
        };
        eprintln!("{program}: panicked at {place}, which is a bug; its message is left out of the log{backtrace}");
    }));
}
