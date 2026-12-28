//! Find's line and its marks, as the conversation and a file pane both draw them: a field that holds the word "Find",
//! what is typed, and which match of how many, and how a match is marked where it reads, more strongly where it is the
//! one stepped to. Where the line sits is each one's own, as in the terminal interface: above the conversation at the
//! right of its lane, and along the foot of a file pane. What is looked for, where, which match comes next and how the
//! count reads are the library's [`lithium_client::find`].

use crate::look::{LINE, Look, ROW, SMALL, UNIT};
use crate::parts::{self, Edge};
use gpui::{
    App, AppContext, Context, Div, Entity, FocusHandle, Focusable, HighlightStyle, ParentElement, Styled, Subscription,
    Window, div,
};
use gpui_component::input::{Input, InputEvent, InputState};
use std::cell::Cell;
use std::rc::Rc;

pub struct FindLine {
    input: Entity<InputState>,
    /// Whether its field has the keys, kept as they come and go: what draws the line has no window to ask.
    keyed: Rc<Cell<bool>>,
    _kept: [Subscription; 3],
}

impl FindLine {
    /// Its field, saying `asks` while it is empty, and calling `typed` on the view that holds it at each change typed.
    pub fn new<V: 'static>(
        asks: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<V>,
        typed: fn(&mut V, &mut Context<V>),
    ) -> Self {
        let input = cx.new(|cx| {
            let input = InputState::new(window, cx);
            match asks {
                Some(asks) => input.placeholder(asks),
                None => input,
            }
        });
        let typed = cx.subscribe(&input, move |view: &mut V, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                typed(view, cx);
            }
        });
        let (focus, keyed) = (input.read(cx).focus_handle(cx), Rc::new(Cell::new(false)));
        let follow = |has: bool| {
            let keyed = keyed.clone();
            move |_: &mut V, _: &mut Window, cx: &mut Context<V>| {
                keyed.set(has);
                cx.notify();
            }
        };
        let came = cx.on_focus(&focus, window, follow(true));
        let went = cx.on_blur(&focus, window, follow(false));
        Self { input, keyed, _kept: [typed, came, went] }
    }

    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }

    /// What it holds, as typed.
    pub fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set<V>(&self, query: &str, window: &mut Window, cx: &mut Context<V>) {
        let query = query.to_owned();
        self.input.update(cx, |input, cx| input.set_value(query, window, cx));
    }

    /// The line: a field that holds what it asks, what is typed, and which match of how many as the library's `count`
    /// says it, in the error color where nothing matches. The field has the edge of what has the keys while it is
    /// typed into. It stands in room of its own above and below; how wide that is, and its place, are the caller's.
    pub fn line(&self, count: Option<(String, bool)>, cx: &App) -> Div {
        let look = Look::global(cx);
        let (colors, tones) = (look.colors, look.tones);
        let count = count.map(|(said, none)| {
            div().flex_none().text_size(SMALL).text_color(if none { colors.error } else { tones.note }).child(said)
        });
        let edge = if self.keyed.get() { Edge::Keyed } else { Edge::Rest };
        let field = parts::field(edge, cx)
            .h(ROW)
            .px(UNIT * 2.5)
            .flex()
            .items_center()
            .gap(UNIT * 2.)
            .line_height(LINE)
            .child(div().flex_none().text_size(SMALL).text_color(tones.note).child("Find"))
            .child(div().flex_1().min_w_0().child(Input::new(&self.input).appearance(false)))
            .children(count);
        div().py(UNIT * 2.).child(field)
    }
}

/// How a match is marked: more strongly where it is the one stepped to.
pub fn marked(active: bool, cx: &App) -> HighlightStyle {
    let look = Look::global(cx);
    let (background, color) = match active {
        true => (look.colors.warning, Some(look.colors.background)),
        false => (look.tones.found, None),
    };
    HighlightStyle { background_color: Some(background), color, ..HighlightStyle::default() }
}
