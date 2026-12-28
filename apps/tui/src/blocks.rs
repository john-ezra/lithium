//! What Lithium needs alongside OpenTUI's rendered Markdown: source locations in a file, and code blocks and images
//! in a reply.

use lithium_client::pictures;
use opentui::prelude::{Markdown, Widget};
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::borrow::Cow;
use std::ops::Range;

/// OpenTUI's Markdown follows CommonMark with GitHub's tables, strikethrough, and task lists, so the same text read
/// with those has the same blocks at its top, in the same order, which is the order of its `block_rows`.
pub(crate) const READ_AS: Options =
    Options::ENABLE_TABLES.union(Options::ENABLE_STRIKETHROUGH).union(Options::ENABLE_TASKLISTS);

/// The language of the code block that stands in a reply as drawn where pictures hang. Its code is which of the
/// reply's galleries, counted from nought. A reply that writes such a block itself has it drawn as that gallery.
pub const PICTURES: &str = "lithium-pictures";

pub struct Streamed<'a> {
    /// What OpenTUI's Markdown is given: the reply, with a code block of [`PICTURES`] after each block at its top that
    /// holds images, since a code block is the one thing OpenTUI's Markdown lets another draw. A paragraph of nothing
    /// but images is left out, as its pictures say all of it.
    pub drawn: Cow<'a, str>,
    /// The top-level blocks that hold images, in the order they come.
    pub said: Vec<pictures::Said>,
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

/// Whether `bytes` can open a Markdown image (`![`). ASCII bytes never appear inside multi-byte UTF-8 sequences.
pub fn has_image_syntax(bytes: &[u8]) -> bool {
    bytes.windows(2).any(|pair| pair == b"![")
}

/// CommonMark code blocks require a backtick/tilde fence or indentation (four spaces or a tab).
fn may_have_code_block(markdown: &str) -> bool {
    markdown.contains("```") || markdown.contains("~~~") || markdown.contains("    ") || markdown.contains('\t')
}

/// Rewrites a reply's image blocks into [`PICTURES`] fences without scanning for code blocks.
pub fn read_pictures(markdown: &str, check_images: bool) -> Streamed<'_> {
    let said =
        if check_images && has_image_syntax(markdown.as_bytes()) { pictures::said(markdown) } else { Vec::new() };
    let drawn = if said.is_empty() {
        Cow::Borrowed(markdown)
    } else {
        let mut drawn = String::with_capacity(markdown.len() + said.len() * 32);
        let mut copied = 0;
        for (at, gallery) in said.iter().enumerate() {
            let kept = if gallery.alone { gallery.block.start } else { gallery.block.end };
            drawn.push_str(&markdown[copied..kept]);
            drawn.push_str(&format!("\n\n```{PICTURES}\n{at}\n```\n\n"));
            copied = gallery.block.end;
        }
        drawn.push_str(&markdown[copied..]);
        Cow::Owned(drawn)
    };
    Streamed { drawn, said }
}

/// Positions of top-level code blocks among the top-level blocks of the reply as drawn.
pub fn code_block_positions(markdown: &str, check_images: bool) -> Vec<usize> {
    if !may_have_code_block(markdown) {
        return Vec::new();
    }
    let said =
        if check_images && has_image_syntax(markdown.as_bytes()) { pictures::said(markdown) } else { Vec::new() };
    code_block_positions_with(markdown, &said)
}

/// Positions of top-level code blocks using an already-computed list of picture blocks.
pub fn code_block_positions_with(markdown: &str, said: &[pictures::Said]) -> Vec<usize> {
    if !may_have_code_block(markdown) {
        return Vec::new();
    }
    let (mut blocks, mut depth, mut top) = (Vec::new(), 0usize, 0usize);
    let (mut added, mut said_at) = (0usize, 0usize);
    for (event, range) in Parser::new_ext(markdown, READ_AS).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    if matches!(tag, Tag::CodeBlock(_)) {
                        // Each block of pictures is one more block at the top, except where it replaces a paragraph.
                        while let Some(gallery) = said.get(said_at)
                            && gallery.block.end <= range.start
                        {
                            if !gallery.alone {
                                added += 1;
                            }
                            said_at += 1;
                        }
                        blocks.push(top + added);
                    }
                    top += 1;
                }
                depth += 1;
            }
            Event::End(_) => depth -= 1,
            Event::Rule if depth == 0 => top += 1,
            _ => {}
        }
    }
    blocks
}
