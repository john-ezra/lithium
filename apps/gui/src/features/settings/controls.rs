//! A setting has one control. Only an open menu shows its other values.

use super::{Act, Choice, DesktopFit, Hint, Line, Machine, Mark, Settings, View, hosts, settings};
use crate::dialog;
use crate::look::{CHOICE, HAIRLINE, ICON, LINE, Look, MARGIN, ROW, SMALL_LINE, UNIT, round};
use crate::parts::{self, Icon, Lit};
use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnchoredPositionMode, AnyElement, App, Bounds, Context, Div, InteractiveElement, IntoElement, Keystroke,
    MouseButton, ParentElement, ScrollHandle, Stateful, StatefulInteractiveElement, Styled, Window, anchored, deferred,
    div, point, px, relative, size,
};
use lithium_client::settings::proxies;

fn name(label: &str, source: Option<&str>, on: Lit, cx: &App) -> Div {
    let source = source.map(|text| {
        dialog::beside(text.to_owned(), on, cx)
            .text_color(Look::global(cx).colors.muted)
            .line_height(SMALL_LINE)
            .truncate()
    });
    div().flex_1().min_w_0().line_height(LINE).child(div().truncate().child(label.to_owned())).children(source)
}

/// The row stays marked while a menu is up. Moving through its options never changes the setting.
pub(in crate::features) struct Menu {
    row: Mark,
    highlighted: Mark,
    scroll: ScrollHandle,
}

pub(in crate::features) trait Menus: View {
    fn menu(&self) -> Option<&Menu>;
    fn menu_mut(&mut self) -> &mut Option<Menu>;
    fn remote(&self) -> Option<Machine>;
    fn switch(&mut self, machine: Machine, window: &mut Window, cx: &mut Context<Self>);

    fn values(&self, _row: Mark, _cx: &App) -> Option<Line> {
        None
    }

    fn apply(&mut self, _act: Act, _window: &mut Window, _cx: &mut Context<Self>) {}

    fn pick(&mut self, mark: Mark, window: &mut Window, cx: &mut Context<Self>) {
        *self.menu_mut() = None;
        match mark {
            Mark::Act(Act::Chose(Choice::Remote(machine))) => {
                if self.remote() != Some(machine) {
                    self.switch(machine, window, cx);
                }
            }
            Mark::Act(act) => self.apply(act, window, cx),
            _ => {}
        }
    }

    fn menu_hints(&self, mut hints: Vec<Hint>) -> Vec<Hint> {
        if self.menu().is_some() {
            return vec![Hint::own("enter", "choose"), Hint::own("esc", "cancel"), Hint::own("↑↓", "move")];
        }
        if self.remote().is_some() {
            hints.push(Hint::own("m", "switch machine"));
        }
        hints
    }

    fn open_menu(&mut self, row: Mark, lines: &[Line]) {
        let Some(Line::Select { options, .. }) = lines.iter().find(|line| line.holds(row)) else { return };
        let Some(at) = options.iter().position(|(mark, _)| *mark == row) else { return };
        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(at);
        *self.menu_mut() = Some(Menu { row, highlighted: row, scroll });
    }

    fn open_machines(&mut self, machine: Machine, cx: &mut Context<Self>) {
        let row = Mark::Act(Choice::Remote(machine).into());
        let switcher = settings::switcher(machine, &hosts(cx), &DesktopFit);
        self.open_menu(row, &[switcher]);
        cx.notify();
    }

