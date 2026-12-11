//! An attachment drawn as its picture, with its line of text in its place until the picture has come and for good when
//! it cannot be shown. A [`Picture`] is the widget alone, for whoever has the image in hand; [`Pictures`] are those of
//! one view that scrolls, whose bytes a daemon keeps.

use lithium_client::data::{Attachment, ContentHash};
use opentui::app::AnimationTick;
use opentui::layout::Rect;
use opentui::native::{Image, ImageFit};
use opentui::prelude::*;
use opentui::widget::ImageView;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Sent once a picture that is drawn wants its bytes, so that whoever holds it asks for them.
pub struct Wanted;

/// The hash the attachment's picture is kept under, where it is of a kind OpenTUI decodes.
pub fn pictured(attachment: &Attachment) -> Option<ContentHash> {
    let (media_type, sha256) = match attachment {
        Attachment::Stored { media_type, sha256, .. } | Attachment::File { media_type, sha256, .. } => {
            (media_type, sha256)
        }
        Attachment::Inline { .. } => return None,
    };
    decodes(media_type).then_some(*sha256)
}

/// Whether OpenTUI decodes images of the kind.
pub fn decodes(media_type: &str) -> bool {
    matches!(media_type, "image/png" | "image/jpeg" | "image/webp" | "image/gif")
}

/// The room a picture takes, in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Its own shape, as large as fits in these: the rows, unless it is too wide for the columns.
    Within { columns: u16, rows: u16 },
    /// All of these, cropped to fill them.
    Filling { columns: u16, rows: u16 },
    /// As [`Shape::Filling`], in a room too small for its line: empty until the picture has come, and its line in a
    /// line's room if it cannot be shown.
    Small { columns: u16, rows: u16 },
}

impl Shape {
    /// A square of `rows`, as the terminal's cells are shaped.
    pub fn square(app: &App, rows: u16) -> Self {
        let columns = (f64::from(rows) * app.session().cell_aspect()).round() as u16;
        Shape::Small { columns: columns.max(1), rows }
    }

    pub fn columns(self) -> u16 {
        let (Shape::Within { columns, .. } | Shape::Filling { columns, .. } | Shape::Small { columns, .. }) = self;
        columns
    }
}

enum Standing {
    Waiting,
    Shown(Image),
    /// For good.
    Failed,
}

struct Parts {
    view: View,
    line: Text,
    image: ImageView,
    shape: Cell<Shape>,
    standing: RefCell<Standing>,
    /// The cells its picture took, which it keeps once the picture is let go of.
    took: Cell<Option<(u16, u16)>>,
}

/// It keeps the room of its shape from the start, so that a picture that comes moves nothing around it, unless it is too
/// wide to fill that room.
#[derive(Clone)]
pub struct Picture(Rc<Parts>);

impl Picture {
    pub fn new(app: &App, label: &str, shape: Shape) -> Self {
        let line = Text::new(app, label).fg(app.theme().muted);
        let image = ImageView::new(app).visible(false);
        let view = View::new(app).column().overflow(Overflow::Hidden).shrink(0.0).child(&line).child(&image);
        let picture = Self(Rc::new(Parts {
            view,
            line,
            image,
            shape: Cell::new(shape),
            standing: RefCell::new(Standing::Waiting),
            took: Cell::new(None),
        }));
        picture.place();
        picture
    }

    pub fn view(&self) -> &View {
        &self.0.view
    }

    pub fn show(&self, image: &Image) {
        self.stand(Standing::Shown(image.clone()));
    }

    /// Lets go of the picture and keeps its room, with its line there.
    pub fn release(&self) {
        self.stand(Standing::Waiting);
    }

    /// Its line for good: in the room it was to fill where that is large enough for a line, which keeps its place
    /// among the others, and else in a line's room.
    pub fn fail(&self) {
        self.stand(Standing::Failed);
    }

    /// Also where its shape is as it was, as the terminal's cells may be known to be of another shape since.
    pub fn reshape(&self, shape: Shape) {
        if self.0.shape.replace(shape) != shape {
            self.0.took.set(None);
        }
        self.place();
    }

