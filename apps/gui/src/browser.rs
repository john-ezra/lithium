//! A thread's browser runs on its machine. The pane follows its frames while visible, and only an explicit Close
//! ends the session. Picking an element adds context to a draft without granting the agent access to the page.

use crate::daemons::Daemons;
use crate::feature::{Ask, BarPart, Confirmation, Heard, KeyState, PaneBar, View, Word};
use crate::keys::{self, Command, Hint};
use crate::look::{HAIRLINE, LINE, Look, ROW, UNIT};
use crate::parts::{self, Edge, Icon, Lit};
use crate::shown::Showing;
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Bounds, Context, CursorStyle, Div, Entity, EventEmitter, FocusHandle, Focusable, Image,
    ImageFormat, InteractiveElement, IntoElement, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ObjectFit, ParentElement, Pixels, Point, Render, RenderImage, ScrollEvent,
    StatefulInteractiveElement, Styled, Task, Window, canvas, div,
};
use gpui_component::input::{Input, InputState};
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::data::{BrowserAction as Action, BrowserEvent, BrowserPointer as Pointer, BrowserSize};
use lithium_client::keys::{PaneKeys, Reach};
use lithium_client::machine::ThreadAt;
use lithium_client::response::{Response, browser::BrowserResponse};
use std::sync::Arc;

const MAC: bool = cfg!(target_os = "macos");
const ADDRESS: &str = if MAC { "cmd+l" } else { "ctrl+l" };
const RELOAD: &str = if MAC { "cmd+r" } else { "ctrl+r" };
const BACK: &str = if MAC { "cmd+[" } else { "ctrl+[" };
const FORWARD: &str = if MAC { "cmd+]" } else { "ctrl+]" };
const CONTROL: &str = if MAC { "cmd+shift+a" } else { "ctrl+shift+a" };
const PICK: &str = if MAC { "cmd+shift+c" } else { "ctrl+shift+c" };

pub struct Browser {
    at: Option<ThreadAt>,
    focus: FocusHandle,
    address: Entity<InputState>,
    /// An address being edited survives a temporary disconnect only for the same session.
    address_session: Option<u64>,
    following: Option<Ticket>,
    page: Option<Page>,
    /// The size asked for, which can differ from the size allowed by the daemon.
    room: Option<BrowserSize>,
    decoding: Option<Task<()>>,
    picture: Option<Arc<RenderImage>>,
    drawn: Option<Bounds<Pixels>>,
    failed: Option<String>,
    /// A link chosen before the pane has heard which session it is following.
    link: Option<String>,
    confirming: Option<(u64, Action)>,
    picking: bool,
    pressed: bool,
}

struct Page {
    session: u64,
    url: String,
    title: String,
    size: BrowserSize,
    agent: bool,
}

impl EventEmitter<Ask> for Browser {}

