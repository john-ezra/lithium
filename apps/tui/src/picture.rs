//! An image drawn as its picture, with its line of text in its place until the picture has come and for good when it
//! cannot be shown. A [`Picture`] is the widget alone, for whoever has the image in hand; [`Pictures`] are those of
//! one view that scrolls, and those shown apart from it, whose bytes a daemon gives.
//!
//! A message's text can place its images, each by its number among them. The words that do are set as [`placed`] has
//! them, in the message box and in what is read, and a picture the text names [carries that number](Picture::number).

use crate::feature::{Answer, Context};
use lithium_client::daemons::Ticket;
use lithium_client::machine::ThreadAt;
use lithium_client::message_box::placing;
use lithium_client::pictures::{self, FILLING, Hung, MOST_HELD};
pub use lithium_client::pictures::{Source, pictured};
use lithium_client::response::Response;
use lithium_client::response::files::FilesResponse;
use opentui::app::AnimationTick;
use opentui::layout::Rect;
use opentui::native::{Image, ImageFit};
use opentui::prelude::*;
use opentui::widget::ImageView;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Range;
use std::rc::{Rc, Weak};

/// Sent once a picture that is drawn wants its bytes, so that whoever holds it asks for them.
pub struct Wanted;

/// How the words of a message that place one of its images are set: in their own color, on the ground of what is
/// chosen.
pub fn placed(theme: &Theme) -> Style {
    Style::new().bg(theme.highlight_bg)
}

/// A message's `text` as pieces for a [`Text`], those of its words that place one of its `images` set as [`placed`]
/// has them. A message that places none is the one piece it always was.
pub fn placing(text: String, images: usize, theme: &Theme) -> Vec<Span<'static>> {
    let (mut pieces, mut from) = (Vec::new(), 0);
    for (marker, _) in placing::placed(&text, images) {
        pieces.push(Span::raw(text[from..marker.start].to_owned()));
        pieces.push(Span::styled(text[marker.clone()].to_owned(), placed(theme)));
        from = marker.end;
    }
    match from {
        0 => vec![Span::raw(text)],
        from => {
            pieces.push(Span::raw(text[from..].to_owned()));
            pieces
        }
    }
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

    /// Its own shape, as large as the terminal allows.
    pub fn whole(app: &App) -> Self {
        let (columns, rows) = app.size();
        Shape::Within { columns, rows }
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

thread_local! {
    static DIMMED: Cell<usize> = const { Cell::new(0) };
    static EVERY: RefCell<HashMap<*const Parts, Weak<Parts>>> = RefCell::new(HashMap::new());
}

/// One more thing dims the page, or one fewer. OpenTUI has a fill take a picture's cells whole, however faint the fill,
/// so what dims the page would leave a black box where each picture is. A transparent image shown large would also
/// let the page's pictures through. While a dialog covers the page, only its own pictures show.
pub fn dim(dims: bool) {
    let before = DIMMED.get();
    let after = if dims { before + 1 } else { before.saturating_sub(1) };
    DIMMED.set(after);
    if (before == 0) != (after == 0) {
        let every: Vec<Picture> =
            EVERY.with_borrow(|every| every.values().filter_map(Weak::upgrade).map(Picture).collect());
        every.iter().for_each(Picture::place);
    }
}

/// Where a view scrolls, as last laid out.
type Sight = Rc<dyn Fn() -> Rect>;

struct Parts {
    view: View,
    in_dialog: Cell<bool>,
    /// What scrolls it, where anything does.
    scrolled: Option<Sight>,
    label: String,
    line: Text,
    image: ImageView,
    /// Down its first column while it is marked, as nothing drawn behind a picture shows.
    bar: View,
    /// The number its message's text names it by, where it names it.
    number: Cell<Option<usize>>,
    /// That number on the picture's corner, beside the bar.
    tag: Text,
    /// The colors of the bar and of the band behind its line.
    marked: Cell<Option<(Color, Color)>>,
    shape: Cell<Shape>,
    standing: RefCell<Standing>,
    /// The cells its picture took, which it keeps once the picture is let go of.
    took: Cell<Option<(u16, u16)>>,
}

/// It keeps the room of its shape from the start, so that a picture that comes moves nothing around it, unless it is too
/// wide to fill that room.
#[derive(Clone)]
pub struct Picture(Rc<Parts>);

/// The same one, not one that looks the same.
impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Picture {}

impl fmt::Debug for Picture {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("Picture").field(&self.0.label).finish()
    }
}

