//! Temporary controls for the focused pane. A layout change never reopens a
//! running terminal or a conversation. Undo only restores geometry.
use super::*;
use lithium_client::panes::Divider;
use lithium_client::panes::menu::{self, Action, Facts, Menu, Pressed, Resizing, Row, Then};
use std::time::Instant;

const WIDEST: u16 = 70;

/// The two columns either side of a line.
const SIDES: usize = 4;

#[derive(Default)]
enum Mode {
    #[default]
    Off,
    List(Menu),
    Resize,
}

pub(super) struct Controls {
    popup: dialog::AnchoredPopup,
    mode: Mode,
    visible: Vec<Action>,
    area: Area,
    pub(super) drag: Option<Divider>,
    click: Option<(Instant, (u16, u16))>,
}

impl Controls {
    pub(super) fn new(app: &App, clicks: &Clicks) -> Self {
        let popup = dialog::AnchoredPopup::new(app, clicks);
        app.root().add(&popup.view);
        Self { popup, mode: Mode::Off, visible: Vec::new(), area: Area::default(), drag: None, click: None }
    }

    pub(super) fn active(&self) -> bool {
        !matches!(self.mode, Mode::Off)
    }

    pub(super) fn reset(&mut self) {
        self.dismiss();
        self.drag = None;
        self.click = None;
    }

    pub(super) fn dismiss(&mut self) {
        self.mode = Mode::Off;
        self.popup.view.visible(false);
        self.popup.panel.visible(true);
    }

    fn draw(&mut self, app: &App, anchor: Area) {
        let theme = app.theme();
        let (width, height) = app.size();
        let panel = &self.popup.panel;
        panel.clear().padding_y(0).bg(theme.surface);
        self.visible.clear();
        let mut lines = Vec::new();
        let mut selected = None;
        match &mut self.mode {
            Mode::Off => return,
            Mode::Resize => lines.push(menu::RESIZING.to_owned()),
            Mode::List(menu) => {
                lines.push(menu.heading());
                let found = menu.found();
                let mark = menu.marked().unwrap_or_default();
                let limit = usize::from(height.saturating_sub(1).min(15));
                let start = (mark + 1).saturating_sub(limit);
                if found.is_empty() {
                    lines.push(menu::NO_MATCHES.into());
                } else {
                    selected = Some((mark + 1) - start);
                }
                for row in found.into_iter().skip(start).take(limit) {
                    self.visible.push(row.action);
                    let key = row.key.as_deref().unwrap_or_default();
                    lines.push(format!("{:<26}{key}", row.label).trim_end().to_owned());
                }
            }
        }
        let widest = lines.iter().map(|l| crate::fit::columns(app, l) + SIDES).max().unwrap_or(0);
        let w = width.min(widest.clamp(32, usize::from(WIDEST)) as u16);
        let h = height.min(lines.len() as u16);
        let (x, y) = (anchor.x.min(width - w), anchor.y.min(height - h));
        self.area = Area { x, y, width: w, height: h };
        for (index, line) in lines.iter().take(usize::from(h)).enumerate() {
            let (bg, fg) = match (selected == Some(index), index) {
                (true, _) => (theme.highlight_bg, theme.highlight_fg),
                (false, 0) => (theme.surface, theme.muted),
                (false, _) => (theme.surface, theme.foreground),
            };
            let drawn = Text::new(app, "").height(1).width(w).bg(bg).fg(fg).wrap(WrapMode::None);
            drawn.set_text(cut_end(app, &format!("  {line}"), usize::from(w)));
            panel.add(&drawn);
        }
        self.popup.place(x, y, w, h);
        self.popup.view.visible(true);
        app.blur();
    }
}

impl Screen {
    pub(super) fn pane_menu(&mut self, app: &App) {
        let menu = self.menu_facts(app, menu::pane_menu);
        self.pane_list(app, menu);
    }

    /// What the menu is made from as the screen stands, given to `made`.
    fn menu_facts<R>(&self, app: &App, made: impl FnOnce(&Facts) -> R) -> R {
        let command = |command| {
            let key = self.keys.borrow().key_of(command, |_| true);
            Row { label: self.command_title(app, command).to_owned(), key, action: Action::Run(command) }
        };
        let runs = |number| self.companions.terminals().get(&number).is_some_and(TerminalPage::may_run);
        made(&Facts {
            panes: &self.panes.current,
            views: self.has_views(),
            resize: self.works(app, Command::ResizePane(PaneDirection::Right)),
            command: &command,
            line: &|text| one_line(app, text),
            offers: &|| self.chooser_offers(app),
            runs: &runs,
        })
    }

    pub(super) fn choose_contents(&mut self, app: &App) {
        if let Pane::Companion(old) = self.panes.keys() {
            self.pane_action(app, Action::Destination(old));
        }
    }

    fn pane_list(&mut self, app: &App, menu: Menu) {
        self.controls.mode = Mode::List(menu);
        self.draw_controls(app);
    }

    pub(super) fn draw_controls(&mut self, app: &App) {
        let mut area = self.laid.area(self.panes.keys()).unwrap_or_default();
        area.x += self.columns.threads;
        self.controls.draw(app, area);
    }

