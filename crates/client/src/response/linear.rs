//! Replies to [`crate::commands::linear`].

use lithium_protocol::LinearAnswer;

#[derive(Clone, Debug, PartialEq)]
pub enum LinearResponse {
    /// What Linear answered, or why it did not.
    Answered(Result<LinearAnswer, String>),
}
