//! Pictures as the desktop draws them, by the client library's rules in [`lithium_client::pictures`]. Each is held as
//! the bytes it came as and handed to GPUI only as those bytes, which GPUI decodes off the main thread as it decodes any
//! image, so that a large one never stalls the window; never as an address, which GPUI would load itself. Each is drawn
//! in the room its shape gives it, with its line of words in its place until the picture has come, and for good where it
//! cannot be shown.
//!
//! [`Pictures`] are those of one conversation, whose bytes its thread's daemon gives: each is asked for once it is
//! drawn, and those out of sight are let go of, the one seen longest ago first, while those held decoded come to more
//! than [`MOST_HELD`]; one let go of is asked for again when next drawn.

use crate::daemons::Daemons;
use crate::look::{HAIRLINE, ICON, KEY, LINE, Look, UNIT, round, tabular};
use crate::parts;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, HighlightStyle, Image, ImageFormat, IntoElement, ObjectFit, ParentElement, Pixels, Size,
    Styled, StyledImage as _, Window, div, img, px, size,
};
use lithium_client::client::{Outcome, Ticket};
use lithium_client::machine::ThreadAt;
use lithium_client::pictures::{FILLING, MOST_HELD, Shape, Source};
use lithium_client::response::Response;
use lithium_client::response::files::FilesResponse;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Leave image loading to the daemon even where an HTML tag reaches the Markdown view.
pub fn no_source(_: &gpui::SharedUri) -> gpui::ImageSource {
    gpui::ImageSource::Custom(Arc::new(|_, _| Some(Err(gpui::ImageCacheError::Asset("not loaded".into())))))
}

/// The image the bytes hold, where they are of a kind the client library shows as a picture. Its kind is read from
/// its first bytes, as a daemon's answer names none.
pub fn image(bytes: Vec<u8>) -> Option<Arc<Image>> {
    let format = match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
        [0xff, 0xd8, 0xff, ..] => ImageFormat::Jpeg,
        [b'G', b'I', b'F', b'8', ..] => ImageFormat::Gif,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ImageFormat::Webp,
        _ => return None,
    };
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// How a picture stands as it is drawn.
#[derive(Clone, Debug, PartialEq)]
pub enum Standing {
    /// Its bytes have yet to come.
    Waiting,
    /// With its size in pixels once GPUI has decoded it.
    Shown(Arc<Image>, Option<Size<Pixels>>),
    /// For good.
    Failed,
}

impl Standing {
    pub fn image(&self) -> Option<Arc<Image>> {
        match self {
            Standing::Shown(image, _) => Some(image.clone()),
            Standing::Waiting | Standing::Failed => None,
        }
    }
}

struct Held {
    image: Arc<Image>,
    size: Option<Size<Pixels>>,
    /// Decoded, once it is.
    bytes: u64,
    /// The frame it was last drawn in.
    seen: u64,
}

#[derive(Default)]
struct Kept {
    held: HashMap<Source, Held>,
    /// Until the link comes back.
    failed: HashSet<Source>,
    asked: HashMap<Ticket, Source>,
    /// Drawn without its bytes, and not yet asked for.
    wanted: Vec<Source>,
    /// Counts the frames the conversation is drawn in.
    frame: u64,
}

/// A conversation's pictures. Drawing reads them through a shared reference, so they keep what drawing tells them
/// inside.
#[derive(Default)]
pub struct Pictures {
    kept: RefCell<Kept>,
}

impl Pictures {
    /// A frame of the conversation begins: those drawn in it are in sight. The size of each newly decoded is read, and
    /// what is held is let go of down to what may be.
    pub fn frame(&self, window: &mut Window, cx: &mut App) {
        let kept = &mut *self.kept.borrow_mut();
        for held in kept.held.values_mut().filter(|held| held.size.is_none()) {
            if let Some(decoded) = held.image.clone().get_render_image(window, cx) {
                let pixels = decoded.size(0);
                let (wide, high) = (pixels.width.0.max(1) as u32, pixels.height.0.max(1) as u32);
                held.size = Some(size(px(wide as f32), px(high as f32)));
                held.bytes = u64::from(wide) * u64::from(high) * 4 * decoded.frame_count() as u64;
            }
        }
        let in_sight = kept.frame;
        while kept.held.values().map(|held| held.bytes).sum::<u64>() > MOST_HELD {
            let longest_ago = (kept.held.iter())
                .filter(|(_, held)| held.seen != in_sight)
                .min_by_key(|(_, held)| held.seen)
                .map(|(source, _)| source.clone());
            let Some(source) = longest_ago else { break };
            if let Some(held) = kept.held.remove(&source) {
                held.image.release_asset(cx);
            }
        }
        kept.frame += 1;
    }

