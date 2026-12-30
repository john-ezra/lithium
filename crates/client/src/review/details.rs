//! What an approval would run with, read before it is answered: each attachment's text, and where a daemon stored one
//! cut short, with a preview, the whole of it once it has been read from the thread's machine.

use super::{LOADING, PREVIEW_ONLY, load_failed};
use crate::client::{Client, Notice, Outcome, Ticket};
use crate::conversation::lines::held;
use crate::daemons::NotSent;
use crate::data::{Attachment, ContentHash, Item};
use crate::link::DROPPED;
use crate::machine::Machine;
use crate::response::Response;
use crate::response::files::FilesResponse;
use std::collections::HashMap;

/// Reading a stored attachment whole.
enum Whole {
    Reading(Ticket),
    Read(String),
    /// In words for the user.
    Failed(String),
}

/// What was read whole of the attachments of one thread's approvals.
#[derive(Default)]
pub struct Details {
    read: HashMap<ContentHash, Whole>,
}

impl Details {
    /// Of another thread: what was read of the last one's is let go.
    pub fn forget(&mut self) {
        self.read.clear();
    }

    /// The attachment stored cut short whose whole text has not been read, the last of them.
    fn cut_short(&self, item: &Item) -> Option<ContentHash> {
        item.attachments.iter().rev().find_map(|attachment| match attachment {
            Attachment::Stored { sha256, preview: Some(_), .. }
                if !matches!(self.read.get(sha256), Some(Whole::Read(_))) =>
            {
                Some(*sha256)
            }
            _ => None,
        })
    }

    /// Whether anything of the approval shows cut short.
    pub fn is_cut_short(&self, item: &Item) -> bool {
        self.cut_short(item).is_some()
    }

    /// Whether what shows cut short is neither being read nor failed to be, so that an app that reads details unasked
    /// has it still to ask for.
    pub fn unread(&self, item: &Item) -> bool {
        self.cut_short(item).is_some_and(|sha256| !self.read.contains_key(&sha256))
    }

    /// Whether what shows cut short could not be read whole, and can be asked for again.
    pub fn failed(&self, item: &Item) -> bool {
        self.cut_short(item).is_some_and(|sha256| matches!(self.read.get(&sha256), Some(Whole::Failed(_))))
    }

    /// Reads what shows cut short whole, from `machine`. Says whether what shows changed.
    pub fn read(&mut self, client: Option<&Client>, machine: Machine, item: &Item) -> bool {
        let Some(sha256) = self.cut_short(item) else { return false };
        if matches!(self.read.get(&sha256), Some(Whole::Reading(_))) {
            return false;
        }
        let read = match client {
            Some(client) => Whole::Reading(client.read_attachment(machine, sha256)),
            None => Whole::Failed(NotSent::Down.to_string()),
        };
        self.read.insert(sha256, read);
        true
    }

    /// What came of reading one whole, if it was one of these. Says whether it was.
    pub fn heard(&mut self, notice: &Notice) -> bool {
        let Notice::Answered { ticket, outcome, .. } = notice else { return false };
        let reading = self.read.iter().find_map(|(sha256, read)| match read {
            Whole::Reading(asked) if asked == ticket => Some(*sha256),
            _ => None,
        });
        let Some(sha256) = reading else { return false };
        let read = match outcome {
            Outcome::Response(Response::Files(FilesResponse::Content { read: Ok(bytes), .. })) => {
                Whole::Read(String::from_utf8_lossy(&bytes.0).into_owned())
            }
            Outcome::Response(Response::Files(FilesResponse::Content { read: Err(why), .. }))
            | Outcome::Response(Response::Refused(why)) => Whole::Failed(why.clone()),
            Outcome::NotSent(not_sent) => Whole::Failed(not_sent.to_string()),
            Outcome::Dropped => Whole::Failed(DROPPED.to_owned()),
            _ => return false,
        };
        self.read.insert(sha256, read);
        true
    }

    /// Each attachment's text: a stored one's whole once read, and else its preview.
    pub fn texts(&self, item: &Item) -> Vec<String> {
        let text = |attachment: &Attachment| match attachment {
            Attachment::Stored { sha256, preview: Some(preview), .. } => match self.read.get(sha256) {
                Some(Whole::Read(whole)) => whole.clone(),
                _ => preview.clone(),
            },
            attachment => held(attachment).unwrap_or_else(|instead| instead),
        };
        item.attachments.iter().map(text).collect()
    }

    /// Under them, while one shows cut short: how reading it whole stands.
    pub fn status(&self, item: &Item) -> Option<String> {
        self.cut_short(item).map(|sha256| match self.read.get(&sha256) {
            Some(Whole::Reading(_)) => LOADING.to_owned(),
            Some(Whole::Failed(why)) => load_failed(why),
            _ => PREVIEW_ONLY.to_owned(),
        })
    }
}
