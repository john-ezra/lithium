//! A picture as large as the window allows, in its own shape and never larger than it is, with the others of its set a
//! key away, as the terminal's large view and T3 Code's expanded image dialog show one. It covers the whole window, its
//! title the picture's line of words, and closes on Escape, on the key that opened it, or on a click beside the picture.
//! A draft's image is taken off the draft from here. What it shows and how its keys move through the set are the client
//! library's, in [`lithium_client::pictures::Large`]; it shows the pictures it is handed, as they were handed.

use crate::daemons::Daemons;
use crate::feature::{Ask, Enlarged, Feature, Heard, KeyState, Opening, Place, View, Word};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::look::{LINE, Look, MARGIN, SMALL, UNIT, one_line};
use crate::shown::Showing;
use gpui::{
    App, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke, ObjectFit, ParentElement,
    Render, StatefulInteractiveElement, Styled, StyledImage as _, Window, div, img, relative,
};
use lithium_client::daemons::Page;
use lithium_client::pictures::{self, LargeDid, NEXT, PREVIOUS};

pub struct Large {
    focus: FocusHandle,
    shown: Enlarged,
    large: pictures::Large,
    /// The page it was opened over, which it closes on leaving, as T3 Code drops the image a thread has open when the
    /// thread is left.
    over: Option<Page>,
}

impl EventEmitter<Ask> for Large {}

impl Large {
    fn did(&mut self, did: LargeDid, cx: &mut Context<Self>) {
        match did {
            LargeDid::Took => cx.notify(),
            LargeDid::Close => cx.emit(Ask::Close),
            LargeDid::Remove(at) => {
                self.remove(at, cx);
                cx.emit(Ask::Close);
            }
        }
    }

    /// Takes the draft's image off it, found in the draft as it is now, which may have changed since it was opened.
    fn remove(&self, at: usize, cx: &mut Context<Self>) {
        let Some((of, files)) = &self.shown.draft else { return };
        let (daemons, Some(file)) = (Daemons::global(cx), files.get(at)) else { return };
        let Some(client) = daemons.client() else { return };
        if let Some(index) = daemons.snapshot().draft(*of).files.iter().position(|held| held == file) {
            client.remove_file(*of, index);
            cx.emit(Ask::Say(Word::Typed));
        }
    }

    /// The marks either side of which of the set shows, each stepping through it when clicked.
    fn steps(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let step = |id: &'static str, mark: &'static str, on: bool, cx: &mut Context<Self>| {
            div().id(id).px(UNIT).cursor_pointer().child(mark).on_click(cx.listener(move |large, _, _, cx| {
                large.large.step(on);
                cx.notify();
            }))
        };
        div()
            .flex()
            .flex_none()
            .gap(UNIT)
            .child(step("previous", PREVIOUS, false, cx))
            .child(self.large.counted().unwrap_or_default())
            .child(step("next", NEXT, true, cx))
    }
}

impl View for Large {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Large)];

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let key = keystroke.key.as_str();
        if keystroke.modifiers.modified() || !matches!(key, "escape" | "backspace" | "delete" | "left" | "right") {
            return false;
        }
        let did = self.large.key(key);
        self.did(did, cx);
        true
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::OpenImage), ..KeyState::default() }
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        self.large.hints()
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        if let Heard::Shown = heard
            && self.over.is_some_and(|over| over != Showing::global(cx).page())
        {
            self.over = None;
            cx.emit(Ask::Close);
        }
    }

    fn opened(&mut self, opening: &Opening, _window: &mut Window, cx: &mut Context<Self>) {
        let Opening::Large(shown) = opening else { return };
        self.large = pictures::Large::new(shown.pictures.len(), shown.at, shown.draft.is_some());
        self.shown = shown.clone();
        self.over = Some(Showing::global(cx).page());
        cx.notify();
    }
}

impl Feature for Large {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shown = Enlarged { pictures: Vec::new(), at: 0, draft: None };
        Self { focus: cx.focus_handle(), shown, large: pictures::Large::new(0, 0, false), over: None }
    }
}

impl Render for Large {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (colors, mono) = (look.colors, look.mono.clone());
        let (label, image) = self.shown.pictures.get(self.large.at()).cloned().unwrap_or_default();
        let bar = div()
            .flex()
            .flex_none()
            .justify_between()
            .gap(UNIT * 4.)
            .px(MARGIN)
            .pt(MARGIN)
            .pb(UNIT * 2.)
            .line_height(LINE)
            .child(div().min_w_0().truncate().child(one_line(&label)))
            .children(self.large.several().then(|| self.steps(cx)));
        // Its line of words in its place where it has not come, as in the conversation.
        let picture = match image {
            Some(image) => img(image)
                .id("picture")
                .max_w(relative(1.))
                .max_h(relative(1.))
                .object_fit(ObjectFit::ScaleDown)
                .on_click(|_, _, cx| cx.stop_propagation())
                .into_any_element(),
            None => div().text_color(colors.muted).child(one_line(&label)).into_any_element(),
        };
        // As T3 Code closes the image on a click beside it.
        let stage = div()
            .id("stage")
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .px(MARGIN)
            .child(picture)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::Close)));
        let named = self.large.hints().into_iter().map(|hint| {
            let key = div().font_family(mono.clone()).text_color(colors.foreground).child(hint.key.to_string());
            div().flex().gap(UNIT).child(key).child(hint.does)
        });
        let keys = div()
            .flex()
            .flex_none()
            .gap(UNIT * 4.)
            .px(MARGIN)
            .py(UNIT * 3.)
            .text_size(SMALL)
            .text_color(colors.muted)
            .children(named);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .child(bar)
            .child(stage)
            .child(keys)
    }
}