impl Picture {
    pub fn new(app: &App, label: &str, shape: Shape) -> Self {
        Self::make(app, label, shape, None)
    }

    fn make(app: &App, label: &str, shape: Shape, scrolled: Option<Sight>) -> Self {
        let line = Text::new(app, label).fg(app.theme().muted);
        let image = ImageView::new(app).visible(false);
        let bar = View::new(app).absolute().position(Edge::Left, 0).position(Edge::Top, 0);
        let bar = bar.size(1, Length::percent(100.0)).visible(false);
        let tag = Text::new(app, "").absolute().position(Edge::Top, 0).visible(false);
        let view = View::new(app).column().overflow(Overflow::Hidden).shrink(0.0);
        view.add(&line).add(&image).add(&bar).add(&tag);
        let picture = Self(Rc::new(Parts {
            view,
            in_dialog: Cell::new(false),
            scrolled,
            label: label.to_owned(),
            line,
            image,
            bar,
            number: Cell::new(None),
            tag,
            marked: Cell::new(None),
            shape: Cell::new(shape),
            standing: RefCell::new(Standing::Waiting),
            took: Cell::new(None),
        }));
        EVERY.with_borrow_mut(|every| every.insert(Rc::as_ptr(&picture.0), Rc::downgrade(&picture.0)));
        picture.place();
        picture
    }

    pub fn view(&self) -> &View {
        &self.0.view
    }

    pub fn in_dialog(&self) {
        self.0.in_dialog.set(true);
        self.place();
    }

    /// Its line of text.
    pub fn label(&self) -> &str {
        &self.0.label
    }

    /// The picture, while it is shown.
    pub fn image(&self) -> Option<Image> {
        match &*self.0.standing.borrow() {
            Standing::Shown(image) => Some(image.clone()),
            Standing::Waiting | Standing::Failed => None,
        }
    }

    /// Marked as the theme marks what is chosen: its line on a band, and its picture by a bar down its edge.
    pub fn mark(&self, theme: Option<&Theme>) {
        self.0.marked.set(theme.map(|theme| (theme.accent, theme.highlight_bg)));
        self.place();
    }

