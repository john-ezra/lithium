//! What the library holds, as it stood when last published: owned, never changed once made, and read on any thread
//! without waiting on the library. Each part is shared with the snapshot before it where it did not move, so publishing
//! copies only what moved. Each area's file says how its part is read and holds the methods that read it.

use super::Part;
use super::agent::{Commands, Models, Offers};
use super::drafts::Drafts;
use super::git::Git;
use super::machines::{Group, MachineState};
use super::new_thread::NewThreadState;
use super::project::Listed;
use super::schedule::Schedules;
use super::thread::{OfThread, Outlined};
use crate::daemons::{Daemons, Shown};
use crate::machine::ThreadAt;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub(super) machines: Arc<Vec<MachineState>>,
    pub(super) group: Arc<Group>,
    pub(super) list: Arc<Listed>,
    pub(super) offers: Arc<Offers>,
    pub(super) models: Arc<Models>,
    pub(super) commands: Arc<Commands>,
    pub(super) threads: Arc<HashMap<ThreadAt, Arc<OfThread>>>,
    /// Of each thread at work under one shown.
    pub(super) outlines: Arc<HashMap<ThreadAt, Outlined>>,
    pub(super) drafts: Arc<Drafts>,
    pub(super) new_thread: Arc<NewThreadState>,
    pub(super) git: Arc<Git>,
    pub(super) schedules: Arc<Schedules>,
}

/// A part of [`Snapshot`], read from what the library holds as it publishes, after every command and everything heard.
/// So reading one where nothing of it moved must cost next to nothing: a part follows the revisions of what it shows
/// where they have them, and compares by value only what is small.
pub(super) trait Read: Sized {
    const PART: Part;

    /// What the library holds now, or `None` where nothing of it moved since `before` was read.
    fn read(daemons: &Daemons, shown: &Shown, before: &Self) -> Option<Self>;
}

/// Of a part read by value, which is small: `now` where it differs from `before`.
pub(super) fn moved<T: PartialEq>(now: T, before: &T) -> Option<T> {
    (now != *before).then_some(now)
}
