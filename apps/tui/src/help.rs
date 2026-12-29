use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Ask, Context, Feature, Model};
use crate::fit::{columns, cut_end, wrapped};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::sidebar::{self, Entry, Sidebar};
use crate::window::Window;
use lithium_client::help::{self, Back};
use lithium_client::keys::{Command, DialogKind, Hint, Keys};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

pub struct Help {
    pub navigation: Sidebar<usize>,
    guide: help::Help,
    view: View,
    room: Room,
    title: Text,
    rows: View,
    footer: Text,
    window: Window<usize>,
    follow: bool,
}

impl Help {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let navigation = Sidebar::new(app, clicks, &named, "Help", help::SEARCH_ASKS);
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let footer = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, None, &rows, &footer);
        let window = Window::over(clicks, &view);
        Self {
            navigation,
            guide: help::Help::default(),
            view,
            room: room.clone(),
            title,
            rows,
            footer,
            window,
            follow: true,
        }
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.navigation.input.on_change(move |cx, _| typed(cx));
    }

    pub fn typed(&mut self, keys: &Keys) {
        self.guide.typed(&self.navigation.input.value(), keys);
        self.navigation.window.to_first();
        self.window.to_first();
        self.follow = true;
    }

    fn sidebar(&self, app: &App) {
        if self.guide.inside() {
            let query = self.navigation.input.value();
            self.navigation.hint.set_text(if self.guide.searching() { &query } else { help::SEARCH_ASKS });
        }
        let mut entries: Vec<_> = self
            .guide
            .items()
            .iter()
            .enumerate()
            .map(|(mark, item)| Entry::Choice { name: item.title, mark, detail: item.topic })
            .collect();
        if entries.is_empty() {
            entries.push(Entry::Note(help::NONE_FOUND));
        }
        self.navigation.show(app, &entries, Some(self.guide.selected()), !self.guide.inside(), true);
    }

    fn height(&self) -> usize {
        usize::from(self.room.height().saturating_sub(2))
    }

    fn page(&mut self, app: &App, keys: &Keys) {
        let theme = app.theme();
        let width = usize::from(self.room.width().saturating_sub(2));
        let height = self.height();
        dialog::apply_theme(app, &self.title, None, &self.footer);
        self.rows.clear();
        let Some(page) = self.guide.page() else {
            self.title.set_text("Search help");
            self.footer.set_text("");
            return;
        };
        self.title.set_text(cut_end(app, page.title, width));
        let mut lines = Vec::new();
        let mut selected = None;
        for (index, row) in page.rows.iter().enumerate() {
            if !lines.is_empty() {
                lines.push((None, Vec::new()));
            }
            let start = lines.len();
            let key = row.key(keys).unwrap_or_default();
            let key_width = columns(app, &key);
            let title_width = columns(app, row.title);
            let picked = index == self.guide.row() && (self.guide.inside() || self.guide.searching());
            let color = if picked || row.action().is_some() { theme.accent } else { theme.foreground };
            if key.is_empty() || title_width + key_width + 2 > width {
                for title in wrapped(app, row.title, width) {
                    lines.push((Some(index), vec![title.fg(color).bold()]));
                }
                if !key.is_empty() {
                    for key in wrapped(app, &key, width) {
                        lines.push((Some(index), vec![key.fg(theme.muted)]));
                    }
                }
            } else {
                let space = " ".repeat(width - title_width - key_width);
                lines.push((Some(index), vec![row.title.fg(color).bold(), format!("{space}{key}").fg(theme.muted)]));
            }
            for line in wrapped(app, row.body, width) {
                lines.push((Some(index), vec![line.fg(theme.foreground)]));
            }
            if self.follow && index == self.guide.row() {
                selected = Some((index, start..lines.len().min(start + height)));
            }
        }
        let shown = self.window.show(lines.len(), height, selected);
        let position = if lines.len() > height {
            format!(" {}–{} of {}", shown.start + 1, shown.end, lines.len())
        } else {
            String::new()
        };
        self.footer.set_text(position);
        for (index, spans) in lines.drain(shown) {
            let line = View::new(app).row().padding_x(1).height(1);
            line.add(&Text::new(app, spans).wrap(WrapMode::None));
            if let Some(index) = index {
                if self.guide.inside() && self.guide.row() == index {
                    line.bg(theme.highlight_bg);
                }
                self.window.row(&line, index);
            }
            self.rows.add(&line);
        }
    }
}

impl Feature for Help {
    fn available(&self, _: &App, _: Command, _: &Model) -> bool {
        true
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        cx.cover(DialogKind::Help);
    }
}

impl Dialog for Help {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        let mut hints = vec![Hint::own("↑↓", "move"), Hint::own("tab", "switch focus")];
        if self.guide.inside() {
            hints.extend([Hint::own("esc", "back"), Hint::own("pgup pgdn", "scroll")]);
        } else {
            let escape = if self.guide.searching() { "clear" } else { "close" };
            hints.push(Hint::own("esc", escape));
        }
        if self.guide.page().is_some_and(|page| !self.guide.inside() || page.rows[self.guide.row()].action().is_some())
        {
            hints.push(Hint::own("enter", "open"));
        }
        ("Here, in Help", hints)
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Help)
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.navigation.input.set_value("");
        self.typed(&around.bindings());
        self.draw(app, around);
    }

    fn hide(&mut self) {
        self.view.visible(false);
        self.navigation.view.visible(false);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let inside = self.guide.inside();
        let tab = key.matches("tab") || key.matches("shift+tab");
        match () {
            () if back => return DialogOutcome::Close,
            () if key.matches("escape") || inside && (tab || key.matches("left")) => match self.guide.back() {
                Back::Close => return DialogOutcome::Close,
                Back::Clear => {
                    self.navigation.input.set_value("");
                    self.navigation.window.to_first();
                    self.window.to_first();
                }
                Back::Sidebar => {}
            },
            () if key.matches("enter") || !inside && (tab || key.matches("right") && !self.guide.searching()) => {
                if let Some(command) = self.guide.enter() {
                    // Each guide restores the original selection before opening, just as for its physical key.
                    around.queue(Ask::Run(command));
                }
            }
            () if key.matches("up") || key.matches("down") => {
                self.guide.step(if key.matches("up") { -1 } else { 1 });
                if !inside {
                    self.window.to_first();
                }
            }
            () if inside && (key.matches("pageup") || key.matches("pagedown")) => {
                let by = self.height().saturating_sub(1).max(1) as isize;
                self.follow = false;
                self.window.scroll(if key.matches("pageup") { -by } else { by });
                return DialogOutcome::Took;
            }
            _ => return DialogOutcome::Passed,
        }
        self.follow = true;
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.follow = true;
        if let Some(target) = self.navigation.window.pointed(row) {
            if let Some(index) = target {
                self.guide.choose(index);
                self.window.to_first();
            } else {
                self.guide.back();
            }
        } else {
            let index = self.window.pointed(row)?;
            self.guide.select_row(index);
            if self.guide.page()?.rows[index].action().is_some() {
                return Some(PointerAction::enter());
            }
        }
        Some(PointerAction::Marked)
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let inside = self.guide.inside();
        let wide = sidebar::wide(app);
        if inside && self.navigation.input.is_focused() {
            app.blur();
        }
        if wide || !inside {
            self.sidebar(app);
            if !inside && !self.navigation.input.is_focused() {
                self.navigation.input.focus();
            }
        } else {
            self.navigation.view.visible(false);
        }
        self.view.visible(wide || inside);
        if wide || inside {
            self.page(app, &around.bindings());
        }
    }
}
