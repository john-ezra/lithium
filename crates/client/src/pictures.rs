//! Images shown as pictures, apart from drawing them: which of what a thread holds shows as one, a reply's images among it,
//! and where its bytes are, how large each shows beside the others, how many of a draft's show before the rest are counted,
//! how much an app keeps decoded, and how a set of them is looked through large. Every app draws its pictures by these.
//!
//! A picture's bytes come only from where the thread keeps them: a daemon's stored attachments, or a file a reply names,
//! which the thread's daemon reads. A reply that names a picture on the web shows it as the words it was written with,
//! and nothing is fetched.

use crate::conversation::links;
use crate::data::{Attachment, ContentHash, ItemId, Upload};
use crate::keys::Hint;
use crate::unsent::Draft;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::ops::Range;

/// Where a picture's bytes are.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// What a daemon keeps under the hash.
    Kept(ContentHash),
    /// The file a reply names, which the thread's daemon reads when asked. It is the reply's own: a later reply that
    /// names the same file reads it again, since the agent may have made the file anew in between.
    File { reply: ItemId, path: String },
}

/// Where the attachment's picture is kept, where it is of a kind every app decodes.
pub fn pictured(attachment: &Attachment) -> Option<Source> {
    let (media_type, sha256) = match attachment {
        Attachment::Stored { media_type, sha256, .. } | Attachment::File { media_type, sha256, .. } => {
            (media_type, sha256)
        }
        Attachment::Inline { .. } => return None,
    };
    decodes(media_type).then_some(Source::Kept(*sha256))
}

/// Whether images of the kind show as pictures: those the terminal's OpenTUI decodes, which every app shows alike.
pub fn decodes(media_type: &str) -> bool {
    matches!(media_type, "image/png" | "image/jpeg" | "image/webp" | "image/gif")
}

/// A draft's images, each with its place among the draft's files, which "open image" shows large.
pub fn drafted(draft: &Draft) -> impl Iterator<Item = (usize, &Upload)> {
    draft.files.iter().enumerate().filter(|(_, file)| file.is_image())
}

/// Whether "open image" can show the draft's images: it has some, and is no edit of a waiting message, whose files stay
/// as they were sent.
pub fn opens(draft: &Draft) -> bool {
    draft.edit.is_none() && drafted(draft).next().is_some()
}

/// Whether a file of a draft shows as a thumbnail, and not as a chip of words.
pub fn thumbnailed(file: &Upload) -> bool {
    decodes(&file.media_type)
}

/// How much the pictures an app holds decoded may come to, as four bytes for each of their pixels: four screenshots of
/// a 4K screen, or forty of a window. Past it, those out of sight are let go of, the one seen longest ago first, and
/// asked for again when next shown. A picture in sight is held whatever they come to.
pub const MOST_HELD: u64 = 128 * 1024 * 1024;

/// The room a picture takes, in lines of the conversation's text. Its width is the app's to work out from the room it
/// has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Its own shape, as large as fits in this many lines, and no wider than the room.
    Within(u16),
    /// Cropped to fill this many lines, [`FILLING`] times as wide as high.
    Filling(u16),
    /// Cropped to fill a square this many lines high.
    Square(u16),
}

/// How much wider than high a [`Shape::Filling`] picture is, as T3 Code crops several of a sent message's to 4:3.
pub const FILLING: f64 = 4.0 / 3.0;

/// How a set of pictures shown together is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hung {
    /// Those a message carries.
    Sent,
    /// Those the agent's tool calls gave back: what it looked at or made.
    Returned,
    /// Those of a message that waits to be sent.
    Waiting,
    /// Those a reply names.
    Said,
}

/// As T3 Code keeps a lone image of a sent message within 12rem.
const SENT_ROWS: u16 = 12;

/// As T3 Code keeps an image a tool call returned within 10rem.
const RETURNED_ROWS: u16 = 10;

/// As T3 Code shows a waiting message's images 2rem square.
const WAITING_ROWS: u16 = 2;

