//! The folder browser under the field of a project being added, as the terminal's list shows it: the path typed lists
//! that machine's folders as its daemon reads them, Tab completes, the arrows choose, Enter takes the folder chosen
//! or adds the path, and Alt+Enter adds the path whatever is chosen. Its rules are the client library's
//! ([`lithium_client::browse`]); this asks, hears, takes the keys and draws.

use super::Threads;
use super::actions::Awaiting;
use crate::daemons::Daemons;
use crate::look::{LINE, Look, UNIT};
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, Keystroke, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use lithium_client::browse::{Key, Line, Step};
use lithium_client::client::Ticket;
use lithium_client::data::FolderListing;
use lithium_client::keys::Hint;
use lithium_client::machine::Machine;

pub(super) type Browser = lithium_client::browse::Browser<Ticket>;

/// The most the folders run down before they scroll.
const TALL: gpui::Pixels = px(240.);

impl Threads {
    /// As what is typed changes: a row chosen no longer is, a path typed after another takes the field, and the folder
    /// the path names is asked for.
    pub(super) fn typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().to_string();
        let Some(browser) = &mut self.browser else { return };
        if let Some(path) = browser.typed_anew(&value) {
            let path = path.to_owned();
            self.input.update(cx, |input, cx| input.set_value(path, window, cx));
        }
        self.browse(cx);
        cx.notify();
    }

    /// Asks for the folder the path typed names, where it has not yet.
    pub(super) fn browse(&mut self, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().to_string();
        let (daemons, Some(browser)) = (Daemons::global(cx), &mut self.browser) else { return };
        let (Some(client), up) = (daemons.client(), daemons.snapshot().up(browser.machine())) else { return };
        let send = |machine, path, from| Some(client.browse_folders(machine, path, from));
        if let Some(ticket) = browser.ask(&value, up, send) {
            self.awaiting.insert(ticket, Awaiting::Browse(browser.machine()));
        }
    }

    pub(super) fn browsed(&mut self, machine: Machine, ticket: Ticket, listed: FolderListing) {
        if let Some(browser) = &mut self.browser {
            browser.listed(machine, ticket, listed);
        }
    }

    /// A key of the browser's, where it is one: what it takes the path to, typed in the field, or the folder to add.
    pub(super) fn folder_key(
        &mut self,
        keystroke: &Keystroke,
        machine: Machine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = keystroke.modifiers;
        let key = match keystroke.key.as_str() {
            "enter" if modifiers.alt && !modifiers.control && !modifiers.shift => Key::AltEnter,
            _ if modifiers.modified() => return false,
            "up" => Key::Up,
            "down" => Key::Down,
            "tab" => Key::Tab,
            "enter" => Key::Enter,
            _ => return false,
        };
        let value = self.input.read(cx).value().to_string();
        let Some(browser) = &mut self.browser else { return false };
        match browser.key(key, &value) {
            Step::Stays => {}
            Step::Types(value) => {
                self.input.update(cx, |input, cx| input.set_value(value, window, cx));
                self.browse(cx);
            }
            Step::Adds(path) => self.add_folder(machine, &path, window, cx),
        }
        cx.notify();
        true
    }

    pub(super) fn folder_hints(&self, cx: &gpui::App) -> Option<Vec<Hint>> {
        Some(self.browser.as_ref()?.keys(&self.input.read(cx).value()))
    }

    /// The lines under the field: the folders, `..` first, the one chosen lit, a click choosing it as Enter would.
    pub(super) fn folders(&self, machine: Machine, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lines = self.browser.as_ref()?.lines(&self.input.read(cx).value());
        if lines.is_empty() {
            return None;
        }
        let colors = Look::global(cx).colors;
        let mut row = 0;
        let drawn: Vec<AnyElement> = lines
            .into_iter()
            .map(|line| match line {
                Line::Said(said) => div().text_color(colors.muted).line_height(LINE).child(said).into_any_element(),
                Line::Heading(heading) => {
                    div().text_color(colors.muted).line_height(LINE).child(heading).into_any_element()
                }
                Line::Folder { name, on_cursor } => {
                    let at = row;
                    row += 1;
                    div()
                        .id(("folder", at))
                        .px(UNIT * 2.)
                        .line_height(LINE)
                        .truncate()
                        .cursor_pointer()
                        .when(on_cursor, |row| row.bg(colors.highlight))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |threads, _, window, cx| {
                                if let Some(browser) = &mut threads.browser {
                                    browser.highlight(at);
                                }
                                let enter = Keystroke::parse("enter").expect("enter is a key");
                                threads.folder_key(&enter, machine, window, cx);
                            }),
                        )
                        .child(name)
                        .into_any_element()
                }
            })
            .collect();
        Some(div().id("folders").max_h(TALL).overflow_y_scroll().flex().flex_col().children(drawn).into_any_element())
    }
}
