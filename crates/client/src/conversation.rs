//! What a conversation shows of a thread, apart from drawing it: how the agent's work folds, in [`steps`], and which of
//! it the "Tool calls in chat" preference leaves in, as [`Visibility`]; a tool call's input as lines, in [`input`]; the
//! agent's list of its own work, in [`todos`]; the words of its notes and task cards, in [`words`]; the fixed line that
//! says what the agent is doing, in [`activity`]; and what its commands about the thread ask and say, in [`commands`].
//! Every app draws them alike from these.

pub mod activity;
pub mod commands;
pub mod input;
pub mod steps;
pub mod todos;
pub mod words;

pub use crate::data::ToolCalls as Visibility;
