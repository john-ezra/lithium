//! What changed of the copy the library holds, which an app reads again. A notice names what changed and carries none
//! of it.

/// Of the copy, by the part that changed.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {}

/// What changed of a thread followed.
#[derive(Clone, Debug, PartialEq)]
pub enum ThreadChange {}
