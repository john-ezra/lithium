//! The project dialog's folder browser. The chosen machine's daemon lists and adds folders.
//! The client library matches listings to paths and decides what each key selects.

use super::{Mode, Projects};
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Opening, Remark, Word};
use crate::keys::Hint;
use crate::look::{Look, MARGIN, UNIT, one_line};
use crate::parts::{self, Icon};
use crate::preferences;
use crate::shown::Showing;
use gpui::{
    App, Context, Div, Entity, InteractiveElement, IntoElement, Keystroke, ParentElement, ScrollHandle,
    StatefulInteractiveElement, Styled, Window, div,
};
use gpui_component::input::InputState;
use lithium_client::asking::{self, ADD_FROM};
use lithium_client::browse::{Browser, Key, Line, Sought, Step};
use lithium_client::client::{Outcome, Ticket};
use lithium_client::daemons::Page;
use lithium_client::link::{DROPPED, UNREACHED};
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::project_picker::{ADD, LOCATE};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;

pub(super) struct Folder {
    browser: Browser<Ticket>,
    first: bool,
    adding: Option<Ticket>,
    refused: Option<String>,
    follow: bool,
}

/// A relative path starts at the open project only if it is on the machine being browsed.
fn start_from(machine: Machine, cx: &App) -> Option<String> {
    let snapshot = Daemons::global(cx).snapshot();
    let list = snapshot.list();
    let project = match Showing::global(cx).page() {
        Page::Thread(at) if at.machine == machine => {
            let thread = list.threads.get(&at)?;
            list.projects.get(&ProjectAt::new(machine, thread.project)).map(|project| &**project)
        }
        Page::New(on) if on == machine => list.project_in(machine, &snapshot.new_thread().choices.folder),
        _ => None,
    };
    project.map(|project| project.folder.clone())
}

impl Folder {
    pub(super) fn open(
        on: Machine,
        first: bool,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Projects>,
    ) -> Self {
        let path = if first { lithium_client::welcome::project_path(on) } else { ADD_FROM.to_owned() };
        let mut folder =
            Self { browser: Browser::new(on, start_from(on, cx)), first, adding: None, refused: None, follow: true };
        folder.set_path(path, input, window, cx);
        folder
    }

    /// Asks where the folder of `project` went, from the folder it was in.
    pub(super) fn locate(
        project: ProjectAt,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Projects>,
    ) -> Self {
        let was = Daemons::global(cx).snapshot().list().projects.get(&project).map(|kept| kept.folder.clone());
        let path = was.map_or_else(|| ADD_FROM.to_owned(), |folder| asking::locate_from(&folder));
        let browser = Browser::locating(project, start_from(project.machine, cx));
        let mut folder = Self { browser, first: false, adding: None, refused: None, follow: true };
        folder.set_path(path, input, window, cx);
        folder
    }

    fn set_path(&mut self, path: String, input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Projects>) {
        input.update(cx, |input, cx| {
            input.set_placeholder("", window, cx);
            input.set_value(path, window, cx);
        });
        self.browse(input, cx);
    }

    pub(super) fn typed(&mut self, input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Projects>) {
        let value = input.read(cx).value();
        self.refused = None;
        if let Some(path) = self.browser.typed_anew(&value) {
            self.set_path(path.to_owned(), input, window, cx);
        } else {
            self.browse(input, cx);
        }
    }

    fn browse(&mut self, input: &Entity<InputState>, cx: &App) {
        self.follow = true;
        let daemons = Daemons::global(cx);
        let Some(client) = daemons.client() else { return };
        let up = daemons.snapshot().up(self.browser.machine());
        self.browser
            .ask(&input.read(cx).value(), up, |machine, path, from| Some(client.browse_folders(machine, path, from)));
    }

    pub(super) fn key(
        &mut self,
        keystroke: &Keystroke,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Projects>,
    ) -> bool {
        let modifiers = keystroke.modifiers;
        let key = match keystroke.key.as_str() {
            "enter" if modifiers.alt && !modifiers.control && !modifiers.shift => Key::AltEnter,
            _ if modifiers.modified() => return false,
            "escape" => {
                if self.first && self.adding.is_none() {
                    self.permissions(String::new(), cx);
                } else {
                    cx.emit(Ask::Close);
                }
                return true;
            }
            "up" => Key::Up,
            "down" => Key::Down,
            "tab" => Key::Tab,
            "enter" => Key::Enter,
            _ => return self.adding.is_some(),
        };
        self.take(key, input, window, cx);
        true
    }

    fn take(&mut self, key: Key, input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Projects>) {
        if self.adding.is_some() {
            return;
        }
        self.refused = None;
        self.follow = true;
        match self.browser.key(key, &input.read(cx).value()) {
            Step::Stays => {}
            Step::Types(path) => self.set_path(path, input, window, cx),
            Step::Adds(path) => {
                let on = self.browser.machine();
                match asking::folder_from(&path, start_from(on, cx).as_deref()) {
                    Err(why) => self.refused = Some(why.to_owned()),
                    Ok(folder) => match (Daemons::global(cx).client(), self.browser.sought()) {
                        (Some(client), Sought::New) => self.adding = Some(client.add_project(on, folder)),
                        (Some(client), Sought::Moved(project)) => {
                            self.adding = Some(client.locate_project(project, folder));
                        }
                        (None, _) => self.refused = Some(UNREACHED.to_owned()),
                    },
                }
            }
        }
        cx.notify();
    }

    fn permissions(&self, folder: String, cx: &mut Context<Projects>) {
        preferences::await_permissions(self.browser.machine(), folder, cx);
        cx.emit(Ask::PutUp(Opening::ResumeSetup));
    }

