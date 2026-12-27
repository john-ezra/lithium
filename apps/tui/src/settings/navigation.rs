//! Navigation keeps its own scroll position and query while a section or one of its editors has the keys.
use super::{Line, Mark, Section, settings};
use crate::click::Clicks;
use crate::dialog::Placement;
use crate::fit::{cut_end, wrapped_within};
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use crate::window::Window;
use opentui::native::WrapMode;
use opentui::prelude::*;

const SIDEBAR: u16 = 33;

pub struct Navigation {
    pub view: View,
    title: Text,
    pub input: Input,
    hint: Text,
    rows: View,
    rule: Text,
    keys: Text,
    pub window: Window<Option<Mark>>,
}

fn size(app: &App) -> (u16, u16) {
    let (w, h) = app.size();
    (w.saturating_sub(4).min(120), h.saturating_sub(if h > 28 { 4 } else { 0 }).min(36))
}

pub fn wide(app: &App) -> bool {
    size(app).0 >= SIDEBAR + 76
}

impl Navigation {
    pub fn new(app: &App, clicks: &Clicks, named: &KeysLine) -> Self {
        let title = Text::new(app, "Settings").bold().padding_x(1);
        let input = Input::new(app).placeholder(settings::SEARCH_ASKS).grow(1.0);
        let hint = Text::new(app, settings::SEARCH_ASKS).grow(1.0).visible(false);
        let field = View::new(app).row().padding_x(1).height(1).child(&input).child(&hint);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&keys);
        let rule = Text::new(app, "").width(1).wrap(WrapMode::None);
        let column = View::new(app).column().grow(1.0).child(&title).child(&field).child(&rows).child(&keys);
        let view = View::new(app)
            .absolute()
            .row()
            .position(Edge::Top, 1)
            .position(Edge::Left, 2)
            .child(&column)
            .child(&rule)
            .visible(false);
        let window = Window::over(clicks, &view);
        Self { view, title, input, hint, rows, rule, keys, window }
    }

    pub fn placement(&self, app: &App, editor: Option<Section>) -> Placement {
        let (width, height) = size(app);
        let left = if wide(app) { SIDEBAR } else { 0 };
        if let Some(section) = editor {
            if left == 0 {
                self.view.visible(false);
            } else {
                self.draw(
                    app,
                    &settings::sections(),
                    Some(Mark::Section(section)),
                    false,
                    section != Section::SourceControl,
                );
            }
        }
        Placement::Fixed { width, height, left }
    }

    pub fn draw(&self, app: &App, lines: &[Line], at: Option<Mark>, focused: bool, clickable: bool) {
        let (w, h) = size(app);
        let split = wide(app);
        let (width, height) = (if split { SIDEBAR - 3 } else { w.saturating_sub(4) }, h.saturating_sub(2));
        let theme = app.theme();
        self.view.visible(true).size(width, height);
        self.title.fg(theme.foreground);
        // Only the page with the keys may receive a paste, including while entering a secret.
        self.input.visible(focused);
        self.input.in_theme(&theme);
        self.rule.visible(split).fg(theme.border).set_text(vec!["│"; usize::from(height)].join("\n"));
        self.keys.visible(!split).fg(theme.muted);
        let gap = if height >= 24 { 1 } else { 0 };
        self.title.margin_edge(Edge::Bottom, gap);
        self.rows.margin_edge(Edge::Top, 1).clear();
        let room = usize::from(height.saturating_sub(3 + gap + u16::from(!split)));
        let room_for_gaps = room >= lines.len() + settings::GROUPS.len() - 1;
        let label = usize::from(width.saturating_sub(4 + u16::from(split)));
        let searching = focused && !self.input.value().trim().is_empty();
        enum Row<'a> {
            Gap,
            Heading(&'a str),
            Label(Mark, &'a str),
            Note(Option<Mark>, String),
        }
        let mut rows = Vec::new();
        let mut selected = None;
        for line in lines {
            match line {
                Line::Heading(name) => {
                    if !rows.is_empty() && room_for_gaps {
                        rows.push(Row::Gap);
                    }
                    rows.push(Row::Heading(name));
                }
                Line::Choice { name, mark, said, .. } => {
                    let start = rows.len();
                    rows.push(Row::Label(*mark, name));
                    if searching {
                        let path = match mark {
                            Mark::Section(section) if split => settings::GROUPS
                                .iter()
                                .find(|(_, pages)| pages.contains(section))
                                .map_or("", |(group, _)| *group),
                            _ => said,
                        };
                        let info = wrapped_within(app, path, label, 2);
                        rows.extend(info.into_iter().map(|text| Row::Note(Some(*mark), text)));
                    }
                    if at == Some(*mark) {
                        selected = Some((at, start.saturating_sub(1)..rows.len()));
                    }
                }
                Line::Said(text) => rows.push(Row::Note(None, text.clone())),
                Line::Setting { .. }
                | Line::Status { .. }
                | Line::Buttons { .. }
                | Line::Values { .. }
                | Line::Chart { .. } => {
                    unreachable!()
                }
            }
        }
        let shown = self.window.show(rows.len(), room, selected);
        self.hint.visible(!focused && clickable).fg(theme.muted);
        if !focused && clickable {
            self.window.row(&self.hint, None);
        }
        for line in &rows[shown] {
            let row = View::new(app).row().height(1).padding_x(1);
            let mark = match line {
                Row::Gap => None,
                Row::Heading(name) => {
                    row.add(&Text::new(app, cut_end(app, name, label)).fg(theme.muted).bold());
                    None
                }
                Row::Label(mark, name) => {
                    let on = at == Some(*mark);
                    if on && focused {
                        row.bg(theme.highlight_bg);
                    }
                    let prefix = if on && focused { "› " } else { "  " };
                    let text = Text::new(app, format!("{prefix}{}", cut_end(app, name, label)));
                    if on {
                        text.fg(theme.accent).bold();
                    } else {
                        text.fg(theme.foreground);
                    }
                    row.add(&text.wrap(WrapMode::None));
                    Some(*mark)
                }
                Row::Note(mark, text) => {
                    row.padding_edge(Edge::Left, 3);
                    row.add(&Text::new(app, cut_end(app, text, label)).fg(theme.muted).wrap(WrapMode::None));
                    *mark
                }
            };
            if clickable && mark.is_some() {
                self.window.row(&row, mark);
            }
            self.rows.add(&row);
        }
    }

    pub fn footer(&self) -> &Text {
        &self.keys
    }
}
