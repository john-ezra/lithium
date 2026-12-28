//! The folder browser under the field of a project being added, as the terminal's list shows it: the path typed lists
//! that machine's folders as its daemon reads them, Tab completes, the arrows choose, Enter takes the folder chosen
//! or adds the path, and Alt+Enter adds the path whatever is chosen. Its rules are the client library's
//! ([`lithium_client::browse`]); this asks, hears, takes the keys and draws.

use super::Threads;
use super::actions::Awaiting;
use crate::daemons::Daemons;
use crate::look::{EMPHASIS, ROW, UNIT};
use crate::parts::{self, Icon, Lit};
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, Keystroke, ListSizingBehavior, MouseButton, ParentElement,
    ScrollStrategy, Styled, Window, div, uniform_list,
};
use lithium_client::browse::{Key, Line, Step};
use lithium_client::client::Ticket;
use lithium_client::data::FolderListing;
use lithium_client::keys::Hint;
use lithium_client::machine::Machine;
use std::rc::Rc;

pub(super) type Browser = lithium_client::browse::Browser<Ticket>;

/// How many of the folders show before they scroll: the last of them in part, which tells that more follow.
const SHOWN: f32 = 8.5;

/// Between one folder's row and the next.
const BETWEEN: gpui::Pixels = gpui::px(2.);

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
        self.follow_folder(cx);
        cx.notify();
        true
    }

    /// Brings the folder chosen into sight among those listed, as the arrows move through more than show, and the
    /// first of them where none is chosen, as after a path is typed.
    fn follow_folder(&self, cx: &gpui::App) {
        let Some(browser) = &self.browser else { return };
        let folders = browser.lines(&self.input.read(cx).value()).into_iter().filter_map(|line| match line {
            Line::Folder { on_cursor, .. } => Some(on_cursor),
            _ => None,
        });
        let at = folders.into_iter().position(|chosen| chosen).unwrap_or(0);
        self.folders.scroll_to_item(at, ScrollStrategy::Nearest);
    }

    pub(super) fn folder_hints(&self, cx: &gpui::App) -> Option<Vec<Hint>> {
        Some(self.browser.as_ref()?.keys(&self.input.read(cx).value()))
    }

    /// The lines under the field: what it says of the folder typed, then the folders, `..` first, the one chosen lit,
    /// a click choosing it as Enter would. The folders scroll under what is said of them, which stays.
    pub(super) fn folders(&self, machine: Machine, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lines = self.browser.as_ref()?.lines(&self.input.read(cx).value());
        if lines.is_empty() {
            return None;
        }
        // In line with what is typed in the field over them.
        let said = |said: String, cx: &gpui::App| parts::aside(said, cx).flex_none().px(UNIT * 2.);
        let (mut told, mut entries): (Vec<AnyElement>, Vec<(String, bool)>) = (Vec::new(), Vec::new());
        for line in lines {
            match line {
                Line::Said(words) => told.push(said(words, cx).into_any_element()),
                Line::Heading(heading) => told.push(said(heading, cx).font_weight(EMPHASIS).into_any_element()),
                Line::Folder { name, on_cursor } => entries.push((name, on_cursor)),
            }
        }
        let count = entries.len();
        let entries = Rc::new(entries);
        let folders = (count > 0).then(|| {
            uniform_list(
                "folders",
                count,
                cx.processor(move |_threads: &mut Threads, shown: std::ops::Range<usize>, _window, cx| {
                    shown
                        .filter_map(|at| {
                            let (name, on_cursor) = entries.get(at)?;
                            let lit = if *on_cursor { Lit::Marked } else { Lit::No };
                            let row = parts::row(lit, cx)
                                .id(("folder", at))
                                .flex_none()
                                .cursor_pointer()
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
                                .child(parts::icon(Icon::Folder, lit.note(cx)))
                                .child(div().min_w_0().truncate().child(name.clone()));
                            Some(div().w_full().pb(BETWEEN).child(row))
                        })
                        .collect()
                }),
            )
            .track_scroll(&self.folders)
            .with_sizing_behavior(ListSizingBehavior::Infer)
            .w_full()
            .max_h((ROW + BETWEEN) * SHOWN)
        });
        Some(div().flex().flex_col().gap(BETWEEN).children(told).children(folders).into_any_element())
    }
}
