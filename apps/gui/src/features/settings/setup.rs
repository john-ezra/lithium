//! A project's setup command, shown in Settings in place of the projects page as the terminal shows its setup page over
//! Settings: the command, typed in a field, and whether the agent waits for it to finish. Up and Down move between the
//! two, Space or a click switches the second, Enter saves, and Escape goes back unsaved. What is kept of the project's
//! actions is the client library's ([`lithium_client::settings::projects::setup_actions`]).

use super::{Settings, switched};
use crate::dialog;
use crate::keys::Hint;
use crate::look::UNIT;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, Keystroke,
    ParentElement, StatefulInteractiveElement, Styled, Window, div,
};
use gpui_component::input::InputState;
use lithium_client::data::{Project, ProjectAction};
use lithium_client::machine::ProjectAt;
use lithium_client::settings::projects::{
    SETUP_COMMAND_KEYS, SETUP_PLACEHOLDER, SETUP_SAID, SETUP_WAITS, SETUP_WAITS_KEYS, setup_actions, setup_title,
};

pub struct Setup {
    project: ProjectAt,
    /// As the list names the project.
    name: String,
    /// As the project held them when the page opened.
    actions: Vec<ProjectAction>,
    field: Entity<InputState>,
    waits: bool,
    /// Whether the setting beside the command has the keys, rather than the command.
    on_waits: bool,
}

/// What a key did.
pub enum SetupKey {
    Took,
    /// Typed in the field.
    Passed,
    Back,
    Save(ProjectAt, Vec<ProjectAction>),
}

impl Setup {
    pub fn new(project: ProjectAt, kept: &Project, name: String, window: &mut Window, cx: &mut App) -> Self {
        let setup = kept.setup();
        let command = setup.map_or_else(String::new, |setup| setup.command.clone());
        let field = cx.new(|cx| InputState::new(window, cx).placeholder(SETUP_PLACEHOLDER).default_value(command));
        window.focus(&field.focus_handle(cx), cx);
        let waits = setup.is_some_and(|setup| setup.agent_waits);
        Self { project, name, actions: kept.actions.clone(), field, waits, on_waits: false }
    }

    pub fn project(&self) -> ProjectAt {
        self.project
    }

    pub fn title(&self) -> String {
        setup_title(&self.name)
    }

    pub fn hints(&self) -> Vec<Hint> {
        if self.on_waits { SETUP_WAITS_KEYS } else { SETUP_COMMAND_KEYS }.to_vec()
    }

    /// Whether what it would save differs from what the project holds, as the terminal's setup counts it unsent.
    pub fn has_input(&self, cx: &App) -> bool {
        setup_actions(&self.actions, &self.field.read(cx).value(), self.waits) != self.actions
    }

    /// The command's field, while it has the keys.
    pub fn field_focus(&self, cx: &App) -> Option<FocusHandle> {
        (!self.on_waits).then(|| self.field.focus_handle(cx))
    }

    fn put(&mut self, on_waits: bool, focus: &FocusHandle, window: &mut Window, cx: &mut App) {
        self.on_waits = on_waits;
        let to = if on_waits { focus.clone() } else { self.field.focus_handle(cx) };
        window.focus(&to, cx);
    }

    pub fn key(&mut self, keystroke: &Keystroke, focus: &FocusHandle, window: &mut Window, cx: &mut App) -> SetupKey {
        let modifiers = &keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return SetupKey::Passed;
        }
        match (keystroke.key.as_str(), modifiers.shift) {
            ("escape", _) => SetupKey::Back,
            ("enter", _) => {
                let actions = setup_actions(&self.actions, &self.field.read(cx).value(), self.waits);
                SetupKey::Save(self.project, actions)
            }
            ("up", _) | ("tab", true) => {
                self.put(false, focus, window, cx);
                SetupKey::Took
            }
            ("down", _) | ("tab", false) => {
                self.put(true, focus, window, cx);
                SetupKey::Took
            }
            ("space", _) if self.on_waits => {
                self.waits = !self.waits;
                SetupKey::Took
            }
            _ => {
                if self.on_waits {
                    SetupKey::Took
                } else {
                    SetupKey::Passed
                }
            }
        }
    }

    pub fn body(&self, cx: &mut Context<Settings>) -> AnyElement {
        let on = dialog::lit(self.on_waits);
        let name = switched(div().truncate().child(SETUP_WAITS), self.waits, cx);
        let waits = dialog::row("setup-waits", on, name, None, cx).on_click(cx.listener(
            |settings: &mut Settings, _, window, cx| {
                if let Some(setup) = settings.projects.setup_mut() {
                    setup.waits = !setup.waits;
                    setup.put(true, &settings.focus, window, cx);
                }
                cx.notify();
            },
        ));
        let command = div().id("setup-command").on_click(cx.listener(|settings: &mut Settings, _, window, cx| {
            if let Some(setup) = settings.projects.setup_mut() {
                setup.put(false, &settings.focus, window, cx);
            }
            cx.notify();
        }));
        div()
            .flex()
            .flex_col()
            .gap(UNIT * 2.)
            .child(dialog::said(SETUP_SAID, cx).py_0())
            .child(command.child(dialog::typed(&self.field, !self.on_waits, cx)))
            .child(waits)
            .into_any_element()
    }
}
