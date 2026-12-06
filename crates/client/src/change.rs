//! What changed of the copy the library holds, which an app reads again. A notice names what changed and carries none
//! of it.

use crate::machine::{Machine, ProjectAt, ThreadAt};

/// Of the copy, by the part that changed.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// The machine's daemon listed its threads and projects anew, in place of all that was held of them.
    List(Machine),
    /// The thread's summary was listed or replaced, or the thread left the list.
    Summary(ThreadAt),
    /// The project was listed or replaced, or it left the list.
    Project(ProjectAt),
    /// What the machine's daemon has on disk and does not list.
    NotLoaded(Machine),
}

/// What changed of a thread followed.
#[derive(Clone, Debug, PartialEq)]
pub enum ThreadChange {}
