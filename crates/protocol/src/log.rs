//! The log, on stderr, holds no conversation content.

use std::backtrace::{Backtrace, BacktraceStatus};
use std::io::Write as _;

/// Leaves out the panic's message, which may be formatted from anything the program had in hand. A hook set after this
/// one, such as one that restores the terminal first, can still chain to it.
pub fn log_panics_by_place_only(program: &'static str) {
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map_or_else(|| "an unknown place".to_owned(), ToString::to_string);
        let backtrace = Backtrace::capture();
        let backtrace = match backtrace.status() {
            BacktraceStatus::Captured => format!("\n{backtrace}"),
            _ => String::new(),
        };
        // `eprintln!` panics where stderr cannot be written, as where its terminal closed, and a panic in this hook
        // aborts the program.
        let _ = writeln!(
            std::io::stderr(),
            "{program}: panicked at {place}, which is a bug; its message is left out of the log{backtrace}"
        );
    }));
}
