//! How the library and its app write a file of the user's in Lithium's state directory.

use lithium_protocol::{private_file, private_folder};
use std::io::{self, Write};
use std::path::Path;

/// Renamed into place so that the file is read whole or not at all, even beside another app writing the same one. The
/// folder and the file are the user's alone.
pub fn write_whole(folder: &Path, incoming: &Path, path: &Path, text: &str) -> io::Result<()> {
    private_folder().recursive(true).create(folder)?;
    let mut file = private_file().write(true).create_new(true).open(incoming)?;
    file.write_all(text.as_bytes())?;
    std::fs::rename(incoming, path)
}
