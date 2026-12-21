//! What Lithium needs alongside OpenTUI's rendered Markdown: source locations in a file, and code blocks and images
//! in a reply.

use crate::links;
use opentui::prelude::{Markdown, Widget};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::borrow::Cow;
use std::ops::Range;

/// OpenTUI's Markdown follows CommonMark with GitHub's tables, strikethrough, and task lists, so the same text read
/// with those has the same blocks at its top, in the same order, which is the order of its `block_rows`.
const READ_AS: Options = Options::ENABLE_TABLES.union(Options::ENABLE_STRIKETHROUGH).union(Options::ENABLE_TASKLISTS);

/// The language of the code block that stands in a reply as drawn where pictures hang. Its code is which of the
/// reply's galleries, counted from nought. A reply that writes such a block itself has it drawn as that gallery.
pub const PICTURES: &str = "lithium-pictures";

pub struct CodeBlock {
    /// Which of the top-level blocks it is, of the reply as drawn.
    pub block: usize,
    /// Without the line break that ends its last line, as T3 Code copies it.
    pub code: String,
}

/// An image a reply holds that names a file the interface shows as a picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// As [`links::picture_path`] reads the image's address.
    pub path: String,
    pub alt: String,
}

pub struct Reply<'a> {
    /// What OpenTUI's Markdown is given: the reply, with a code block of [`PICTURES`] after each block at its top that
    /// holds images, since a code block is the one thing OpenTUI's Markdown lets another draw. A paragraph of nothing
    /// but images is left out, as its pictures say all of it.
    pub drawn: Cow<'a, str>,
    /// Only those at the reply's top: one in a list or a quote has rows inside that block's, which OpenTUI does not
    /// give.
    pub code_blocks: Vec<CodeBlock>,
    /// The images of each block that holds any, in the order the blocks come.
    pub galleries: Vec<Vec<Image>>,
}

/// OpenTUI clips each block's top at the screen edge but keeps its height and one row between blocks.
/// Count from the document's top so that even blocks above the screen have their actual screen rows.
pub fn rows(markdown: &Markdown) -> impl Iterator<Item = Range<f64>> {
    let mut top = markdown.rect().screen_y;
    markdown.block_rows().into_iter().map(move |block| {
        let end = top + f64::from(block.end - block.start);
        let rows = top..end;
        top = end + 1.0;
        rows
    })
}

/// Source byte offsets in the same order as OpenTUI's top-level block rows.
pub fn starts(markdown: &str) -> impl Iterator<Item = usize> + '_ {
    let mut depth = 0;
    Parser::new_ext(markdown, READ_AS).into_offset_iter().filter_map(move |(event, range)| {
        let starts = depth == 0 && matches!(event, Event::Start(_) | Event::Rule);
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        starts.then_some(range.start)
    })
}

/// Plain text for previews, keeping the contents of code spans and links.
pub fn preview(markdown: &str) -> String {
    let mut shown = String::new();
    for event in Parser::new_ext(markdown, READ_AS) {
        match event {
            Event::Text(text) | Event::Code(text) | Event::InlineHtml(text) | Event::Html(text) => {
                shown.push_str(&text)
            }
            Event::SoftBreak | Event::HardBreak => shown.push('\n'),
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::TableRow)
                if !shown.ends_with('\n') =>
            {
                shown.push('\n')
            }
            Event::End(TagEnd::TableCell) => shown.push(' '),
            Event::TaskListMarker(done) => shown.push_str(if done { "[x] " } else { "[ ] " }),
            _ => {}
        }
    }
    shown
}

/// A reply still being written reads as what it holds so far: an image counts once its address has closed.
pub fn read(markdown: &str) -> Reply<'_> {
    let (mut code_blocks, mut galleries) = (Vec::new(), Vec::new());
    let (mut drawn, mut copied) = (String::new(), 0);
    let (mut depth, mut blocks) = (0usize, 0usize);
    let mut code: Option<String> = None;
    // Of the block at the top being read: its images, and whether it is a paragraph of nothing else.
    let (mut images, mut alone) = (Vec::new(), false);
    // Of the image being read: how deep in images, its address, and its alt text.
    let (mut within, mut address, mut alt) = (0usize, String::new(), String::new());
    for (event, range) in Parser::new_ext(markdown, READ_AS).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    blocks += 1;
                    alone = matches!(tag, Tag::Paragraph);
                    if let Tag::CodeBlock(_) = tag {
                        code = Some(String::new());
                    }
                } else if let Tag::Image { dest_url, .. } = &tag {
                    if within == 0 {
                        (address, alt) = (dest_url.to_string(), String::new());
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
                            Some(path) => images.push(Image { path, alt: std::mem::take(&mut alt) }),
                            None => alone = false,
                        }
                    }
                }
                if depth > 0 {
                    continue;
                }
                if let (TagEnd::CodeBlock, Some(mut whole)) = (end, code.take()) {
                    if whole.ends_with('\n') {
                        whole.pop();
                    }
                    code_blocks.push(CodeBlock { block: blocks - 1, code: whole });
                }
                if !images.is_empty() {
                    let kept = if alone { range.start } else { range.end };
                    drawn.push_str(&markdown[copied..kept]);
                    drawn.push_str(&format!("\n\n```{PICTURES}\n{}\n```\n\n", galleries.len()));
                    copied = range.end;
                    blocks += usize::from(!alone);
                    galleries.push(std::mem::take(&mut images));
                }
            }
            Event::Text(text) if within > 0 => alt.push_str(&text),
            Event::Code(text) if within > 0 => alt.push_str(&text),
            Event::SoftBreak | Event::HardBreak if within > 0 => alt.push(' '),
            Event::Text(text) => {
                if let (1, Some(code)) = (depth, &mut code) {
                    code.push_str(&text);
                }
                alone &= text.trim().is_empty();
            }
            Event::SoftBreak | Event::HardBreak => {}
            Event::Rule if depth == 0 => blocks += 1,
            _ => alone &= within > 0,
        }
    }
    let drawn = match galleries.is_empty() {
        true => Cow::Borrowed(markdown),
        false => Cow::Owned(drawn + &markdown[copied..]),
    };
    Reply { drawn, code_blocks, galleries }
}
