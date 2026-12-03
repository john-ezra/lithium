//! A new pane, which offers what it can show, as T3 Code's empty panel offers its surfaces.

use crate::click::{Click, Clicks};
use crate::fit::cut_end;
use crate::frame::Room;
use crate::keys::key_named;
use crate::panes::Companion;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

const OFFERS: [(Companion, &str, &str); 2] =
    [(Companion::Changes, "Changes", "c"), (Companion::Terminal, "Terminal", "t")];

const ROW: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launched {
    Chose(Companion),
    Back,
}

pub struct Launcher {
    pub view: View,
    bar: View,
    title: Text,
    rows: Vec<Text>,
    room: Room,
    offered: Vec<Companion>,
    mark: usize,
}

impl Launcher {
    pub fn new(app: &App, room: &Room, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").bold().wrap(WrapMode::None);
        let bar = View::new(app).row().padding_x(1).height(1).child(&title);
        let list = View::new(app).column().grow(1.0).justify(Justify::Center).align_items(Align::Center);
        let rows: Vec<Text> = OFFERS
            .iter()
            .map(|(_, _, letter)| {
                let row = Text::new(app, "").wrap(WrapMode::None);
                clicks.on(&row, Click::Key(key_named(letter).expect("a letter is a key")));
                list.add(&row);
                row
            })
            .collect();
        let view = View::new(app).column().child(&bar).child(&list).visible(false);
        Self { view, bar, title, rows, room: room.clone(), offered: Vec::new(), mark: 0 }
    }

    pub fn draw(&mut self, app: &App, offered: Vec<Companion>, lit: bool) {
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        self.bar.bg(fill);
        self.title.fg(words).set_text(cut_end(app, "New pane", usize::from(self.room.width()).saturating_sub(2)));
        self.mark = self.mark.min(offered.len().saturating_sub(1));
        for ((companion, name, letter), row) in OFFERS.iter().zip(&self.rows) {
            let at = offered.iter().position(|offered| offered == companion);
            let marked = lit && at == Some(self.mark);
            let (fill, words) =
                if marked { (theme.highlight_bg, theme.highlight_fg) } else { (theme.background, theme.foreground) };
            row.bg(fill).fg(words).set_text(format!(" {name:<width$}{letter} ", width = ROW - 3)).visible(at.is_some());
        }
        self.offered = offered;
    }

    pub fn key(&mut self, key: &KeyEvent) -> Option<Launched> {
        if key.matches("escape") {
            return Some(Launched::Back);
        }
        if key.matches("enter") {
            return self.offered.get(self.mark).map(|chosen| Launched::Chose(*chosen));
        }
        let lettered = OFFERS.iter().find(|(_, _, letter)| key.matches(*letter));
        if let Some((companion, _, _)) = lettered.filter(|(companion, _, _)| self.offered.contains(companion)) {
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
}
