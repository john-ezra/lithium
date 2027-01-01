//! The files that follow their messages, as [`Following`] says: a message goes ahead of its files, which are handed to
//! the link a piece at a time, only so many ahead of the daemon's answers, so that a key, a stop, or an answer sent
//! meanwhile waits behind no more than those. Each new connection is sent what the daemon does not keep of them, from
//! the start. A message its thread took is never sent again for that: the daemon takes a file of any message the
//! thread still holds.

use super::{Daemon, Daemons, SubmittedMessage};
use crate::machine::{Machine, ThreadAt};
use lithium_protocol::{
    Bytes, FILES_FOLLOW, Failure, FailureKind, Following, SendId, SentFile, ThreadId, Upload, request,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Of a file's bytes, which with its line's other members stays within the 16 KiB a daemon writes in one turn.
const PIECE: usize = 12_000;

/// How many pieces may wait for the daemon's answer: about what a slow link carries in half a second, which is then
/// the most that anything sent meanwhile waits behind. It is also what the window of a link between machines lets a
/// line of any length have under way, so a file goes no slower there in pieces. A phone's own connection has no such
/// window, and a file on a fast one that is far away goes slower than it might.
const AHEAD: usize = 8;

/// A file that follows its message, as a connection was told of it. Kept with the message for the app that replaces
/// this one, which could not tell otherwise that a message its thread holds is still owed a file.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Follows {
    /// Which of the message's files.
    file: usize,
    named: Following,
    /// How many of its bytes the current connection was handed.
    #[serde(skip)]
    sent: u64,
    /// The daemon said it keeps it, which no later connection is sent again.
    kept: bool,
}

impl SubmittedMessage {
    /// As a connection is handed it. Where `follow`, the connection's daemon takes files after their message, and
    /// each file with anything in it follows this one from its start, unless the daemon keeps it already.
    pub(super) fn message(&mut self, thread: ThreadId, follow: bool) -> request::Send {
        let before = std::mem::take(&mut self.following);
        let sent = |(file, upload): (usize, &Upload)| {
            if !follow || upload.bytes.0.is_empty() {
                return SentFile::Whole(upload.clone());
            }
            // Its hash is worked out once.
            let known = before.iter().find(|known| known.file == file);
            let named = known.map_or_else(|| upload.following(), |known| known.named.clone());
            let kept = known.is_some_and(|known| known.kept);
            self.following.push(Follows { file, named: named.clone(), sent: 0, kept });
            SentFile::Following(named)
        };
        let attachments = self.files.iter().enumerate().map(sent).collect();
        let (send_id, agent, selection) = (self.send_id, self.agent.clone(), self.selection.clone());
        let text = crate::comments::sent(&self.text, &self.contexts);
        request::Send { thread, text, send_id, agent, selection, steer: self.steer, attachments }
    }

    /// Whether the daemon keeps every file that follows it.
    pub(super) fn whole(&self) -> bool {
        self.following.iter().all(|file| file.kept)
    }

    /// The connection it was handed to is gone, and with it what that held of a file not yet whole.
    pub(super) fn dropped(&mut self) {
        self.handed = false;
        self.following.iter_mut().for_each(|file| file.sent = 0);
    }

    fn next_piece(&self, thread: ThreadId) -> Option<(usize, request::Piece)> {
        let Follows { file, named, sent, .. } =
            self.following.iter().find(|file| !file.kept && file.sent < file.named.size)?;
        let bytes = &self.files[*file].bytes.0;
        let from = *sent as usize;
        let bytes = Bytes(bytes[from..bytes.len().min(from + PIECE)].to_vec());
        Some((*file, request::Piece { thread, sha256: named.sha256, at: *sent, bytes }))
    }

    fn file(&mut self, file: usize) -> Option<&mut Follows> {
        self.following.iter_mut().find(|follows| follows.file == file)
    }
}

impl Daemon {
    /// Each the thread was sent whose files may still follow it, those it took first, as they were sent first.
    fn sent_to(&mut self, thread: ThreadId) -> impl Iterator<Item = &mut SubmittedMessage> {
        let sent = [self.following.get_mut(&thread), self.submitted.get_mut(&thread)];
        sent.into_iter().flatten().flatten()
    }

