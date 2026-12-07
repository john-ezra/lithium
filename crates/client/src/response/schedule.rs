//! Replies to [`crate::commands::schedule`].

#[derive(Clone, Debug, PartialEq)]
pub enum ScheduleResponse {
    /// Done, or why the daemon refused it.
    Acted(Result<(), String>),
}