    /// A picture that is hidden keeps the place it last had.
    pub fn in_sight(&self, sight: &Rect) -> bool {
        let rect = self.0.view.rect();
        let (top, bottom) = (rect.screen_y, rect.screen_y + f64::from(rect.height));
        let placed = rect.height > 0.0 && top < sight.screen_y + f64::from(sight.height) && bottom > sight.screen_y;
        placed && self.0.view.is_shown()
    }

    fn stand(&self, standing: Standing) {
        let shown = match &standing {
            Standing::Shown(image) => Some(image.clone()),
            Standing::Waiting | Standing::Failed => None,
        };
        *self.0.standing.borrow_mut() = standing;
        self.0.image.image(shown);
        self.place();
    }

    fn place(&self) {
        let Parts { view, line, image, shape, standing, took } = &*self.0;
        let (shown, failed) = match *standing.borrow() {
            Standing::Waiting => (false, false),
            Standing::Shown(_) => (true, false),
            Standing::Failed => (false, true),
        };
        image.visible(shown);
        line.visible(!shown);
        match shape.get() {
            Shape::Filling { columns, rows } => {
                image.fit(ImageFit::Cover).size(columns, rows);
                view.size(columns, rows);
            }
            Shape::Small { columns, rows } => {
                image.fit(ImageFit::Cover).size(columns, rows);
                line.visible(failed);
                match failed {
                    true => _ = view.size(Length::Auto, Length::Auto),
                    false => _ = view.size(columns, rows),
                }
            }
            Shape::Within { columns, rows } => {
                if shown {
                    image.fit(ImageFit::Contain);
                    let (wide, tall) = image.fitted_size(columns.into(), rows.into(), image.cell_aspect());
                    took.set(Some((wide.min(columns.into()) as u16, tall.min(rows.into()) as u16)));
                }
                match took.get() {
                    _ if failed => _ = view.size(Length::Auto, Length::Auto),
                    Some((wide, tall)) => {
                        image.size(wide, tall);
                        view.size(wide, tall);
                    }
                    None => _ = view.size(Length::Auto, rows),
                }
            }
        }
    }
}

/// How much the pictures held decoded may come to, as four bytes for each of their pixels: four screenshots of a 4K
/// screen, or forty of a window. A picture in sight is held whatever they come to.
const MOST_HELD: u64 = 128 * 1024 * 1024;

/// A picture that is drawn is noticed within this many times a second.
const NOTICED: f64 = 20.0;

struct Placed {
    sha256: ContentHash,
    picture: Picture,
    /// While it waits to be drawn, and so to be asked for.
    waiting: Option<AnimationTick>,
}

struct Held {
    image: Image,
    /// Decoded.
    bytes: u64,
    /// As [`Pictures::clock`] stood when it was last in sight.
    seen: u64,
}

/// The pictures of one view that scrolls. Each is asked for once it is drawn, and those out of sight are let go of,
/// the one seen longest ago first, while what is held decoded comes to more than [`MOST_HELD`]; one let go of is asked
/// for again when next drawn.
pub struct Pictures {
    /// Where the view scrolls, as last laid out.
    sight: Rc<dyn Fn() -> Rect>,
    placed: Vec<Placed>,
    held: HashMap<ContentHash, Held>,
    asked: HashSet<ContentHash>,
    /// Those that cannot be shown, until the view is drawn afresh.
    failed: HashSet<ContentHash>,
    /// Told by each waiting picture as it is drawn.
    drawn: Rc<RefCell<HashSet<ContentHash>>>,
    clock: u64,
}

impl Pictures {
    pub fn new(sight: impl Fn() -> Rect + 'static) -> Self {
        Self {
            sight: Rc::new(sight),
            placed: Vec::new(),
            held: HashMap::new(),
            asked: HashSet::new(),
            failed: HashSet::new(),
            drawn: Rc::default(),
            clock: 0,
        }
    }

    /// A picture of what is kept under `sha256`, for its caller to place in the view.
    pub fn add(&mut self, app: &App, sha256: ContentHash, label: &str, shape: Shape) -> Picture {
        let picture = Picture::new(app, label, shape);
        let mut waiting = None;
        match self.held.get(&sha256) {
            Some(held) => picture.show(&held.image),
            None if self.failed.contains(&sha256) => picture.fail(),
            None => waiting = Some(self.wait(app, &picture, sha256)),
        }
        self.placed.push(Placed { sha256, picture: picture.clone(), waiting });
        picture
    }

