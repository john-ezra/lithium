//! A picture as large as the window allows, in its own shape and never larger than it is, with the others of its set a
//! key away, as the terminal's large view shows one. It covers the whole window, its title the picture's line of words,
//! and closes on Escape, on the key that opened it, or on a click beside the picture. A draft's image is taken off the
//! draft from here. What it shows and how its keys move through the set are the client library's, in
//! [`lithium_client::pictures::Large`]. A review shares its cache with the pane below it.

use crate::daemons::Daemons;
use crate::feature::{Ask, Enlarged, Feature, Heard, KeyState, Opening, Place, View, Word};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::look::{HEAD, Look, MARGIN, UNIT, one_line, round, tabular};
use crate::parts;
use crate::shown::Showing;
use gpui::{
    App, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke, ObjectFit, ParentElement,
    Render, StatefulInteractiveElement, Styled, StyledImage as _, Subscription, Window, div, img, relative,
};
use lithium_client::daemons::Page;
use lithium_client::pictures::{self, LargeDid, NEXT, PREVIOUS};

pub struct Large {
    focus: FocusHandle,
    shown: Option<Enlarged>,
    watching: Option<Subscription>,
    large: pictures::Large,
    /// The page it was opened over: once that page is left, the picture closes too.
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
        let Some(Enlarged::Ready { draft: Some((of, files)), .. }) = &self.shown else { return };
        let (daemons, Some(file)) = (Daemons::global(cx), files.get(at)) else { return };
        let Some(client) = daemons.client() else { return };
        if let Some(index) = daemons.snapshot().draft(*of).files.iter().position(|held| held == file) {
            client.remove_file(*of, index);
            cx.emit(Ask::Say(Word::Typed));
        }
    }

    /// The marks either side of which of the set shows, each stepping through it when clicked.
    fn steps(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tones = Look::global(cx).tones;
        let step = |id: &'static str, mark: &'static str, on: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(UNIT * 6.)
                .flex()
                .items_center()
                .justify_center()
                .rounded(round::ROW)
                .cursor_pointer()
                .hover(|step| step.bg(tones.hover))
                .child(mark)
                .on_click(cx.listener(move |large, _, _, cx| {
                    large.large.step(on);
                    cx.notify();
                }))
        };
        let counted = parts::aside(self.large.counted().unwrap_or_default(), cx).font_features(tabular());
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(UNIT)
            .child(step("previous", PREVIOUS, false, cx))
            .child(counted)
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
        self.large = match shown {
            Enlarged::Ready { pictures, at, draft } => pictures::Large::new(pictures.len(), *at, draft.is_some()),
            Enlarged::Review { pictures, at, cache, .. } => {
                self.watching = Some(cx.observe(cache, |_, _, cx| cx.notify()));
                pictures::Large::new(pictures.len(), *at, false)
            }
        };
        self.shown = Some(shown.clone());
        self.over = Some(Showing::global(cx).page());
        cx.notify();
    }

    fn put_away(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.shown = None;
        self.watching = None;
        self.over = None;
    }
}

impl Feature for Large {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            shown: None,
            watching: None,
            large: pictures::Large::new(0, 0, false),
            over: None,
        }
    }
}

impl Render for Large {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (rest, muted) = (Look::global(cx).tones.rest, Look::global(cx).colors.muted);
        let at = self.large.at();
        let (label, image) = match &self.shown {
            Some(Enlarged::Ready { pictures, .. }) => pictures.get(at).cloned(),
            Some(Enlarged::Review { pictures, thread, cache, .. }) => pictures.get(at).map(|(source, label)| {
                let cache = cache.read(cx);
                let image = cache.standing(source).image();
                if cache.wants() {
                    cache.ask(*thread, cx);
                }
                (label.clone(), image)
            }),
            None => None,
        }
        .unwrap_or_default();
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(UNIT * 4.)
            .h(HEAD)
            .px(MARGIN)
            .text_color(rest)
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
            None => div().text_color(muted).child(one_line(&label)).into_any_element(),
        };
        // A click beside the picture closes it.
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
        // On the ground the shell gives what covers the window.
        div().track_focus(&self.focus).size_full().flex().flex_col().child(bar).child(stage)
    }
}
