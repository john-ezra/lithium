//! What a conversation shows of a thread, apart from drawing it: how the agent's work folds, in [`steps`], where each
//! item then shows, in [`folding`], and which of it the "Tool calls in chat" preference leaves in, as [`Visibility`];
//! what each line says, in [`lines`], and a tool call's input as lines, in [`input`]; the whole of it as rows ready to
//! draw, for an app that only draws, in [`rows`], with its replies as blocks, in [`markdown`]; the agent's list of its own work, in [`todos`]; the skills its calls show it loaded, in [`skills`]; the words of its
//! notes and task cards, in [`words`]; the fixed line that says what the agent is doing, in [`activity`]; what its
//! commands about the thread ask and say, in [`commands`]; the files and web addresses its replies name, in
//! [`links`]; and the messages waiting their turn at its foot, in [`waiting`]. Every app draws them alike from these.

pub mod activity;
pub mod commands;
pub mod folding;
pub mod input;
pub mod lines;
pub mod links;
pub mod markdown;
pub mod rows;
pub mod skills;
pub mod steps;
pub mod todos;
pub mod waiting;
pub mod words;

pub use crate::data::ToolCalls as Visibility;
