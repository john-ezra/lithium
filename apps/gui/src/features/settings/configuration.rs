//! Skills & Instructions, whose rules are the client library's ([`lithium_client::settings::configuration`]): the
//! library on this machine or a member chosen, created or chosen in place; personal skills compared and imported; each
//! harness's native links; the library shared with the group's machines; and a conflict between them compared and
//! resolved. This keeps the page's state, asks through the client, types the folder asked for in a field, and asks the
//! user to confirm a deletion or the end of sharing. The app reads and writes none of the agents' files itself.

mod reaching;

use super::{Act, DesktopFit, Line, Settings};
use crate::daemons::Daemons;
use crate::feature::{Ask, Confirmation, Word};
use crate::keys::Hint;
use crate::look::LINE;
use gpui::{App, AppContext, Context, Entity, FocusHandle, Focusable, Keystroke, Window, point, px};
use gpui_component::input::InputState;
use lithium_client::client::{Outcome, Ticket};
use lithium_client::settings::Host;
use lithium_client::settings::configuration::{Action, AgentSettings, Back};
use reaching::Reaching;
use std::path::PathBuf;

pub struct Configuration {
    model: AgentSettings<Ticket>,
    /// The folder asked for is typed here, while one is.
    field: Entity<InputState>,
    /// The action the user is asked to confirm.
    confirming: Option<Action>,
}

const UNREACHED: &str = "Cannot reach the daemon. Refresh to check.";

impl Configuration {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx));
        Self { model: AgentSettings::default(), field, confirming: None }
    }

    /// Runs the action with what it asks through, once the client has started, opens the file it asked to edit, and
    /// opens the draft it asked for.
    fn with(
        &mut self,
        cx: &mut Context<Settings>,
        ask: impl FnOnce(&mut AgentSettings<Ticket>, &mut Reaching),
    ) -> Vec<Ask> {
        let daemons = Daemons::global(cx);
        let Some(client) = daemons.client() else {
            self.model.error = Some(UNREACHED.to_owned());
            return Vec::new();
        };
        let mut reaching = Reaching { client, snapshot: daemons.snapshot(), drafted: None, edited: None };
        ask(&mut self.model, &mut reaching);
        let Reaching { drafted, edited, .. } = reaching;
        if let Some(file) = edited {
            edit(file, cx);
        }
        match drafted {
            Some(draft) => {
                let new = Ask::New { machine: draft.machine, folder: draft.folder, text: Some(draft.text) };
                vec![Ask::Close, new]
            }
            None => Vec::new(),
        }
    }

    pub fn forget_asked(&mut self) {
        self.confirming = None;
    }

    /// Settings opens again: the page starts afresh, a folder asked for before let go, as the terminal interface's
    /// does.
    pub fn put_away(&mut self) {
        (self.model, self.confirming) = (AgentSettings::default(), None);
    }

    /// The page opens, reading this machine's library, or the group's machines where there is a group.
    pub fn open(&mut self, action: Action, cx: &mut Context<Settings>) {
        self.confirming = None;
        self.with(cx, |model, reaching| model.run(action, reaching));
    }

    pub fn lines(&self, hosts: &[Host]) -> Vec<Line> {
        self.model.lines(&DesktopFit, hosts)
    }

    pub fn title(&self) -> String {
        self.model.title(&DesktopFit)
    }

    /// Why the last action did nothing, said under the rows.
    pub fn error(&self) -> Option<&String> {
        self.model.error.as_ref()
    }

    /// Chosen on a row: run, or asked first where it is one to confirm, and what the shell is asked to do for it.
    pub fn chose(&mut self, action: Action, window: &mut Window, cx: &mut Context<Settings>) -> Vec<Ask> {
        if let Some(label) = action.confirmation() {
            self.model.asking(action);
            let Some(asked) = self.model.question(action, &DesktopFit) else { return Vec::new() };
            self.confirming = Some(action);
            return vec![Ask::Confirm(Confirmation::new(asked.question, asked.says, ["Cancel", label]))];
        }
        let asks = self.with(cx, |model, reaching| model.run(action, reaching));
        self.follow_field(window, cx);
        asks
    }

    /// The user went on with what was asked, which runs where it can still be asked.
    pub fn confirmed(&mut self, cx: &mut Context<Settings>) -> Vec<Ask> {
        let Some(action) = self.confirming.take() else { return Vec::new() };
        if self.model.question(action, &DesktopFit).is_none() {
            return Vec::new();
        }
        self.with(cx, |model, reaching| model.run(action, reaching))
    }

    /// Escape on the page: back a step within it, with the row to mark there; `None` where it leaves the page.
    pub fn back(&mut self, cx: &mut Context<Settings>) -> Option<Action> {
        let Back { mark, reopen } = self.model.back()?;
        if reopen {
            self.with(cx, |model, reaching| model.run(Action::Open, reaching));
        }
        Some(mark)
    }

    /// Whether the page shows text to read, which the arrow keys scroll rather than move between rows.
    pub fn reading(&self) -> bool {
        self.model.reading()
    }

    /// Whether the page shows only text to read, which takes no key but Escape.
    pub fn reading_only(&self) -> bool {
        self.model.reading_only()
    }

    pub fn answered(&mut self, ticket: Ticket, outcome: &Outcome, cx: &mut Context<Settings>) {
        let response = match outcome {
            Outcome::Response(response) => Some(response),
            Outcome::Dropped | Outcome::NotSent(_) | Outcome::Ended => None,
            Outcome::Taken | Outcome::Sent(_) | Outcome::Draft(_) => return,
        };
        self.with(cx, |model, reaching| _ = model.heard(&DesktopFit, ticket, response, reaching));
    }

    /// The group moved, which the page follows while it shows.
    pub fn followed(&mut self, cx: &mut Context<Settings>) {
        self.with(cx, |model, reaching| model.follow_group(reaching));
    }

    /// Whether a folder is asked for, typed in [`Configuration::field_focus`]'s field.
    pub fn typing(&self) -> bool {
        self.model.input.is_some()
    }

    /// The field takes what the page asks for as it is asked, with what is typed so far, and the keys.
    fn follow_field(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(input) = &self.model.input {
            let path = input.path.clone();
            self.field.update(cx, |field, cx| field.set_value(path, window, cx));
            window.focus(&self.field.focus_handle(cx), cx);
        }
    }

    pub fn field(&self) -> Option<&Entity<InputState>> {
        self.typing().then_some(&self.field)
    }

    pub fn field_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.typing().then(|| self.field.read(cx).focus_handle(cx))
    }

    /// Enter while a folder is asked for: the folder typed goes on, where something is typed.
    pub fn submit(&mut self, cx: &mut Context<Settings>) -> Vec<Ask> {
        let typed = self.field.read(cx).value().to_string();
        let Some(input) = &mut self.model.input else { return Vec::new() };
        if typed.is_empty() {
            return Vec::new();
        }
        input.path = typed;
        self.with(cx, |model, reaching| model.run(Action::Submit, reaching))
    }

    /// Escape while a folder is asked for: it is let go.
    pub fn cancel(&mut self) {
        self.model.input = None;
    }

    pub fn hints(&self) -> Option<Vec<Hint>> {
        if self.typing() {
            return Some(vec![Hint::own("enter", "confirm"), Hint::own("esc", "cancel")]);
        }
        self.reading().then(|| vec![Hint::own("esc", "back"), Hint::own("↑↓", "scroll")])
    }
}

