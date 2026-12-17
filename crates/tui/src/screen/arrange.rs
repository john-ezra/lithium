//! Temporary controls for the focused pane. A layout change never reopens a
//! running terminal or a conversation. Undo only restores geometry.
use super::*;
use crate::confirm::Confirm;
use crate::panes::Divider;
use opentui::input::KeyCode;
use std::time::Instant;

#[derive(Clone, Copy)]
enum Action {
    Run(Command),
    Move,
    Swap,
    Resize,
    Rotate,
    Equalize,
    Undo,
    Choose,
    Destination(Companion),
    Replace(Companion, Companion),
    Keep(Companion, Companion),
    End(Companion, Companion),
    Exchange(Pane),
    Hide(Companion),
    Edge(PaneDirection),
}

type Row = (String, Action);

#[derive(Default)]
enum Mode {
    #[default]
    Off,
    List {
        title: &'static str,
        rows: Vec<Row>,
        filter: String,
        mark: usize,
    },
    Resize,
    Confirm(Confirm, Decision),
}

enum Decision {
    Replace(Companion, Companion),
    Quit(Option<AnyWidget>),
}

pub(super) struct Controls {
    popup: dialog::AnchoredPopup,
    mode: Mode,
    visible: Vec<Action>,
    area: Area,
    choices_start: u16,
    pub(super) undo: Option<Panes>,
    pub(super) drag: Option<Divider>,
    click: Option<(Instant, (u16, u16))>,
}

impl Controls {
    pub(super) fn new(app: &App, clicks: &Clicks) -> Self {
        let popup = dialog::AnchoredPopup::new(app, clicks);
        app.root().add(&popup.view);
        Self {
            popup,
            mode: Mode::Off,
            visible: Vec::new(),
            area: Area::default(),
            choices_start: 0,
            undo: None,
            drag: None,
            click: None,
        }
    }

    pub(super) fn confirming(&self) -> bool {
        matches!(self.mode, Mode::Confirm(..))
    }

    pub(super) fn active(&self) -> bool {
        !matches!(self.mode, Mode::Off)
    }

    pub(super) fn reset(&mut self) {
        self.dismiss();
        self.undo = None;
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
        let confirming = self.confirming();
        let shade = if confirming { crate::theme::SCRIM_ALPHA } else { 0 };
        self.popup.view.bg(theme.background.with_alpha(shade));
        let panel = &self.popup.panel;
        panel.clear().padding_y(0).bg(theme.surface);
        self.visible.clear();
        let mut lines = Vec::new();
        let mut selected = None;
        match &mut self.mode {
            Mode::Off => return,
            Mode::Resize => lines.push("Resize   ← ↑ ↓ →   shift ×5   enter done   esc cancel".to_owned()),
            Mode::Confirm(choice, decision) => {
                let title = match decision {
                    Decision::Replace(old, _) => {
                        format!("End {} and discard its history?", name(Pane::Companion(*old)))
                    }
                    Decision::Quit(_) => "Discard all unsent work and quit?".to_owned(),
                };
                lines.extend(crate::fit::wrapped(app, &title, usize::from(width.saturating_sub(4))));
                lines.push(String::new());
                self.choices_start = lines.len() as u16;
                selected = Some(choice.selected() + lines.len());
                for (index, label) in choice.labels().iter().enumerate() {
                    lines.push(format!("{} {label}", if choice.selected() == index { "›" } else { " " }));
                }
                lines.push(String::new());
                lines.push("↑↓ move · enter choose · esc back".to_owned());
            }
            Mode::List { title, rows, filter, mark } => {
                lines.push(if filter.is_empty() {
                    format!("{title}   ·   type to filter")
                } else {
                    format!("{title}   / {filter}")
                });
                let query = filter.to_lowercase();
                let found: Vec<_> = rows.iter().filter(|(label, _)| label.to_lowercase().contains(&query)).collect();
                *mark = (*mark).min(found.len().saturating_sub(1));
                let limit = usize::from(height.saturating_sub(1).min(15));
                let start = (*mark + 1).saturating_sub(limit);
                if found.is_empty() {
                    lines.push("No matches".into());
                } else {
                    selected = Some((*mark + 1) - start);
                }
                for (label, action) in found.into_iter().skip(start).take(limit) {
                    self.visible.push(*action);
                    lines.push(label.clone());
                }
            }
        }
        let w =
            width.min(lines.iter().map(|l| crate::fit::columns(app, l) + 4).max().unwrap_or(0).clamp(32, 70) as u16);
        let h = height.min(lines.len() as u16);
        if let Mode::Confirm(choice, _) = &self.mode {
            choice.visible(
                h >= self.choices_start + choice.labels().len() as u16
                    && choice.labels().iter().all(|label| crate::fit::columns(app, label) + 4 <= usize::from(w)),
            );
        }
        let (x, y) = if confirming {
            ((width - w) / 2, (height - h) / 3)
        } else {
            (anchor.x.min(width - w), anchor.y.min(height - h))
        };
        self.area = Area { x, y, width: w, height: h };
        for (index, line) in lines.iter().take(usize::from(h)).enumerate() {
            let highlighted = selected == Some(index);
            let (bg, fg) = if highlighted {
                (theme.highlight_bg, theme.highlight_fg)
            } else {
                let muted = if confirming { index + 1 == lines.len() } else { index == 0 };
                (theme.surface, if muted { theme.muted } else { theme.foreground })
            };
            let line = cut_end(app, &format!("  {line}"), usize::from(w));
            panel.add(&Text::new(app, line).height(1).width(w).bg(bg).fg(fg).wrap(WrapMode::None));
        }
        self.popup.place(x, y, w, h);
        self.popup.view.visible(true);
        app.blur();
    }
}