/// As T3 Code keeps an image in a reply within 30rem.
const SAID_ROWS: u16 = 30;

/// A draft's images, as T3 Code shows each 4rem square, which is three lines of text.
pub const THUMBNAIL_ROWS: u16 = 3;

impl Hung {
    /// The shape of each of `pictures` shown together. Several are each half as high as a lone one: a sent message's
    /// as T3 Code's grid of them is, and those tool calls returned so that a run of calls that returned many stays
    /// short. A waiting message's are small squares, and a reply's each as large as a lone one, as T3 Code keeps them,
    /// whatever their number.
    pub fn shape(self, pictures: usize) -> Shape {
        match (self, pictures < 2) {
            (Hung::Sent, true) => Shape::Within(SENT_ROWS),
            (Hung::Sent, false) => Shape::Filling(SENT_ROWS / 2),
            (Hung::Returned, true) => Shape::Within(RETURNED_ROWS),
            (Hung::Returned, false) => Shape::Within(RETURNED_ROWS / 2),
            (Hung::Waiting, _) => Shape::Square(WAITING_ROWS),
            (Hung::Said, _) => Shape::Within(SAID_ROWS),
        }
    }
}

/// An image a reply holds that names a file every app shows as a picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    /// As [`links::picture_path`] reads the image's address.
    pub path: String,
    pub alt: String,
    /// Where the image is written in the reply.
    pub written: Range<usize>,
}

impl Named {
    /// What says which picture it is: its alt text, or the name of its file where that is blank.
    pub fn label(&self) -> &str {
        match self.alt.trim().is_empty() {
            true => self.path.rsplit('/').next().unwrap_or(&self.path),
            false => &self.alt,
        }
    }

    pub fn source(&self, reply: ItemId) -> Source {
        Source::File { reply, path: self.path.clone() }
    }
}

/// The pictures of a block at a reply's top that names any, which show together and are looked through large as one
/// set. A reply's other images show as the words they were written with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    /// Where the block is written in the reply.
    pub block: Range<usize>,
    /// Whether the block is a paragraph of nothing but these pictures, which say all of it.
    pub alone: bool,
    pub pictures: Vec<Named>,
}

/// The pictures a reply names, by the blocks at its top that hold them, in the order they read. Markdown is read with
/// GitHub's tables, strikethrough, and task lists. A reply still being written reads as what it holds so far: an image
/// counts once its address has closed.
pub fn said(markdown: &str) -> Vec<Said> {
    const READ_AS: Options =
        Options::ENABLE_TABLES.union(Options::ENABLE_STRIKETHROUGH).union(Options::ENABLE_TASKLISTS);
    let (mut said, mut depth) = (Vec::new(), 0usize);
    // Of the block at the top being read: its pictures, and whether it is a paragraph of nothing else.
    let (mut pictures, mut alone) = (Vec::new(), false);
    // Of the image being read: how deep in images, its address, its alt text, and where it starts.
    let (mut within, mut address, mut alt, mut from) = (0usize, String::new(), String::new(), 0);
    for (event, range) in Parser::new_ext(markdown, READ_AS).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    alone = matches!(tag, Tag::Paragraph);
                } else if let Tag::Image { dest_url, .. } = &tag {
                    if within == 0 {
                        (address, alt, from) = (dest_url.to_string(), String::new(), range.start);
                    }
                    within += 1;
                } else if within == 0 {
                    alone = false;
                }
                depth += 1;
            }
            Event::End(end) => {
                depth -= 1;
                if let TagEnd::Image = end {
                    within -= 1;
                    if within == 0 {
                        match links::picture_path(&address) {
                            Some(path) => {
                                let alt = std::mem::take(&mut alt);
                                pictures.push(Named { path, alt, written: from..range.end });
                            }
                            None => alone = false,
                        }
                    }
                }
                if depth == 0 && !pictures.is_empty() {
                    said.push(Said { block: range, alone, pictures: std::mem::take(&mut pictures) });
                }
            }
            Event::Text(text) if within > 0 => alt.push_str(&text),
            Event::Code(text) if within > 0 => alt.push_str(&text),
            Event::SoftBreak | Event::HardBreak if within > 0 => alt.push(' '),
            Event::Text(text) => alone &= text.trim().is_empty(),
            Event::SoftBreak | Event::HardBreak => {}
            _ => alone &= within > 0,
        }
    }
    said
}

