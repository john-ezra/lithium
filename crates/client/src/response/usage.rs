//! Replies to [`crate::commands::usage`].

use lithium_protocol::UsageReport;

#[derive(Clone, Debug, PartialEq)]
pub enum UsageResponse {
    Reported(UsageReport),
}
