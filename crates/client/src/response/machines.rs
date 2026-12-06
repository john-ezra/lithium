//! Answers to [`crate::commands::machines`], which come on the group's own connection.

pub enum MachinesResponse {}

impl MachinesResponse {
    pub(super) fn last(&self) -> bool {
        match *self {}
    }
}
