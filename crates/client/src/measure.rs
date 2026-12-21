//! How an app measures what it draws, so that the library can say what fits where the app lays it out: a terminal
//! counts columns, a window pixels.

/// Measured in whatever unit the app lays out by.
pub trait Measure {
    fn width(&self, text: &str) -> usize;
    /// As much of the start of `text` as fits in `room`, ending in an ellipsis where it was cut.
    fn cut(&self, text: &str, room: usize) -> String;
    /// The room `count` characters take.
    fn chars(&self, count: usize) -> usize;
}
