//! Find's line and its marks, as the conversation and a file pane both draw them: the word "Find", the field that takes
//! what is typed, and which match of how many, and how a match is marked where it reads, more strongly where it is the
//! one stepped to. Where the line sits is each one's own, as in the terminal interface: above the conversation at the
//! right of its lane, and along the foot of a file pane. What is looked for, where, which match comes next and how the
//! count reads are the library's [`lithium_client::find`].

use crate::look::{LINE, Look, UNIT, hsla};
use gpui::{
    App, AppContext, Context, Div, Entity, FocusHandle, Focusable, HighlightStyle, ParentElement, Styled, Subscription,
    Window, div,
};
use gpui_component::input::{Input, InputEvent, InputState};

/// How strongly a match not stepped to is marked, as the terminal mixes the warning color into the background.
const FOUND: f32 = 0.3;

pub struct FindLine {
    input: Entity<InputState>,
    _typed: Subscription,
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
        Self { input, _typed: typed }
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

    /// The line: what it asks, what is typed, and which match of how many as the library's `count` says it, in the
    /// error color where nothing matches. Its frame, room and place are the caller's.
    pub fn line(&self, count: Option<(String, bool)>, cx: &App) -> Div {
        let colors = Look::global(cx).colors;
        let count = count.map(|(said, none)| {
            div().flex_none().text_color(if none { colors.error } else { colors.muted }).child(said)
        });
        div()
            .flex()
            .items_center()
            .gap(UNIT * 2.)
            .py(UNIT)
            .line_height(LINE)
            .bg(colors.surface)
            .child(div().flex_none().text_color(colors.muted).child("Find"))
            .child(div().flex_1().min_w_0().child(Input::new(&self.input).appearance(false)))
            .children(count)
    }
}

/// How a match is marked: more strongly where it is the one stepped to.
pub fn marked(active: bool, cx: &App) -> HighlightStyle {
    let look = Look::global(cx);
    let (background, color) = match active {
        true => (look.colors.warning, Some(look.colors.background)),
        false => (hsla(look.palette.background.mixed(look.palette.warning, FOUND)), None),
    };
    HighlightStyle { background_color: Some(background), color, ..HighlightStyle::default() }
}
