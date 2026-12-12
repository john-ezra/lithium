//! What goes with a message being written, above its text: its images as thumbnails in a row, and its other files and
//! its contexts as chips in a line under them.

use crate::attach;
use crate::click::{Click, Clicks, RowClick};
use crate::dialogs::DialogOpen;
use crate::feature::{Ask, Context};
use crate::fit::{columns, cut_start};
use crate::large;
use crate::picture::{self, Picture, Shape};
use lithium_client::comments::MessageContext;
use lithium_client::data::Upload;
use lithium_client::unsent::Draft;
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::native::{Image, WrapMode};
use opentui::prelude::*;
use std::cell::{Cell, RefCell};

/// As T3 Code shows each 4rem square, which is three of its lines of text.
const THUMBNAIL_ROWS: u16 = 3;

const GAP: u16 = 1;

/// Beside what backspace takes, while it takes one.
const MARK: &str = "×";

struct Thumbnail {
    /// A copy, which tells whether a file of the draft is the one it shows.
    file: Upload,
    picture: Picture,
    /// What a click on it says, which no other thumbnail made has said.
    row: usize,
}

pub struct Tray {
    pub view: View,
    strip: View,
    /// How many images come before those the strip has room for, which are the latest.
    earlier: Text,
    thumbnails: RefCell<Vec<Thumbnail>>,
    clicks: Clicks,
    /// The set of rows its thumbnails are, and how many it has made.
    among: u64,
    made: Cell<usize>,
    strip_mark: Text,
    chips: Text,
    chips_mark: Text,
    chips_row: View,
    /// The shape of the terminal's cells as the thumbnails were last fitted by.
    cells: Cell<f64>,
}

impl Tray {
    pub fn new(app: &App, clicks: &Clicks) -> Self {
        let mark = || {
            let mark = Text::new(app, MARK).shrink(0.0).visible(false);
            clicks.on(&mark, Click::Key(KeyEvent::new(KeyCode::Backspace, Modifiers::NONE)));
            mark
        };
        let (strip_mark, chips_mark) = (mark(), mark());
        let earlier = Text::new(app, "").shrink(0.0).visible(false);
        let strip = View::new(app).row().column_gap(GAP).height(THUMBNAIL_ROWS).overflow(Overflow::Hidden);
        let chips = Text::new(app, "").wrap(WrapMode::None);
        let chips_row = View::new(app).row().column_gap(GAP).height(1).child(&chips).child(&chips_mark);
        let view = View::new(app).column().shrink(0.0).child(&strip).child(&chips_row).visible(false);
        let thumbnails = RefCell::default();
        let cells = Cell::new(app.session().cell_aspect());
        let (clicks, among, made) = (clicks.clone(), clicks.rows(), Cell::new(0));
        Self { view, strip, earlier, thumbnails, clicks, among, made, strip_mark, chips, chips_mark, chips_row, cells }
    }

    pub fn has_images(draft: &Draft) -> bool {
        draft.files.iter().any(thumbnailed)
    }

    pub fn unattaches(draft: &Draft, message: &Textarea) -> bool {
        draft.carries() && message.is_focused() && message.text().is_empty()
    }

    /// The text keeps a row of the box's, and what goes with it shows above it in the rest.
    pub fn fit(&self, app: &App, draft: &Draft, message: &Textarea, inside: u16, rows: u16, wanted: u16) {
        let tray = wanted.min(rows.saturating_sub(1));
        let tray = self.show(app, draft, inside, tray, tray > 0 && Self::unattaches(draft, message));
        message.height(rows - tray);
    }

    /// The draft's images shown large, at the one given, or else at the last.
    pub fn enlarge(&self, app: &App, draft: &Draft, at: Option<usize>, cx: &mut dyn Context) {
        let pictures = self.enlarged(app, draft);
        let at = at.unwrap_or(pictures.len().saturating_sub(1));
        cx.queue(Ask::OpenDialog(DialogOpen::Large(large::Set { pictures, at })));
    }

    pub fn point(&self, app: &App, row: RowClick, draft: &Draft, cx: &mut dyn Context) -> bool {
        let Some(at) = self.pointed(row, draft) else { return false };
        self.enlarge(app, draft, Some(at), cx);
        true
    }

    /// The images of `draft`, each anew for whoever shows them large, with what a thumbnail already holds decoded.
    fn enlarged(&self, app: &App, draft: &Draft) -> Vec<Picture> {
        let thumbnails = self.thumbnails.borrow();
        let anew = |file: &Upload| {
            let held = thumbnails.iter().find(|thumbnail| thumbnail.file == *file);
            pictured(
                app,
                file,
                &attach::upload_label(file),
                Shape::whole(app),
                held.and_then(|held| held.picture.image()),
            )
        };
        draft.files.iter().filter(|file| thumbnailed(file)).map(anew).collect()
    }

    /// Which of the images of `draft` the thumbnail clicked shows.
    fn pointed(&self, row: RowClick, draft: &Draft) -> Option<usize> {
        let thumbnails = self.thumbnails.borrow();
        let clicked = thumbnails.iter().find(|thumbnail| row.among == self.among && row.at == thumbnail.row)?;
        draft.files.iter().filter(|file| thumbnailed(file)).position(|file| *file == clicked.file)
    }

