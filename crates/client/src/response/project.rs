//! Replies to [`crate::commands::project`].

use lithium_protocol::{FolderListing, ProjectId};

#[derive(Clone, Debug, PartialEq)]
pub enum ProjectResponse {
    /// The folders a path names, as [`crate::daemons::Daemons::browse_folders`] says.
    Browsed(FolderListing),
    /// The one added or made, or the one the folder asked for already had, which the list holds.
    Made(ProjectId),
    /// Renamed, set up, or made of a thread, as the list now holds it.
    Changed,
    /// The project asked to be removed is gone, with its threads.
    Removed,
}
