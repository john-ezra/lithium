//! The shell: what remains of the window when its features are taken out. It lays the frame out as the terminal
//! interface lays out its screen (the projects column on the left, the thread's page, its activity line and its message
//! box in the middle with the keys line at its foot, the details column on the right, and a layer over everything for a
//! dialog), offers each key down the stack of what has the keys, and carries out what features ask.

use crate::Places;
use crate::daemons;
use crate::feature::{Ask, Asked, Features, Place};
use crate::features;
use crate::focus::{Layer, Stack};
use crate::frame::{Column, Frame};
use crate::keys::{self, Command};
use crate::look::{self, HAIRLINE, Look, TEXT, UNIT};
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, CursorStyle, FocusHandle, InteractiveElement, IntoElement, Keystroke,
    MouseButton, MouseMoveEvent, ParentElement, Pixels, Render, Styled, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowOptions, deferred, div, prelude::*, px, size,
};
use std::any::TypeId;

pub fn open(_places: Places, cx: &mut App) {
    daemons::start(cx);
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("Lithium".into()), ..Default::default() }),
        app_id: Some("lithium-gui".to_owned()),
        window_min_size: Some(size(px(480.), px(320.))),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        let shell = cx.new(|cx| Shell::new(window, cx));
        cx.new(|cx| gpui_component::Root::new(shell, window, cx))
    })
    .detach_and_log_err(cx);
    // One window is the app, so closing it ends the app, on macOS too.
    cx.on_window_closed(|cx, _| cx.quit()).detach();
    cx.activate(true);
}

pub struct Shell {
    features: Features,
    frame: Frame,
    stack: Stack,
    /// Focused while nothing that takes typing has the keys, so that keys still reach the window.
    own: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl Shell {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut features = Features::default();
        features::register(&mut features, window, cx);
        let shell = cx.weak_entity();
        // Ahead of everything else that hears a key, so that the table's commands run before a field types the key.
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let taken = shell.update(cx, |shell, cx| shell.pressed(&event.keystroke, window, cx)).unwrap_or(false);
            if taken {
                cx.stop_propagation();
            }
        });
        let appearance = cx.observe_window_appearance(window, |_, window, cx| look::appeared(window.appearance(), cx));
        let mut shell = Self {
            features,
            frame: Frame::default(),
            stack: Stack::default(),
            own: cx.focus_handle(),
            _subscriptions: [keys, appearance],
        };
        shell.give_keys(window, cx);
        shell
    }

    /// A key goes first to the table's commands, where the keys are, then to the feature that has the keys. One neither
    /// takes goes on to what GPUI has focused, which types it.
    fn pressed(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(command) = keys::command(keystroke, &self.stack) {
            self.run(command, window, cx);
            return true;
        }
        let keyed = match self.stack.keys() {
            Layer::Dialog(dialog) => self.features.get(dialog),
            layer => layer.place().and_then(|place| self.features.at(place)),
        };
        keyed.is_some_and(|feature| feature.key(keystroke, window, cx))
    }

    /// In the feature the table says owns the command, or the shell's own.
    fn run(&mut self, command: Command, _window: &mut Window, _cx: &mut Context<Self>) {
        match command {}
    }

    /// GPUI focuses what has the keys, so that what is typed goes there.
    fn give_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let feature = match self.stack.keys() {
            Layer::Dialog(dialog) => self.features.get(dialog),
            layer => layer.place().and_then(|place| self.features.at(place)),
        };
        let focus = feature.and_then(|feature| feature.focus(cx)).unwrap_or_else(|| self.own.clone());
        window.focus(&focus, cx);
        cx.notify();
    }

    fn column(&self, column: Column, wide: Pixels, cx: &App) -> impl IntoElement {
        let place = match column {
            Column::Threads => Place::Threads,
            Column::Details => Place::Details,
        };
        let view = self.features.at(place).map(|feature| feature.view.clone());
        div().w(wide).h_full().flex_none().bg(Look::global(cx).colors.surface).children(view)
    }

    /// The hairline between a column and the page, which drags the column wider or narrower. Its handle is wider than
    /// the line, so that it can be caught.
    fn divider(&self, column: Column, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let held = self.frame.dragging == Some(column);
        div().relative().w(HAIRLINE).h_full().flex_none().bg(if held { colors.accent } else { colors.border }).child(
            div()
                .id(match column {
                    Column::Threads => "threads-divider",
                    Column::Details => "details-divider",
                })
                .absolute()
                .top_0()
                .bottom_0()
                .left(-UNIT)
                .w(UNIT * 2. + HAIRLINE)
                .cursor(CursorStyle::ResizeLeftRight)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |shell, _, _, cx| {
                        shell.frame.dragging = Some(column);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ),
        )
    }

    fn at(&self, place: Place) -> Option<AnyElement> {
        self.features.at(place).map(|feature| feature.view.clone().into_any_element())
    }

    /// The layer over everything: the dialog shown, over a scrim that dims what it covers.
    fn layer(&self, cx: &App) -> Option<AnyElement> {
        let dialog = self.features.get(self.stack.dialog?)?;
        let colors = Look::global(cx).colors;
        let layer = div()
            .absolute()
            .inset_0()
            .bg(colors.background.opacity(0.45))
            .flex()
            .justify_center()
            .pt(px(96.))
            .child(dialog.view.clone());
        Some(deferred(layer).with_priority(1).into_any_element())
    }
}

impl Asked for Shell {
    fn asked(&mut self, by: TypeId, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            Ask::PutUp(dialog) => self.stack.dialog = Some(dialog),
            Ask::Close if self.stack.dialog == Some(by) => self.stack.dialog = None,
            Ask::Close => {}
            Ask::TakeKeys => {
                let place = self.features.get(by).map(|feature| feature.place);
                self.stack.column = match place {
                    Some(Place::Threads) => Some(Column::Threads),
                    Some(Place::Details) => Some(Column::Details),
                    _ => None,
                };
            }
        }
        self.give_keys(window, cx);
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (colors, sans) = (look.colors, look.sans.clone());
        let width = window.viewport_size().width;
        let shared = self.frame.share(width);
        let middle = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().children(self.at(Place::Page)))
            .children(self.at(Place::Activity))
            .children(self.at(Place::MessageBox))
            .children(self.at(Place::KeysLine));
        let mut row = div().flex_1().min_h_0().flex().flex_row();
        if shared.threads > px(0.) {
            row = row.child(self.column(Column::Threads, shared.threads, cx)).child(self.divider(Column::Threads, cx));
        }
        row = row.child(middle);
        if shared.details > px(0.) {
            row = row.child(self.divider(Column::Details, cx)).child(self.column(Column::Details, shared.details, cx));
        }
        div()
            .id("shell")
            .track_focus(&self.own)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(colors.background)
            .text_color(colors.foreground)
            .font_family(sans)
            .text_size(TEXT)
            .when(self.frame.dragging.is_some(), |shell| shell.cursor(CursorStyle::ResizeLeftRight))
            .on_mouse_move(cx.listener(move |shell, event: &MouseMoveEvent, window, cx| {
                if shell.frame.dragging.is_none() {
                    return;
                }
                if event.pressed_button != Some(MouseButton::Left) {
                    shell.frame.dragging = None;
                } else {
                    shell.frame.drag_to(event.position.x, window.viewport_size().width);
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|shell, _, _, cx| {
                    if shell.frame.dragging.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(row)
            .children(self.layer(cx))
    }
}
