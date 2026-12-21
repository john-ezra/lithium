//! A new pane, which offers what it can show, as T3 Code's empty panel offers its surfaces.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::companions::{CompanionPane, PaneDrawFacts, PaneSurroundings};
use crate::feature::{Ask, Context, Keyed, Model};
use crate::fit::{columns, cut_end};
use crate::frame::Room;
use crate::window::Window;
use lithium_client::keys::{Command, Hint, Reach};
pub use lithium_client::panes::offers::{Aside, Offer};
use lithium_client::panes::offers::{Launcher as Choosing, LauncherChoice};
use lithium_client::revision::Revision;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

const ROW: usize = 24;

pub struct Launcher {
    pub view: View,
    bar: View,
    title: Text,
    list: View,
    room: Room,
    offered: Vec<Offer>,
    choosing: Choosing,
    window: Window<usize>,
    /// The library as it stood when what was offered was last drawn.
    drawn: Revision,
}

impl Launcher {
    pub fn new(app: &App, room: &Room, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").bold().wrap(WrapMode::None);
        let bar = View::new(app).row().padding_x(1).height(1).child(&title);
        let list = View::new(app).column().grow(1.0).justify(Justify::Center).align_items(Align::Center);
        let window = Window::over(clicks, &list);
        let view = View::new(app).column().child(&bar).child(&list).visible(false);
        let (offered, drawn) = (Vec::new(), Revision::default());
        Self { view, bar, title, list, room: room.clone(), offered, choosing: Choosing::default(), window, drawn }
    }

    pub fn draw(&mut self, app: &App, offers: Vec<Offer>, lit: bool, search: Option<String>) {
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        let (width, height) = self.room.size();
        self.bar.bg(fill);
        let title = search.map_or_else(|| "New pane".to_owned(), |key| format!("New pane    {key} search"));
        self.title.fg(words).set_text(cut_end(app, &title, usize::from(width).saturating_sub(2)));
        let mark = self.choosing.marked(offers.len());
        let longest = offers.iter().map(|offer| columns(app, &offer.name) + 1 + offer.aside.said().len());
        let row = (longest.max().unwrap_or_default() + 2).clamp(ROW, usize::from(width).saturating_sub(2).max(ROW));
        self.list.clear();
        let shown = self.window.show_with(offers.len(), usize::from(height.saturating_sub(1)), mark);
        for (at, offer) in offers.iter().enumerate().skip(shown.start).take(shown.len()) {
            let marked = lit && at == mark;
            let (fill, words) =
                if marked { (theme.highlight_bg, theme.highlight_fg) } else { (theme.background, theme.foreground) };
            let aside = offer.aside.said();
            let name = cut_end(app, &offer.name, row.saturating_sub(aside.len() + 3));
            let gap = " ".repeat(row.saturating_sub(columns(app, &name) + aside.len() + 2));
            let quiet = if matches!(offer.aside, Aside::Letter(_)) || marked { words } else { theme.muted };
            let text = vec![format!(" {name}{gap}").fg(words), aside.fg(quiet), " ".into()];
            let line = Text::new(app, "").wrap(WrapMode::None).bg(fill).set_text(text);
            self.window.row(&line, at);
            self.list.add(&line);
        }
        self.offered = offers;
    }

    pub fn key(&mut self, key: &KeyEvent) -> (bool, Option<LauncherChoice>) {
        self.choosing.pressed(&crate::keys::press(key), &self.offered)
    }

    pub fn point(&mut self, row: RowClick) -> Option<PointerAction> {
        self.choosing.point(self.window.pointed(row)?);
        Some(PointerAction::enter())
    }
}

impl CompanionPane for Launcher {
    fn view(&self) -> &View {
        &self.view
    }

    fn room(&self) -> &Room {
        &self.room
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the new pane", Vec::new())
    }

    fn kind(&self) -> Reach {
        Reach::LAUNCHER
    }

    fn key(&mut self, _app: &App, key: &KeyEvent, around: &mut PaneSurroundings) -> Keyed {
        let (took, choice) = Launcher::key(self, key);
        match choice {
            Some(LauncherChoice::Back) => around.close(),
            Some(LauncherChoice::Chose(chosen)) => {
                around.queue(Ask::OpenPane(chosen));
            }
            _ => {}
        }
        Keyed::of(took)
    }

    fn point(&mut self, _app: &App, row: RowClick, _around: &mut PaneSurroundings) -> Option<PointerAction> {
        Launcher::point(self, row)
    }

    fn draw(&mut self, app: &App, model: &Model, drawing: &PaneDrawFacts) {
        Launcher::draw(
            self,
            app,
            drawing.offers.clone(),
            model.has_keys(),
            drawing.key(Command::ChoosePane).map(|hint| hint.key.into_owned()),
        );
    }
}

impl crate::feature::Feature for Launcher {
    /// What it offers comes of more than any one part of the library with a revision of its own, the thread's
    /// terminals, pull requests and tasks and the list's side chats among them, so it draws again whenever anything is
    /// heard.
    fn refresh(&mut self, _: &App, cx: &mut dyn Context) -> bool {
        let heard = cx.daemons().revision();
        std::mem::replace(&mut self.drawn, heard) != heard
    }
}
