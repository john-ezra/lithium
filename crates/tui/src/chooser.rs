//! The chooser, which ctrl+p shows in place of the thread: the models the thread's agent lists, the four permission
//! modes, and Plan, which overrides the mode while it is on, as T3 Code's composer offers them. Choosing changes what
//! the interface holds for the thread and goes back to it; the choice goes to the daemon with the next message.

use crate::fit::{columns, cut_end, fitted, one_line, shown_reason, wrapped};
use nullcode_protocol::{Model, ModelList, RuntimeMode, Selection};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

/// What the user chose in the chooser.
#[derive(Debug, PartialEq, Eq)]
pub enum Chose {
    /// Back to the thread.
    Back,
    /// Back to the thread, to run on this from its next message.
    Took(Selection),
}

/// A mode's name, as T3 Code names it.
pub fn mode_name(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "Supervised",
        RuntimeMode::AutoAcceptEdits => "Auto-accept edits",
        RuntimeMode::Auto => "Auto",
        RuntimeMode::FullAccess => "Full access",
    }
}

/// What a mode does, as T3 Code says.
fn mode_description(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "Ask before commands and file changes.",
        RuntimeMode::AutoAcceptEdits => "Auto-approve edits, ask before other actions.",
        RuntimeMode::Auto => "Supported providers approve routine actions; others still ask.",
        RuntimeMode::FullAccess => "Allow commands and edits without prompts.",
    }
}

/// What Plan is called, and what it does.
pub const PLAN: &str = "Plan";
const PLAN_DESCRIPTION: &str = "Propose a plan before changing anything.";

/// One of the chooser's choices.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Choice {
    Model(Model),
    Mode(RuntimeMode),
    Plan,
}

/// A line of the chooser.
enum Line {
    Heading(&'static str),
    Said(String),
    Choice(Choice),
}

/// The keys that work in the chooser, the most important first.
const KEYS: &[&str] = &["enter choose", "esc back", "↑↓ move", "ctrl+c quit"];

/// The columns before a choice's name: the cursor's mark and the mark of what is chosen.
const MARKS: usize = 4;

pub struct Chooser {
    pub view: View,
    title: Text,
    rows: View,
    keys: Text,
    /// What the thread is to run on, as the interface holds it.
    selection: Selection,
    /// The models the agent lists, once the daemon has said.
    models: Option<ModelList>,
    cursor: Choice,
    /// The first of the chooser's lines shown.
    top: usize,
    theme: Theme,
}

impl Chooser {
    /// A chooser, hidden.
    pub fn new(app: &App) -> Self {
        let theme = app.theme();
        let title = Text::new(app, "").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
        let bar = View::new(app).row().padding_x(1).bg(theme.highlight_bg).child(&title);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let keys = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&rows).child(&keys);
        view.visible(false);
        let cursor = Choice::Mode(RuntimeMode::default());
        Self { view, title, rows, keys, selection: Selection::default(), models: None, cursor, top: 0, theme }
    }

