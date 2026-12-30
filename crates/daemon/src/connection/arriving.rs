//! The files a connection is sending after the messages that name them, as [`lithium_protocol::Following`] says. What
//! has come of one is held here, in memory, until all of it has, so it goes with the connection, and the next
//! connection sends the file from its start.

use crate::attachments;
use crate::daemon::Daemon;
use lithium_protocol::{ContentHash, Failure, ThreadId, request};
use std::collections::HashMap;
use std::collections::hash_map::Entry;

#[derive(Default)]
pub(super) struct Arriving(HashMap<(ThreadId, ContentHash), Part>);

struct Part {
    size: u64,
    /// Each name the thread's messages give the file that it is not kept under, since a file is kept under its
    /// name's extension.
    names: Vec<String>,
    bytes: Vec<u8>,
}

pub(super) enum Taken {
    /// So many bytes of the file are held, which is all of it where the daemon keeps it already.
    Held(u64),
    /// All of it, to be kept under each of `names`.
    Whole { names: Vec<String>, bytes: Vec<u8> },
}

impl Arriving {
    /// A file is taken from whoever sends it, where a message its thread holds names it: what is kept of it is the
    /// file named or nothing. A piece that does not start where the last one ended is not taken, and is answered
    /// alike.
    pub(super) async fn take(&mut self, daemon: &Daemon, piece: request::Piece) -> Result<Taken, Failure> {
        let request::Piece { thread, sha256, at, bytes: piece } = piece;
        let mut part = match self.0.entry((thread, sha256)) {
            Entry::Occupied(part) => part,
            Entry::Vacant(new) => {
                let named = daemon.thread(thread).and_then(|thread| thread.names(sha256));
                let Some((size, names)) = named else {
                    return Err(Failure::not_found("No message in the thread names that file."));
                };
                let names = attachments::unkept(daemon.store(), thread, sha256, names).await;
                let names = names.map_err(Failure::failed)?;
                if names.is_empty() {
                    return Ok(Taken::Held(size));
                }
                new.insert_entry(Part { size, names, bytes: Vec::new() })
            }
        };
        let Part { size, bytes, .. } = part.get_mut();
        if at == bytes.len() as u64 && at + piece.0.len() as u64 <= *size {
            bytes.extend(piece.0);
        }
        let held = bytes.len() as u64;
        if held < *size {
            return Ok(Taken::Held(held));
        }
        let Part { names, bytes, .. } = part.remove();
        Ok(Taken::Whole { names, bytes })
    }
}
