//! A thread's live browser. Only the current session accepts input. Leaving its stream keeps the page on the thread's
//! machine. Frames are whole and replace one another, so a slow viewer can skip straight to the latest one.

use crate::Bytes;
use serde::{Deserialize, Serialize};

/// The page's viewport in CSS pixels, the unit of all input coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserSize {
    pub width: u32,
    pub height: u32,
    /// Device pixels per hundred CSS pixels.
    pub scale_percent: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserPointer {
    Move,
    Down,
    Up,
}

/// The modifiers are Chromium's bit mask: Alt 1, Control 2, Meta 4, Shift 8.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserAction {
    Navigate(String),
    Back,
    Forward,
    Reload,
    Resize(BrowserSize),
    Pointer {
        kind: BrowserPointer,
        x: i32,
        y: i32,
        buttons: u8,
        modifiers: u8,
        clicks: u8,
    },
    Wheel {
        x: i32,
        y: i32,
        dx: i32,
        dy: i32,
        modifiers: u8,
    },
    Key {
        key: String,
        code: String,
        text: String,
        modifiers: u8,
    },
    Insert(String),
    Pick {
        x: i32,
        y: i32,
    },
    PickFocused,
    AllowAgent(bool),
    /// This viewer can take another frame.
    Ack,
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserEvent {
    State { session: u64, url: String, title: String, size: BrowserSize, agent_allowed: bool },
    Frame { jpeg: Bytes },
    Picked { description: String, png: Bytes },
    Problem(String),
}
