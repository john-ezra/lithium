//! What the user saved on this machine to be kept secret, such as the value of an account's sensitive variable. Each is
//! a file of its own, readable only by the user, in a folder only the user may enter, under an id made for it: whoever
//! keeps a secret records the id and nothing else. A value is written whole beside its file and renamed into place. It
//! is read only to be handed to what its keeper names, and no error or log line holds one.

use crate::store::replace;
use lithium_protocol::{SendId, make_private, private_folder};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(crate) struct Secrets(PathBuf);

impl Secrets {
    /// The folder is made private to this user whether it is new or not.
    pub(crate) fn open(folder: &Path) -> io::Result<Self> {
        private_folder().recursive(true).create(folder)?;
        make_private(folder)?;
        // Left by a daemon that died as it wrote a value.
        for entry in std::fs::read_dir(folder)?.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == "incoming") {
                let _ = std::fs::remove_file(path);
            }
        }
        Ok(Self(folder.to_owned()))
    }

    /// Under an id of its own, so that the id a keeper already holds never names another value, or part of one.
    pub(crate) fn keep(&self, value: &str) -> io::Result<SendId> {
        let id = SendId::new()?;
        replace(&self.file(id), value.as_bytes())?;
        Ok(id)
    }

    pub(crate) fn read(&self, id: SendId) -> io::Result<String> {
        std::fs::read_to_string(self.file(id))
    }

    /// One already gone counts as forgotten.
    pub(crate) fn forget(&self, id: SendId) -> io::Result<()> {
        match std::fs::remove_file(self.file(id)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    fn file(&self, id: SendId) -> PathBuf {
        self.0.join(id.to_string())
    }
}