    /// Shows the chooser on `selection`, what the thread is to run on, with the models yet to be listed.
    pub fn show(&mut self, app: &App, selection: Selection) {
        (self.cursor, self.top, self.models) = (Choice::Mode(selection.mode), 0, None);
        self.selection = selection;
        self.view.visible(true);
        self.draw(app);
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Takes `models` as what the agent lists.
    pub fn listed(&mut self, app: &App, models: ModelList) {
        self.models = Some(models);
        self.draw(app);
    }

    /// Acts on `key`, and says what the user chose by it, if anything.
    pub fn key(&mut self, app: &App, key: &KeyEvent) -> Option<Chose> {
        let choices = self.choices();
        let at = choices.iter().position(|choice| *choice == self.cursor).unwrap_or(0);
        let by: isize = match () {
            () if key.matches("escape") || key.matches("ctrl+p") => return Some(Chose::Back),
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () if key.matches("enter") => return Some(Chose::Took(self.taking(&self.cursor))),
            () => return None,
        };
        self.cursor = choices[at.saturating_add_signed(by).min(choices.len() - 1)].clone();
        self.draw(app);
        None
    }

    /// What the thread is to run on once `choice` is taken.
    fn taking(&self, choice: &Choice) -> Selection {
        let mut selection = self.selection.clone();
        match choice {
            Choice::Model(model) => selection.model = Some(model.clone()),
            Choice::Mode(mode) => selection.mode = *mode,
            Choice::Plan => selection.plan = !selection.plan,
        }
        selection
    }

    /// The models listed.
    fn listed_models(&self) -> &[Model] {
        match &self.models {
            Some(ModelList::Listed { models }) => models,
            _ => &[],
        }
    }

    /// The choices, in the order of the chooser's lines.
    fn choices(&self) -> Vec<Choice> {
        let models = self.listed_models().iter().cloned().map(Choice::Model);
        models.chain(RuntimeMode::ALL.map(Choice::Mode)).chain([Choice::Plan]).collect()
    }

    /// The chooser's lines, what it says in place of the models wrapped to `inside` columns.
    fn lines(&self, app: &App, inside: usize) -> Vec<Line> {
        let said = match &self.models {
            None => Some("Asking the agent which models it offers.".to_owned()),
            Some(ModelList::Unavailable { reason }) => Some(shown_reason(app, reason)),
            Some(ModelList::Listed { models }) => models.is_empty().then(|| "The agent lists none.".to_owned()),
        };
        let mut lines = vec![Line::Heading("Model")];
        lines.extend(said.iter().flat_map(|said| wrapped(app, said, inside)).map(Line::Said));
        lines.extend(self.listed_models().iter().map(|model| Line::Choice(Choice::Model(model.clone()))));
        lines.push(Line::Heading("Permission mode"));
        lines.extend(RuntimeMode::ALL.map(|mode| Line::Choice(Choice::Mode(mode))));
        lines.extend([Line::Heading(PLAN), Line::Choice(Choice::Plan)]);
        lines
    }

    /// Draws the chooser as it stands, from the line that keeps the cursor in view.
    pub fn draw(&mut self, app: &App) {
        let (width, height) = app.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title.set_text(cut_end(app, "Model and permission mode", inside));
        self.keys.set_text(fitted(app, KEYS, usize::from(width)));
        let room = usize::from(height).saturating_sub(2);
        let lines = self.lines(app, inside);
        if let Some(at) = lines.iter().position(|line| matches!(line, Line::Choice(choice) if *choice == self.cursor)) {
            // A heading directly above the choice comes into view with it.
            let from = if at > 0 && matches!(lines[at - 1], Line::Heading(_)) { at - 1 } else { at };
            self.top = self.top.min(from).max((at + 1).saturating_sub(room));
        }
        self.top = self.top.min(lines.len().saturating_sub(room));
        let named = |choice: &Choice| match choice {
            Choice::Model(model) => (one_line(app, &model.name), one_line(app, &model.description)),
            Choice::Mode(mode) => (mode_name(*mode).to_owned(), mode_description(*mode).to_owned()),
            Choice::Plan => (PLAN.to_owned(), PLAN_DESCRIPTION.to_owned()),
        };
        // The names line up, as wide as the widest, so that their descriptions do too.
        let widest = lines.iter().filter_map(|line| match line {
            Line::Choice(choice) => Some(columns(app, &named(choice).0)),
            _ => None,
        });
        let widest = widest.max().unwrap_or(0).min(inside.saturating_sub(MARKS));
        self.rows.clear();
        for line in lines.iter().skip(self.top).take(room) {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            match line {
                Line::Heading(heading) => {
                    view.add(&Text::new(app, *heading).bold().wrap(WrapMode::None));
                }
                Line::Said(said) => {
                    view.add(&Text::new(app, said.as_str()).fg(self.theme.muted).wrap(WrapMode::None));
                }
                Line::Choice(choice) => {
                    let on_cursor = *choice == self.cursor;
                    if on_cursor {
                        view.bg(self.theme.surface);
                    }
                    let chosen = match choice {
                        Choice::Model(model) => {
                            self.selection.model.as_ref().is_some_and(|chosen| chosen.id == model.id)
                        }
                        Choice::Mode(mode) => self.selection.mode == *mode,
                        Choice::Plan => self.selection.plan,
                    };
                    let marks = format!("{}{}", if on_cursor { "› " } else { "  " }, if chosen { "● " } else { "  " });
                    let (name, description) = named(choice);
                    let beside = inside.saturating_sub(MARKS + widest + 2);
                    let name = Text::new(app, cut_end(app, &name, widest)).width(widest as u16).wrap(WrapMode::None);
                    view.add(&Text::new(app, marks).shrink(0.0).wrap(WrapMode::None)).add(&name);
                    if !description.is_empty() && beside > 0 {
                        let description = format!("  {}", cut_end(app, &description, beside));
                        view.add(&Text::new(app, description).fg(self.theme.muted).wrap(WrapMode::None));
                    }
                }
            }
            self.rows.add(&view);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::Start;
    use crate::testing::*;
    use nullcode_protocol::{ClientMessage, DaemonMessage, ItemId, Setting, Settings, Thread, ThreadEvent};
    use opentui::testing::TestApp;

    fn model(id: &str) -> Model {
        Model { id: id.to_owned(), name: id.to_owned(), description: "The same reply.".to_owned() }
    }

    /// What the row under the bar of `frame` says on its left, of what the thread runs on.
    fn runs_on(frame: &str) -> String {
        let row = frame.lines().nth(1).unwrap_or_default();
        row.trim().split("  ").next().unwrap_or_default().to_owned()
    }

    /// Has the chooser choose the mode named `mode`, among the models the test agent lists.
    fn choose(app: &TestApp, mode: &str) {
        app.press("ctrl+p");
        let models = ModelList::Listed { models: vec![model("first"), model("second")] };
        app.proxy().send(DaemonMessage::Models { agent: "test".to_owned(), models }).unwrap();
        for _ in 0..10 {
            let frame = settled(app);
            if frame.lines().any(|line| line.contains("› ") && line.contains(mode)) {
                break;
            }
            app.press("up");
        }
        app.press("enter");
    }

    /// What each message `sent` was sent to run on, in order.
    fn carried(sent: &[ClientMessage]) -> Vec<Option<Selection>> {
        let carried = |sent: &ClientMessage| match sent {
            ClientMessage::Send { selection, .. } => Some(selection.clone()),
            _ => None,
        };
        sent.iter().filter_map(carried).collect()
    }

    /// A choice made here goes with the messages sent until the daemon takes one, and then what the thread holds is
    /// what the row says and what a message runs on, as another interface may have chosen otherwise since.
    #[test]
    fn once_the_daemon_takes_a_choice_the_row_and_the_next_message_follow_what_it_holds() {
        let full = Selection::default();
        let (app, sent) = showing(80, 20, Thread { selection: Some(full.clone()), ..earlier() });
        let supervised = Selection { mode: RuntimeMode::ApprovalRequired, ..Selection::default() };
        choose(&app, mode_name(supervised.mode));
        app.type_text("First");
        app.press("enter");
        settled(&app);
        let Some(ClientMessage::Send { send_id, .. }) = sent.borrow().last().cloned() else { panic!("not sent") };
        let (item, selection) = (ItemId(2), Some(supervised.clone()));
        for taken in [
            ThreadEvent::MessageWaiting {
                item,
                text: "First".to_owned(),
                send_id: Some(send_id),
                selection,
                attachments: Vec::new(),
            },
            ThreadEvent::TurnStarted { message: item },
            ThreadEvent::Selected { selection: supervised.clone() },
            // Another interface's message, handed over since.
            ThreadEvent::Selected { selection: full.clone() },
        ] {
            app.proxy().send(event(taken)).unwrap();
        }
        let row = runs_on(&settled(&app));
        app.type_text("Second");
        app.press("enter");
        settled(&app);

        assert!(row.contains(mode_name(full.mode)), "{row}");
        let ran_on = carried(&sent.borrow()).pop().unwrap().unwrap_or(full);
        assert!(row.contains(mode_name(ran_on.mode)), "the row says {row:?} and the message ran on {ran_on:?}");
    }

    /// A choice made before a new thread's first message shows in the row under the bar at once, with no question
    /// before any mode, and the first message carries it, as any later one carries the choice in force.
    #[test]
    fn a_choice_made_before_a_new_threads_first_message_shows_in_the_row_and_goes_with_it() {
        let (app, sent) = starting(80, 20, Start::New { agent: None, folder: "/home/someone".to_owned() });
        let agents = vec!["test".to_owned()];
        app.proxy()
            .send(DaemonMessage::List { agents: agents.clone(), choosing: agents, threads: Vec::new() })
            .unwrap();
        settled(&app);

        let supervised = mode_name(RuntimeMode::ApprovalRequired);
        choose(&app, supervised);
        let row = runs_on(&settled(&app));
        app.type_text("Ask first");
        app.press("enter");
        let thread = Thread { selection: Some(Selection::default()), ..Thread::new(THREAD, "test", "/home/someone") };
        app.proxy().send(DaemonMessage::Opened { thread }).unwrap();
        settled(&app);

        assert!(row.contains(supervised), "{row}");
        let supervised = Selection { mode: RuntimeMode::ApprovalRequired, ..Selection::default() };
        assert_eq!(carried(&sent.borrow()), [Some(supervised)]);
    }

    /// A thread whose agent takes no choice yet says what its program reports it runs on, and no mode of Null Code's,
    /// and has no chooser.
    #[test]
    fn a_thread_whose_agent_takes_no_choice_shows_what_its_program_says_and_no_chooser() {
        let settings = Settings { model: Setting::new("gpt-5"), mode: Setting::new("on request") };
        let (app, sent) = showing(80, 20, Thread { settings, ..earlier() });

        app.press("ctrl+p");
        let frame = settled(&app);

        assert!(runs_on(&frame).contains("gpt-5"), "{frame}");
        assert!(!frame.contains("Full access") && !frame.contains("ctrl+p"), "{frame}");
        assert!(sent.borrow().is_empty(), "{:?}", sent.borrow());
    }
}