impl Browser {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let address = cx.new(|cx| InputState::new(window, cx).placeholder("Enter an address"));
        let field = address.focus_handle(cx);
        cx.on_focus(&field, window, |_: &mut Self, _, cx| cx.notify()).detach();
        cx.on_blur(&field, window, |browser: &mut Self, window, cx| {
            browser.show_url(window, cx);
            cx.notify();
        })
        .detach();
        cx.on_release(|browser: &mut Self, cx| browser.replace(None, cx)).detach();
        Self {
            at: Showing::global(cx).page().thread(),
            focus: cx.focus_handle(),
            address,
            address_session: None,
            following: None,
            page: None,
            room: None,
            decoding: None,
            picture: None,
            drawn: None,
            failed: None,
            link: None,
            confirming: None,
            picking: false,
            pressed: false,
        }
    }

    fn connected(&self, cx: &App) -> bool {
        self.at.is_some_and(|at| Daemons::global(cx).reaches(at.machine))
    }

    fn agent(&self) -> bool {
        self.page.as_ref().is_some_and(|page| page.agent)
    }

    fn send(&self, action: Action, cx: &App) {
        if let (Some(at), Some(page), Some(client)) = (self.at, &self.page, Daemons::global(cx).client()) {
            client.browser_input(at, page.session, action);
        }
    }

    fn laid_out(&mut self, bounds: Bounds<Pixels>, window: &Window, cx: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let room = BrowserSize {
            width: bounds.size.width.round().into(),
            height: bounds.size.height.round().into(),
            scale_percent: (window.scale_factor() * 100.).round() as u16,
        };
        if room.width == 0 || room.height == 0 {
            return None;
        }
        let daemons = Daemons::global(cx);
        if self.following.is_none()
            && self.failed.is_none()
            && let Some(at) = self.at.filter(|at| daemons.reaches(at.machine))
            && let Some(client) = daemons.client()
        {
            self.following = Some(client.open_browser(at, room));
            self.room = Some(room);
        } else if self.page.is_some() && self.room != Some(room) {
            self.send(Action::Resize(room), cx);
            self.room = Some(room);
        }
        self.drawn = self.picture.as_ref().map(|picture| ObjectFit::Contain.get_bounds(bounds, picture.size(0)));
        self.drawn
    }

    fn leave(&mut self, cx: &mut App) {
        if let Some(ticket) = self.following.take()
            && let Some(client) = Daemons::global(cx).client()
        {
            client.stop_hearing(ticket);
        }
        self.page = None;
        self.confirming = None;
        self.decoding = None;
        self.picking = false;
        self.pressed = false;
        self.replace(None, cx);
    }

    fn replace(&mut self, picture: Option<Arc<RenderImage>>, cx: &mut App) {
        if let Some(old) = std::mem::replace(&mut self.picture, picture) {
            cx.drop_image(old, None);
        }
    }

    /// Acknowledge only after decoding, so a slow window can't build up a queue of stale pictures.
    fn frame(&mut self, jpeg: Vec<u8>, cx: &mut Context<Self>) {
        let renderer = cx.svg_renderer();
        let decoded =
            cx.background_spawn(async move { Image::from_bytes(ImageFormat::Jpeg, jpeg).to_image_data(renderer) });
        self.decoding = Some(cx.spawn(async move |browser, cx| {
            let decoded = decoded.await;
            _ = browser.update(cx, |browser, cx| {
                match decoded {
                    Ok(picture) => browser.replace(Some(picture), cx),
                    Err(_) => cx.emit(Ask::Remark("Could not display the browser frame".into())),
                }
                browser.send(Action::Ack, cx);
                cx.notify();
            });
        }));
    }

    fn show_url(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = &self.page else { return };
        if self.address.read(cx).value().as_ref() != page.url {
            self.address.update(cx, |input, cx| input.set_value(page.url.clone(), window, cx));
        }
    }

    fn browse(&mut self, url: String, cx: &mut Context<Self>) {
        if self.agent() {
            cx.emit(Ask::Remark("Take control before opening a link".into()));
        } else if self.page.is_none() {
            self.link = Some(url);
        } else {
            self.send(Action::Navigate(url), cx);
        }
    }

    fn answered(&mut self, outcome: &Outcome, window: &mut Window, cx: &mut Context<Self>) {
        match outcome {
            Outcome::Response(Response::Browser(BrowserResponse::Event(event))) => match event {
                BrowserEvent::State { session, url, title, size, agent_allowed } => {
                    let first = self.page.is_none();
                    self.page = Some(Page {
                        session: *session,
                        url: url.clone(),
                        title: title.clone(),
                        size: *size,
                        agent: *agent_allowed,
                    });
                    if *agent_allowed {
                        self.picking = false;
                        self.pressed = false;
                    }
                    let replaced = self.address_session.replace(*session).is_some_and(|last| last != *session);
                    if replaced || *agent_allowed || !self.address.focus_handle(cx).is_focused(window) {
                        self.show_url(window, cx);
                    }
                    if let Some(link) = self.link.take() {
                        self.browse(link, cx);
                    } else if first && !*agent_allowed && url.is_empty() && self.focus.is_focused(window) {
                        window.focus(&self.address.focus_handle(cx), cx);
                    }
                }
                BrowserEvent::Frame { jpeg } => return self.frame(jpeg.0.clone(), cx),
                BrowserEvent::Picked { description, png } => {
                    if let Some(at) = self.at {
                        cx.emit(Ask::Say(Word::Picked(at, description.clone(), png.0.clone())));
                    }
                }
                BrowserEvent::Problem(why) => cx.emit(Ask::Remark(why.clone().into())),
            },
            Outcome::Dropped | Outcome::NotSent(_) => self.leave(cx),
            Outcome::Response(Response::Browser(BrowserResponse::Ended)) => {
                self.leave(cx);
                cx.emit(Ask::Close);
            }
            Outcome::Response(Response::Browser(BrowserResponse::Failed(why))) => {
                self.leave(cx);
                self.failed = Some(why.clone());
            }
            _ => return,
        }
        cx.notify();
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        self.failed = None;
        cx.notify();
    }

    fn control(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &self.page else { return };
        if page.agent {
            return self.send(Action::AllowAgent(false), cx);
        }
        self.confirming = Some((page.session, Action::AllowAgent(true)));
        cx.emit(Ask::Confirm(Confirmation::new(
            "Allow this thread’s agent to control the browser?",
            "The agent can read pages, send their contents to its provider and act on sites you’re signed in to. Access continues while hidden, until you take control, the agent releases it or the session ends.",
            ["Cancel", "Allow agent"],
        )));
    }

    fn point(&self, position: Point<Pixels>) -> Option<(i32, i32)> {
        let page = self.page.as_ref().filter(|page| !page.agent)?;
        let bounds = self.drawn?;
        if !self.pressed && !bounds.contains(&position) {
            return None;
        }
        let local = position - bounds.origin;
        let coordinate =
            |fraction: f32, size: u32| ((fraction * size as f32) as i32).clamp(0, size.saturating_sub(1) as i32);
        Some((
            coordinate(local.x / bounds.size.width, page.size.width),
            coordinate(local.y / bounds.size.height, page.size.height),
        ))
    }

    fn pointer(
        &mut self,
        kind: Pointer,
        position: Point<Pixels>,
        held: Modifiers,
        clicks: usize,
        cx: &mut Context<Self>,
    ) {
        let Some((x, y)) = self.point(position) else { return };
        if self.picking {
            if kind == Pointer::Down {
                self.picking = false;
                self.send(Action::Pick { x, y }, cx);
                cx.notify();
            }
            return;
        }
        match kind {
            Pointer::Down => self.pressed = true,
            Pointer::Up if !self.pressed => return,
            Pointer::Up => self.pressed = false,
            Pointer::Move => {}
        }
        self.send(
            Action::Pointer {
                kind,
                x,
                y,
                buttons: u8::from(self.pressed),
                modifiers: modifiers(held),
                clicks: clicks.min(3) as u8,
            },
            cx,
        );
    }

    fn pressed(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.pointer(Pointer::Down, event.position, event.modifiers, event.click_count, cx);
    }

    fn released(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.pointer(Pointer::Up, event.position, event.modifiers, event.click_count, cx);
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((x, y)) = self.point(event.position) else { return };
        let delta = event.delta.pixel_delta(LINE * 3.);
        self.send(
            Action::Wheel {
                x,
                y,
                dx: -f32::from(delta.x).round() as i32,
                dy: -f32::from(delta.y).round() as i32,
                modifiers: modifiers(event.modifiers),
            },
            cx,
        );
    }
}

