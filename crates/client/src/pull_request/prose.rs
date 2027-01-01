//! The summary's Markdown and the pictures it embeds, in reading order. A table with pictures keeps its
//! cells together. All other tables, code samples and ordinary links stay with the Markdown renderer.

use super::{shown, words};
use crate::conversation::links::{decoded, is_picture};
use crate::conversation::words::WRITTEN_AS;
use crate::data::{PullRequestAddress, PullRequestDetail};
use crate::pictures::Source;
use html5gum::{DefaultEmitter, Token, Tokenizer};
use lithium_protocol::GitHubImage;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Default)]
pub struct Prose {
    pub description: Vec<Block>,
    /// Indexed by the discussion as shown and the remark within it.
    pub remarks: HashMap<(usize, usize), Vec<Block>>,
    pub text: Vec<String>,
    pub images: Vec<(Source, String)>,
}

pub enum Block {
    Markdown(usize),
    Image(usize),
    Row(Vec<Vec<Block>>),
}

struct Head<'a> {
    repository: String,
    branch: &'a str,
    commit: &'a str,
}

impl Prose {
    pub(super) fn new(read: &PullRequestDetail, all: bool) -> Self {
        let mut prose = Self::default();
        let description = if read.body.trim().is_empty() { words::NO_DESCRIPTION } else { &read.body };
        let head = PullRequestAddress::parse(&read.url).filter(|pr| pr.host == "github.com").and_then(|pr| {
            Some(Head { repository: pr.repository(), branch: &read.head_branch, commit: read.head.as_deref()? })
        });
        prose.description = prose.parse(description, head.as_ref());
        for (discussion, held) in shown(read, all).enumerate() {
            for (at, remark) in held.remarks.iter().enumerate() {
                let blocks = prose.parse(&remark.body, head.as_ref());
                prose.remarks.insert((discussion, at), blocks);
            }
        }
        prose
    }

    fn parse(&mut self, text: &str, head: Option<&Head<'_>>) -> Vec<Block> {
        let (embeds, tables) = markup(text, head);
        let mut blocks = Vec::new();
        let mut start = 0;
        let mut images = embeds.into_iter().peekable();
        for table in tables {
            if table.span.start < start || images.peek().is_none_or(|image| image.span.start >= table.span.end) {
                continue;
            }
            blocks.extend(self.parts(text, start..table.span.start, &mut images));
            start = table.span.start;
            if images.peek().is_none_or(|image| image.span.start >= table.span.end) {
                continue;
            }
            for row in table.rows {
                let cells = row.into_iter().map(|cell| self.parts(text, cell, &mut images)).collect();
                blocks.push(Block::Row(cells));
            }
            start = table.span.end;
        }
        blocks.extend(self.parts(text, start..text.len(), &mut images));
        blocks
    }

    fn parts(
        &mut self,
        text: &str,
        span: Range<usize>,
        images: &mut std::iter::Peekable<impl Iterator<Item = Embed>>,
    ) -> Vec<Block> {
        let mut blocks = Vec::new();
        let mut start = span.start;
        while let Some(image) = images.next_if(|image| image.span.start < span.end) {
            if let Some(before) = text.get(start..image.span.start) {
                self.markdown(before, &mut blocks);
            }
            blocks.push(Block::Image(self.images.len()));
            self.images.push((Source::GitHub(image.source), image.label));
            start = image.span.end;
        }
        if let Some(after) = text.get(start..span.end) {
            self.markdown(after, &mut blocks);
        }
        blocks
    }

    fn markdown(&mut self, text: &str, blocks: &mut Vec<Block>) {
        if !text.trim().is_empty() {
            blocks.push(Block::Markdown(self.text.len()));
            self.text.push(text.trim_matches(['\r', '\n']).to_owned());
        }
    }
}

struct Table {
    span: Range<usize>,
    rows: Vec<Vec<Range<usize>>>,
}

impl Table {
    fn new(span: Range<usize>) -> Self {
        Self { span, rows: Vec::new() }
    }
}

