use super::prompts::ListPrompt;
use super::{List, Presentation, Target};
use crate::chooser::{ChooserLine, draw_choices};
use crate::click::Clicks;
use crate::confirm::Confirm;
use crate::dialog::{self, Layer};
use crate::feature::Model;
use crate::fit::{columns, cut_end, one_line, wrapped_within};
use crate::frame::Room;
use crate::keys_line::{self, KeysLine};
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::browse::Sought;
use lithium_client::keys::Hint;
use opentui::native::WrapMode;
use opentui::prelude::*;

const MACHINE_KEYS: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("esc", "cancel"), Hint::own("↑↓", "move")];
const RENAME_KEYS: &[Hint] = &[Hint::control("enter", "rename"), Hint::control("esc", "cancel")];

pub(super) struct Question {
    heading: Text,
    aside: Text,
    says: Text,
    choices: View,
    typing: View,
    pub(super) input: Input,
    folders: View,
    refusal: Text,
    answers: Text,
    pub(super) asked: Window<usize>,
}

#[derive(PartialEq)]
pub(super) struct Warning {
    pub(super) question: Vec<String>,
    pub(super) says: Vec<(String, Color)>,
}

/// Measuring the question must leave the live choices and the published keys untouched.
pub(super) struct Layout {
    pub(super) warning: Warning,
    width: usize,
    remaining: usize,
}

impl Layout {
    pub(super) fn fit(app: &App, room: &Room, warning: Warning, choice: &Confirm) -> Option<Self> {
        let width = usize::from(room.width());
        let remaining = usize::from(room.height()).checked_sub(warning.question.len() + warning.says.len())?;
        (choice.rows(app, width)? <= remaining).then_some(Self { warning, width, remaining })
    }
}

impl Question {
    pub(super) fn new(app: &App, clicks: &Clicks, popup: &Layer, named: &KeysLine) -> Self {
        let says = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let choices = View::new(app).column().shrink(0.0).visible(false);
        let input = Input::new(app).grow(1.0);
        let typing = View::new(app).row().padding_x(1).child(&input).visible(false);
        let refusal = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let folders = View::new(app).column().shrink(0.0).margin_edge(Edge::Top, 1).visible(false);
        let body = View::new(app).column().child(&says).child(&choices).child(&typing).child(&refusal).child(&folders);
        let (heading, aside) = (Text::new(app, "").wrap(WrapMode::None), Text::new(app, "").wrap(WrapMode::None));
        let answers = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&answers);
        let dialog = dialog::content(app, &heading, Some(&aside), &body, &answers);
        popup.add(&dialog.visible(true));
        let asked = Window::over(clicks, &folders);
        Self { heading, aside, says, choices, typing, input, folders, refusal, answers, asked }
    }

    fn prepare(&self, app: &App) {
        let theme = app.theme();
        self.says.fg(theme.foreground).visible(false);
        self.input.in_theme(&theme);
        dialog::apply_theme(app, &self.heading, Some(&self.aside), &self.answers);
        for hidden in [&self.choices, &self.typing, &self.folders] {
            hidden.visible(false);
        }
        self.refusal.visible(false);
    }

    pub(super) fn warn(&self, app: &App, named: &KeysLine, layout: &Layout, choice: Option<&Confirm>) {
        let Layout { warning: asked, width, remaining } = layout;
        self.heading.set_text(asked.question.join("\n"));
        self.aside.set_text("");
        let says = asked.says.iter().map(|(line, color)| vec![line.clone().fg(*color)]).collect();
        self.says.visible(true).set_text(keys_line::stacked(says));
        let answers = match choice {
            Some(choice) => choice.draw(app, named, *width, *remaining),
            None => named.row(app, vec![Hint::control("esc", "back")], *width),
        };
        self.answers.set_text(answers);
    }
}

impl List {
    pub(super) fn draw_question(&mut self, app: &App, presentation: Presentation, model: &Model) {
        let confirming = presentation == Presentation::Confirmation || self.confirming_over_dialog();
        if !confirming && presentation != Presentation::Prompt {
            self.popup.show(false);
            return;
        }
        self.question.prepare(app);
        if confirming {
            self.draw_confirmation(app);
        } else {
            self.draw_asking(app, model);
        }
        self.popup.show(true);
        self.take_typing();
    }

    pub(super) fn hide_question(&self, app: &App) {
        self.popup.show(false);
        app.blur();
    }

