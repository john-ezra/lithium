//! A picture as large as the terminal allows, in its own shape, with the others of its set a key away, as T3 Code's
//! expanded image dialog shows one. It shows the pictures it is handed, and holds none once it is put away.

use crate::click::{Click, Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Context, Feature};
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::keys::key_named;
use crate::keys_line::KeysLine;
use crate::picture::{Picture, Shape};
use crate::tray::DraftImages;
use lithium_client::keys::{Command, Hint};
use lithium_client::pictures::{self, LARGE_KEYS, LargeDid, NEXT, PREVIOUS};
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;

/// The pictures of one message or one row, each made to be shown apart from it, and the one to open at.
#[derive(Debug, PartialEq, Eq)]
pub struct Set {
    pub pictures: Vec<Picture>,
    pub at: usize,
}

pub struct Large {
    pub view: View,
    title: Text,
    /// Which of the set shows, between the marks a click steps by; none of them for a picture alone.
    steps: View,
    marks: [Text; 2],
    count: Text,
    stage: View,
    keys: Text,
    named: KeysLine,
    room: Room,
    clicks: Clicks,
    /// The set of rows its pictures are, each of which takes a click on it and does nothing with it.
    among: u64,
    set: Vec<Picture>,
    draft: Option<DraftImages>,
    /// Which of the set shows, and the keys that move through it.
    large: pictures::Large,
    /// The shape of the terminal's cells as the picture was last fitted by.
    cells: f64,
}

impl Large {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let count = Text::new(app, "").wrap(WrapMode::None);
        let step = |mark: &str, key: &str| {
            let step = Text::new(app, mark).wrap(WrapMode::None);
            if let Some(key) = key_named(key) {
                clicks.on(&step, Click::Key(key));
            }
            step
        };
        let steps = View::new(app).row().column_gap(1).shrink(0.0);
        let marks = [step(PREVIOUS, "left"), step(NEXT, "right")];
        steps.add(&marks[0]).add(&count).add(&marks[1]);
        let header = View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).child(&title).child(&steps);
        let stage = View::new(app).column().grow(1.0).align_items(Align::Center).justify(Justify::Center);
        let stage = stage.overflow(Overflow::Hidden);
        // As T3 Code closes the image on a click beside it.
        clicks.within(&stage, |_, _, _| Some(Click::Key(KeyEvent::new(KeyCode::Escape, Modifiers::NONE))));
        let keys = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&keys);
        let view = View::new(app).column().child(&header).child(&stage).child(&keys).visible(false);
        let (room, clicks, among) = (room.clone(), clicks.clone(), clicks.rows());
        let (set, draft, cells) = (Vec::new(), None, app.session().cell_aspect());
        let large = pictures::Large::new(0, 0, false);
        Self { view, title, steps, marks, count, stage, keys, named, room, clicks, among, set, draft, large, cells }
    }

    /// Shows `set` in place of what it showed.
    pub fn open(&mut self, set: Set, draft: Option<DraftImages>) -> DialogOutcome {
        self.large = pictures::Large::new(set.pictures.len(), set.at, draft.is_some());
        self.draft = draft;
        self.stage.clear();
        for (at, picture) in set.pictures.iter().enumerate() {
            let on = Click::Row(RowClick { among: self.among, at });
            self.clicks.within(picture.view(), move |_, _, _| Some(on.clone()));
            self.stage.add(picture.view());
        }
        self.set = set.pictures;
        DialogOutcome::Took
    }

    fn draw(&mut self, app: &App) {
        dialog::apply_theme(app, &self.title, Some(&self.count), &self.keys);
        for mark in &self.marks {
            mark.fg(app.theme().foreground);
        }
        self.cells = app.session().cell_aspect();
        let (width, height) = self.room.size();
        self.view.size(width, height);
        self.keys.set_text(self.named.row(app, self.large.hints(), usize::from(width)));
        let count = self.large.counted().unwrap_or_default();
        let several = self.large.several();
        let beside = if several { columns(app, &count) + columns(app, PREVIOUS) + columns(app, NEXT) + 3 } else { 0 };
        self.count.set_text(count);
        self.steps.visible(several);
        let rows = usize::from(height).saturating_sub(1 + self.named.rows()).max(1);
        for (at, picture) in self.set.iter().enumerate() {
            picture.view().visible(at == self.large.at());
        }
        let Some(picture) = self.set.get(self.large.at()) else { return };
        picture.reshape(Shape::Within { columns: width.max(1), rows: u16::try_from(rows).unwrap_or(u16::MAX) });
        let room = usize::from(width).saturating_sub(2 + beside);
        self.title.set_text(cut_end(app, &one_line(app, picture.label()), room));
    }
}

impl Dialog for Large {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        (LARGE_KEYS, self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::OpenImage)
    }

    /// As T3 Code drops the image a thread has open when the thread is left.
    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, app: &App, _: &mut dyn DialogSurroundings) {
        self.view.visible(true);
        self.draw(app);
    }

    fn hide(&mut self) {
        self.view.visible(false);
        self.stage.clear();
        self.set.clear();
        self.draft = None;
    }

    /// The set goes round, as T3 Code's does.
    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, cx: &mut dyn DialogSurroundings) -> DialogOutcome {
        let named = ["escape", "backspace", "delete", "left", "right"].into_iter().find(|name| key.matches(*name));
        match self.large.key(if back { "escape" } else { named.unwrap_or_default() }) {
            LargeDid::Took => DialogOutcome::Took,
            LargeDid::Close => DialogOutcome::Close,
            LargeDid::Remove(at) => {
                if let Some(draft) = self.draft.take() {
                    draft.remove(at, cx);
                }
                DialogOutcome::Close
            }
        }
    }

    fn point(&mut self, _: &App, _: RowClick) -> Option<PointerAction> {
        None
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        Large::draw(self, app);
    }
}

impl Feature for Large {
    /// The terminal says how large its cells are a moment after each resize, and the picture is fitted by it.
    fn refresh(&mut self, app: &App, _: &mut dyn Context) -> bool {
        !self.set.is_empty() && app.session().cell_aspect() != self.cells
    }
}