/// Use the source positions from both parsers so everything outside a picture stays Markdown.
fn markup(text: &str, head: Option<&Head<'_>>) -> (Vec<Embed>, Vec<Table>) {
    let mut embeds = Vec::new();
    let mut tables = Vec::new();
    let mut link = None;
    let (mut html, mut cell) = (None, None);
    let mut events = Parser::new_ext(text, WRITTEN_AS).into_offset_iter();
    while let Some((event, span)) = events.next() {
        match event {
            Event::Start(Tag::Link { .. }) => link = Some(span),
            Event::End(TagEnd::Link) => link = None,
            Event::Start(Tag::Image { dest_url, .. }) => {
                let mut label = String::new();
                let mut depth = 1;
                for (event, _) in &mut events {
                    match event {
                        Event::Start(Tag::Image { .. }) => depth += 1,
                        Event::End(TagEnd::Image) => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        Event::Text(s) | Event::Code(s) => label.push_str(&s),
                        Event::SoftBreak | Event::HardBreak => label.push(' '),
                        _ => {}
                    }
                }
                if let Some(embed) = Embed::new(span, &dest_url, &label, head) {
                    embeds.push(embed.linked(link.as_ref(), text));
                }
            }
            Event::InlineHtml(_) | Event::Start(Tag::HtmlBlock) => {
                let emitter = DefaultEmitter::<usize>::new_with_span();
                for token in Tokenizer::new_with_emitter(&text[span.clone()], emitter).flatten() {
                    match token {
                        Token::StartTag(tag) if tag.name == b"img" => {
                            let attr = |name: &[u8]| std::str::from_utf8(tag.attributes.get(name)?).ok();
                            let at = span.start + tag.span.start..span.start + tag.span.end;
                            if let Some(src) = attr(b"src")
                                && let Some(embed) = Embed::new(at, src, attr(b"alt").unwrap_or_default(), head)
                            {
                                embeds.push(embed.linked(link.as_ref(), text));
                            }
                        }
                        Token::StartTag(tag) if tag.name == b"table" => {
                            html = Some(Table::new(span.start + tag.span.start..span.end));
                        }
                        Token::StartTag(tag) if tag.name == b"tr" => {
                            if let Some(table) = &mut html {
                                table.rows.push(Vec::new());
                            }
                        }
                        Token::StartTag(tag) if tag.name == b"td" || tag.name == b"th" => {
                            cell = Some(span.start + tag.span.end);
                        }
                        Token::EndTag(tag) if tag.name == b"td" || tag.name == b"th" => {
                            if let Some(row) = html.as_mut().and_then(|t| t.rows.last_mut())
                                && let Some(start) = cell.take()
                            {
                                row.push(start..span.start + tag.span.start);
                            }
                        }
                        Token::EndTag(tag) if tag.name == b"table" => {
                            if let Some(mut table) = html.take() {
                                table.span.end = span.start + tag.span.end;
                                tables.push(table);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Event::Start(Tag::Table(_)) => tables.push(Table::new(span)),
            Event::Start(Tag::TableHead | Tag::TableRow) => {
                if let Some(table) = tables.last_mut() {
                    table.rows.push(Vec::new());
                }
            }
            Event::Start(Tag::TableCell) => {
                if let Some(row) = tables.last_mut().and_then(|t| t.rows.last_mut()) {
                    row.push(span);
                }
            }
            _ => {}
        }
    }

    (embeds, tables)
}

struct Embed {
    span: Range<usize>,
    source: GitHubImage,
    label: String,
}

impl Embed {
    fn new(span: Range<usize>, address: &str, alt: &str, head: Option<&Head<'_>>) -> Option<Self> {
        let source = github(address, head)?;
        let label = match (alt.trim(), &source) {
            ("", GitHubImage::File { path, .. }) => path.rsplit('/').next()?,
            ("", GitHubImage::Upload(_)) => "GitHub image",
            (alt, _) => alt,
        }
        .to_owned();
        Some(Self { span, source, label })
    }

    /// An image wrapped in a link opens large too. Leave no empty link around it.
    fn linked(mut self, link: Option<&Range<usize>>, text: &str) -> Self {
        if let Some(link) = link
            && link.start + 1 == self.span.start
            && text.get(self.span.end..).is_some_and(|after| after.starts_with(']'))
        {
            self.span = link.clone();
        }
        self
    }
}

fn github(address: &str, head: Option<&Head<'_>>) -> Option<GitHubImage> {
    let address = address.trim().split(['?', '#']).next()?;
    if let Some(id) = address.strip_prefix("https://github.com/user-attachments/assets/") {
        return Some(GitHubImage::Upload(id.to_owned()));
    }
    let absolute = address.strip_prefix("https://github.com/");
    let raw = address.strip_prefix("https://raw.githubusercontent.com/");
    let (repository, revision, path) = if let Some(file) = absolute.or(raw) {
        let (owner, rest) = file.split_once('/')?;
        let (name, rest) = rest.split_once('/')?;
        let file =
            if absolute.is_some() { rest.strip_prefix("blob/").or_else(|| rest.strip_prefix("raw/"))? } else { rest };
        let repository = format!("{owner}/{name}");
        let file = file.strip_prefix("refs/heads/").unwrap_or(file);
        // A branch can contain slashes. Pin the review's own branch to the commit the reviewer sees.
        if let Some(head) = head.filter(|h| h.repository.eq_ignore_ascii_case(&repository))
            && let Some(path) = decoded(file).strip_prefix(head.branch).and_then(|p| p.strip_prefix('/'))
        {
            (repository, head.commit.to_owned(), path.to_owned())
        } else {
            let (revision, path) = file.strip_prefix("refs/tags/").unwrap_or(file).split_once('/')?;
            (repository, decoded(revision), decoded(path))
        }
    } else {
        let head = head?;
        let path = decoded(address);
        if path.starts_with(['/', '~']) || path.contains([':', '\\']) {
            return None;
        }
        (head.repository.clone(), head.commit.to_owned(), path.trim_start_matches("./").to_owned())
    };
    if !PullRequestAddress::valid_repository(&repository)
        || revision.is_empty()
        || !is_picture(&path)
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return None;
    }
    Some(GitHubImage::File { repository, revision, path })
}