    /// The rows it shows all of what `draft` carries in.
    pub fn rows_wanted(draft: &Draft) -> u16 {
        let strip = if Self::has_images(draft) { THUMBNAIL_ROWS } else { 0 };
        let chips = draft.files.iter().any(|file| !thumbnailed(file)) || !draft.contexts.is_empty();
        strip + u16::from(chips)
    }

    /// Whether the terminal's cells are of another shape than the thumbnails were last fitted by.
    pub fn misfitted(&self, app: &App) -> bool {
        !self.thumbnails.borrow().is_empty() && app.session().cell_aspect() != self.cells.get()
    }

    /// What `draft` carries, in as many of `rows` as it takes, which it says, and in `inside` columns: with fewer rows
    /// than it wants, every file is a chip, in the one row. Backspace takes the last of them where `unattaches`.
    fn show(&self, app: &App, draft: &Draft, inside: u16, rows: u16, unattaches: bool) -> u16 {
        let pictures = rows >= Self::rows_wanted(draft);
        let rows = if pictures { Self::rows_wanted(draft) } else { rows.min(1) };
        let (pictured, chipped): (Vec<&Upload>, Vec<&Upload>) =
            draft.files.iter().partition(|file| pictures && thumbnailed(file));
        // The contexts show after the files, and the last shown is the first to go.
        let last_pictured = draft.contexts.is_empty() && pictures && draft.files.last().is_some_and(thumbnailed);
        self.show_strip(app, &pictured, usize::from(inside));
        self.strip_mark.visible(unattaches && last_pictured);
        let files = chipped.into_iter().map(attach::upload_label);
        let contexts = draft.contexts.iter().map(MessageContext::chip);
        let chips: Vec<String> = files.chain(contexts).map(|label| format!("[{label}]")).collect();
        // The mark keeps its column whether or not it shows, so that typing moves nothing.
        let room = usize::from(inside).saturating_sub(columns(app, MARK) + usize::from(GAP));
        self.chips.set_text(cut_start(app, &chips.join(" "), room));
        self.chips_mark.visible(unattaches && !last_pictured);
        self.chips_row.visible(rows > 0 && !chips.is_empty());
        self.view.height(rows).visible(rows > 0);
        rows
    }

    /// The latest of `pictured` that fit in `room` columns, after the count of those before them.
    fn show_strip(&self, app: &App, pictured: &[&Upload], room: usize) {
        self.cells.set(app.session().cell_aspect());
        let shape = Shape::square(app, THUMBNAIL_ROWS);
        let each = usize::from(shape.columns() + GAP);
        let room = room.saturating_sub(columns(app, MARK));
        let fits = |room: usize| (room / each).clamp(1, pictured.len().max(1));
        let mut shown = fits(room);
        if shown < pictured.len() {
            let count = columns(app, &format!("+{}", pictured.len())) + usize::from(GAP);
            shown = fits(room.saturating_sub(count));
        }
        let earlier = pictured.len() - shown.min(pictured.len());
        let mut kept = self.thumbnails.take();
        let mut moved = false;
        let mut thumbnails = Vec::with_capacity(shown);
        for file in &pictured[earlier..] {
            let was = kept.iter().position(|thumbnail| thumbnail.file == **file);
            moved |= was != Some(0);
            let thumbnail = was.map(|at| kept.remove(at)).unwrap_or_else(|| self.thumbnail(app, file, shape));
            thumbnail.picture.reshape(shape);
            thumbnails.push(thumbnail);
        }
        moved |= !kept.is_empty();
        if moved {
            self.strip.clear();
            self.strip.add(&self.earlier);
            for thumbnail in &thumbnails {
                self.strip.add(thumbnail.picture.view());
            }
            self.strip.add(&self.strip_mark);
        }
        self.earlier.set_text(format!("+{earlier}")).visible(earlier > 0);
        self.strip.visible(!thumbnails.is_empty());
        *self.thumbnails.borrow_mut() = thumbnails;
    }

    fn thumbnail(&self, app: &App, file: &Upload, shape: Shape) -> Thumbnail {
        let picture = pictured(app, file, &format!("[{}]", attach::upload_label(file)), shape, None);
        let row = self.made.replace(self.made.get() + 1);
        self.clicks.on(picture.view(), Click::Row(RowClick { among: self.among, at: row }));
        Thumbnail { file: file.clone(), picture, row }
    }

    pub fn apply_theme(&self, theme: &Theme) {
        self.earlier.fg(theme.muted);
        self.chips.fg(theme.muted);
        self.strip_mark.fg(theme.foreground);
        self.chips_mark.fg(theme.foreground);
    }
}

/// The file's picture, decoded here unless it is `held` so already. A file that does not decode shows as its line.
fn pictured(app: &App, file: &Upload, label: &str, shape: Shape, held: Option<Image>) -> Picture {
    let picture = Picture::new(app, label, shape);
    match held.map_or_else(|| Image::decode(app.session().context(), &file.bytes.0), Ok) {
        Ok(image) => picture.show(&image),
        Err(_) => picture.fail(),
    }
    picture
}

/// Whether the file shows as a thumbnail: an image of a kind OpenTUI decodes.
fn thumbnailed(file: &Upload) -> bool {
    picture::decodes(&file.media_type)
}
