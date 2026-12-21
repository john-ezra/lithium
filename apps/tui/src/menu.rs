//! The menu that completes the box, drawn above it. What it offers and what its keys do are the library's.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::theme::{self, BAR, LEFT, RIGHT};
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::message_box::menu::{self, MOST_SHOWN, MenuKey, MenuKeyOutcome};
pub use lithium_client::message_box::menu::{MenuContext, Then, matching};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

/// One clear row above the entries and one below.
pub const AROUND: u16 = 2;

pub struct Menu {
    pub view: View,
    room: Room,
    pub rules: menu::Menu<Ticket>,
    window: Window<usize>,
}

impl Menu {
    pub fn new(app: &App, room: &Room, clicks: &Clicks) -> Self {
        let view = dialog::popup(app).overflow(Overflow::Hidden).position(Edge::Left, BAR).position(Edge::Right, RIGHT);
        Self { window: Window::over(clicks, &view), view, room: room.clone(), rules: menu::Menu::default() }
    }

    pub fn wants(&self) -> u16 {
        match self.rules.is_open() {
            false => 0,
            true => u16::try_from(self.rules.entries().len().clamp(1, MOST_SHOWN)).unwrap_or(1),
        }
    }

    /// Returns `None` for a key left to the box: every key while the menu has no rows, and enter and tab while it has
    /// no entries.
    pub fn key(&mut self, key: &KeyEvent, text: &str, shown: bool) -> Option<MenuKeyOutcome> {
        let key = [
            ("escape", MenuKey::Escape),
            ("up", MenuKey::Up),
            ("down", MenuKey::Down),
            ("enter", MenuKey::Enter),
            ("tab", MenuKey::Tab),
        ]
        .into_iter()
        .find_map(|(name, menu_key)| key.matches(name).then_some(menu_key))?;
        self.rules.key(key, text, shown)
    }

    pub fn point(&mut self, row: RowClick) -> Option<PointerAction> {
        self.rules.mark_at(self.window.pointed(row)?).then(PointerAction::enter)
    }

    pub fn lay_out(&self, app: &App, rows: u16, above: u16) {
        let theme = theme::in_room(app.theme(), &self.room);
        dialog::fill(&theme, &self.view);
        self.view.clear();
        self.view.position(Edge::Bottom, above).height(rows + AROUND).visible(rows > 0);
        if rows == 0 {
            return;
        }
        let row_columns = usize::from(self.room.width().saturating_sub(BAR + RIGHT));
        let lead = usize::from(LEFT - BAR);
        let inside = row_columns.saturating_sub(lead + 1);
        let entries = self.rules.entries();
        if entries.is_empty() {
            let said = one_line(app, &self.rules.empty());
            let said = Text::new(app, cut_end(app, &said, inside)).fg(theme.muted).wrap(WrapMode::None);
            self.view.add(&View::new(app).row().padding_edge(Edge::Left, LEFT - BAR).child(&said));
            return;
        }
        let mark = self.rules.mark();
        let shown = self.window.show_with(entries.len(), usize::from(rows), mark.unwrap_or_default());
        let widest = entries[shown.clone()].iter().map(|entry| columns(app, &one_line(app, &entry.label)));
        let widest = widest.max().unwrap_or(0).min(inside / 2);
        for (at, entry) in entries.iter().enumerate().skip(shown.start).take(shown.len()) {
            let row = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            if Some(at) == mark {
                row.bg(theme.highlight_bg);
            }
            let mark = if Some(at) == mark { "› " } else { "  " };
            let label = cut_end(app, &one_line(app, &entry.label), widest);
            let label = Text::new(app, label).width(u16::try_from(widest).unwrap_or(u16::MAX)).wrap(WrapMode::None);
            row.add(&Text::new(app, mark).shrink(0.0).wrap(WrapMode::None)).add(&label);
            let beside = inside.saturating_sub(widest + 2);
            if !entry.description.is_empty() && beside > 0 {
                let description = format!("  {}", cut_end(app, &one_line(app, &entry.description), beside));
                row.add(&Text::new(app, description).fg(theme.muted).wrap(WrapMode::None));
            }
            self.window.row(&row, at);
            self.view.add(&row);
        }
    }
}
