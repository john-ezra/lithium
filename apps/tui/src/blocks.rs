//! What Lithium needs alongside OpenTUI's rendered Markdown: source locations in a file, and code blocks and images
//! in a reply.

use lithium_client::pictures::{self, Named};
use opentui::prelude::{Markdown, Widget};
use pulldown_cmark::{Event, Options, Parser};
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
    /// As [`words::code_blocks`] reads it.
    pub code: String,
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
    pub galleries: Vec<Vec<Named>>,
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

use lithium_client::conversation::words;

/// Whether an image may start in `markdown`, which may be any bytes of a reply: none starts any other way.
pub fn may_open_image(markdown: &[u8]) -> bool {
    markdown.windows(2).any(|pair| pair == b"![")
}

/// A reply still being written reads as what it holds so far, as [`pictures::said`] says.
pub fn read(markdown: &str) -> Reply<'_> {
    let said = pictures::said(markdown);
    let mut drawn = String::new();
    let mut copied = 0;
    for (at, gallery) in said.iter().enumerate() {
        let kept = if gallery.alone { gallery.block.start } else { gallery.block.end };
        drawn.push_str(&markdown[copied..kept]);
        drawn.push_str(&format!("\n\n```{PICTURES}\n{at}\n```\n\n"));
        copied = gallery.block.end;
    }
    // Each block of pictures is one more block at the top, but where it stands for a paragraph it leaves out.
    let tops: Vec<usize> = starts(markdown).collect();
    let code_blocks = words::code_blocks(markdown)
        .into_iter()
        .filter_map(|read| {
            let top = tops.iter().position(|start| *start == read.written.start)?;
            let added = said.iter().filter(|gallery| !gallery.alone && gallery.block.end <= read.written.start).count();
            Some(CodeBlock { block: top + added, code: read.code })
        })
        .collect();
    let drawn = match said.is_empty() {
        true => Cow::Borrowed(markdown),
        false => Cow::Owned(drawn + &markdown[copied..]),
    };
    Reply { drawn, code_blocks, galleries: said.into_iter().map(|gallery| gallery.pictures).collect() }
}