    /// OpenTUI counts a widget as drawn when its tick begins, wherever it is, so where it is says whether it was.
    fn wait(&self, app: &App, picture: &Picture, sha256: ContentHash) -> AnimationTick {
        let (drawn, sight, proxy) = (self.drawn.clone(), self.sight.clone(), app.proxy());
        let waiting = picture.clone();
        picture.view().on_animation_tick(NOTICED, move |_, _| {
            if waiting.in_sight(&sight()) && drawn.borrow_mut().insert(sha256) {
                let _ = proxy.send(Wanted);
            }
        })
    }

    /// `picture`, which [`Pictures::add`] gave, is no longer in the view.
    pub fn forget(&mut self, picture: &Picture) {
        self.placed.retain(|placed| !Rc::ptr_eq(&placed.picture.0, &picture.0));
    }

    /// The view is drawn afresh: its pictures are placed anew, and those that could not be shown are tried again.
    pub fn clear(&mut self) {
        self.placed.clear();
        self.asked.clear();
        self.failed.clear();
        self.drawn.borrow_mut().clear();
    }

    /// The pictures drawn whose bytes are to be asked for, each said once.
    pub fn wanted(&mut self) -> Vec<ContentHash> {
        let drawn: Vec<ContentHash> = self.drawn.borrow_mut().drain().collect();
        let wanted: Vec<ContentHash> = drawn
            .into_iter()
            .filter(|sha256| !self.held.contains_key(sha256) && !self.failed.contains(sha256))
            .filter(|sha256| self.asked.insert(*sha256))
            .collect();
        for placed in &mut self.placed {
            if self.asked.contains(&placed.sha256) {
                placed.waiting = None;
            }
        }
        wanted
    }

    /// What the daemon answered of a picture asked for. Says whether it was asked for here.
    pub fn took(&mut self, app: &App, sha256: ContentHash, read: Result<&[u8], ()>) -> bool {
        if !self.asked.remove(&sha256) {
            return false;
        }
        let image = read.and_then(|bytes| Image::decode(app.session().context(), bytes).map_err(|_| ()));
        let sized = image.and_then(|image| Ok((image.info().map_err(|_| ())?, image)));
        match sized {
            Ok((info, image)) => {
                for placed in self.placed.iter().filter(|placed| placed.sha256 == sha256) {
                    placed.picture.show(&image);
                }
                let bytes = u64::from(info.width) * u64::from(info.height) * 4;
                self.held.insert(sha256, Held { image, bytes, seen: self.clock });
                self.let_go(app);
            }
            Err(()) => {
                self.failed.insert(sha256);
                for placed in self.placed.iter_mut().filter(|placed| placed.sha256 == sha256) {
                    placed.waiting = None;
                    placed.picture.fail();
                }
            }
        }
        true
    }

    fn let_go(&mut self, app: &App) {
        self.clock += 1;
        let sight = (self.sight)();
        let in_sight: HashSet<ContentHash> =
            (self.placed.iter()).filter(|placed| placed.picture.in_sight(&sight)).map(|placed| placed.sha256).collect();
        for sha256 in &in_sight {
            if let Some(held) = self.held.get_mut(sha256) {
                held.seen = self.clock;
            }
        }
        while self.held.values().map(|held| held.bytes).sum::<u64>() > MOST_HELD {
            let longest_ago = (self.held.iter())
                .filter(|(sha256, _)| !in_sight.contains(sha256))
                .min_by_key(|(_, held)| held.seen)
                .map(|(sha256, _)| *sha256);
            let Some(sha256) = longest_ago else { return };
            self.held.remove(&sha256);
            for at in 0..self.placed.len() {
                if self.placed[at].sha256 == sha256 {
                    self.placed[at].picture.release();
                    self.placed[at].waiting = Some(self.wait(app, &self.placed[at].picture, sha256));
                }
            }
        }
    }
}

/// How a gallery lays its pictures out.
#[derive(Clone, Copy)]
enum Hung {
    Sent,
    Returned,
    Waiting,
}

/// As T3 Code keeps a lone image of a sent message within 12rem.
const SENT_ROWS: u16 = 12;