    pub(super) fn pane_action(&mut self, app: &App, action: Action) {
        self.controls.dismiss();
        self.give_keys(app);
        let then = self.menu_facts(app, |facts| menu::then(action, facts));
        match then {
            Then::List(menu) => self.pane_list(app, menu),
            Then::Do(Action::Run(cmd)) => {
                if self.works(app, cmd) {
                    self.run(app, cmd);
                }
            }
            Then::Do(Action::End(old, new)) => self.confirm_replace(app, old, new),
            Then::Do(Action::Replace(old, new) | Action::Keep(old, new)) => self.replace_view(app, old, new, false),
            Then::Do(Action::Hide(old)) => self.close_companion(app, old),
            Then::Do(Action::Arrange(change)) => self.arrange_panes(app, change),
            Then::Do(Action::Undo) => self.restore_layout(app),
            Then::Do(Action::Resize) => {
                self.panes.current.begin_resize();
                self.controls.mode = Mode::Resize;
                self.draw_controls(app);
            }
            Then::Do(Action::Move | Action::Swap | Action::Choose | Action::Destination(_)) => {}
        }
    }

    pub(super) fn control_key(&mut self, app: &App, key: &KeyEvent) {
        let press = crate::keys::press(key);
        let menu_key = self.pressed(key, |cmd| (cmd == Command::PaneMenu).then_some(true))
            == KeyResolution::Runs(Command::PaneMenu);
        match &mut self.controls.mode {
            Mode::Off => return,
            Mode::Resize => match menu::resizing(&press) {
                _ if menu_key => return self.end_resize(app, false),
                Some(Resizing::Done) => return self.end_resize(app, true),
                Some(Resizing::Cancel) => return self.end_resize(app, false),
                Some(Resizing::Step(toward, steps)) => {
                    let (w, h) = self.panes_room(app);
                    if self.panes.current.resize_step(toward, steps, frame::space(w, h)) {
                        self.frame(app);
                        self.marks.panes(app);
                        self.marks.page(app);
                    }
                }
                None => {}
            },
            Mode::List(menu) => match if menu_key { Pressed::Back } else { menu.pressed(&press) } {
                Pressed::Back => {
                    self.controls.dismiss();
                    return self.give_keys(app);
                }
                Pressed::Chose(action) => return self.pane_action(app, action),
                Pressed::Took => {}
            },
        }
        self.draw_controls(app);
    }

    /// Resizing by key ends, the panes as resized, or as they were before it began.
    fn end_resize(&mut self, app: &App, keep: bool) {
        self.controls.dismiss();
        match keep {
            true => self.give_keys(app),
            false => self.restore_layout(app),
        }
    }

    pub(super) fn cancel_drag(&mut self, app: &App) {
        if let Some(drag) = self.controls.drag.take() {
            self.controls.dismiss();
            self.panes.current.cancel_drag(drag.original);
            self.redraw(app);
        }
    }

    pub(super) fn control_mouse(&mut self, app: &App, event: &MouseEvent) -> bool {
        if self.controls.active() {
            let area = self.controls.area;
            let inside = (area.x..area.x + area.width).contains(&event.x);
            if event.kind == MouseEventKind::Up(MouseButton::Left) {
                let row = event.y.checked_sub(area.y + 1).map(usize::from);
                if inside && let Some(action) = row.and_then(|i| self.controls.visible.get(i)).copied() {
                    self.pane_action(app, action);
                } else {
                    self.controls.dismiss();
                    self.give_keys(app);
                }
            }
            return true;
        }
        if self.stack().covered() || self.laid.alone {
            return false;
        }
        let pos = (event.x.saturating_sub(self.columns.threads), event.y);
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.cancel_drag(app);
                if event.x < self.columns.threads || pos.0 >= self.columns.middle || self.pane_at(event).is_some() {
                    return false;
                }
                let size = (self.columns.middle, app.size().1);
                self.controls.drag = Divider::at(&self.panes, pos, frame::space(size.0, size.1));
                if self.controls.drag.is_some() {
                    self.pressed = None;
                    self.controls.popup.view.visible(true);
                    self.controls.popup.panel.visible(false);
                    return true;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                let Some(drag) = self.controls.drag.clone() else { return false };
                let done = event.kind == MouseEventKind::Up(MouseButton::Left);
                let twice =
                    done && pos == drag.start
                        && self.controls.click.is_some_and(|(at, p)| {
                            p == pos && app.now().duration_since(at) < Duration::from_millis(400)
                        });
                if done {
                    self.controls.drag = None;
                    self.controls.popup.view.visible(false);
                    self.controls.popup.panel.visible(true);
                    self.controls.click = (!twice && pos == drag.start).then_some((app.now(), pos));
                }
                if let Some(layout) = drag.adjust((!twice).then_some(pos)) {
                    self.panes.current.drag(layout, done.then_some(drag.original));
                    self.frame(app);
                    self.marks.page(app);
                    self.marks.panes(app);
                }
                return true;
            }
            _ => {}
        }
        false
    }
}