fn modifiers(held: Modifiers) -> u8 {
    u8::from(held.alt) | u8::from(held.control) << 1 | u8::from(held.platform) << 2 | u8::from(held.shift) << 3
}

impl View for Browser {
    fn available(&self, command: Command, _cx: &App) -> bool {
        matches!(command, Command::HidePane | Command::ClosePane)
    }

    fn run(&mut self, command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        if command == Command::ClosePane {
            if self.failed.is_some() {
                return cx.emit(Ask::Close);
            }
            let Some(page) = self.page.as_ref().filter(|_| self.connected(cx)) else {
                return cx.emit(Ask::Remark(
                    "Wait for the browser to connect before closing it. Hide keeps the session running.".into(),
                ));
            };
            self.confirming = Some((page.session, Action::Close));
            cx.emit(Ask::Confirm(Confirmation::new(
                "Close this thread’s browser?",
                "Closing ends the session and discards its sign-ins and unsaved work. Hide the pane to keep it running.",
                ["Cancel", "Close browser"],
            )));
        }
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        let pane = PaneKeys { kind: Reach::BROWSER, over: None, holds_keys: true, running: true };
        KeyState { pane: Some(pane), ..KeyState::default() }
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        if self.agent() {
            return vec![Hint::own(CONTROL, "take control")];
        }
        let mut hints = vec![Hint::own(ADDRESS, "address")];
        if self.failed.is_some() {
            hints.push(Hint::own(RELOAD, "try again"));
        } else if self.page.is_some() {
            hints.extend([
                Hint::own(BACK, "back"),
                Hint::own(FORWARD, "forward"),
                Hint::own(RELOAD, "reload"),
                Hint::own(PICK, "add focused element to draft"),
                Hint::own(CONTROL, "allow agent"),
            ]);
        }
        if self.picking {
            hints.push(Hint::own("esc", "cancel pick"));
        }
        hints
    }

