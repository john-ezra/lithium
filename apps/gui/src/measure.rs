//! Text measured as the window draws it, in whole pixels, for what the client library fits ([`Measure`]).

use crate::look::{Look, TEXT};
use gpui::{App, FontWeight, SharedString, TextRun, Window, font};
use lithium_client::measure::Measure;

/// In the look's face at the text's size and `weight`.
pub struct Shaped<'a> {
    weight: FontWeight,
    window: &'a Window,
    cx: &'a App,
}

impl<'a> Shaped<'a> {
    pub fn new(weight: FontWeight, window: &'a Window, cx: &'a App) -> Self {
        Self { weight, window, cx }
    }
}

impl Measure for Shaped<'_> {
    fn width(&self, text: &str) -> usize {
        let mut face = font(Look::global(self.cx).sans.clone());
        face.weight = self.weight;
        let run = TextRun {
            len: text.len(),
            font: face,
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = self.window.text_system().shape_line(SharedString::from(text.to_owned()), TEXT, &[run], None);
        f32::from(line.width).ceil() as usize
    }

    fn cut(&self, text: &str, room: usize) -> String {
        if self.width(text) <= room {
            return text.to_owned();
        }
        let Some(beside) = room.checked_sub(self.width("…")) else { return String::new() };
        let ends: Vec<usize> = text.char_indices().map(|(at, _)| at).skip(1).collect();
        // A start only grows wider as it grows longer, so the longest that fits is found by halving.
        let fits = ends.partition_point(|&end| self.width(&text[..end]) <= beside);
        match fits {
            0 => "…".to_owned(),
            fits => format!("{}…", text[..ends[fits - 1]].trim_end()),
        }
    }

    fn chars(&self, count: usize) -> usize {
        count * self.width("n")
    }
}