fn name(pane: Pane) -> String {
    match pane {
        Pane::Thread => "Conversation".into(),
        Pane::Companion(companion) => match companion {
            Companion::Changes => "Changes".into(),
            Companion::Terminal(n) => format!("Terminal {}", n.0),
            Companion::Launcher(_) => "Empty pane".into(),
            Companion::File(id) => id.path(),
            Companion::Child(id) => format!("Chat {}", id.id.0),
            Companion::PullRequest(id) => format!("Pull request #{}", id.number()),
        },
    }
}

impl Screen {
    pub(super) fn pane_menu(&mut self, app: &App) {
        use Action::*;
        let mut rows = Vec::new();
        let command = |cmd| {
            let key = self.keys.borrow().key_of(cmd, |_| true).unwrap_or_default();
            let title = self.command_title(app, cmd);
            (format!("{title:<26}{key}").trim_end().to_owned(), Run(cmd))
        };
        if self.has_views() {
            rows.extend([Command::SplitRight, Command::SplitDown, Command::SplitLeft, Command::SplitUp].map(command));
            rows.push(("Open in…".into(), Choose));
        }
        if !self.panes.companions().is_empty() {
            rows.extend([("Move to edge…".into(), Move), ("Swap with…".into(), Swap)]);
            if self.works(app, Command::ResizePane(PaneDirection::Right)) {
                rows.push(("Resize".into(), Resize));
            }
            rows.extend([
                ("Rotate split".into(), Rotate),
                ("Equalize panes".into(), Equalize),
                command(Command::ZoomPane),
            ]);
        }
        if self.controls.undo.is_some() {
            rows.push(("Undo arrangement".into(), Undo));
        }
        if let Pane::Companion(old) = self.panes.keys() {
            if self.has_views() && !matches!(old, Companion::Launcher(_)) {
                rows.push(("Change contents…".into(), Destination(old)));
            }
            if matches!(old, Companion::Terminal(_)) {
                rows.push(("Hide terminal".into(), Hide(old)));
                rows.push(command(Command::TerminalClose));
            } else {
                rows.push(command(Command::ClosePane));
            }
        }
        self.pane_list(app, "Pane", rows);
    }

    pub(super) fn choose_contents(&mut self, app: &App) {
        if let Pane::Companion(old) = self.panes.keys() {
            self.pane_action(app, Action::Destination(old));
        }
    }

    fn pane_list(&mut self, app: &App, title: &'static str, rows: Vec<Row>) {
        self.controls.mode = Mode::List { title, rows, filter: String::new(), mark: 0 };
        self.draw_controls(app);
    }

    pub(super) fn draw_controls(&mut self, app: &App) {
        let mut area = self.laid.area(self.panes.keys()).unwrap_or_default();
        area.x += self.columns.threads;
        self.controls.draw(app, area);
    }

    fn restore_layout(&mut self, app: &App) {
        if let Some(before) = self.controls.undo.take() {
            let now = self.panes.companions();
            let was = before.companions();
            for c in now.iter().filter(|c| !was.contains(c)) {
                self.release_companion(app, *c);
            }
            for c in was.iter().filter(|c| !now.contains(c)) {
                self.engage(app, *c);
            }
            self.panes = before;
        }
        self.reveal(app);
    }