    fn menu_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(mut menu) = self.menu_mut().take() else {
            if key.key == "m"
                && !key.modifiers.modified()
                && !self.has_input(cx)
                && let Some(machine) = self.remote()
            {
                self.open_machines(machine, cx);
                return true;
            }
            return false;
        };
        cx.notify();
        let line = match (menu.row, self.remote()) {
            (Mark::Act(Act::Chose(Choice::Remote(_))), Some(machine)) => {
                Some(settings::switcher(machine, &hosts(cx), &DesktopFit))
            }
            _ => self.values(menu.row, cx),
        };
        let Some(Line::Select { options, .. }) = line else { return true };
        let Some(at) = options.iter().position(|(mark, _)| *mark == menu.highlighted) else { return true };
        let to = match key.key.as_str() {
            "escape" | "left" => return true,
            "enter" => {
                self.pick(menu.highlighted, window, cx);
                return true;
            }
            "up" => at.saturating_sub(1),
            "down" => (at + 1).min(options.len() - 1),
            _ => at,
        };
        menu.highlighted = options[to].0;
        menu.scroll.scroll_to_item(to);
        *self.menu_mut() = Some(menu);
        true
    }

    fn scoped_title(&self, title: impl IntoElement, window: &Window, cx: &mut Context<Self>) -> Div {
        let picker = self.remote().map(|machine| self.machine_picker(machine, true, window, cx));
        div().flex().items_center().gap(UNIT * 2.).children(picker).child(div().min_w_0().truncate().child(title))
    }

    fn machine_picker(&self, remote: Machine, enabled: bool, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let switcher = settings::switcher(remote, &hosts(cx), &DesktopFit);
        self.value(&switcher, true, window, cx).id("settings-machine").max_w(relative(0.5)).when(enabled, |picker| {
            picker.cursor_pointer().on_click(cx.listener(move |view, _, _, cx| {
                view.open_machines(remote, cx);
            }))
        })
    }

    /// A popup is anchored to its closed value. GPUI flips it above when there is too little room below.
    fn popup(&self, line: &Line, header: bool, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu().filter(|menu| line.holds(menu.row))?;
        let Line::Select { options, in_force, .. } = line else { return None };
        let items: Vec<_> = options
            .iter()
            .enumerate()
            .map(|(at, (mark, label))| {
                let mark = *mark;
                let on = dialog::lit(mark == menu.highlighted);
                let title = dialog::valued(on, *in_force == Some(at), label.clone(), "", cx).h(CHOICE);
                let about = match mark {
                    Mark::Act(Act::Proxy(proxies::Row::Mode(_, mode))) => Some(
                        dialog::beside(proxies::about(mode), on, cx)
                            .text_color(Look::global(cx).colors.muted)
                            .line_height(SMALL_LINE)
                            .pl(ICON + UNIT)
                            .mt(-UNIT)
                            .pb(UNIT * 1.5),
                    ),
                    _ => None,
                };
                parts::entry(on, cx)
                    .id(("settings-option", at))
                    .flex_none()
                    .cursor_pointer()
                    .child(title)
                    .children(about)
                    .on_click(cx.listener(move |settings, _, window, cx| {
                        cx.stop_propagation();
                        settings.pick(mark, window, cx);
                        cx.notify();
                    }))
            })
            .collect();
        let list = dialog::list("settings-options", &menu.scroll)
            .py_0()
            .max_h((window.viewport_size().height * 0.42).min(CHOICE * 9.))
            .children(items);
        let menu = parts::float(cx)
            .id("settings-popup")
            .occlude()
            .min_w(px(196.))
            .max_w((window.viewport_size().width - MARGIN * 2.).min(px(360.)))
            .p(UNIT * 1.5)
            .flex()
            .flex_col()
            .child(list)
            .on_mouse_down_out(cx.listener(|settings, _, _, cx| {
                cx.stop_propagation();
                *settings.menu_mut() = None;
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(0.), ROW));
        let (anchor, corner) =
            if header { (Anchor::TopLeft, Anchor::BottomLeft) } else { (Anchor::TopRight, Anchor::BottomRight) };
        let popup = anchored()
            .position_mode(AnchoredPositionMode::Local)
            .anchor(anchor)
            .attach(bounds, corner)
            .offset(point(px(0.), UNIT))
            .child(menu);
        let held = div()
            .absolute()
            .top_0()
            .when(header, |held| held.left_0())
            .when(!header, |held| held.right_0())
            .child(popup);
        Some(deferred(held).with_priority(2).into_any_element())
    }

    fn value(&self, line: &Line, header: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        let Some(value) = line.selected() else { return div() };
        let open = self.menu().is_some_and(|menu| line.holds(menu.row));
        let popup = self.popup(line, header, window, cx);
        select(value.to_owned(), open, cx).children(popup)
    }
}

