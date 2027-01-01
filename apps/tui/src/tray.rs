//! What goes with a message being written, above its text: its images as thumbnails in a row, and its other files and
//! its contexts as chips in a line under them. Where the text places any of its images, each image carries the number
//! the text names it by.

use crate::attach;
use crate::click::{Click, Clicks, RowClick};
use crate::dialogs::DialogOpen;
use crate::feature::{Ask, Context};
use crate::fit::{columns, cut_start};
use crate::large;
use crate::picture::{Picture, Shape};
use lithium_client::comments::MessageContext;
use lithium_client::data::Upload;
use lithium_client::message_box::placing;
use lithium_client::pictures::{self, THUMBNAIL_ROWS, thumbnailed};
use lithium_client::unsent::{Draft, DraftOf};
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::native::{Image, WrapMode};
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

const GAP: u16 = 1;

const MARK: &str = "×";
const REMOVE: &str = " × ";

/// The viewer can outlive a change to the draft, such as a failed send returning its files.
pub struct DraftImages {
    of: DraftOf,
    draft: Arc<Draft>,
}

impl DraftImages {
    fn new(of: DraftOf, cx: &dyn Context) -> Self {
        Self { of, draft: cx.model().unsent().draft(of) }
    }

    fn images(&self) -> impl Iterator<Item = (usize, &Upload)> {
        pictures::drafted(&self.draft)
    }

    fn file_index(self, at: usize, current: &Draft) -> Option<usize> {
        let (index, file) = self.images().nth(at)?;
        if current.files.get(index) == Some(file) {
            return Some(index);
        }
        current.files.iter().position(|candidate| candidate == file)
    }

    pub fn remove(self, at: usize, cx: &mut dyn Context) {
        let of = self.of;
        // Release both snapshots before the edit so it can reuse the files in place.
        let index = self.file_index(at, &cx.model().unsent().draft(of));
        if let Some(index) = index {
            cx.daemons().remove_file(of, index);
        }
    }
}

struct Thumbnail {
    /// A copy, which tells whether a file of the draft is the one it shows.
    file: Upload,
    picture: Picture,
    remove: Text,
    /// Position among all the draft's files, including those with no thumbnail.
    index: usize,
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
    removals: u64,
    chips: Text,
    chips_mark: Text,
    chips_row: View,
    /// The shape of the terminal's cells as the thumbnails were last fitted by.
    cells: Cell<f64>,
}