    fn key(&mut self, stroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let held = stroke.modifiers;
        let press = keys::press(stroke, false).filter(|_| held.secondary(cx));
        let shortcut = |key| press.as_ref().is_some_and(|press| press.matches(key));
        if shortcut(CONTROL) {
            self.control(cx);
            return true;
        }
        if self.agent() {
            return true;
        }
        let field = self.address.focus_handle(cx);
        if shortcut(ADDRESS) {
            self.picking = false;
            window.focus(&field, cx);
            self.address.update(cx, |input, cx| input.select_all(window, cx));
        } else if shortcut(RELOAD) {
            if self.failed.is_some() {
                self.retry(cx);
            } else {
                self.send(Action::Reload, cx);
            }
        } else if shortcut(BACK) {
            self.send(Action::Back, cx);
        } else if shortcut(FORWARD) {
            self.send(Action::Forward, cx);
        } else if shortcut(PICK) {
            self.picking = false;
            self.send(Action::PickFocused, cx);
            cx.notify();
        } else if field.is_focused(window) {
            match stroke.key.as_str() {
                "enter" => {
                    let url = self.address.read(cx).value().to_string();
                    self.browse(url, cx);
                }
                "escape" => {}
                _ => return false,
            }
            window.focus(&self.focus, cx);
        } else if self.picking && stroke.key == "escape" {
            self.picking = false;
            cx.notify();
        } else if held.secondary(cx) && held.number_of_modifiers() == 1 && stroke.key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.send(Action::Insert(text), cx);
            }
        } else {
            let keys::KeyParts { code, mut text, .. } = keys::key_parts(stroke);
            let key = if text.is_empty() { code.clone() } else { text.clone() };
            if held.control || held.alt || held.platform {
                text.clear();
            } else if key == "Enter" {
                text = "\r".into();
            }
            self.send(Action::Key { key, code, text, modifiers: modifiers(held) }, cx);
        }
        true
    }

    fn put_away(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.leave(cx);
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) if self.following == Some(*ticket) => {
                self.answered(outcome, window, cx);
            }
            Heard::Word(Word::Browse(at, url)) if self.at == Some(*at) => self.browse(url.clone(), cx),
            Heard::Notice(Notice::Reopened(at)) if self.at == Some(*at) => cx.notify(),
            Heard::Notice(Notice::Changed(Part::Machines)) | Heard::Link => cx.notify(),
            Heard::Confirmed(_) => {
                if let Some((session, action)) = self.confirming.take()
                    && self.page.as_ref().is_some_and(|page| page.session == session)
                    && self.connected(cx)
                {
                    self.send(action, cx);
                } else {
                    cx.emit(Ask::Remark("The browser connection changed. Please try again.".into()));
                }
            }
            _ => {}
        }
    }

    fn bar(&self, cx: &App) -> Option<PaneBar> {
        let machine = Daemons::global(cx).snapshot().roster().name(self.at?.machine);
        let title = self.page.as_ref().map(|page| crate::look::one_line(&page.title)).filter(|s| !s.is_empty());
        let detail = Some(title.map_or_else(|| machine.clone(), |title| format!("{title} · {machine}")));
        let parts = vec![BarPart::action(Command::HidePane, "Hide"), BarPart::action(Command::ClosePane, "Close")];
        Some(PaneBar { detail, parts, ..PaneBar::default() })
    }
}

