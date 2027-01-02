// Windows lacks the descriptor-relative file operations used to guard the working copy.
use super::Entry;
use std::io;
use std::path::Path;

pub(super) struct Root;

impl Root {
    pub(super) fn open(_: &Path, _: bool) -> Result<Self, String> {
        Err("Isolated file copies are not yet available on Windows.".into())
    }

    pub(super) fn aliases(&self, _: &str, _: &str) -> io::Result<bool> {
        unreachable!()
    }

    pub(super) fn read(&self, _: &str) -> io::Result<Option<(Vec<u8>, bool, bool)>> {
        unreachable!()
    }

    pub(super) fn create(&self, _: &str, _: &[u8], _: &Entry) -> io::Result<()> {
        unreachable!()
    }
}