/// As T3 Code keeps an image a tool call returned within 10rem.
const RETURNED_ROWS: u16 = 10;

/// As T3 Code shows a waiting message's images 2rem square.
const WAITING_ROWS: u16 = 2;

impl Hung {
    /// Several are each half as high as a lone one: a sent message's as T3 Code's grid of them is, and those tool
    /// calls returned so that a run of calls that returned many stays short. A waiting message's are small squares,
    /// whatever their number.
    fn shape(self, app: &App, pictures: usize, room: usize) -> Shape {
        let columns = u16::try_from(room).unwrap_or(u16::MAX).max(1);
        match (self, pictures < 2) {
            (Hung::Sent, true) => Shape::Within { columns, rows: SENT_ROWS },
            (Hung::Sent, false) => {
                let rows = SENT_ROWS / 2;
                let wide = (f64::from(rows) * app.session().cell_aspect() * 4.0 / 3.0).round() as u16;
                Shape::Filling { columns: wide.clamp(1, columns), rows }
            }
            (Hung::Returned, true) => Shape::Within { columns, rows: RETURNED_ROWS },
            (Hung::Returned, false) => Shape::Within { columns, rows: RETURNED_ROWS / 2 },
            (Hung::Waiting, _) => Shape::square(app, WAITING_ROWS),
        }
    }

    /// The columns between two side by side.
    fn gap(self) -> u16 {
        match self {
            Hung::Sent | Hung::Returned => 2,
            Hung::Waiting => 1,
        }
    }
}

/// Pictures laid out together, side by side, as many to a row as fit.
pub struct Gallery {
    pub view: View,
    hung: Hung,
    pictures: Vec<(ContentHash, Picture)>,
}

impl Gallery {
    /// As T3 Code lays out a sent message's images: a lone one in its own shape, and several each cropped to 4:3.
    pub fn sent(app: &App) -> Self {
        Self::new(app, Hung::Sent)
    }

    /// As T3 Code lays out the images an agent's tool calls returned: each in its own shape.
    pub fn returned(app: &App) -> Self {
        Self::new(app, Hung::Returned)
    }

    /// As T3 Code lays out the images of a message that waits to be sent: small squares.
    pub fn waiting(app: &App) -> Self {
        Self::new(app, Hung::Waiting)
    }

    fn new(app: &App, hung: Hung) -> Self {
        let view = View::new(app).row().flex_wrap(Wrap::Wrap).column_gap(hung.gap()).row_gap(1);
        Self { view, hung, pictures: Vec::new() }
    }

    /// One more, of what `pictures` keeps under `sha256`, in `room` columns.
    pub fn add(&mut self, app: &App, pictures: &mut Pictures, sha256: ContentHash, label: &str, room: usize) {
        self.hang(app, pictures, sha256, label, room);
        self.fit(app, room);
    }

    /// Exactly those of `wanted`, in its order, each with its line of text. Those it holds that are still wanted, from
    /// its first on, stay as they are.
    pub fn show(&mut self, app: &App, pictures: &mut Pictures, wanted: &[(ContentHash, String)], room: usize) {
        let held = self.pictures.iter().map(|(sha256, _)| sha256);
        let kept = held.zip(wanted).take_while(|(held, (wanted, _))| *held == wanted).count();
        if kept == self.pictures.len() && kept == wanted.len() {
            return;
        }
        for (_, picture) in self.pictures.drain(kept..) {
            pictures.forget(&picture);
            picture.view().detach();
        }
        for (sha256, label) in &wanted[kept..] {
            self.hang(app, pictures, *sha256, label, room);
        }
        self.fit(app, room);
    }

    fn hang(&mut self, app: &App, pictures: &mut Pictures, sha256: ContentHash, label: &str, room: usize) {
        let picture = pictures.add(app, sha256, label, self.hung.shape(app, self.pictures.len() + 1, room));
        self.view.add(picture.view());
        self.pictures.push((sha256, picture));
    }

    pub fn fit(&self, app: &App, room: usize) {
        let shape = self.hung.shape(app, self.pictures.len(), room);
        for (_, picture) in &self.pictures {
            picture.reshape(shape);
        }
    }
}