impl Tray {
    pub fn new(app: &App, clicks: &Clicks) -> Self {
        let chips_mark = Text::new(app, MARK).shrink(0.0).visible(false);
        clicks.on(&chips_mark, Click::Key(KeyEvent::new(KeyCode::Backspace, Modifiers::NONE)));
        let removals = clicks.rows();
        let earlier = Text::new(app, "").shrink(0.0).margin_edge(Edge::Right, GAP).visible(false);
        let strip = View::new(app).row().height(THUMBNAIL_ROWS).overflow(Overflow::Hidden);
        let chips = Text::new(app, "").wrap(WrapMode::None);
        let chips_row = View::new(app).row().column_gap(GAP).height(1).child(&chips).child(&chips_mark);
        let view = View::new(app).column().shrink(0.0).child(&strip).child(&chips_row).visible(false);
        let thumbnails = RefCell::default();
        let cells = Cell::new(app.session().cell_aspect());
        let (clicks, among, made) = (clicks.clone(), clicks.rows(), Cell::new(0));
        Self { view, strip, earlier, thumbnails, clicks, among, made, removals, chips, chips_mark, chips_row, cells }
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

    /// Open the clicked file, or the last image for the keyboard.
    pub fn enlarge(&self, app: &App, of: DraftOf, index: Option<usize>, cx: &mut dyn Context) {
        let draft = DraftImages::new(of, cx);
        let thumbnails = self.thumbnails.borrow();
        let at = index.and_then(|index| draft.images().position(|(i, _)| i == index));
        let enlarge = |(index, file): (usize, &Upload)| {
            let held = thumbnails.iter().find(|thumbnail| thumbnail.index == index && thumbnail.file == *file);
            let image = held.and_then(|held| held.picture.image());
            pictured(app, file, &attach::upload_label(file), Shape::whole(app), image)
        };
        let pictures: Vec<_> = draft.images().map(enlarge).collect();
        let at = at.unwrap_or(pictures.len().saturating_sub(1));
        cx.queue(Ask::OpenDialog(DialogOpen::Large(large::Set { pictures, at }, Some(draft))));
    }

    pub fn point(&self, app: &App, row: RowClick, of: DraftOf, cx: &mut dyn Context) -> bool {
        if row.among != self.among && row.among != self.removals {
            return false;
        }
        let thumbnails = self.thumbnails.borrow();
        let Some(clicked) = thumbnails.iter().find(|thumbnail| thumbnail.row == row.at) else { return false };
        if cx.model().unsent().draft(of).files.get(clicked.index) != Some(&clicked.file) {
            return false;
        }
        if row.among == self.removals {
            cx.daemons().remove_file(of, clicked.index);
        } else {
            self.enlarge(app, of, Some(clicked.index), cx);
        }
        true
    }

    /// The rows it shows all of what `draft` carries in.
    pub fn rows_wanted(draft: &Draft) -> u16 {
        let strip = if draft.files.iter().any(thumbnailed) { THUMBNAIL_ROWS + GAP } else { 0 };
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
        // The draft's own words place its files, which an edit of a waiting message sets aside.
        let numbers = placing::numbers(&draft.text, draft.files.iter().map(|file| file.media_type.as_str()));
        let (pictured, chipped): (Vec<_>, Vec<_>) =
            draft.files.iter().enumerate().partition(|(_, file)| pictures && thumbnailed(file));
        // The contexts show after the files, and the last shown is the first to go.
        let last_pictured = draft.contexts.is_empty() && pictures && draft.files.last().is_some_and(thumbnailed);
        self.show_strip(app, &pictured, &numbers, usize::from(inside));
        let files =
            chipped.into_iter().map(|(index, file)| placing::named(numbers[index], &attach::upload_label(file)));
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

    /// The latest of `pictured` that fit in `room` columns, after the count of those before them, each with the one of
    /// `numbers` that is its file's.
    fn show_strip(&self, app: &App, pictured: &[(usize, &Upload)], numbers: &[Option<usize>], room: usize) {
        self.cells.set(app.session().cell_aspect());
        let shape = Shape::square(app, THUMBNAIL_ROWS);
        let each = usize::from(shape.columns() + GAP) + columns(app, REMOVE);
        let room = room + usize::from(GAP);
        let counted = |count| (columns(app, &pictures::earlier(count)) + usize::from(GAP)) as f64;
        let shown = pictures::strip(pictured.len(), room as f64, each as f64, counted);
        let earlier = pictured.len() - shown.min(pictured.len());
        let mut kept = self.thumbnails.take();
        let mut moved = false;
        let mut thumbnails = Vec::with_capacity(shown);
        for &(index, file) in &pictured[earlier..] {
            let was = kept.iter().position(|thumbnail| thumbnail.file == *file);
            moved |= was != Some(0);
            let thumbnail = match was {
                Some(at) => Thumbnail { index, ..kept.remove(at) },
                None => self.thumbnail(app, file, shape, index),
            };
            thumbnail.picture.reshape(shape);
            thumbnail.picture.number(&app.theme(), numbers[index]);
            thumbnails.push(thumbnail);
        }
        moved |= !kept.is_empty();
        if moved {
            self.strip.clear();
            self.strip.add(&self.earlier);
            for thumbnail in &thumbnails {
                self.strip.add(thumbnail.picture.view()).add(&thumbnail.remove);
            }
        }
        self.earlier.set_text(pictures::earlier(earlier)).visible(earlier > 0);
        self.strip.visible(!thumbnails.is_empty());
        *self.thumbnails.borrow_mut() = thumbnails;
    }

    fn thumbnail(&self, app: &App, file: &Upload, shape: Shape, index: usize) -> Thumbnail {
        let picture = pictured(app, file, &format!("[{}]", attach::upload_label(file)), shape, None);
        let row = self.made.replace(self.made.get() + 1);
        self.clicks.on(picture.view(), Click::Row(RowClick { among: self.among, at: row }));
        let remove =
            Text::new(app, REMOVE).height(1).shrink(0.0).margin_edge(Edge::Right, GAP).fg(app.theme().foreground);
        self.clicks.on(&remove, Click::Row(RowClick { among: self.removals, at: row }));
        Thumbnail { file: file.clone(), picture, remove, index, row }
    }

    pub fn apply_theme(&self, theme: &Theme) {
        self.earlier.fg(theme.muted);
        self.chips.fg(theme.muted);
        for thumbnail in self.thumbnails.borrow().iter() {
            thumbnail.remove.fg(theme.foreground);
        }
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
