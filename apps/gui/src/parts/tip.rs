//! A tip: what an icon stands for, said beside the pointer once it rests there. An icon that stands in a word's place
//! keeps the word here, so that nothing is told by a drawing alone.

use super::float;
use crate::look::{INTERFACE, LINE, Look, SMALL, UNIT, round};
use gpui::{AnyView, App, AppContext, Context, IntoElement, ParentElement, Render, SharedString, Styled, Window, div};

struct Tip {
    says: SharedString,
}

impl Render for Tip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (sans, ink) = (look.sans.clone(), look.colors.foreground);
        let said = float(cx)
            .rounded(round::ROW)
            .px(UNIT * 2.)
            .py(UNIT)
            .font_family(sans)
            .font_weight(INTERFACE)
            .text_size(SMALL)
            .line_height(LINE)
            .text_color(ink)
            .child(self.says.clone());
        // GPUI lays a tip at the pointer's own point, so it stands clear of the pointer itself.
        div().pt(UNIT * 5.).pl(UNIT * 2.).child(said)
    }
}

pub fn tip(says: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let says = says.into();
    move |_, cx| cx.new(|_| Tip { says: says.clone() }).into()
}
