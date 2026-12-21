//! The files and web addresses a reply names, as the library tells them, found in the spans a reply's Markdown draws,
//! through its inline hook, so that what is chosen is what shows. A file becomes a link the terminal itself can follow
//! where it is on this machine, and one a click follows wherever it is.

pub use lithium_client::conversation::links::{Target, address, local, picture_path, within};
use lithium_client::data::ItemId;
use opentui::style::Style;
use opentui::widget::InlineSpan;
use std::cell::RefCell;
use std::rc::Weak;

/// What a reply's hook reads: the thread's folder and whether it is on this machine, for the terminal's own links, and
/// the link chosen.
pub struct LinkContext {
    folder: String,
    here: bool,
    chosen: Option<LinkPlace>,
    counting: Option<Counting>,
    look: Style,
}

/// A link by where it shows: its reply, the inline source of the paragraph holding it, and its number there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkPlace {
    pub item: ItemId,
    source: String,
    nth: usize,
}

pub struct FoundLink {
    pub place: LinkPlace,
    /// In bytes into the reply's text, of the paragraph holding it.
    pub offset: usize,
    pub target: Target,
}

/// Each link is placed by the offset in the reply's text of the paragraph holding it, found from `from` on, as
/// paragraphs come in order.
struct Counting {
    item: ItemId,
    text: String,
    from: usize,
    found: Vec<FoundLink>,
}

impl LinkContext {
    pub fn new(folder: String, here: bool) -> Self {
        Self { folder, here, chosen: None, counting: None, look: Style::new() }
    }

    /// Whether the thread's files are on this machine, where its terminal and editor can reach them.
    pub fn here(&self) -> bool {
        self.here
    }

    pub fn choose(&mut self, chosen: Option<LinkPlace>, look: Style) {
        (self.chosen, self.look) = (chosen, look);
    }

    pub fn chosen(&self) -> Option<&LinkPlace> {
        self.chosen.as_ref()
    }

    /// For the reply's hook to run over the whole of `text`, which then gives back what it found.
    pub fn count(&mut self, item: ItemId, text: &str) {
        self.counting = Some(Counting { item, text: text.to_owned(), from: 0, found: Vec::new() });
    }

    pub fn counted(&mut self) -> Vec<FoundLink> {
        self.counting.take().map(|counting| counting.found).unwrap_or_default()
    }

    /// Only the paragraph's own source, as the hook gets it, picks it out to be drawn again.
    pub fn holds(place: &LinkPlace, source: &str) -> bool {
        place.source == source
    }
}

/// A reply's inline hook: each link found is a link the terminal can follow, or none where it could not, and the link
/// chosen is marked. Pieces of one link, such as a label partly bold, are one link.
pub fn linked(
    linking: &Weak<RefCell<LinkContext>>,
    item: ItemId,
    pieces: Vec<InlineSpan>,
    source: &str,
) -> Vec<InlineSpan> {
    let Some(linking) = linking.upgrade() else { return pieces };
    let Ok(mut linking) = linking.try_borrow_mut() else { return pieces };
    let linking = &mut *linking;
    let counting = linking.counting.as_mut().filter(|counting| counting.item == item);
    let offset = counting.map(|counting| {
        let at = counting.text.get(counting.from..).and_then(|rest| rest.find(source));
        counting.from = at.map_or(counting.from, |at| counting.from + at);
        counting.from
    });
    let mut links = 0;
    let mut before: Option<Target> = None;
    let mut linked = Vec::with_capacity(pieces.len());
    for mut piece in pieces {
        let target = of(&piece, &linking.folder);
        // OpenTUI writes a Markdown link's text and its address apart, a space between them that holds no link.
        if target.is_none() && piece.span.content.trim().is_empty() {
            linked.push(piece);
            continue;
        }
        if let Some(target) = &target {
            if before.as_ref() != Some(target) {
                links += 1;
                if let (Some(counting), Some(offset)) = (&mut linking.counting, offset) {
                    let place = LinkPlace { item, source: source.to_owned(), nth: links - 1 };
                    counting.found.push(FoundLink { place, offset, target: target.clone() });
                }
            }
            piece.span.link = match target {
                Target::Web(url) | Target::PullRequest { url, .. } => Some(url.clone().into()),
                Target::File { path, .. } => linking.here.then(|| file_url(path).into()),
            };
            piece.target = for_click(target);
            let place = LinkPlace { item, source: source.to_owned(), nth: links - 1 };
            if linking.chosen.as_ref() == Some(&place) {
                piece.span.style = piece.span.style.patch(linking.look);
            }
        }
        before = target;
        linked.push(piece);
    }
    linked
}

/// What the piece names, as the library reads a link or a code span.
fn of(piece: &InlineSpan, folder: &str) -> Option<Target> {
    let code = (piece.span.link.is_none() && piece.code).then(|| piece.span.content.trim_matches('`'));
    lithium_client::conversation::links::target(piece.span.link.as_deref(), code, folder)
}

/// What a file's span carries for a click to read, since the terminal's link cannot say it: that names no line, and a
/// thread on another machine has none. The line comes first, nought where none is named, as a path may hold anything.
fn for_click(target: &Target) -> Option<String> {
    match target {
        Target::File { path, line } => Some(format!("{}:{path}", line.unwrap_or(0))),
        Target::PullRequest { .. } | Target::Web(_) => None,
    }
}

/// The file a span carries [`for_click`].
pub fn from_click(span: &str) -> Option<Target> {
    let (line, path) = span.split_once(':')?;
    Some(Target::File { path: path.to_owned(), line: line.parse().ok().filter(|line| *line > 0) })
}

/// A path [`lithium_client::addresses::file`] spells, on this machine, as the terminal's own links name one.
fn file_url(path: &str) -> String {
    let absolute = local(path);
    let mut url = "file://".to_owned();
    for byte in absolute.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => url.push(byte as char),
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}