impl Settings {
    /// A key on the page, which takes it before Settings' own rows do: typed in the folder asked for, Enter going on
    /// with it and Escape letting it go; Escape back a step within the page; and the arrow keys scrolling what is only
    /// read. Says whether it was taken, or `None` where the page leaves it to Settings.
    pub(super) fn configuration_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let plain = !keystroke.modifiers.modified();
        let key = keystroke.key.as_str();
        if self.configuration.typing() {
            match key {
                "enter" if plain => {
                    for ask in self.configuration.submit(cx) {
                        cx.emit(ask);
                    }
                }
                "escape" if plain => self.configuration.cancel(),
                // Typed in the field.
                _ => return Some(false),
            }
            if !self.configuration.typing() {
                window.focus(&self.focus, cx);
            }
            return Some(true);
        }
        if key == "escape" && plain {
            self.said = None;
            let mark = self.configuration.back(cx)?;
            self.cursor = Some(Act::Configure(mark));
            self.scroll.scroll_to_item(0);
            return Some(true);
        }
        if self.configuration.reading() && self.scrolled(keystroke) {
            return Some(true);
        }
        self.configuration.reading_only().then_some(true)
    }

    /// A key that scrolls what is only read. Says whether it was one.
    pub(super) fn scrolled(&self, keystroke: &Keystroke) -> bool {
        let page = self.scroll.bounds().size.height - LINE;
        let by = match keystroke.key.as_str() {
            _ if keystroke.modifiers.modified() => return false,
            "up" => -LINE,
            "down" => LINE,
            "pageup" => -page,
            "pagedown" => page,
            _ => return false,
        };
        let (offset, most) = (self.scroll.offset(), self.scroll.max_offset());
        self.scroll.set_offset(point(offset.x, (offset.y - by).clamp(-most.y, px(0.))));
        true
    }
}

/// The file in an editor, as the page asked. Once what opened it ends, every pane showing the file reads it again, and
/// where it did not open as asked, the page says why under its rows, where the user is looking.
fn edit(file: PathBuf, cx: &mut Context<Settings>) {
    let ended = crate::opener::edit_here(file.clone(), None);
    cx.spawn(async move |settings, cx| {
        let failed = ended.await;
        let _ = settings.update(cx, |settings, cx| {
            cx.emit(Ask::Say(Word::Edited(file)));
            if let Some(failed) = failed {
                settings.configuration.model.error = Some(failed);
                cx.notify();
            }
        });
    })
    .detach();
}