/// Of a draft's `pictured` images in a strip of thumbnails `room` wide, each taking `each` with what removes it, how many
/// of the latest show: as many as fit, and at least one. Where some do not, the count of those before them, as
/// [`earlier`] says it, takes `counted` of the room, which the app measures for the count it is given.
pub fn strip(pictured: usize, room: f64, each: f64, counted: impl Fn(usize) -> f64) -> usize {
    let fits = |room: f64| ((room / each).floor().max(0.0) as usize).clamp(1, pictured.max(1));
    let shown = fits(room);
    if shown >= pictured {
        return pictured;
    }
    fits(room - counted(pictured)).min(pictured)
}

/// The count of a draft's images before those the strip shows.
pub fn earlier(count: usize) -> String {
    format!("+{count}")
}

/// Between the marks that step back and on through a set shown large.
pub const PREVIOUS: &str = "‹";
pub const NEXT: &str = "›";

/// What the keys line says the keys do over a picture shown large, under its heading in the keys view.
pub const LARGE_KEYS: &str = "Here, over the image";

/// A set of pictures looked through large, one at a time, as T3 Code's expanded image dialog shows them: the arrows go
/// round the set, and a draft's image can be taken off the draft from here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Large {
    at: usize,
    count: usize,
    /// Of a draft, whose images can be taken off it.
    draft: bool,
}

/// What a key did over a picture shown large.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LargeDid {
    /// Took it, and it may show another of the set.
    Took,
    Close,
    /// Takes the draft's image at this place in the set off the draft, and closes.
    Remove(usize),
}

impl Large {
    /// The set of `count`, opened at `at`.
    pub fn new(count: usize, at: usize, draft: bool) -> Self {
        Self { at: at.min(count.saturating_sub(1)), count, draft }
    }

    /// Which of the set shows.
    pub fn at(&self) -> usize {
        self.at
    }

    pub fn several(&self) -> bool {
        self.count > 1
    }

    /// Which shows of how many, where it is one of several.
    pub fn counted(&self) -> Option<String> {
        self.several().then(|| format!("{} of {}", self.at + 1, self.count))
    }

    /// A key, by its name. Every key is taken: escape closes, as does the key that opened it pressed again; backspace
    /// or delete takes a draft's image off; left and right step round the set.
    pub fn key(&mut self, key: &str) -> LargeDid {
        match key {
            "escape" => return LargeDid::Close,
            "backspace" | "delete" if self.draft => return LargeDid::Remove(self.at),
            "left" if self.several() => self.at = (self.at + self.count - 1) % self.count,
            "right" if self.several() => self.at = (self.at + 1) % self.count,
            _ => {}
        }
        LargeDid::Took
    }

    /// Clicked on: the mark before the count steps back, the one after it on.
    pub fn step(&mut self, on: bool) {
        self.key(if on { "right" } else { "left" });
    }

    /// The keys it names, the most useful first.
    pub fn hints(&self) -> Vec<Hint> {
        let step = self.several().then_some(Hint::own("←→", "previous or next"));
        let remove = self.draft.then_some(Hint::own("backspace", "remove image"));
        step.into_iter().chain(remove).chain([Hint::own("esc", "close")]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A strip too narrow for every image keeps the latest and counts the rest, and never shows fewer than one.
    #[test]
    fn a_strip_shows_the_latest_that_fit_beside_the_count_of_the_rest() {
        let count = |_: usize| 3.0;
        assert_eq!(strip(4, 40.0, 10.0, count), 4);
        assert_eq!(strip(5, 40.0, 10.0, count), 3);
        assert_eq!(strip(5, 5.0, 10.0, count), 1);
        assert_eq!(strip(0, 40.0, 10.0, count), 0);
    }
}
