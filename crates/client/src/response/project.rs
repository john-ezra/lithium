//! Replies to [`crate::commands::project`].

use lithium_protocol::{FolderListing, Project};

#[derive(Clone, Debug, PartialEq)]
pub enum ProjectResponse {
    /// The folders a path names, as [`crate::daemons::Daemons::browse_folders`] says.
    Browsed(FolderListing),
    /// As it stands once it was added, made, renamed or set up, or the one a folder asked to be added already had.
    Project(Project),
    /// The project asked to be removed is gone, with its threads.
    Removed,
}
