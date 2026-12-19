//! The user's home, and the folders and files only the user may open.

#[cfg_attr(unix, path = "places/unix.rs")]
mod platform;

pub use platform::{home, make_private, private_file, private_folder};
