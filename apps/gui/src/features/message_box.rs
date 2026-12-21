//! The message box, which takes what is typed to the agent. Its text input is `gpui-component`'s, drawn in Lithium's
//! palette; the block around it, with the line down its left that shows it has the keys, is Lithium's own. It copies,
//! cuts, pastes, selects and undoes with the keys every text field in the desktop does.

use crate::feature::{Ask, Feature, Place, View};
use crate::keys::KeyContext;
use crate::look::{LANE, Look, MARGIN, UNIT};
use gpui::{
    App, AppContext, ClipboardEntry, Context, Entity, EventEmitter, FocusHandle, Focusable, Image, IntoElement,
    Keystroke, ParentElement, Render, Styled, Window, div, px,
};
use gpui_component::input::{Textarea, TextareaState};

/// The block's line, as wide as the terminal's heavy bar.
const BAR: f32 = 3.;

pub struct MessageBox {
    input: Entity<TextareaState>,
}

impl EventEmitter<Ask> for MessageBox {}

impl View for MessageBox {
    /// Pasted, an image on the clipboard is attached; text the field pastes itself.
    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let held = &keystroke.modifiers;
        let paste = keystroke.key == "v" && held.secondary(cx) && held.number_of_modifiers() == 1;
        let image = || {
            let pasted = cx.read_from_clipboard()?.into_entries();
            pasted
                .into_iter()
                .find_map(|entry| if let ClipboardEntry::Image(image) = entry { Some(image) } else { None })
        };
        let Some(image) = paste.then(image).flatten() else { return false };
        self.attach_image(image, window, cx);
        true
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.input.focus_handle(cx))
    }

    fn context(&self, context: &mut KeyContext, keyed: bool, cx: &App) {
        context.composer = keyed;
        context.empty = self.input.read(cx).value().is_empty();
    }
}

impl MessageBox {
    /// Attachments come with the message box's own slice, which fills this in.
    fn attach_image(&mut self, _image: Image, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Ask::Note("An image cannot be attached yet".to_owned()));
    }
}

impl Feature for MessageBox {
    const PLACE: Place = Place::MessageBox;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder("Message the agent").auto_grow(2, 12));
        Self { input }
    }
}

impl Render for MessageBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let keyed = self.input.focus_handle(cx).is_focused(window);
        let block = div()
            .w_full()
            .max_w(LANE)
            .flex()
            .bg(colors.raised)
            .border_l(px(BAR))
            .border_color(if keyed { colors.accent } else { colors.border })
            .pl(MARGIN - px(BAR))
            .pr(MARGIN)
            .py(UNIT * 3.)
            .child(Textarea::new(&self.input).appearance(false));
        div().w_full().flex().justify_center().px(MARGIN * 2.).pb(MARGIN / 2.).child(block)
    }
}