    fn pane_action(&mut self, app: &App, action: Action) {
        use Action::*;
        self.controls.dismiss();
        self.give_keys(app);
        let (w, h) = self.panes_room(app);
        let before = self.panes.clone();
        match action {
            Run(cmd) => {
                if self.works(app, cmd) {
                    self.run(app, cmd);
                }
                return;
            }
            Move => {
                return self.pane_list(
                    app,
                    "Move to edge",
                    vec![
                        ("Left".into(), Edge(PaneDirection::Left)),
                        ("Right".into(), Edge(PaneDirection::Right)),
                        ("Top".into(), Edge(PaneDirection::Up)),
                        ("Bottom".into(), Edge(PaneDirection::Down)),
                    ],
                );
            }
            Swap | Choose => {
                let mut rows: Vec<_> = self
                    .panes
                    .tree()
                    .panes()
                    .into_iter()
                    .enumerate()
                    .filter_map(|(index, pane)| {
                        let act = match (action, pane) {
                            (Swap, _) if pane != self.panes.keys() => Exchange(pane),
                            (Choose, Pane::Companion(old)) => Destination(old),
                            _ => return None,
                        };
                        Some((format!("{}   {}", index + 1, one_line(app, &name(pane))), act))
                    })
                    .collect();
                if matches!(action, Choose) {
                    rows.push(("New pane to the right".into(), Run(Command::SplitRight)));
                    rows.push(("New pane below".into(), Run(Command::SplitDown)));
                }
                return self.pane_list(app, if matches!(action, Swap) { "Swap with" } else { "Open in" }, rows);
            }
            Destination(old) => {
                let mut offers = self.offers(app);
                self.offer_files(app, &mut offers);
                let rows = offers
                    .into_iter()
                    .map(|o| {
                        (
                            match o.aside {
                                Aside::Kind(kind) => format!("{} · {kind}", o.name),
                                _ => o.name,
                            },
                            Replace(old, o.companion),
                        )
                    })
                    .collect();
                return self.pane_list(app, "Show in this pane", rows);
            }
            Replace(old @ Companion::Terminal(n), new)
                if self.companions.terminals().get(&n).is_some_and(TerminalPage::may_run) =>
            {
                return self.pane_list(
                    app,
                    "Replace terminal",
                    vec![("Keep running".into(), Keep(old, new)), ("End terminal…".into(), End(old, new))],
                );
            }
            End(old, new) => {
                self.controls.mode = Mode::Confirm(Confirm::new("Cancel", "End terminal"), Decision::Replace(old, new));
                return self.draw_controls(app);
            }
            Replace(old, new) | Keep(old, new) => return self.replace_view(app, old, new, false),
            Hide(old) => return self.close_companion(app, old),
            Edge(dir) => self.panes.move_to(dir, w, h),
            Exchange(target) => self.panes.swap(target),
            Rotate => self.panes.rotate(),
            Equalize => self.panes.equalize(),
            Undo => return self.restore_layout(app),
            Resize => {
                self.controls.undo = Some(before);
                self.controls.mode = Mode::Resize;
                return self.draw_controls(app);
            }
        }
        if !frame::fits(self.panes.tree(), self.panes_room(app).0, h) && !matches!(action, Exchange(_)) {
            self.panes = before;
            return self.refuse_layout(app, "Not enough room for this arrangement.");
        }
        self.controls.undo = Some(before);
        self.reveal(app);
    }

    fn replace_view(&mut self, app: &App, old: Companion, new: Companion, end: bool) {
        if !self.has_views() || !self.panes.shows(old) || self.panes.shows(new) {
            return;
        }
        if end && let Companion::Terminal(number) = old {
            let Some(id) = self.shown_id() else { return };
            if self.daemons.close_terminal(lithium_client::commands::terminal::TerminalAt::new(id, number)).is_err() {
                return self.refuse_layout(app, "Could not close this terminal.");
            }
        }
        self.controls.reset();
        self.engage(app, new);
        self.panes.replace(old, new);
        self.release_replaced(app, old);
        self.reveal(app);
    }

    pub(super) fn confirm_quit(&mut self, app: &App) {
        if self.controls.drag.is_some() {
            self.cancel_drag(app);
        }
        self.controls.mode =
            Mode::Confirm(Confirm::new("Keep working", "Discard and quit"), Decision::Quit(app.focused()));
        self.draw_controls(app);
    }