    /// How the picture stands, drawn in this frame; one not yet held is wanted.
    pub fn standing(&self, source: &Source) -> Standing {
        self.lookup(source, true)
    }

    /// A scrolling pane lays out even its offscreen children. Only prepaint knows which are visible.
    pub fn peek(&self, source: &Source) -> Standing {
        self.lookup(source, false)
    }

    fn lookup(&self, source: &Source, visible: bool) -> Standing {
        let kept = &mut *self.kept.borrow_mut();
        let frame = kept.frame;
        if let Some(held) = kept.held.get_mut(source) {
            if visible {
                held.seen = frame;
            }
            return Standing::Shown(held.image.clone(), held.size);
        }
        if kept.failed.contains(source) {
            return Standing::Failed;
        }
        let asked = kept.asked.values().any(|asked| asked == source);
        if visible && !asked && !kept.wanted.contains(source) {
            kept.wanted.push(source.clone());
        }
        Standing::Waiting
    }

    /// Whether any picture drawn waits to be asked for.
    pub fn wants(&self) -> bool {
        !self.kept.borrow().wanted.is_empty()
    }

    /// Asks the thread's daemon for each picture drawn that it has yet to be asked for.
    pub fn ask(&self, at: ThreadAt, cx: &App) {
        let Some(client) = Daemons::global(cx).client() else { return };
        let kept = &mut *self.kept.borrow_mut();
        for source in kept.wanted.drain(..) {
            let ticket = client.read_image(at, source.clone());
            kept.asked.insert(ticket, source);
        }
    }

    /// What came of a picture asked for. Says whether it was asked for here.
    pub fn answered(&self, ticket: Ticket, outcome: &Outcome, cx: &mut App) -> bool {
        let kept = &mut *self.kept.borrow_mut();
        let Some(source) = kept.asked.remove(&ticket) else { return false };
        let read = match outcome {
            Outcome::Response(Response::Files(FilesResponse::Content { read, .. } | FilesResponse::Picture(read))) => {
                read.as_ref().ok()
            }
            _ => None,
        };
        match read.and_then(|bytes| image(bytes.0.clone())) {
            Some(image) => {
                image.claim_asset(cx);
                kept.held.insert(source, Held { image, size: None, bytes: 0, seen: kept.frame });
            }
            None => _ = kept.failed.insert(source),
        }
        true
    }

    /// Try failed reads again on reconnect or a manual refresh.
    pub fn retry(&self) {
        self.kept.borrow_mut().failed.clear();
    }

    /// Lets go of every picture, as the conversation goes.
    pub fn release(&self, cx: &mut App) {
        for (_, held) in self.kept.borrow_mut().held.drain() {
            held.image.release_asset(cx);
        }
    }
}

/// How the words of a message that place one of its images are set in what is read: on the ground of what is set in
/// a line of text, as the chip that places it is in the message box.
pub fn placed(cx: &App) -> HighlightStyle {
    HighlightStyle { background_color: Some(Look::global(cx).tones.chosen), ..HighlightStyle::default() }
}

/// What says which file an attachment is, where it stands as words: its `label`, after the `number` its message's
/// text names it by, where it names it.
pub fn named(number: Option<usize>, label: &str) -> String {
    match number {
        Some(number) => format!("{number} · {label}"),
        None => label.to_owned(),
    }
}

