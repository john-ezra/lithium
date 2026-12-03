//! A new pane, which offers what it can show, as T3 Code's empty panel offers its surfaces.

use crate::click::{Clicked, Clicks, Pointed};
use crate::fit::{columns, cut_end};
use crate::frame::Room;
use crate::panes::Companion;
use crate::window::Window;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

const LETTERS: [(Companion, &str); 2] = [(Companion::Changes, "c"), (Companion::Terminal, "t")];

/// Said where a child's letter would be, as no letter chooses one.
const AGENT: &str = "agent";

const ROW: usize = 24;

pub struct Offer {
    pub companion: Companion,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launched {
    Chose(Companion),
    Back,
}

pub struct Launcher {
    pub view: View,
    bar: View,
    title: Text,
    list: View,
    room: Room,
    offered: Vec<Companion>,
    mark: usize,
    window: Window<usize>,
}

fn letter(companion: Companion) -> Option<&'static str> {
    LETTERS.iter().find(|(lettered, _)| *lettered == companion).map(|(_, letter)| *letter)
}

impl Launcher {
    pub fn new(app: &App, room: &Room, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").bold().wrap(WrapMode::None);
        let bar = View::new(app).row().padding_x(1).height(1).child(&title);
        let list = View::new(app).column().grow(1.0).justify(Justify::Center).align_items(Align::Center);
        let window = Window::over(clicks, &list);
        let view = View::new(app).column().child(&bar).child(&list).visible(false);
        Self { view, bar, title, list, room: room.clone(), offered: Vec::new(), mark: 0, window }
    }

    pub fn draw(&mut self, app: &App, offers: Vec<Offer>, lit: bool) {
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        let (width, height) = self.room.size();
        self.bar.bg(fill);
        self.title.fg(words).set_text(cut_end(app, "New pane", usize::from(width).saturating_sub(2)));
        self.mark = self.mark.min(offers.len().saturating_sub(1));
        let aside = |companion| letter(companion).unwrap_or(AGENT);
        let longest = offers.iter().map(|offer| columns(app, &offer.name) + 1 + aside(offer.companion).len());
        let row = (longest.max().unwrap_or_default() + 2).clamp(ROW, usize::from(width).saturating_sub(2).max(ROW));
        self.list.clear();
        let shown = self.window.show_with(offers.len(), usize::from(height.saturating_sub(1)), self.mark);
        for (at, offer) in offers.iter().enumerate().skip(shown.start).take(shown.len()) {
            let marked = lit && at == self.mark;
            let (fill, words) =
                if marked { (theme.highlight_bg, theme.highlight_fg) } else { (theme.background, theme.foreground) };
            let aside = aside(offer.companion);
            let name = cut_end(app, &offer.name, row.saturating_sub(aside.len() + 3));
            let gap = " ".repeat(row.saturating_sub(columns(app, &name) + aside.len() + 2));
            let quiet = if letter(offer.companion).is_some() || marked { words } else { theme.muted };
            let text = vec![format!(" {name}{gap}").fg(words), aside.fg(quiet), " ".into()];
            let line = Text::new(app, "").wrap(WrapMode::None).bg(fill).set_text(text);
            self.window.row(&line, at);
            self.list.add(&line);
        }
        self.offered = offers.into_iter().map(|offer| offer.companion).collect();
    }

    pub fn key(&mut self, key: &KeyEvent) -> Option<Launched> {
        if key.matches("escape") {
            return Some(Launched::Back);
        }
        if key.matches("enter") {
            return self.offered.get(self.mark).map(|chosen| Launched::Chose(*chosen));
        }
        let lettered = LETTERS.iter().find(|(_, letter)| key.matches(*letter));
        if let Some((companion, _)) = lettered.filter(|(companion, _)| self.offered.contains(companion)) {
            return Some(Launched::Chose(*companion));
        }
        let count = self.offered.len().max(1);
        if key.matches("down") || key.matches("tab") {
            self.mark = (self.mark + 1) % count;
        } else if key.matches("up") || key.matches("shift+tab") {
            self.mark = (self.mark + count - 1) % count;
        }
        None
    }

    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        self.mark = self.window.pointed(row)?;
        Some(Pointed::enter())
    }
}
