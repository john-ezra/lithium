//! The dialog that renames the page's thread, which a bare `/rename` puts up, as the terminal interface's does. What
//! it takes is the client library's, in [`lithium_client::asking`]; the rename itself goes to the projects column as
//! a [`Word::Organize`], which sends it and says what came of it, as a rename typed in full after `/rename` does.

use super::prompts::RENAME_KEYS;
use crate::choices;
use crate::daemons::Daemons;
use crate::feature::{Ask, Feature, KeyState, Opening, Place, View, Word};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::look::{HAIRLINE, LINE, Look, UNIT};
use crate::shown::Showing;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Keystroke, ParentElement,
    Render, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::input::{Input, InputState};
use lithium_client::asking::{self, THREAD_CHANGED};
use lithium_client::data::OrganizeAction;
use lithium_client::machine::ThreadAt;

pub struct Rename {
    input: Entity<InputState>,
    /// The thread it opened on, and its title then.
    target: Option<(ThreadAt, String)>,
    refused: Option<&'static str>,
}

impl Rename {
    /// The page's thread and its title as it stands.
    fn target(cx: &App) -> Option<(ThreadAt, String)> {
        let at = Showing::global(cx).page().thread()?;
        let thread = Daemons::global(cx).snapshot().thread(at)?;
        Some((at, thread.thread().title().into_owned()))
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some((at, before)) = self.target.clone().filter(|target| Some(target) == Self::target(cx).as_ref()) else {
            return self.refuse(THREAD_CHANGED, cx);
        };
        match asking::retitled(&before, &self.input.read(cx).value()) {
            Err(refused) => self.refuse(refused, cx),
            Ok(title) => {
                cx.emit(Ask::Close);
                if let Some(title) = title {
                    cx.emit(Ask::Say(Word::Organize(at, OrganizeAction::Rename(title))));
                }
            }
        }
    }

    fn refuse(&mut self, refused: &'static str, cx: &mut Context<Self>) {
        self.refused = Some(refused);
        cx.notify();
    }
}

impl EventEmitter<Ask> for Rename {}

impl View for Rename {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Rename)];

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        match keystroke.key.as_str() {
            "escape" => cx.emit(Ask::Close),
            "enter" => self.submit(cx),
            _ => {
                if self.refused.take().is_some() {
                    cx.notify();
                }
                return false;
            }
        }
        true
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        RENAME_KEYS.to_vec()
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::RenameCurrent), ..KeyState::default() }
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.input.focus_handle(cx))
    }

    /// Opens on the page's thread with its title in the field, all of it chosen, so that typing replaces it.
    fn opened(&mut self, _opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.target = Self::target(cx);
        self.refused = None;
        let title = self.target.as_ref().map(|(_, title)| title.clone()).unwrap_or_default();
        self.input.update(cx, |input, cx| {
            input.set_value(title, window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }
}

impl Feature for Rename {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { input: cx.new(|cx| InputState::new(window, cx)), target: None, refused: None }
    }
}

impl Render for Rename {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let field = div()
            .border_b(HAIRLINE)
            .border_color(colors.border)
            .pb(UNIT)
            .child(Input::new(&self.input).appearance(false));
        choices::panel("Rename thread", cx).child(field).when_some(self.refused, |panel, refused| {
            panel.child(div().text_color(colors.warning).line_height(LINE).child(refused))
        })
    }
}