/// The number a message's text names a picture by, on the picture's corner, on a ground that reads over any picture.
fn numbered(number: usize, cx: &App) -> Div {
    let look = Look::global(cx);
    let mark = div().absolute().top(UNIT).left(UNIT).h(ICON).min_w(ICON).px(UNIT).flex().items_center();
    let mark = mark.justify_center().rounded(round::CHIP).border(HAIRLINE).border_color(look.tones.edge);
    let mark = mark.bg(look.tones.float).text_size(KEY).line_height(ICON).font_features(tabular());
    mark.text_color(look.tones.rest).child(number.to_string())
}

/// The picture as `standing` has it, in the room `shape` gives it no wider than `room`, with `label` in its place
/// until it has come, and for good where it cannot be shown. It stands in a hairline with a row's corners; marked, in
/// the edge of what has the keys with the ring about it, which whatever the picture stands in leaves room for. Where
/// its message's text names it by a `number`, it carries that number: on its corner, or before its label.
pub fn drawn(
    standing: Standing,
    shape: Shape,
    room: Pixels,
    label: &str,
    marked: bool,
    number: Option<usize>,
    cx: &App,
) -> AnyElement {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let line = || {
        let line = div().size_full().overflow_hidden().px(UNIT * 2.).line_height(LINE);
        line.text_color(colors.muted).child(named(number, label))
    };
    let (high, fits) = match shape {
        Shape::Within(rows) => (LINE * f32::from(rows), ObjectFit::Contain),
        Shape::Filling(rows) | Shape::Square(rows) => (LINE * f32::from(rows), ObjectFit::Cover),
    };
    let wide = match shape {
        Shape::Within(_) => None,
        Shape::Filling(_) => Some((high * FILLING as f32).min(room)),
        Shape::Square(_) => Some(high.min(room)),
    };
    let edge = if marked { tones.keyed } else { tones.line };
    // The frame clips nothing, since it would clip to a rectangle and cut its ring off: what it holds keeps inside it.
    let frame = div().relative().flex_none().rounded(round::ROW).border(HAIRLINE).border_color(edge);
    let frame = frame.children(marked.then(|| parts::ring(round::ROW, cx)));
    // The picture rounds its own corners to lie inside the frame's, and is given the room inside the frame's edge, and
    // that room's shape, outright: told only to fill the frame it keeps its own shape, and a tall one runs out past
    // the frame's foot.
    let held = |frame: Div, image: Arc<Image>, wide: Pixels, high: Pixels| {
        let (across, down) = ((wide - HAIRLINE * 2.).max(HAIRLINE), (high - HAIRLINE * 2.).max(HAIRLINE));
        let picture = img(image).w(across).h(down).aspect_ratio(across / down);
        let frame = frame.w(wide).h(high).child(picture.object_fit(fits).rounded(round::ROW - HAIRLINE));
        frame.children(number.map(|number| numbered(number, cx)))
    };
    let element = match (standing, wide) {
        // Its line for good, in a line's room, unless it has a box of its own to keep among the others.
        (Standing::Failed, Some(wide)) if matches!(shape, Shape::Filling(_)) => frame.w(wide).h(high).child(line()),
        (Standing::Failed, _) => frame.child(line()),
        (Standing::Shown(image, _), Some(wide)) => held(frame, image, wide, high),
        (Standing::Shown(image, Some(natural)), None) => {
            let (wide, high) = fitted(natural, room, high);
            held(frame, image, wide, high)
        }
        // Drawn unseen, so that GPUI decodes it and its size is known by the next frame.
        (Standing::Shown(image, None), None) => frame.h(high).child(line()).child(img(image).size_0()),
        (Standing::Waiting, Some(wide)) => {
            frame.w(wide).h(high).when(matches!(shape, Shape::Filling(_)), |frame| frame.child(line()))
        }
        (Standing::Waiting, None) => frame.h(high).child(line()),
    };
    element.into_any_element()
}

/// As large as fits in `room` across and `high` down, in its own shape, and never larger than it is.
pub fn fitted(natural: Size<Pixels>, room: Pixels, high: Pixels) -> (Pixels, Pixels) {
    let (wide, tall) = (natural.width.max(px(1.)), natural.height.max(px(1.)));
    let scale = (room / wide).min(high / tall).min(1.);
    (wide * scale, tall * scale)
}