    pub(super) fn answered(&mut self, ticket: Ticket, outcome: &Outcome, cx: &mut Context<Projects>) {
        let on = self.browser.machine();
        if let Outcome::Response(Response::Project(ProjectResponse::Browsed(listed))) = outcome {
            if self.browser.listed(on, ticket, listed.clone()) {
                cx.notify();
            }
            return;
        }
        if self.adding != Some(ticket) {
            return;
        }
        self.adding = None;
        match outcome {
            Outcome::Response(Response::Project(ProjectResponse::Changed)) => cx.emit(Ask::Close),
            Outcome::Response(Response::Project(ProjectResponse::Made(id))) => {
                let project = ProjectAt::new(on, *id);
                let snapshot = Daemons::global(cx).snapshot();
                let roster = snapshot.roster();
                if !roster.hosts_projects(on) {
                    let name = one_line(&roster.name(on));
                    cx.emit(Ask::Close);
                    cx.emit(Ask::Say(Word::SelectProject(Some(project))));
                    cx.emit(Ask::Remark(Remark::done(format!("Added a checkout on {name} for delegated work."))));
                } else if self.first
                    && let Some(added) = snapshot.list().projects.get(&project)
                {
                    self.permissions(added.folder.clone(), cx);
                } else {
                    cx.emit(Ask::Close);
                    cx.emit(Ask::Enter(project));
                }
            }
            outcome => {
                let reason = match outcome {
                    Outcome::Response(Response::Refused(reason)) => reason.as_str(),
                    Outcome::Dropped => DROPPED,
                    _ => UNREACHED,
                };
                let cannot = if self.browser.sought() == Sought::New { "Cannot add it" } else { "Cannot locate it" };
                self.refused = Some(format!("{cannot}: {reason}"));
                cx.notify();
            }
        }
    }

    pub(super) fn hints(&self, value: &str) -> Vec<Hint> {
        if self.adding.is_some() {
            return vec![Hint::own("esc", "close")];
        }
        let mut keys = self.browser.keys(value);
        if self.first {
            keys.retain(|hint| hint.key != "esc");
            keys.push(Hint::own("esc", "start without a project"));
        }
        keys
    }

    pub(super) fn draw(
        &mut self,
        input: &Entity<InputState>,
        scroll: &ScrollHandle,
        cx: &mut Context<Projects>,
    ) -> Div {
        let on = self.browser.machine();
        let snapshot = Daemons::global(cx).snapshot();
        let machine = snapshot.roster().paired_name(on).map(|name| format!("on {}", one_line(&name)));
        let sought = self.browser.sought();
        let (title, beside) = match sought {
            Sought::New => (ADD, machine),
            Sought::Moved(project) => {
                let title = snapshot.list().projects.get(&project).map(|kept| one_line(&kept.title));
                let named = match (title, machine) {
                    (Some(title), Some(on)) => Some(format!("{title} {on}")),
                    (title, on) => title.or(on),
                };
                (LOCATE, named)
            }
        };
        let mut frame = dialog::frame(title, beside, cx).child(dialog::field(Icon::Folder, input, cx));
        if self.adding.is_some() {
            let doing = if sought == Sought::New { "Adding project…" } else { "Locating folder…" };
            frame = frame.child(dialog::said(doing, cx));
        } else if self.first {
            let without = parts::button(false, cx)
                .id("without-project")
                .on_click(cx.listener(|projects, _, _, cx| {
                    if let Mode::Folder(folder) = &projects.mode {
                        folder.permissions(String::new(), cx);
                    }
                }))
                .child("Start without a project");
            frame = frame.child(div().flex().flex_none().px(MARGIN).pt(UNIT * 2.).child(without));
        } else if let (Sought::New, Some(offer)) = (sought, snapshot.offer(on)) {
            let mode = lithium_client::chooser::mode_name(offer.default_mode);
            frame = frame
                .child(parts::aside(format!("{mode} · /permissions in chat"), cx).flex_none().px(MARGIN).pt(UNIT * 2.));
        }
        if let Some(why) = &self.refused {
            frame = frame.child(dialog::said(why.clone(), cx).pb_0().text_color(Look::global(cx).colors.error));
        }

        let mut number = 0;
        let mut cursor = 0;
        let rows =
            self.browser.lines(&input.read(cx).value()).into_iter().enumerate().map(|(index, line)| match line {
                Line::Said(said) => dialog::said(said, cx).into_any_element(),
                Line::Heading(name) => dialog::heading(name, cx).into_any_element(),
                Line::Folder { name, on_cursor } => {
                    if on_cursor {
                        cursor = index;
                    }
                    let at = number;
                    number += 1;
                    let lit = dialog::lit(on_cursor);
                    let icon = parts::icon(Icon::Folder, lit.note(cx));
                    let label = dialog::led(Some(icon), lit, name, "", cx);
                    dialog::row(("folder", at), lit, label, None, cx)
                        .on_click(cx.listener(move |projects, _, window, cx| {
                            if let Mode::Folder(folder) = &mut projects.mode {
                                folder.browser.highlight(at);
                                folder.take(Key::Enter, &projects.input, window, cx);
                            }
                        }))
                        .into_any_element()
                }
            });
        // Keep the field still while a listing loads or narrows.
        let list = dialog::list("folders", scroll).h(dialog::TALL).children(rows);
        if std::mem::take(&mut self.follow) {
            scroll.scroll_to_item(cursor);
        }
        frame.child(list)
    }
}