    pub(super) fn asked_inside(&self) -> usize {
        usize::from(self.popup.room().width().saturating_sub(2))
    }

    /// Only a visible input can take the keyboard. A late refusal can reopen a prompt under a confirmation.
    pub(super) fn take_typing(&self) {
        if self.types() && self.presentation() == Presentation::Prompt {
            self.popup.show(true);
            self.question.typing.visible(true);
            if !self.question.input.is_focused() {
                self.question.input.focus();
            }
        }
    }

    fn draw_asking(&mut self, app: &App, model: &Model) {
        let theme = app.theme();
        let (width, height) = (usize::from(self.popup.room().width()), usize::from(self.popup.room().height()));
        let inside = self.asked_inside();
        let (heading, aside, keys) = match &self.asking {
            Some(ListPrompt::Machine(_)) => ("Add project", None, MACHINE_KEYS.to_vec()),
            Some(ListPrompt::Folder(browser)) => {
                let mut on =
                    self.machines.paired_name(browser.machine()).map(|name| format!("on {}", one_line(app, &name)));
                let mut keys = browser.keys(&self.question.input.value());
                let heading = match browser.sought() {
                    Sought::New => "Add project",
                    Sought::Moved(project) => {
                        let named = self.project_named(app, project).map(|(title, on)| format!("{title}{on}"));
                        on = named.or(on);
                        lithium_client::project_picker::LOCATE
                    }
                };
                if self.first_project {
                    keys.retain(|hint| hint.key != "esc");
                    keys.insert(1, Hint::control("esc", "start without a project"));
                } else if let (Sought::New, Some(offer)) = (browser.sought(), model.offered(browser.machine())) {
                    let mode = lithium_client::chooser::mode_name(offer.default_mode);
                    let place = on.map_or(String::new(), |name| format!("{name} · "));
                    on = Some(format!("{place}{mode}"));
                }
                (heading, on, keys)
            }
            Some(ListPrompt::Name(Target::Project(id))) => {
                let on = self.project_named(app, *id).map(|(_, on)| on.trim().to_owned()).filter(|on| !on.is_empty());
                ("Rename project", on, RENAME_KEYS.to_vec())
            }
            Some(ListPrompt::Name(Target::Thread(_) | Target::Draft(_))) => {
                ("Rename thread", None, RENAME_KEYS.to_vec())
            }
            Some(ListPrompt::Actions(_)) | None => return,
        };
        let aside = aside.map(|aside| cut_end(app, &aside, inside.saturating_sub(columns(app, heading) + 1)));
        self.question.heading.set_text(cut_end(app, heading, inside));
        self.question.aside.set_text(aside.unwrap_or_default());
        self.question.answers.set_text(self.named.row(app, keys, width));
        let mut left = height.saturating_sub(1 + self.named.rows());
        let machines = match self.asking {
            Some(ListPrompt::Machine(at)) => Some(self.machine_choices(at)),
            _ => None,
        };
        self.question.choices.visible(machines.is_some());
        if let Some((machines, place)) = machines {
            let named = machines.iter().enumerate().map(|(row, machine)| {
                let name = self
                    .machines
                    .paired_name(*machine)
                    .map_or_else(|| "This machine".to_owned(), |name| one_line(app, &name));
                ChooserLine::Choice { name, description: String::new(), chosen: false, on_cursor: row == place }
            });
            let lines: Vec<ChooserLine> = named.collect();
            self.question.asked.to_first();
            draw_choices(
                app,
                &self.question.choices,
                &lines,
                &self.question.asked,
                lines.len().min(left),
                inside,
                &theme,
            );
        }
        let types = self.types();
        self.question.typing.visible(types);
        left = left.saturating_sub(usize::from(types));
        let said = self.said.as_ref();
        let refusal = said.map_or_else(Vec::new, |said| wrapped_within(app, &said.text, inside, left));
        left -= refusal.len();
        let refusing = said.is_none_or(|said| said.refusing);
        self.question.refusal.fg(if refusing { theme.error } else { theme.muted }).visible(!refusal.is_empty());
        self.question.refusal.set_text(refusal.join("\n"));
        let Some(ListPrompt::Folder(browser)) = &self.asking else { return };
        let lines = crate::browse::lines(app, browser.lines(&self.question.input.value()));
        let rows = lines.len().min(left.saturating_sub(1));
        draw_choices(app, &self.question.folders, &lines, &self.question.asked, rows, inside, &theme);
        self.question.folders.visible(rows > 0);
    }
}