    /// It carries the `number` its message's text names it by, or none where the text names it by none: on its
    /// corner while its picture shows, and before its line's words while its line does.
    pub fn number(&self, theme: &Theme, number: Option<usize>) {
        self.0.number.set(number);
        self.0.line.set_text(placing::named(number, &self.0.label));
        // On the ground of the words that place it, which reads over any picture.
        let tag = number.map(|number| number.to_string()).unwrap_or_default();
        self.0.tag.set_text(Span::styled(tag, placed(theme).fg(theme.foreground)));
        self.place();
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

    /// Shown, and within what scrolls it where anything does. A picture that is hidden keeps the place it last had.
    fn in_sight(&self) -> bool {
        let rect = self.0.view.rect();
        let (top, bottom) = (rect.screen_y, rect.screen_y + f64::from(rect.height));
        let sight = self.0.scrolled.as_ref().map(|sight| sight());
        let within =
            sight.is_none_or(|sight| top < sight.screen_y + f64::from(sight.height) && bottom > sight.screen_y);
        rect.height > 0.0 && within && self.0.view.is_shown()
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
        let Parts { view, line, image, bar, number, tag, marked, shape, standing, took, .. } = &*self.0;
        let (held, failed) = match *standing.borrow() {
            Standing::Waiting => (false, false),
            Standing::Shown(_) => (true, false),
            Standing::Failed => (false, true),
        };
        let shown = held && (DIMMED.get() == 0 || self.0.in_dialog.get());
        image.visible(shown);
        line.visible(!shown);
        let (edge, band) = marked.get().unzip();
        bar.bg(edge.unwrap_or(Color::TRANSPARENT)).visible(shown && edge.is_some());
        tag.position(Edge::Left, u16::from(edge.is_some())).visible(shown && number.get().is_some());
        view.bg(band.filter(|_| !shown).unwrap_or(Color::TRANSPARENT));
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
                if held {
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

impl Drop for Parts {
    fn drop(&mut self) {
        // At the thread's end the registry may be gone before the last picture is.
        let _ = EVERY.try_with(|every| every.borrow_mut().remove(&std::ptr::from_ref(self)));
    }
}

/// A picture that is drawn is noticed within this many times a second.
const NOTICED: f64 = 20.0;

struct Placed {
    source: Source,
    /// Whoever placed it holds it, and it is tracked no longer once they let it go.
    picture: Weak<Parts>,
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

/// The pictures of one view that scrolls, and those of it shown apart from it. Each is asked for once it is drawn, and
/// those out of sight are let go of, the one seen longest ago first, while what is held decoded comes to more than
/// [`MOST_HELD`]; one let go of is asked for again when next drawn.
pub struct Pictures {
    sight: Sight,
    placed: Vec<Placed>,
    held: HashMap<Source, Held>,
    asked: HashSet<Source>,
    /// File and GitHub replies carry no source, so the ticket identifies them.
    reading: HashMap<Ticket, Source>,
    /// Those that cannot be shown, until the view is drawn afresh.
    failed: HashSet<Source>,
    /// Told by each waiting picture as it is drawn.
    drawn: Rc<RefCell<HashSet<Source>>>,
    clock: u64,
}

impl Pictures {
    pub fn new(sight: impl Fn() -> Rect + 'static) -> Self {
        Self {
            sight: Rc::new(sight),
            placed: Vec::new(),
            held: HashMap::new(),
            asked: HashSet::new(),
            reading: HashMap::new(),
            failed: HashSet::new(),
            drawn: Rc::default(),
            clock: 0,
        }
    }

    /// A picture of what is at `source`, for its caller to place in the view.
    pub fn add(&mut self, app: &App, source: Source, label: &str, shape: Shape) -> Picture {
        self.place(app, source, Picture::make(app, label, shape, Some(self.sight.clone())))
    }

    /// A picture of what is at `source`, for its caller to show apart from the view: in sight whenever it is shown,
    /// and kept however often the view is drawn afresh.
    pub fn apart(&mut self, app: &App, source: Source, label: &str, shape: Shape) -> Picture {
        self.place(app, source, Picture::new(app, label, shape))
    }

    fn place(&mut self, app: &App, source: Source, picture: Picture) -> Picture {
        self.placed.push(Placed { source, picture: Rc::downgrade(&picture.0), waiting: None });
        self.settle(app, self.placed.len() - 1);
        picture
    }

    /// The picture placed there as what is known of its source has it: shown, its line for good, or waiting to be
    /// drawn and so asked for.
    fn settle(&mut self, app: &App, at: usize) {
        let Placed { source, picture, .. } = &self.placed[at];
        let Some(picture) = picture.upgrade().map(Picture) else { return };
        let waiting = match self.held.get(source) {
            Some(held) => {
                picture.show(&held.image);
                None
            }
            None if self.failed.contains(source) => {
                picture.fail();
                None
            }
            None => {
                picture.release();
                Some(self.wait(app, &picture, source))
            }
        };
        self.placed[at].waiting = waiting;
    }

    fn settle_each(&mut self, app: &App, of: impl Fn(&Self, &Source) -> bool) {
        for at in 0..self.placed.len() {
            if of(self, &self.placed[at].source) {
                self.settle(app, at);
            }
        }
    }

    /// OpenTUI counts a widget as drawn when its tick begins, wherever it is, so where it is says whether it was.
    fn wait(&self, app: &App, picture: &Picture, source: &Source) -> AnimationTick {
        let (drawn, proxy) = (self.drawn.clone(), app.proxy());
        let (waiting, source) = (Rc::downgrade(&picture.0), source.clone());
        picture.view().on_animation_tick(NOTICED, move |_, _| {
            if waiting.upgrade().is_some_and(|waiting| Picture(waiting).in_sight())
                && !drawn.borrow().contains(&source)
                && drawn.borrow_mut().insert(source.clone())
            {
                let _ = proxy.send(Wanted);
            }
        })
    }

    /// Those still held by whoever placed them.
    fn placed(&self) -> impl Iterator<Item = (usize, Picture)> {
        self.placed.iter().enumerate().filter_map(|(at, placed)| Some((at, Picture(placed.picture.upgrade()?))))
    }

    /// The view is drawn afresh: its pictures are placed anew, and those that could not be shown are tried again.
    /// Those still placed, as the ones shown apart from it are, are asked for again where they are not held.
    pub fn clear(&mut self, app: &App) {
        self.asked.clear();
        self.failed.clear();
        self.drawn.borrow_mut().clear();
        self.settle_each(app, |pictures, source| !pictures.held.contains_key(source));
    }

    pub fn retry(&mut self, app: &App) {
        let failed = std::mem::take(&mut self.failed);
        self.settle_each(app, |_, source| failed.contains(source));
    }

    /// A closed review can outlive the thread and reopen on another machine.
    pub fn release(&mut self, cx: &mut dyn Context) {
        for (ticket, _) in self.reading.drain() {
            cx.stop_hearing(ticket);
        }
        self.placed.clear();
        self.held.clear();
        self.asked.clear();
        self.failed.clear();
        self.drawn.borrow_mut().clear();
    }

    /// Asks the thread's daemon for each picture drawn that it has yet to be asked for.
    pub fn ask(&mut self, app: &App, at: ThreadAt, cx: &mut dyn Context) {
        for source in self.wanted() {
            let asked = cx.daemons().read_image(at, source.clone());
            match asked {
                Ok(ticket) => {
                    cx.hear(ticket);
                    if !matches!(source, Source::Kept(_)) {
                        self.reading.insert(ticket, source);
                    }
                }
                Err(_) => _ = self.took(app, &source, Err(())),
            }
        }
    }

    pub fn answered(&mut self, app: &App, ticket: Ticket, answer: &Answer) -> bool {
        let Some(source) = self.reading.remove(&ticket) else { return false };
        let bytes = match answer {
            Answer::Response(Response::Files(FilesResponse::Picture(Ok(bytes)))) => Ok(bytes.0.as_slice()),
            Answer::Response(_) | Answer::Dropped => Err(()),
        };
        self.took(app, &source, bytes);
        true
    }

    /// The pictures drawn whose bytes are to be asked for, each said once.
    fn wanted(&mut self) -> Vec<Source> {
        self.placed.retain(|placed| placed.picture.strong_count() > 0);
        let drawn: Vec<Source> = self.drawn.borrow_mut().drain().collect();
        let wanted: Vec<Source> = drawn
            .into_iter()
            .filter(|source| !self.held.contains_key(source) && !self.failed.contains(source))
            .filter(|source| self.asked.insert(source.clone()))
            .collect();
        for placed in &mut self.placed {
            if self.asked.contains(&placed.source) {
                placed.waiting = None;
            }
        }
        wanted
    }

    /// What the daemon answered of a picture asked for. Says whether it was asked for here.
    pub fn took(&mut self, app: &App, source: &Source, read: Result<&[u8], ()>) -> bool {
        if !self.asked.remove(source) {
            return false;
        }
        let image = read.and_then(|bytes| Image::decode(app.session().context(), bytes).map_err(|_| ()));
        let sized = image.and_then(|image| Ok((image.info().map_err(|_| ())?, image)));
        match sized {
            Ok((info, image)) => {
                let bytes = u64::from(info.width) * u64::from(info.height) * 4;
                self.held.insert(source.clone(), Held { image, bytes, seen: self.clock });
            }
            Err(()) => _ = self.failed.insert(source.clone()),
        }
        self.settle_each(app, |_, placed| placed == source);
        self.let_go(app);
        true
    }

    fn let_go(&mut self, app: &App) {
        self.clock += 1;
        let in_sight: HashSet<Source> = (self.placed())
            .filter(|(_, picture)| picture.in_sight())
            .map(|(at, _)| self.placed[at].source.clone())
            .collect();
        for source in &in_sight {
            if let Some(held) = self.held.get_mut(source) {
                held.seen = self.clock;
            }
        }
        while self.held.values().map(|held| held.bytes).sum::<u64>() > MOST_HELD {
            let longest_ago = (self.held.iter())
                .filter(|(source, _)| !in_sight.contains(source))
                .min_by_key(|(_, held)| held.seen)
                .map(|(source, _)| source.clone());
            let Some(source) = longest_ago else { return };
            self.held.remove(&source);
            self.settle_each(app, |_, placed| *placed == source);
        }
    }
}

/// The shape in cells of each of `pictures` hung together as `hung` has them, in `room` columns.
pub fn shape(hung: Hung, app: &App, pictures: usize, room: usize) -> Shape {
    let columns = u16::try_from(room).unwrap_or(u16::MAX).max(1);
    match hung.shape(pictures) {
        pictures::Shape::Within(rows) => Shape::Within { columns, rows },
        pictures::Shape::Filling(rows) => {
            let wide = (f64::from(rows) * app.session().cell_aspect() * FILLING).round() as u16;
            Shape::Filling { columns: wide.clamp(1, columns), rows }
        }
        pictures::Shape::Square(rows) => Shape::square(app, rows),
    }
}

/// The columns between two side by side.
fn gap(hung: Hung) -> u16 {
    match hung {
        Hung::Sent | Hung::Returned | Hung::Said => 2,
        Hung::Waiting => 1,
    }
}

/// Pictures laid out together, side by side, as many to a row as fit.
pub struct Gallery {
    pub view: View,
    hung: Hung,
    pictures: Vec<(Source, Picture)>,
}

impl Gallery {
    /// A sent message's: a lone one in its own shape, and several each cropped to 4:3.
    pub fn sent(app: &App) -> Self {
        Self::new(app, Hung::Sent)
    }

    /// Those an agent's tool calls returned: each in its own shape.
    pub fn returned(app: &App) -> Self {
        Self::new(app, Hung::Returned)
    }

    /// Those of a message that waits to be sent: small squares.
    pub fn waiting(app: &App) -> Self {
        Self::new(app, Hung::Waiting)
    }

    /// Those a reply holds: each in its own shape.
    pub fn said(app: &App) -> Self {
        Self::new(app, Hung::Said)
    }

    fn new(app: &App, hung: Hung) -> Self {
        let view = View::new(app).row().flex_wrap(Wrap::Wrap).column_gap(gap(hung)).row_gap(1);
        Self { view, hung, pictures: Vec::new() }
    }

    /// One more, of what is at `source`, in `room` columns. Says which it is.
    pub fn add(&mut self, app: &App, pictures: &mut Pictures, source: Source, label: &str, room: usize) -> usize {
        self.hang(app, pictures, source, label, room);
        self.fit(app, room);
        self.pictures.len() - 1
    }

    /// Exactly those of `wanted`, in its order, each with its line of text. Those it holds that are still wanted, from
    /// its first on, stay as they are; it says which are new.
    pub fn show(
        &mut self,
        app: &App,
        pictures: &mut Pictures,
        wanted: &[(Source, String)],
        room: usize,
    ) -> Range<usize> {
        let held = self.pictures.iter().map(|(source, _)| source);
        let kept = held.zip(wanted).take_while(|(held, (wanted, _))| *held == wanted).count();
        if kept == self.pictures.len() && kept == wanted.len() {
            return kept..kept;
        }
        for (_, picture) in self.pictures.drain(kept..) {
            picture.view().detach();
        }
        for (source, label) in &wanted[kept..] {
            self.hang(app, pictures, source.clone(), label, room);
        }
        self.fit(app, room);
        kept..self.pictures.len()
    }

    /// Each of its pictures carries the number given for it, in the order they hang.
    pub fn number(&self, theme: &Theme, numbers: impl IntoIterator<Item = Option<usize>>) {
        for ((_, picture), number) in self.pictures.iter().zip(numbers) {
            picture.number(theme, number);
        }
    }

    pub fn len(&self) -> usize {
        self.pictures.len()
    }

    pub fn picture(&self, at: usize) -> Option<&Picture> {
        self.pictures.get(at).map(|(_, picture)| picture)
    }

    /// Its pictures anew, for whoever shows them large apart from the view: held and let go of with the rest of
    /// `pictures`, for as long as they are kept.
    pub fn enlarged(&self, app: &App, pictures: &mut Pictures) -> Vec<Picture> {
        let shape = Shape::whole(app);
        let anew = |(source, picture): &(Source, Picture)| pictures.apart(app, source.clone(), picture.label(), shape);
        self.pictures.iter().map(anew).collect()
    }

    fn hang(&mut self, app: &App, pictures: &mut Pictures, source: Source, label: &str, room: usize) {
        let picture = pictures.add(app, source.clone(), label, shape(self.hung, app, self.pictures.len() + 1, room));
        self.view.add(picture.view());
        self.pictures.push((source, picture));
    }

    pub fn fit(&self, app: &App, room: usize) {
        let shape = shape(self.hung, app, self.pictures.len(), room);
        for (_, picture) in &self.pictures {
            picture.reshape(shape);
        }
    }
}
