//! A reply's Markdown as blocks ready to draw, one after another, for an app whose toolkit reads none itself. A list, a
//! quote and what they hold come as their blocks do, each saying how deep it stands. Nothing written is left out: an
//! image comes as its words, HTML as it is written, and what this Markdown does not know as the text it is.

use super::links::{self, Target};
use super::words::WRITTEN_AS;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Parser, Tag, TagEnd};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// How many lists it stands in, of which the first adds no more than room for its marks.
    pub depth: u8,
    /// How many quotes it stands in.
    pub quoted: u8,
    /// Before the first block of a list's item.
    pub marker: Option<Marker>,
    /// Stands close under the block before it, as one more of the same list.
    pub close: bool,
    pub shows: Written,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Marker {
    Bullet,
    /// As it is written, with its full stop.
    Number(String),
    Task {
        done: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Written {
    Text {
        spans: Vec<Span>,
    },
    /// From 1, the largest, to 6.
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
    Code {
        /// Empty where it names none.
        language: String,
        /// Without the line break that ends its last line.
        code: String,
    },
    Table {
        columns: Vec<Side>,
        head: Vec<Cell>,
        rows: Vec<Cells>,
    },
    Rule,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cells {
    pub cells: Vec<Cell>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    pub spans: Vec<Span>,
}

/// The side of its column a cell's words stand at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Leading,
    Middle,
    Trailing,
}

/// Words written alike.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub strong: bool,
    pub slanted: bool,
    pub struck: bool,
    pub code: bool,
    /// The web address the words lead to. One that names a file leads nowhere an app without a viewer can go.
    pub link: Option<String>,
}

impl Span {
    /// Whether the two are written alike, whatever they say, and so read as one. Two spans of code are two all the same.
    fn alike(&self, other: &Self) -> bool {
        let written = |span: &Self| (span.strong, span.slanted, span.struck);
        !self.code && !other.code && written(self) == written(other) && self.link == other.link
    }
}

/// The blocks of `markdown`, in the order they read. One still being written reads as what it holds so far.
pub fn blocks(markdown: &str) -> Vec<Block> {
    let mut read = Reading::default();
    for event in Parser::new_ext(markdown, WRITTEN_AS) {
        read.event(event);
    }
    read.end_text();
    read.blocks
}

#[derive(Default)]
struct Reading {
    blocks: Vec<Block>,
    spans: Vec<Span>,
    /// How the words being read are written.
    written: Styles,
    /// The lists open, each with the number its next item takes where it is numbered.
    lists: Vec<Option<u64>>,
    quoted: u8,
    /// Of an item whose first block has yet to come.
    marker: Option<Marker>,
    /// Whether a block of the outermost list open has come.
    listed: bool,
    /// Its language, and what of it has come.
    code: Option<(String, String)>,
    table: Option<Table>,
    /// Where the image being read is, and how much had been said before its own words.
    image: Option<(String, usize)>,
}

#[derive(Default)]
struct Styles {
    strong: u32,
    slanted: u32,
    struck: u32,
    links: Vec<Option<String>>,
}

#[derive(Default)]
struct Table {
    columns: Vec<Side>,
    head: Vec<Cell>,
    rows: Vec<Cells>,
    row: Vec<Cell>,
}

impl Reading {
    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(end) => self.end(end),
            Event::Text(text) => match &mut self.code {
                Some((_, code)) => code.push_str(&text),
                None => self.say(&text, false),
            },
            Event::Code(text) => self.say(&text, true),
            Event::Html(text) | Event::InlineHtml(text) => self.say(&text, false),
            Event::SoftBreak => self.say(" ", false),
            Event::HardBreak => self.say("\n", false),
            Event::Rule => {
                self.end_text();
                self.block(Written::Rule);
            }
            Event::TaskListMarker(done) => self.marker = Some(Marker::Task { done }),
            // None is written without an option not in force.
            Event::FootnoteReference(text) | Event::InlineMath(text) | Event::DisplayMath(text) => {
                self.say(&text, false)
            }
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph | Tag::Heading { .. } | Tag::HtmlBlock => self.end_text(),
            Tag::BlockQuote(_) => {
                self.end_text();
                self.quoted = self.quoted.saturating_add(1);
            }
            Tag::CodeBlock(kind) => {
                self.end_text();
                let language = match kind {
                    // What follows the first word says something else of the block, as which lines to light.
                    CodeBlockKind::Fenced(said) => said.split([' ', ',']).next().unwrap_or_default().to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((language, String::new()));
            }
            Tag::List(first) => {
                self.end_text();
                self.listed &= !self.lists.is_empty();
                self.lists.push(first);
            }
            Tag::Item => {
                self.end_text();
                self.marker = Some(match self.lists.last_mut() {
                    Some(Some(number)) => {
                        *number += 1;
                        Marker::Number(format!("{}.", *number - 1))
                    }
                    _ => Marker::Bullet,
                });
            }
            Tag::Table(columns) => {
                self.end_text();
                let side = |alignment| match alignment {
                    Alignment::None | Alignment::Left => Side::Leading,
                    Alignment::Center => Side::Middle,
                    Alignment::Right => Side::Trailing,
                };
                self.table = Some(Table { columns: columns.into_iter().map(side).collect(), ..Table::default() });
            }
            Tag::Strong => self.written.strong += 1,
            Tag::Emphasis => self.written.slanted += 1,
            Tag::Strikethrough => self.written.struck += 1,
            Tag::Link { dest_url, .. } => self.written.links.push(web(&dest_url)),
            Tag::Image { dest_url, .. } => self.image = Some((dest_url.into_string(), self.said())),
            _ => {}
        }
    }

    fn end(&mut self, end: TagEnd) {
        match end {
            TagEnd::Paragraph | TagEnd::HtmlBlock => self.end_text(),
            TagEnd::Item => {
                self.end_text();
                // An item that holds nothing still shows its mark.
                if self.marker.is_some() {
                    self.block(Written::Text { spans: Vec::new() });
                }
            }
            TagEnd::Heading(level) => {
                let spans = std::mem::take(&mut self.spans);
                let level = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                self.block(Written::Heading { level, spans });
            }
            TagEnd::BlockQuote(_) => {
                self.end_text();
                self.quoted = self.quoted.saturating_sub(1);
            }
            TagEnd::CodeBlock => {
                if let Some((language, mut code)) = self.code.take() {
                    if code.ends_with('\n') {
                        code.pop();
                    }
                    self.block(Written::Code { language, code });
                }
            }
            TagEnd::List(_) => {
                self.end_text();
                self.lists.pop();
            }
            TagEnd::TableCell => {
                let spans = std::mem::take(&mut self.spans);
                if let Some(table) = &mut self.table {
                    table.row.push(Cell { spans });
                }
            }
            TagEnd::TableHead => {
                if let Some(table) = &mut self.table {
                    table.head = std::mem::take(&mut table.row);
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    table.rows.push(Cells { cells: std::mem::take(&mut table.row) });
                }
            }
            TagEnd::Table => {
                if let Some(Table { columns, head, rows, .. }) = self.table.take() {
                    self.block(Written::Table { columns, head, rows });
                }
            }
            TagEnd::Strong => self.written.strong = self.written.strong.saturating_sub(1),
            TagEnd::Emphasis => self.written.slanted = self.written.slanted.saturating_sub(1),
            TagEnd::Strikethrough => self.written.struck = self.written.struck.saturating_sub(1),
            TagEnd::Link => _ = self.written.links.pop(),
            // An image that says nothing of itself is known by where it is.
            TagEnd::Image => {
                if let Some((from, said)) = self.image.take()
                    && said == self.said()
                {
                    self.say(&from, false);
                }
            }
            _ => {}
        }
    }

    fn said(&self) -> usize {
        self.spans.iter().map(|span| span.text.len()).sum()
    }

    /// Words read, joined to those before them where they are written alike.
    fn say(&mut self, text: &str, code: bool) {
        let span = Span {
            text: text.to_owned(),
            strong: self.written.strong > 0,
            slanted: self.written.slanted > 0,
            struck: self.written.struck > 0,
            code,
            link: self.written.links.last().cloned().flatten(),
        };
        match self.spans.last_mut() {
            Some(last) if last.alike(&span) => last.text.push_str(text),
            _ => self.spans.push(span),
        }
    }

    /// The words read since the last block are one of their own.
    fn end_text(&mut self) {
        let mut spans = std::mem::take(&mut self.spans);
        if let Some(last) = spans.last_mut() {
            last.text.truncate(last.text.trim_end().len());
        }
        if spans.iter().any(|span| !span.text.is_empty()) {
            self.block(Written::Text { spans });
        }
    }

    fn block(&mut self, shows: Written) {
        let listed = !self.lists.is_empty();
        let depth = u8::try_from(self.lists.len()).unwrap_or(u8::MAX);
        self.blocks.push(Block {
            depth,
            quoted: self.quoted,
            marker: self.marker.take(),
            close: listed && self.listed,
            shows,
        });
        self.listed = listed;
    }
}

fn web(link: &str) -> Option<String> {
    match links::destination(link)? {
        Target::Web(url) | Target::PullRequest { url, .. } => Some(url),
        Target::File { .. } => None,
    }
}
