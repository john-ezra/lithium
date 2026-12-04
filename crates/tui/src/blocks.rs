//! The code blocks of a reply, which OpenTUI's Markdown draws without naming them.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// OpenTUI's Markdown follows CommonMark with GitHub's tables, strikethrough, and task lists, so the same text read
/// with those has the same blocks at its top, in the same order, which is the order of its `block_rows`.
const READ_AS: Options = Options::ENABLE_TABLES.union(Options::ENABLE_STRIKETHROUGH).union(Options::ENABLE_TASKLISTS);

pub struct CodeBlock {
    /// Which of the reply's top-level blocks it is.
    pub block: usize,
    /// Without the line break that ends its last line, as T3 Code copies it.
    pub code: String,
}

/// Only those at the reply's top: one in a list or a quote has rows inside that block's, which OpenTUI does not give.
pub fn code_blocks(markdown: &str) -> Vec<CodeBlock> {
    let (mut found, mut depth, mut blocks) = (Vec::new(), 0usize, 0usize);
    let mut code: Option<String> = None;
    for event in Parser::new_ext(markdown, READ_AS) {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    blocks += 1;
                    if let Tag::CodeBlock(_) = tag {
                        code = Some(String::new());
                    }
                }
                depth += 1;
            }
            Event::End(end) => {
                depth -= 1;
                if let (0, TagEnd::CodeBlock, Some(mut whole)) = (depth, end, code.take()) {
                    if whole.ends_with('\n') {
                        whole.pop();
                    }
                    found.push(CodeBlock { block: blocks - 1, code: whole });
                }
            }
            Event::Text(text) if depth == 1 => {
                if let Some(code) = &mut code {
                    code.push_str(&text);
                }
            }
            Event::Rule if depth == 0 => blocks += 1,
            _ => {}
        }
    }
    found
}
