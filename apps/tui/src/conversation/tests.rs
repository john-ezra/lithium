use super::*;
use crate::testing::*;
use lithium_protocol::request;
use lithium_protocol::{AcceptedAnswers, Bytes, ClientMessage, ContentHash, ThreadEvent};
use opentui::input::KeyEventKind;

mod approvals;
mod delegation;
mod messages;
mod questions;
mod steps;
mod streaming;

fn answer(item: u64, answer: Answer) -> ClientMessage {
    ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(item), answer })
}

fn send(text: &str) -> ClientMessage {
    message_into(THREAD, text, ItemId(2))
}

fn reply(item: u64, first: u32, replies: Vec<Reply>) -> ClientMessage {
    ClientMessage::Reply(request::Reply { thread: THREAD, item: ItemId(item), first, replies })
}

fn stored(media_type: &str, size: u64, preview: Option<&str>) -> Attachment {
    let preview = preview.map(str::to_owned);
    Attachment::Stored { media_type: media_type.to_owned(), sha256: ContentHash([1; 32]), size, preview }
}
