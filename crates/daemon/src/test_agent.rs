use crate::agent::{Agent, FromUser, GoesOn, ItemInput, Lister, RewindFuture, Turn, TurnFuture, TurnStart};
use lithium_protocol::{
    AcceptedAnswers, Answer, Choice, ItemId, ItemKind, Model, ModelList, ModelOption, OptionValue, Question, Reply,
    Todo, TodoState,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

pub const REPLY: &str = "Hello from the **built-in test agent**. I answer every message with this same reply, \
streamed in pieces, so Lithium runs and can be tested without a provider.\n\n\
- The daemon sends the pieces, a few at a time, as changes to this item.\n\
- The interface appends each piece as it arrives.\n";

/// A message that opens with this has the agent pretend to work before it answers, so that what a conversation shows of
/// an agent's steps can be seen and tested without a provider. Nothing is run or changed.
const PRETEND: &str = "Pretend to work";

/// A message that opens with this has the agent pretend to run a command that does not end, until the user steers the
/// turn, whose message it then answers, or interrupts it. So a turn lasts for as long as it takes to be seen and acted on.
const KEEP_WORKING: &str = "Pretend to keep working";

/// A message that opens with this has the agent ask leave for a command, and with one of the next two ask a question, or
/// two together. It says what the user answered, and runs nothing.
const ASK_LEAVE: &str = "Pretend to ask leave";
const ASK_A_QUESTION: &str = "Pretend to ask a question";
const ASK_QUESTIONS: &str = "Pretend to ask questions";

/// What it answers once it has pretended to work.
const WORKED: &str = "I pretended to work: **nothing was run or changed**.\n\n\
## What each step stood for\n\n\
| Step | Stands for | Seconds |\n\
| :--- | :--- | ---: |\n\
| `cargo test` | a command | 1 |\n\
| `src/lib.rs` | a file changed | 2 |\n\n\
The change would read:\n\n\
```rust\n\
pub fn greet(name: &str) -> String {\n    format!(\"Hello, {name}. This line is longer than a phone is wide.\")\n}\n\
```\n\n\
1. A list keeps its numbers.\n\
2. A [link](https://lithium.space) leads out of the app.\n";

/// Its models and its choice of effort change nothing; they let choosing be tried without a provider.
pub struct TestAgent {
    piece_delay: Duration,
}

impl TestAgent {
    pub fn new(piece_delay: Duration) -> Self {
        Self { piece_delay }
    }

    pub fn lister() -> Lister {
        let model = |id: &str| Model {
            id: id.to_owned(),
            name: id.to_owned(),
            description: "The same reply.".to_owned(),
            project: None,
        };
        let value = |id: &str, label: &str, default| OptionValue {
            id: id.to_owned(),
            label: label.to_owned(),
            description: String::new(),
            default,
        };
        let values = vec![value("default", "Default", true), value("low", "Low", false), value("high", "High", false)];
        let effort = ModelOption { id: "effort".to_owned(), label: "Reasoning".to_owned(), values };
        Arc::new(move || {
            let models = vec![model("first"), model("second")];
            let options = BTreeMap::from([("first".to_owned(), vec![effort.clone()])]);
            Box::pin(std::future::ready(ModelList::Listed {
                models,
                options,
                default: None,
                resolved: BTreeMap::new(),
            }))
        })
    }
}

impl TestAgent {
    /// A step of each kind, one after another. False where the user interrupted it.
    async fn pretend(&self, turn: &mut Turn) -> bool {
        let todo = |text: &str, state| Todo { text: text.to_owned(), state };
        let thought = turn.start_item(ItemKind::Thinking, "**Planning the change**\n\nThe tests come first.");
        if !self.works(turn).await {
            return false;
        }
        turn.complete(thought);
        turn.todos(vec![todo("Run the tests", TodoState::InProgress), todo("Change the file", TodoState::Pending)]);
        let steps = [
            ("cargo test", ItemInput::Command("cargo test".to_owned()), "test result: ok. 12 passed; 0 failed"),
            ("Read src/lib.rs", ItemInput::Tool(r#"{"path":"src/lib.rs"}"#.to_owned()), "pub fn greet() {}"),
            ("Edit src/lib.rs", ItemInput::Edit(vec!["src/lib.rs".to_owned()]), "Changed 1 line"),
        ];
        for (text, given, gave) in steps {
            let call = turn.start_item(ItemKind::ToolCall, text);
            turn.give_input(&call, given).await;
            if !self.works(turn).await {
                return false;
            }
            _ = turn.attach(&call, "text/plain", gave.as_bytes().to_vec()).await;
            turn.complete(call);
        }
        turn.todos(vec![todo("Run the tests", TodoState::Done), todo("Change the file", TodoState::Done)]);
        true
    }

    /// A command that runs until a message steers the turn, which the agent then has. False where the user interrupted it.
    async fn keep_working(turn: &mut Turn) -> bool {
        let call = turn.start_item(ItemKind::ToolCall, "cargo test --workspace");
        turn.give_input(&call, ItemInput::Command("cargo test --workspace".to_owned())).await;
        loop {
            match turn.from_user().await {
                FromUser::Interrupt => return false,
                FromUser::Steer(message) if turn.steer(message).is_some() => {
                    turn.steered(message);
                    turn.complete(call);
                    return true;
                }
                _ => {}
            }
        }
    }

    /// What the user answered to a command it asks leave for. `None` where they interrupted it.
    async fn ask_leave(turn: &mut Turn) -> Option<String> {
        let command = "cargo clean --release";
        let call = turn.start_item(ItemKind::ToolCall, command);
        turn.give_input(&call, ItemInput::Command(command.to_owned())).await;
        let takes = AcceptedAnswers { session: true, words: true };
        let asked = turn.ask(&format!("Run {command}"), Some(&call), Some(command), takes).await;
        let answer = loop {
            match turn.from_user().await {
                FromUser::Interrupt => return None,
                FromUser::Answer { request, answer } if request == asked.id() => break answer,
                _ => {}
            }
        };
        match answer {
            Answer::Allow | Answer::AllowForSession => turn.complete(call),
            Answer::Deny | Answer::DenyWith(_) => turn.fail(call),
        }
        Some(match answer {
            Answer::Allow => "You allowed it once.".to_owned(),
            Answer::AllowForSession => "You allowed it for the session.".to_owned(),
            Answer::Deny => "You denied it.".to_owned(),
            Answer::DenyWith(words) => format!("You denied it: {words}"),
        })
    }

    /// What the user answered to its questions. `None` where they interrupted it.
    async fn ask_questions(turn: &mut Turn, mut questions: Vec<Question>, count: usize) -> Option<String> {
        questions.truncate(count);
        let asked = turn.ask_questions(questions.clone());
        let replies = loop {
            match turn.from_user().await {
                FromUser::Interrupt => return None,
                FromUser::Reply { questions, replies } if questions == asked.id() => break replies,
                _ => {}
            }
        };
        let said = questions.iter().zip(replies).map(|(question, reply)| match reply {
            Reply::Chose(chosen) => {
                let labels = chosen.iter().filter_map(|&choice| question.choices.get(choice as usize));
                labels.map(|choice| choice.label.as_str()).collect::<Vec<_>>().join(" and ")
            }
            Reply::Wrote(words) => words,
        });
        Some(format!("You answered: {}.", said.collect::<Vec<_>>().join("; ")))
    }

    /// As long as a step takes. False where the user interrupted it.
    async fn works(&self, turn: &mut Turn) -> bool {
        let step = tokio::time::sleep(self.piece_delay * 15);
        tokio::pin!(step);
        loop {
            tokio::select! {
                () = &mut step => return true,
                action = turn.from_user() => if let FromUser::Interrupt = action { return false },
            }
        }
    }
}

/// One that takes a single choice, and one that takes several.
fn questions() -> Vec<Question> {
    let choice =
        |label: &str, description: &str| Choice { label: label.to_owned(), description: description.to_owned() };
    vec![
        Question {
            header: "Greeting".to_owned(),
            text: "Which greeting should the page open with?".to_owned(),
            choices: vec![choice("Hello", "Short, and the same all day."), choice("Good morning", "Right until noon.")],
            several: false,
        },
        Question {
            header: "Languages".to_owned(),
            text: "Which languages should it come in?".to_owned(),
            choices: vec![choice("English", ""), choice("French", ""), choice("Japanese", "Needs another typeface.")],
            several: true,
        },
    ]
}

impl Default for TestAgent {
    fn default() -> Self {
        Self::new(Duration::from_millis(40))
    }
}

impl Agent for TestAgent {
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            turn.handing_over()?;
            let opens_with = |words| matches!(start, TurnStart::Message(message) if message.starts_with(words));
            let pretends = opens_with(PRETEND);
            if pretends && !self.pretend(turn).await {
                return Ok(());
            }
            if opens_with(ASK_LEAVE) || opens_with(ASK_A_QUESTION) || opens_with(ASK_QUESTIONS) {
                let answered = match () {
                    () if opens_with(ASK_LEAVE) => Self::ask_leave(turn).await,
                    () => Self::ask_questions(turn, questions(), if opens_with(ASK_QUESTIONS) { 2 } else { 1 }).await,
                };
                if let Some(answered) = answered {
                    turn.say(ItemKind::AssistantText, &answered);
                }
                return Ok(());
            }
            if opens_with(KEEP_WORKING) && !Self::keep_working(turn).await {
                return Ok(());
            }
            let mut reply = turn.start_item(ItemKind::AssistantText, "");
            let mut pieces = if pretends { WORKED } else { REPLY }.split_inclusive(' ');
            let mut piece = pieces.next();
            while let Some(next) = piece {
                tokio::select! {
                    () = tokio::time::sleep(self.piece_delay) => {
                        turn.append(&reply, next);
                        piece = pieces.next();
                    }
                    action = turn.from_user() => match action {
                        FromUser::Interrupt => return Ok(()),
                        FromUser::Steer(message) | FromUser::Notice(message) if turn.steer(message).is_some() => {
                            turn.steered(message);
                            let answering = turn.start_item(ItemKind::AssistantText, "");
                            turn.complete(std::mem::replace(&mut reply, answering));
                            pieces = REPLY.split_inclusive(' ');
                            piece = pieces.next();
                        }
                        _ => {}
                    },
                }
            }
            turn.complete(reply);
            Ok(())
        })
    }

    /// It keeps nothing of the conversation, so any turn is one it can go back to.
    fn rewinds(&self) -> bool {
        true
    }

    fn rewind(&mut self, _to: ItemId, _kept: usize) -> RewindFuture<'_> {
        Box::pin(std::future::ready(Ok(GoesOn::InPlace)))
    }
}