impl Browser {
    fn toolbar(&self, window: &Window, cx: &Context<Self>) -> Div {
        let agent = self.agent();
        let ready = self.page.is_some();
        let edge = if self.address.focus_handle(cx).is_focused(window) { Edge::Keyed } else { Edge::Rest };
        let field = parts::field(edge, cx)
            .h(ROW)
            .flex_1()
            .min_w_0()
            .px(UNIT * 2.)
            .flex()
            .items_center()
            .child(div().flex_1().min_w_0().child(Input::new(&self.address).appearance(false).disabled(agent)));
        let button = |id: &'static str, icon, name: &'static str, action: Action| {
            parts::icon_button(id, icon, name, cx).on_click(cx.listener(move |browser, _, _, cx| {
                browser.send(action.clone(), cx);
            }))
        };
        let pick = parts::icon_button("pick-element", Icon::PickElement, "Add an element to the draft", cx)
            .when(self.picking, |icon| icon.bg(Look::global(cx).tones.keyed))
            .on_click(cx.listener(|browser, _, window, cx| {
                window.focus(&browser.focus, cx);
                browser.picking = !browser.picking;
                cx.notify();
            }));
        let control = parts::button(if agent { Lit::Chosen } else { Lit::No }, cx)
            .id("browser-control")
            .on_click(cx.listener(|browser, _, _, cx| browser.control(cx)))
            .child(if agent { "Take control" } else { "Allow agent" });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(UNIT)
            .p(UNIT * 2.)
            .border_b(HAIRLINE)
            .border_color(Look::global(cx).tones.line)
            .when(ready && !agent, |row| {
                row.child(button("browser-back", Icon::Earlier, "Back", Action::Back))
                    .child(button("browser-forward", Icon::Later, "Forward", Action::Forward))
                    .child(button("browser-reload", Icon::Reload, "Reload", Action::Reload))
            })
            .child(field)
            .when(ready && !agent, |row| row.child(pick))
            .when(ready, |row| row.child(control))
    }
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let blank = self.page.as_ref().is_some_and(|page| page.url.is_empty());
        let picture = self.picture.clone().filter(|_| !blank);
        let canvas = canvas(
            move |bounds, window, cx| view.update(cx, |browser, cx| browser.laid_out(bounds, window, cx)),
            move |bounds, drawn, window, _| {
                if let (Some(picture), Some(drawn)) = (picture, drawn) {
                    _ = window.paint_image(bounds, drawn, Default::default(), picture, 0, false);
                }
            },
        )
        .size_full();
        let status = if let Some(why) = &self.failed {
            Some(
                div().child(parts::instead(why.clone(), true, cx)).child(
                    parts::button(false, cx)
                        .id("browser-retry")
                        .ml(UNIT * 3.)
                        .child("Try again")
                        .on_click(cx.listener(|browser, _, _, cx| browser.retry(cx))),
                ),
            )
        } else if blank && let Some(at) = self.at {
            let machine = Daemons::global(cx).snapshot().roster().name(at.machine);
            Some(parts::instead(format!("Local addresses like localhost:5173 open on {machine}."), false, cx))
        } else if self.picture.is_none() {
            let status =
                if self.connected(cx) { "Opening browser…" } else { "Waiting for the thread’s machine…" };
            Some(parts::instead(status, false, cx))
        } else {
            None
        };
        let page = div()
            .flex_1()
            .min_h_0()
            .relative()
            .bg(Look::global(cx).tones.well)
            .when(self.picking, |page| page.cursor(CursorStyle::Crosshair))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pressed))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::released))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::released))
            .on_mouse_move(cx.listener(|browser, event: &MouseMoveEvent, _, cx| {
                browser.pointer(Pointer::Move, event.position, event.modifiers, 0, cx);
            }))
            .on_scroll(cx.listener(Self::scroll))
            .child(canvas)
            .children(status.map(|status| status.absolute().top_0().left_0().right_0()));
        div().track_focus(&self.focus).size_full().flex().flex_col().child(self.toolbar(window, cx)).child(page)
    }
}