    pub(super) fn control_key(&mut self, app: &App, key: &KeyEvent) {
        if let Mode::Confirm(choice, decision) = &mut self.controls.mode {
            let Some(answer) = choice.key(key) else {
                self.draw_controls(app);
                return;
            };
            match decision {
                Decision::Quit(_) if answer != 0 => app.quit(),
                Decision::Quit(focused) => {
                    let focused = focused.take();
                    self.controls.dismiss();
                    if let Some(focused) = focused {
                        app.focus(&focused);
                    } else if !self.stack().covered() {
                        self.give_keys(app);
                    }
                }
                Decision::Replace(old, new) => {
                    let (old, new) = (*old, *new);
                    self.controls.dismiss();
                    self.give_keys(app);
                    if answer != 0 {
                        self.replace_view(app, old, new, true);
                    }
                }
            }
            return;
        }

        if key.matches("escape")
            || self.pressed(key, |cmd| (cmd == Command::PaneMenu).then_some(true))
                == KeyResolution::Runs(Command::PaneMenu)
        {
            let resize = matches!(self.controls.mode, Mode::Resize);
            self.controls.dismiss();
            if resize {
                self.restore_layout(app);
            } else {
                self.give_keys(app);
            }
            return;
        }
        match &mut self.controls.mode {
            Mode::Off => return,
            Mode::Resize => {
                if key.matches("enter") {
                    self.controls.dismiss();
                    self.give_keys(app);
                    return;
                }
                let dir = match key.code {
                    KeyCode::Left => PaneDirection::Left,
                    KeyCode::Right => PaneDirection::Right,
                    KeyCode::Up => PaneDirection::Up,
                    KeyCode::Down => PaneDirection::Down,
                    _ => return,
                };
                let (w, h) = self.panes_room(app);
                let step = if key.modifiers.contains(Modifiers::SHIFT) { RESIZE_STEP } else { 1 };
                if frame::fits(self.panes.tree(), w, h) && self.panes.resize(dir, step, w, h) {
                    self.frame(app);
                    self.marks.panes(app);
                    self.marks.page(app);
                }
            }
            Mode::Confirm(..) => unreachable!(),
            Mode::List { rows, filter, mark, .. } => {
                let query = filter.to_lowercase();
                let mut found = rows.iter().filter(|(s, _)| s.to_lowercase().contains(&query));
                if key.matches("enter") {
                    if let Some((_, action)) = found.nth(*mark) {
                        let action = *action;
                        return self.pane_action(app, action);
                    }
                    return;
                }
                let count = found.count().max(1);
                if key.matches("up") || key.matches("shift+tab") {
                    *mark = (*mark + count - 1) % count;
                } else if key.matches("down") || key.matches("tab") {
                    *mark = (*mark + 1) % count;
                } else if key.matches("backspace") {
                    filter.pop();
                    *mark = 0;
                } else if let KeyCode::Char(c) = key.code
                    && !key.modifiers.contains(Modifiers::CTRL)
                    && !key.modifiers.contains(Modifiers::ALT)
                {
                    filter.push(c);
                    *mark = 0;
                }
            }
        }
        self.draw_controls(app);
    }

    pub(super) fn cancel_drag(&mut self, app: &App) {
        if let Some(drag) = self.controls.drag.take() {
            self.controls.dismiss();
            self.panes = drag.original;
            self.redraw(app);
        }
    }

    pub(super) fn control_mouse(&mut self, app: &App, event: &MouseEvent) -> bool {
        if self.controls.active() {
            let area = self.controls.area;
            let inside = (area.x..area.x + area.width).contains(&event.x);
            if let Mode::Confirm(choice, _) = &self.controls.mode {
                let row = event.y.checked_sub(area.y + self.controls.choices_start).map(usize::from);
                let clicked = row.filter(|i| inside && *i < choice.labels().len());
                let key = match clicked {
                    Some(i) if i == choice.selected() => "enter",
                    Some(0) => "home",
                    Some(_) => "end",
                    None => "escape",
                };
                let key = keys::key_named(key).unwrap();
                let press = (MouseButton::Left, Some(Click::Key(key)), (event.x, event.y));
                match event.kind {
                    MouseEventKind::Down(MouseButton::Left) => self.pressed = Some(press),
                    MouseEventKind::Up(MouseButton::Left) if self.pressed.take() == Some(press) => {
                        self.control_key(app, &key)
                    }
                    _ => {}
                }
            } else if event.kind == MouseEventKind::Up(MouseButton::Left) {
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
                self.controls.drag = Divider::at(&self.panes, pos, size);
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
                    self.panes = layout;
                    if done && self.panes != drag.original {
                        self.controls.undo = Some(drag.original);
                    }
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
