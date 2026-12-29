//! The sidebar previews the selected topic beside it. Each result opens the paragraph that matched.

use crate::dialog::{self, sections};
use crate::feature::{Ask, Feature, KeyState, Opening, Place, View};
use crate::keys::{self, Command, DialogKind, Hint, Owner};
use crate::look::{HAIRLINE, LINE, Look, READING, SMALL, SMALL_LINE, TITLE_WEIGHT, UNIT, round};
use crate::parts::{self, Icon, Lit};
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
    Keystroke, MouseButton, ParentElement, Render, ScrollHandle, Stateful, StatefulInteractiveElement, Styled,
    Subscription, Window, div,
};
use gpui_component::input::{InputEvent, InputState};
use lithium_client::help::{self, Back, NONE_FOUND, SEARCH_ASKS};

pub struct Help {
    guide: help::Help,
    search: Entity<InputState>,
    focus: FocusHandle,
    sidebar: ScrollHandle,
    page: ScrollHandle,
    _typed: Subscription,
}

impl EventEmitter<Ask> for Help {}

impl Feature for Help {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(SEARCH_ASKS));
        let typed = cx.subscribe(&search, |help: &mut Self, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                help.guide.typed(&input.read(cx).value(), &keys::bindings(cx));
                help.reveal();
                cx.notify();
            }
        });
        Self {
            guide: help::Help::default(),
            search,
            focus: cx.focus_handle(),
            sidebar: ScrollHandle::new(),
            page: ScrollHandle::new(),
            _typed: typed,
        }
    }
}

impl View for Help {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Help)];

    fn available(&self, command: Command, _cx: &App) -> bool {
        command == Command::Help
    }

    fn run(&mut self, _command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Help)));
    }

    fn opened(&mut self, _opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.guide = help::Help::default();
        self.search.update(cx, |input, cx| input.set_value("", window, cx));
        self.reveal();
        cx.notify();
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::Help), ..KeyState::default() }
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(if self.guide.inside() { self.focus.clone() } else { self.search.focus_handle(cx) })
    }

    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        let inside = self.guide.inside();
        match keystroke.key.as_str() {
            "escape" => self.back(window, cx),
            "left" | "tab" if inside => self.back(window, cx),
            "enter" | "tab" | "right" if keystroke.key != "right" || !inside && !self.guide.searching() => {
                if let Some(command) = self.guide.enter() {
                    cx.emit(Ask::Run(command));
                } else if self.guide.inside() {
                    self.focus_page(window, cx);
                }
            }
            "up" | "down" | "pageup" | "pagedown" => {
                let scroll = if inside { &self.page } else { &self.sidebar };
                let step = if keystroke.key.starts_with("page") {
                    scroll.bottom_item().saturating_sub(scroll.top_item()).max(1) as isize
                } else {
                    1
                };
                self.guide.step(if keystroke.key.ends_with("up") { -step } else { step });
                self.reveal();
                cx.notify();
            }
            _ => return false,
        }
        true
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        let escape = if self.guide.inside() {
            "back"
        } else if self.guide.searching() {
            "clear"
        } else {
            "close"
        };
        vec![Hint::own("enter", "open"), Hint::own("↑↓", "move"), Hint::own("esc", escape)]
    }
}

impl Help {
    fn reveal(&self) {
        self.sidebar.scroll_to_item(self.guide.selected());
        if self.guide.inside() {
            self.page.scroll_to_item(self.guide.row());
        } else {
            self.page.scroll_to_top_of_item(self.guide.row());
        }
    }

    fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.guide.back() {
            Back::Sidebar => window.focus(&self.search.focus_handle(cx), cx),
            Back::Clear => self.search.update(cx, |input, cx| input.set_value("", window, cx)),
            Back::Close => return cx.emit(Ask::Close),
        }
        self.reveal();
        cx.notify();
    }

    fn close(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        parts::icon_button("close-help", Icon::Remove, "Close help", cx)
            .mr(-UNIT * 1.5)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::Close)))
    }

    fn navigation(&self, wide: bool, cx: &mut Context<Self>) -> Div {
        let head =
            sections::bar().child(sections::title("Help").flex_1()).when(!wide, |head| head.child(self.close(cx)));
        let search = sections::search("help-search", &self.search, true, cx).when(self.guide.inside(), |field| {
            field.on_mouse_down(MouseButton::Left, cx.listener(|help, _, window, cx| help.back(window, cx)))
        });
        let items = self.guide.items().iter().enumerate().map(|(at, item)| {
            let on = match (at == self.guide.selected(), self.guide.inside()) {
                (false, _) => Lit::No,
                (true, false) => Lit::Marked,
                (true, true) => Lit::Chosen,
            };
            let topic = item
                .topic
                .map(|topic| div().text_size(SMALL).line_height(SMALL_LINE).text_color(on.note(cx)).child(topic));
            parts::entry(on, cx)
                .id(("help-item", at))
                .flex_none()
                .mx(UNIT * 2.)
                .py(UNIT * 2.)
                .line_height(LINE)
                .child(div().child(item.title))
                .children(topic)
                .cursor_pointer()
                .on_click(cx.listener(move |help, _, window, cx| {
                    help.guide.choose(at);
                    help.focus_page(window, cx);
                }))
        });
        let list = dialog::list("help-items", &self.sidebar).max_h_full().flex_1().children(items);
        sections::sidebar(wide, cx)
            .when(!wide, |nav| nav.flex_1().min_w_0())
            .child(head)
            .child(search)
            .when(!wide && self.guide.items().is_empty(), |nav| nav.child(dialog::said(NONE_FOUND, cx)))
            .child(list)
    }

    fn content(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let page = self.guide.page();
        let back = self.guide.inside().then(|| {
            parts::icon_button("help-back", Icon::Earlier, "Back", cx)
                .ml(-UNIT * 1.5)
                .on_click(cx.listener(|help, _, window, cx| help.back(window, cx)))
        });
        let head = sections::bar()
            .children(back)
            .child(sections::title(page.map_or("Search results", |page| page.title)).flex_1())
            .child(self.close(cx))
            .border_b(HAIRLINE)
            .border_color(Look::global(cx).tones.line);
        let content = div().min_w_0().min_h_0().flex_1().flex().flex_col().child(head);
        let Some(page) = page else { return content.child(dialog::said(NONE_FOUND, cx)) };
        let bindings = keys::bindings(cx);
        let rows = page.rows.iter().enumerate().map(|(at, row)| {
            let action = row.action();
            let selected = at == self.guide.row() && (self.guide.inside() || self.guide.searching());
            let on = if !selected {
                Lit::No
            } else if action.is_some() && self.guide.inside() {
                Lit::Marked
            } else {
                Lit::Chosen
            };
            let key = row.key(&bindings).map(|key| parts::keys_on(&key, on, cx));
            let title = div().text_size(READING).font_weight(TITLE_WEIGHT).child(row.title);
            let label = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(UNIT * 2.)
                .child(title)
                .child(div().flex_1())
                .children(key)
                .when(action.is_some(), |label| label.child(parts::small_icon(Icon::Folded, on.ink(cx))));
            let row_style = if action.is_some() {
                parts::entry(on, cx).cursor_pointer()
            } else {
                div()
                    .px(parts::ROW_SIDE)
                    .rounded(round::ROW)
                    .when(selected, |row| row.bg(Look::global(cx).tones.chosen))
            };
            row_style
                .id(("help-row", at))
                .flex_none()
                .mx(UNIT * 2.)
                .py(UNIT * 2.)
                .line_height(LINE)
                .child(label)
                .when(!row.body.is_empty(), |line| {
                    line.child(div().mt(UNIT).text_color(Look::global(cx).tones.rest).child(row.body))
                })
                .on_click(cx.listener(move |help, _, window, cx| {
                    if let Some(command) = action {
                        cx.emit(Ask::Run(command));
                    } else {
                        help.guide.select_row(at);
                        help.focus_page(window, cx);
                    }
                }))
        });
        content.child(dialog::page("help-page", &self.page, window).max_h_full().flex_1().gap(UNIT * 2.).children(rows))
    }
}

impl Render for Help {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (panel, wide) = sections::panel(window, &self.focus);
        let nav = (wide || !self.guide.inside()).then(|| self.navigation(wide, cx));
        let content = (wide || self.guide.inside()).then(|| self.content(window, cx));
        panel.children(nav).children(content)
    }
}