pub(in crate::features) fn select(value: String, open: bool, cx: &App) -> Div {
    let look = Look::global(cx);
    let (tones, colors) = (look.tones, look.colors);
    let edge = if open { tones.keyed } else { tones.edge };
    div()
        .relative()
        .h(ROW)
        .min_w_0()
        .px(UNIT * 2.)
        .rounded(round::ROW)
        .border(HAIRLINE)
        .border_color(edge)
        .bg(tones.field)
        .flex()
        .items_center()
        .justify_between()
        .gap(UNIT * 2.)
        .text_color(colors.foreground)
        .child(div().min_w_0().truncate().child(value))
        .child(parts::small_icon(Icon::Unfolded, colors.muted).flex_none())
}

impl Menus for Settings {
    fn menu(&self) -> Option<&Menu> {
        self.menu.as_ref()
    }
    fn menu_mut(&mut self) -> &mut Option<Menu> {
        &mut self.menu
    }
    fn remote(&self) -> Option<Machine> {
        self.remote
    }
    fn switch(&mut self, machine: Machine, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_to(machine, window, cx);
    }
    fn values(&self, row: Mark, cx: &App) -> Option<Line> {
        self.lines(cx).into_iter().find(|line| line.holds(row))
    }
    fn apply(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        self.act(act, window, cx);
    }
}

impl Settings {
    pub(super) fn control(
        &self,
        at: usize,
        line: &Line,
        marked: Option<Mark>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mark = line.stop().map(|stop| stop.at);
        let on = if mark.is_none() { Lit::Off } else { dialog::lit(marked.is_some_and(|mark| line.holds(mark))) };
        let archived = matches!(mark, Some(Mark::Act(Act::Chose(Choice::Archived(..)))));
        let (label, source, control) = match line {
            Line::Select { name, source, placeholder, .. } if archived => {
                let actions = div()
                    .relative()
                    .flex_none()
                    .flex()
                    .items_center()
                    .h(ROW)
                    .gap(UNIT)
                    .child(dialog::beside(*placeholder, on, cx))
                    .child(parts::small_icon(Icon::Unfolded, on.note(cx)))
                    .children(self.popup(line, false, window, cx));
                (name, source, actions)
            }
            Line::Select { name, source, .. } => {
                (name, source, self.value(line, false, window, cx).max_w(relative(0.55)))
            }
            Line::Switch { name, source, on, .. } => (name, source, parts::switch(*on, cx)),
            Line::Status { name, said } => (name, &None, div().h(ROW).flex().items_center().child(said.clone())),
            _ => unreachable!(),
        };
        let field = matches!(mark, Some(Mark::Act(Act::Proxy(_))));
        let title = if archived {
            div().flex_1().min_w_0().whitespace_normal().line_height(LINE).child(label.clone())
        } else {
            name(label, source.as_deref(), on, cx).when(field, |title| title.pl(ICON + UNIT * 6.))
        };
        parts::row(on, cx)
            .id(("setting", at))
            .flex_none()
            .h_auto()
            .min_h(CHOICE + UNIT * 2.)
            .mx(MARGIN - parts::ROW_SIDE)
            .py(UNIT * 1.5)
            .child(title)
            .child(control)
            .when_some(mark, |row, mark| {
                row.cursor_pointer()
                    .when(archived, |row| {
                        row.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |settings, _, window, cx| settings.choose(mark, window, cx)),
                        )
                    })
                    .on_click(cx.listener(move |settings, _, window, cx| settings.choose(mark, window, cx)))
            })
            .into_any_element()
    }
}
