//! Windows keeps no private project files yet: no checkout's folder is opened, so nothing past it is reached.

use super::Stamp;
use std::fs::File;
use std::io;
use std::path::Path;

fn unavailable() -> io::Error {
    io::Error::other("Private project files are not yet available on Windows.")
}

pub(super) fn directory(_: &Path) -> io::Result<File> {
    Err(unavailable())
}

pub(super) fn parent<'a>(_: &File, _: &'a str, _: bool) -> io::Result<(File, &'a str)> {
    Err(unavailable())
}

pub(super) fn shareable(_: &File, _: &str) -> bool {
    false
}

pub(super) fn stamped(_: &File, _: &str) -> Option<Stamp> {
    None
}

pub(super) fn contents(_: &File, _: &str) -> io::Result<Option<Vec<u8>>> {
    Err(unavailable())
}

pub(super) fn install(_: &File, _: &str, _: Option<&[u8]>, _: &[u8]) -> io::Result<Stamp> {
    Err(unavailable())
}
