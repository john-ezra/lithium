//! Only the mask reaches a widget. In particular, the editor's undo, selection and clipboard never see a value.

use crate::click::{PointerAction, RowClick};
use crate::confirm::Confirm;
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::Feature;
use crate::fit::{cut_end, one_line, pre_wrapped, printable};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use lithium_client::data::{SecretValue, SendId, Thread};
use lithium_client::machine::ThreadAt;
use opentui::input::{KeyCode, KeyEvent, KeyEventKind, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct SecretInput {
    value: String,
    invalid: bool,
}

impl SecretInput {
    pub(crate) fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    pub(crate) fn issue(&self) -> Option<&'static str> {
        self.invalid.then_some("Paste a single line without control characters.")
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn take(&mut self) -> SecretValue {
        SecretValue(std::mem::take(self).value)
    }

    pub(crate) fn key(&mut self, key: &KeyEvent) {
        if key.matches("ctrl+u") {
            self.clear();
            return;
        }
        match key.code {
            KeyCode::Backspace => {
                self.value.pop();
            }
            KeyCode::Char(c)
                if !c.is_control()
                    && !key.modifiers.contains(Modifiers::CTRL)
                    && !key.modifiers.contains(Modifiers::ALT) =>
            {
                self.value.push(c);
            }
            _ => return,
        }
        self.invalid = false;
    }

    pub(crate) fn paste(&mut self, text: &str) {
        let text = text.strip_suffix('\n').unwrap_or(text);
        let text = text.strip_suffix('\r').unwrap_or(text);
        self.invalid = text.contains(char::is_control);
        if self.invalid {
            self.value.clear();
        } else {
            self.value.push_str(text);
        }
    }

    pub(crate) fn masked(&self, width: usize) -> String {
        "•".repeat(self.value.chars().take(width).count())
    }
}

pub(crate) struct PrivateDialog {
    view: View,
    title: Text,
    position: Text,
    details: Text,
    field: Text,
    keys: Text,
    named: KeysLine,
    room: Room,
    target: Option<(ThreadAt, SendId)>,
    input: SecretInput,
    choice: Confirm,
    accepts_secret: bool,
    lines: Vec<String>,
    wrapped_at: usize,
    offset: usize,
    rows: usize,
}

impl PrivateDialog {
    pub(crate) fn new(app: &App, room: &Room, named: KeysLine) -> Self {
        let line = || Text::new(app, "").wrap(WrapMode::None);
        let (title, position, details, field, keys) = (line(), line(), line(), line(), line());
        let body = View::new(app).column().padding_x(1).child(&details).child(&field.margin_edge(Edge::Top, 1));
        let view = dialog::content(app, &title, Some(&position), &body, &keys);
        named.clicked_in(&keys);
        Self {
            view,
            title,
            position,
            details,
            field,
            keys,
            named,
            room: room.clone(),
            target: None,
            input: SecretInput::default(),
            choice: Confirm::new("Decline", "Approve"),
            accepts_secret: false,
            lines: Vec::new(),
            wrapped_at: 0,
            offset: 0,
            rows: 0,
        }
    }

    pub(crate) fn open(&mut self, thread: ThreadAt, id: SendId) -> DialogOutcome {
        self.target = Some((thread, id));
        self.lines.clear();
        self.input.clear();
        self.choice.reset();
        self.accepts_secret = false;
        self.offset = 0;
        self.view.visible(true);
        DialogOutcome::Took
    }

    fn current(&self, around: &dyn DialogSurroundings) -> Option<Arc<Thread>> {
        let (at, id) = self.target?;
        let model = around.model();
        let thread = model.thread(at)?;
        (model.up(at.machine) && model.follows(at) && thread.private_request.as_ref()?.id == id).then_some(thread)
    }
}

impl Feature for PrivateDialog {}

impl Dialog for PrivateDialog {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the private request", self.named.all())
    }

    fn has_input(&self) -> bool {
        !self.input.is_empty()
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn hide(&mut self) {
        self.view.visible(false);
        self.input.clear();
        self.target = None;
        self.lines.clear();
        self.accepts_secret = false;
    }

    fn point(&mut self, _: &App, _: RowClick) -> Option<PointerAction> {
        None
    }

    fn paste(&mut self, _: &App, text: &str) -> DialogOutcome {
        if self.accepts_secret {
            self.input.paste(text);
        }
        DialogOutcome::Took
    }

    fn key(&mut self, _: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let Some((at, id)) = self.target else { return DialogOutcome::Close };
        let current = self.current(around);
        let decline = key.kind == KeyEventKind::Press && key.matches("escape");
        let Some(request) = current.as_ref().and_then(|t| t.private_request.as_ref()) else {
            return if decline { DialogOutcome::Close } else { DialogOutcome::Took };
        };
        let secret = request.prompt.secret;
        let answer = if !secret {
            self.choice.key(key).map(|choice| choice == 1)
        } else if decline {
            Some(false)
        } else {
            (key.kind == KeyEventKind::Press && key.matches("enter") && !self.input.is_empty()).then_some(true)
        };
        if let Some(approve) = answer {
            let value = approve.then(|| self.input.take());
            if around.daemons().reply_privately(at, id, value).is_err() {
                around.note("The connection closed before the reply could be sent.".to_owned());
            }
            return DialogOutcome::Close;
        }
        match key.code {
            KeyCode::Up if secret => self.offset = self.offset.saturating_sub(1),
            KeyCode::Down if secret => self.offset += 1,
            KeyCode::PageUp => self.offset = self.offset.saturating_sub(self.rows),
            KeyCode::PageDown => self.offset += self.rows,
            _ if secret => self.input.key(key),
            _ => {}
        }
        DialogOutcome::Took
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.position), &self.keys);
        let (width, height) = self.room.size();
        let (width, height) = (usize::from(width), usize::from(height));
        let inside = width.saturating_sub(2);
        let current = self.current(around);
        let Some(request) = current.as_ref().and_then(|t| t.private_request.as_ref()) else {
            // Stay modal while the user may still be typing, even if another client has answered.
            self.input.clear();
            self.choice.reset();
            self.accepts_secret = false;
            self.title.set_text("Private request");
            self.details.set_text("This request has ended or the machine is offline.").fg(theme.muted);
            self.position.set_text("");
            self.field.visible(false);
            self.keys.set_text(self.named.row(app, vec![Hint::own("esc", "close")], width));
            return;
        };
        let prompt = &request.prompt;
        self.accepts_secret = prompt.secret;
        if self.lines.is_empty() || self.wrapped_at != inside {
            self.lines =
                printable(&prompt.description).split('\n').flat_map(|line| pre_wrapped(app, line, inside)).collect();
            self.wrapped_at = inside;
        }
        let lines = &self.lines;
        let rows = height.saturating_sub(1 + if prompt.secret { 2 } else { 0 });
        if prompt.secret {
            let mut hints = vec![Hint::own("enter", "save"), Hint::own("esc", "decline")];
            self.keys.set_text(self.named.row(app, hints.clone(), width));
            if lines.len() > rows.saturating_sub(self.named.rows()) {
                hints.push(Hint::own("↑↓", "scroll"));
                self.keys.set_text(self.named.row(app, hints, width));
            }
        } else {
            self.keys.set_text(self.choice.draw(app, &self.named, width, rows.saturating_sub(1)));
        }
        self.rows = rows.saturating_sub(self.named.rows()).max(1);
        let mut position = String::new();
        if lines.len() > self.rows {
            self.offset = self.offset.min(lines.len() - self.rows);
            let scroll = if prompt.secret { "" } else { "PgUp/PgDn · " };
            position = format!("{scroll}{}–{} of {}", self.offset + 1, self.offset + self.rows, lines.len());
        } else {
            self.offset = 0;
        }
        let room = inside.saturating_sub(position.chars().count() + 1);
        let mut title = one_line(app, &prompt.title);
        if let Some((at, _)) = self.target
            && let Some(machine) = around.machine_named(app, at.machine)
        {
            title = format!("{machine} · {title}");
        }
        self.title.set_text(cut_end(app, &title, room));
        self.position.set_text(position);
        self.details
            .set_text(lines[self.offset..(self.offset + self.rows).min(lines.len())].join("\n"))
            .fg(theme.muted);
        self.field.visible(prompt.secret);
        if prompt.secret {
            let (text, color) = match self.input.issue() {
                Some(why) => (cut_end(app, why, inside), theme.error),
                None if self.input.is_empty() => (cut_end(app, "› Paste or type the secret", inside), theme.muted),
                None => (format!("› {}", self.input.masked(inside.saturating_sub(2))), theme.foreground),
            };
            self.field.set_text(text).fg(color);
        }
    }
}