    /// Of a message its thread took, or one the connection was handed, which the daemon takes ahead of this.
    fn next_piece(&self) -> Option<(ThreadId, SendId, usize, request::Piece)> {
        let handed = each(&self.submitted).filter(|(_, sent)| sent.handed);
        each(&self.following)
            .chain(handed)
            .find_map(|(thread, sent)| sent.next_piece(thread).map(|(file, piece)| (thread, sent.send_id, file, piece)))
    }

    /// Why the daemon will not keep a file of a message it is still being sent, where it said so. A thread that no
    /// longer holds the message, which was removed from it or reverted, is owed none of its files and says nothing.
    fn piece_answered(
        &mut self,
        thread: ThreadId,
        (send_id, file): (SendId, usize),
        end: u64,
        held: Result<u64, Failure>,
    ) -> Option<String> {
        self.pieces = self.pieces.saturating_sub(1);
        let message = self.sent_to(thread).find(|sent| sent.send_id == send_id)?;
        let failed = match (held, message.file(file)?) {
            (Ok(held), follows) if held == follows.named.size => {
                follows.kept = true;
                None
            }
            // The daemon is not where this piece should have left it, so the file goes on from where it is.
            (Ok(held), follows) if held != end => {
                follows.sent = held;
                None
            }
            (Ok(_), _) => None,
            (Err(failure), _) => {
                message.following.clear();
                (failure.kind != FailureKind::NotFound).then_some(failure.message)
            }
        };
        self.following.retain(|_, sent| {
            sent.retain(|sent| !sent.whole());
            !sent.is_empty()
        });
        failed
    }

    /// The thread took these, and each stays while its files follow it.
    pub(super) fn follow_taken(&mut self, thread: ThreadId, taken: Vec<SubmittedMessage>) {
        let following: Vec<_> = taken.into_iter().filter(|sent| !sent.whole()).collect();
        if !following.is_empty() {
            self.following.entry(thread).or_default().extend(following);
        }
    }
}

fn each(sent: &HashMap<ThreadId, Vec<SubmittedMessage>>) -> impl Iterator<Item = (ThreadId, &SubmittedMessage)> {
    sent.iter().flat_map(|(thread, sent)| sent.iter().map(move |sent| (*thread, sent)))
}

impl Daemons {
    /// Whether the machine's daemon takes a message's files after the message, by its current connection.
    pub(super) fn files_follow(&self, machine: Machine) -> bool {
        self.transport.borrow().offers(machine, FILES_FOLLOW)
    }

    /// Whether the machine's daemon takes up a failed run again, by its current connection.
    pub fn resumes_runs(&self, machine: Machine) -> bool {
        self.transport.borrow().offers(machine, lithium_protocol::RESUME_RUNS)
    }

    /// Whether files are still following a message the thread took.
    pub(super) fn sending_files(&self, id: ThreadAt) -> bool {
        self.each.get(&id.machine).is_some_and(|daemon| daemon.following.contains_key(&id.id))
    }

    /// Hands the link the next pieces of the files following the messages the machine's connection was handed.
    pub(super) fn send_pieces(&mut self, machine: Machine) {
        loop {
            let Some(daemon) = self.each.get(&machine) else { return };
            let Some((thread, send_id, file, piece)) = daemon.next_piece().filter(|_| daemon.pieces < AHEAD) else {
                return;
            };
            let end = piece.at + piece.bytes.0.len() as u64;
            let id = ThreadAt::new(machine, thread);
            let answered = move |daemons: &mut Daemons, _, held: Result<u64, Failure>| {
                let failed = daemons.daemon(machine).piece_answered(thread, (send_id, file), end, held);
                if let Some(reason) = failed {
                    daemons.tell_not_kept(id, send_id, reason);
                }
                daemons.send_pieces(machine);
            };
            if self.call_quietly(machine, piece, answered).is_err() {
                return;
            }
            let daemon = self.daemon(machine);
            daemon.pieces += 1;
            if let Some(follows) =
                daemon.sent_to(thread).find(|sent| sent.send_id == send_id).and_then(|sent| sent.file(file))
            {
                follows.sent = end;
            }
        }
    }
}
