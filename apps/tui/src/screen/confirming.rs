//! What the screen asks before something goes that cannot be brought back, in a dialog box over everything, as T3 Code
//! asks in its confirm dialog. It takes every key and click until it is answered, and nothing under it is typed or
//! pasted into meanwhile.

use super::*;
use crate::confirm::Confirm;
use crate::feature::Confirmation;
use crate::fit::wrapped;

pub(super) struct Confirming {
    popup: dialog::Layer,
    question: Text,
    says: Text,
    answers: Text,
    named: KeysLine,
    asked: Option<Asked>,
}

struct Asked {
    confirmation: Confirmation,
    decision: Decision,
    /// It gets the keyboard back once the question is answered.
    had_keyboard: Option<AnyWidget>,
}

/// What going on does.
enum Decision {
    /// What the feature asked, which hears of it.
    Feature(Instance),
    /// The pane shows the second in place of the first, a terminal, whose shell ends.
    Replace(Companion, Companion),
    Quit,
}

impl Confirming {
    pub(super) fn new(app: &App, named: KeysLine, clicks: &Clicks) -> Self {
        let popup = dialog::Layer::new(app, clicks, dialog::QUESTION);
        let question = Text::new(app, "").wrap(WrapMode::None);
        let says = Text::new(app, "").padding_x(1).margin_edge(Edge::Bottom, 1).wrap(WrapMode::None);
        let answers = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&answers);
        let heading = View::new(app).padding_x(1).margin_edge(Edge::Bottom, 1).child(&question.bold());
        popup.add(&View::new(app).column().child(&heading).child(&says).child(&answers));
        app.root().add(&popup.view);
        Self { popup, question, says, answers, named, asked: None }
    }

    pub(super) fn asks(&self) -> bool {
        self.asked.is_some()
    }

    /// Unanswered, as what it asked about is gone.
    pub(super) fn withdraw(&mut self) {
        self.asked = None;
        self.popup.show(false);
    }

    /// Whether the user goes on, with what was asked, once they have decided.
    fn key(&mut self, key: &KeyEvent) -> Option<(bool, Asked)> {
        let answer = self.asked.as_mut()?.confirmation.choice.key(key)?;
        let asked = self.asked.take()?;
        self.popup.show(false);
        Some((answer != 0, asked))
    }

    /// Where the buttons do not show whole, only escape answers, which backs out.
    pub(super) fn draw(&self, app: &App) {
        let Some(Asked { confirmation, .. }) = &self.asked else { return };
        let (theme, (width, height)) = (app.theme(), app.size());
        self.popup.fit(app, width, height, dialog::Placement::Center);
        let room = self.popup.room();
        // Less the column either side of what a dialog says.
        let (width, inside) = (usize::from(room.width()), usize::from(room.width().saturating_sub(2)));
        let question = wrapped(app, &confirmation.question, inside);
        let says = if confirmation.says.is_empty() { Vec::new() } else { wrapped(app, confirmation.says, inside) };
        // The room leaves out the clear row under the question and the one over the keys. The choice counts the second
        // with its own rows, and what the question says has one under it too.
        let above = question.len() + if says.is_empty() { 0 } else { says.len() + 1 };
        let rows = (usize::from(room.height()) + 1).saturating_sub(above);
        self.question.fg(theme.foreground).set_text(question.join("\n"));
        self.says.fg(theme.muted).visible(!says.is_empty()).set_text(says.join("\n"));
        self.answers.fg(theme.muted).set_text(confirmation.choice.draw(app, &self.named, width, rows));
        self.popup.show(true);
    }
}

impl Screen {
    fn confirm(&mut self, app: &App, confirmation: Confirmation, decision: Decision) {
        self.guide.dismiss(app);
        self.controls.dismiss();
        self.confirming.asked = Some(Asked { confirmation, decision, had_keyboard: app.focused() });
        self.confirming.draw(app);
        app.blur();
    }

    pub(super) fn confirm_for(&mut self, app: &App, by: &Instance, confirmation: Confirmation) {
        self.confirm(app, confirmation, Decision::Feature(by.clone()));
    }

    pub(super) fn confirm_replace(&mut self, app: &App, old: Companion, new: Companion) {
        let question = format!("End {} and discard its history?", Pane::Companion(old).name());
        let choice = Confirm::new("Cancel", "End terminal");
        self.confirm(app, Confirmation { question, says: "", choice }, Decision::Replace(old, new));
    }

    pub(super) fn confirm_quit(&mut self, app: &App) {
        if self.controls.drag.is_some() {
            self.cancel_drag(app);
        }
        let question = lithium_client::confirm::QUIT.to_owned();
        let [keep, discard] = lithium_client::confirm::QUIT_CHOICES;
        let choice = Confirm::new(keep, discard);
        self.confirm(app, Confirmation { question, says: "", choice }, Decision::Quit);
    }

    pub(super) fn confirming_key(&mut self, app: &App, key: &KeyEvent) {
        let Some((goes_on, asked)) = self.confirming.key(key) else { return self.confirming.draw(app) };
        match asked.had_keyboard {
            Some(had) => app.focus(&had),
            None if !self.stack().covered() => self.give_keys(app),
            None => {}
        }
        if !goes_on {
            return;
        }
        match asked.decision {
            Decision::Feature(by) => _ = self.act_in(app, &by, |feature, cx| feature.confirmed(app, cx)),
            Decision::Replace(old, new) => self.replace_view(app, old, new, true),
            Decision::Quit => app.quit(),
        }
    }

    /// The key a click presses: a button's, one the keys line names, or escape off the dialog. Nothing under the
    /// question is clicked.
    pub(super) fn overlay_click(&mut self, event: &MouseEvent) -> Option<KeyEvent> {
        let on = self.clicks.under(event);
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => self.pressed = Some((MouseButton::Left, on, (event.x, event.y))),
            MouseEventKind::Up(MouseButton::Left) => {
                let (_, pressed, _) = self.pressed.take()?;
                if let Some(Click::Key(key)) = on.filter(|on| pressed.as_ref() == Some(on)) {
                    return Some(key);
                }
            }
            _ => {}
        }
        None
    }
}
