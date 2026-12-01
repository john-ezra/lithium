//! Reads what Antigravity writes: its answers to the calls that open a session and end a turn, and what it tells of
//! a turn, its `session/update` notifications and its permission requests, which become the changes to the turn they
//! stand for. It depends on nothing but what it is given, so a recorded session replays exactly.
//!
//! The protocol's own types for these messages are strict: an update of a kind, or with a field, newer than the
//! version Lithium was built with would fail to read whole. So they are read here with types of this module's own,
//! which read only what Lithium uses and pass over the rest, a part at a time.

use super::attach::Prompts;
use super::subagents::{self, Launch};
use crate::agent::Given;
use lithium_protocol::{
    Command, Context, ItemKind, Model, ModelOption, OptionValue, Options, RuntimeMode, Selection, Setting, Settings,
};
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};

/// Names an item of the turn being translated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key(u64);

/// One change to the turn, in the order the messages call for them.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Start {
        key: Key,
        kind: ItemKind,
        text: String,
    },
    Append {
        key: Key,
        text: String,
    },
    /// What the tool call `key` was asked to do, whole, in place of what was said of it before.
    Input {
        key: Key,
        given: Given,
    },
    Complete {
        key: Key,
    },
    Fail {
        key: Key,
    },
    /// Content for the item, such as what a tool returned.
    Attach {
        key: Key,
        media_type: String,
        content: Vec<u8>,
    },
    /// Part of a message was passed over: where it was and how it failed, never what it held.
    Skipped(String),
    /// How full the session's context window is now, as T3 Code reads Antigravity's `usage_update`.
    Context(Context),
    /// The call `call` started subagents, as `launch` says, in place of showing as a call.
    Launched {
        call: String,
        launch: Launch,
    },
    /// The subagents the call `call` started failed, as `why` says, if Antigravity said.
    LaunchFailed {
        call: String,
        why: Option<String>,
    },
}

impl Step {
    /// Whether the step can only come in answer to the message the turn is for. How full the window is says nothing
    /// of which prompt Antigravity answers.
    pub(crate) fn answers(&self) -> bool {
        !matches!(self, Step::Skipped(_) | Step::Context(_))
    }
}

/// A permission request, as far as Lithium puts it to the user.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Asked {
    /// The request in one line.
    pub text: String,
    /// The input the tool would run with, field by field, or else [`UNSAID`].
    pub detail: String,
    /// The tool call the request is about, if the turn holds it.
    pub call: Option<Key>,
    /// What kind of call it is, as Antigravity says, such as `read` or `execute`, if it says.
    pub kind: Option<String>,
    /// Whether it is to call a tool of the daemon's own tool server.
    pub ours: bool,
    /// The options that allow the call once, allow it always, and reject it once, by their ids, if Antigravity offers
    /// them.
    pub allow_once: Option<String>,
    pub allow_always: Option<String>,
    pub reject_once: Option<String>,
}

/// The translation of one turn in the session `session`: feed it each update and request, in order.
pub(crate) struct Translator {
    session: String,
    /// The text or thinking streaming now, if any.
    streaming: Option<Shown>,
    /// The turn's tool calls, by Antigravity's id for each, kept until the turn ends, so that a request about one
    /// that has ended still shows what was known of it.
    calls: HashMap<String, Call>,
    /// The turn's calls that started subagents, by Antigravity's id for each, with whether they failed.
    launches: HashMap<String, bool>,
    keys: u64,
}

struct Call {
    key: Key,
    /// The call's title, input, kind, and the paths it is about, as Antigravity last gave them.
    title: String,
    input: Option<Input>,
    kind: Option<String>,
    paths: Vec<String>,
    /// What the call was last said to have been asked to do.
    given: Option<Given>,
    /// What the call has returned so far, which each update that carries content replaces.
    content: Vec<(String, Vec<u8>)>,
    ended: bool,
}

/// Text or thinking as far as it has streamed. It becomes an item only once it holds more than whitespace.
struct Shown {
    kind: ItemKind,
    text: String,
    item: Option<Key>,
}

/// What a call reads as when Antigravity gives it no title.
const UNTITLED: &str = "Tool call";

/// What a permission request shows in place of the input when Antigravity has said nothing of what the call would
/// run, in the request or in any update of the call.
pub(crate) const UNSAID: &str = "Antigravity has not said what this would run.";

impl Translator {
    pub(crate) fn new(session: &str) -> Self {
        Self { session: session.to_owned(), streaming: None, calls: HashMap::new(), launches: HashMap::new(), keys: 0 }
    }

    fn key(&mut self) -> Key {
        self.keys += 1;
        Key(self.keys)
    }

    /// The steps the parameters of a `session/update` notification call for.
    pub(crate) fn update(&mut self, params: Option<&RawValue>) -> Vec<Step> {
        let mut steps = Vec::new();
        let Some(Ok(params)) = params.map(|params| serde_json::from_str::<UpdateParams>(params.get())) else {
            steps.push(Step::Skipped("an update that is not of the expected shape".to_owned()));
            return steps;
        };
        if params.session_id != self.session {
            steps.push(Step::Skipped("an update for another session".to_owned()));
            return steps;
        }
        let update = match serde_json::from_str::<SessionUpdate>(params.update.get()) {
            Ok(update) => update,
            Err(_) => {
                steps.push(Step::Skipped("an update of a known kind that is not of the expected shape".to_owned()));
                return steps;
            }
        };
        match update {
            SessionUpdate::AgentMessageChunk { content } => self.chunk(ItemKind::AssistantText, content, &mut steps),
            SessionUpdate::AgentThoughtChunk { content } => self.chunk(ItemKind::Thinking, content, &mut steps),
            SessionUpdate::ToolCall(call) => {
                self.end_streaming(&mut steps);
                self.call(call, &mut steps);
            }
            SessionUpdate::ToolCallUpdate(call) => {
                if !self.calls.contains_key(&call.id) && !self.launches.contains_key(&call.id) {
                    self.end_streaming(&mut steps);
                }
                self.call(call, &mut steps);
            }
            SessionUpdate::Unknown => steps.push(Step::Skipped("an update of a kind Lithium does not know".to_owned())),
            // Each says something of the session that the conversation does not show.
            SessionUpdate::UserMessageChunk
            | SessionUpdate::Plan
            | SessionUpdate::AvailableCommandsUpdate
            | SessionUpdate::CurrentModeUpdate
            | SessionUpdate::ConfigOptionUpdate
            | SessionUpdate::SessionInfoUpdate => {}
            SessionUpdate::UsageUpdate { used, size } => {
                if let Some(used) = used {
                    steps.push(Step::Context(Context { used, size: size.filter(|size| *size > 0) }));
                }
            }
        }
        steps
    }

    fn chunk(&mut self, kind: ItemKind, content: Block, steps: &mut Vec<Step>) {
        let Block::Text { text } = content else {
            steps.push(Step::Skipped("a piece of a reply that is not text".to_owned()));
            return;
        };
        if self.streaming.as_ref().is_some_and(|shown| shown.kind != kind) {
            self.end_streaming(steps);
        }
        let shown = self.streaming.get_or_insert_with(|| Shown { kind, text: String::new(), item: None });
        if text.is_empty() {
            return;
        }
        shown.text.push_str(&text);
        match shown.item {
            Some(key) => steps.push(Step::Append { key, text }),
            None if !shown.text.trim().is_empty() => {
                self.keys += 1;
                let key = Key(self.keys);
                shown.item = Some(key);
                steps.push(Step::Start { key, kind, text: shown.text.clone() });
            }
            None => {}
        }
    }

    fn end_streaming(&mut self, steps: &mut Vec<Step>) {
        if let Some(Shown { item: Some(key), .. }) = self.streaming.take() {
            steps.push(Step::Complete { key });
        }
    }

    /// A call starts the first time Antigravity tells of it, and ends, with what it returned, once it says the call
    /// completed or failed. What a later update says of its title or input is still kept. A call that starts
    /// subagents, as the first update of it says, shows as them instead, which only its failure ends, as T3 Code reads
    /// it.
    fn call(&mut self, update: CallUpdate, steps: &mut Vec<Step>) {
        let failed = matches!(update.status, Some(Status::Failed));
        if let Some(ended) = self.launches.get_mut(&update.id) {
            if failed && !std::mem::replace(ended, true) {
                steps.push(Step::LaunchFailed { call: update.id, why: update.raw_output });
            }
            return;
        }
        if !self.calls.contains_key(&update.id) {
            let mcp = update.meta.as_ref().is_some_and(|meta| meta.is_mcp_tool_call == Some(true));
            let input = update.raw_input.as_ref().map(|input| input.json.as_str());
            let title = update.title.as_deref().unwrap_or("").trim();
            let launch = subagents::launch(title, update.kind.as_deref(), mcp, input, update.raw_output.as_deref());
            if let Some(launch) = launch {
                self.launches.insert(update.id.clone(), failed);
                steps.push(Step::Launched { call: update.id.clone(), launch });
                if failed {
                    steps.push(Step::LaunchFailed { call: update.id, why: update.raw_output });
                }
                return;
            }
        }
        let content = match update.content {
            Some(Maybe::Expected(content)) => Some(parts(content, steps)),
            Some(Maybe::Unexpected(_)) => {
                steps.push(Step::Skipped("what a tool returned, which is not of the expected shape".to_owned()));
                None
            }
            None => None,
        };
        let title = update.title.filter(|title| !title.trim().is_empty());
        if !self.calls.contains_key(&update.id) {
            let key = self.key();
            let text = title.clone().unwrap_or_else(|| UNTITLED.to_owned());
            steps.push(Step::Start { key, kind: ItemKind::ToolCall, text: text.clone() });
            let call = Call {
                key,
                title: text,
                input: None,
                kind: None,
                paths: Vec::new(),
                given: None,
                content: Vec::new(),
                ended: false,
            };
            self.calls.insert(update.id.clone(), call);
        }
        let call = self.calls.get_mut(&update.id).expect("the call was just started if it was not already");
        if let Some(title) = title {
            call.title = title;
        }
        if let Some(input) = update.raw_input {
            call.input = Some(input);
        }
        if let Some(kind) = update.kind {
            call.kind = Some(kind);
        }
        if let Some(locations) = update.locations {
            call.paths = locations.0.into_iter().filter_map(expected).map(|location| location.path).collect();
        }
        if let Some(given) = call.given()
            && call.given.as_ref() != Some(&given)
        {
            call.given = Some(given.clone());
            steps.push(Step::Input { key: call.key, given });
        }
        if call.ended {
            return;
        }
        if let Some(content) = content {
            call.content = content;
        }
        let failed = match update.status {
            Some(Status::Completed) => false,
            Some(Status::Failed) => true,
            _ => return,
        };
        call.ended = true;
        let key = call.key;
        for (media_type, content) in std::mem::take(&mut call.content) {
            steps.push(Step::Attach { key, media_type, content });
        }
        steps.push(if failed { Step::Fail { key } } else { Step::Complete { key } });
    }

    /// The request the parameters of a `session/request_permission` request make, or else where it failed to read.
    pub(crate) fn permission(&mut self, params: Option<&RawValue>) -> Result<Asked, String> {
        let unreadable = || "a permission request that is not of the expected shape".to_owned();
        let params_text = params.ok_or_else(unreadable)?.get();
        let params: PermissionParams = serde_json::from_str(params_text).map_err(|_| unreadable())?;
        if params.session_id != self.session {
            return Err("a permission request for another session".to_owned());
        }
        let call = self.calls.get(&params.tool_call.id);
        let title = params.tool_call.title.filter(|title| !title.trim().is_empty());
        let text = title.or_else(|| call.map(|call| call.title.clone())).unwrap_or_else(|| UNTITLED.to_owned());
        // What the request says of the input wins over what the call's updates said.
        let input = params.tool_call.raw_input.or_else(|| call.and_then(|call| call.input.clone()));
        let option = |kind: &str| {
            let options = params.options.0.iter().filter_map(|option| match option {
                Maybe::Expected(option) => Some(option),
                Maybe::Unexpected(_) => None,
            });
            options.into_iter().find(|option| option.kind == kind).map(|option| option.option_id.clone())
        };
        let (allow_once, allow_always, reject_once) =
            (option("allow_once"), option("allow_always"), option("reject_once"));
        let detail = input.map_or_else(|| UNSAID.to_owned(), |input| input.shown);
        let naming = serde_json::from_str::<Naming>(params_text);
        let (kind, ours) = (params.tool_call.kind, naming.is_ok_and(|naming| naming.tool_call.ours()));
        Ok(Asked { text, detail, call: call.map(|call| call.key), kind, ours, allow_once, allow_always, reject_once })
    }

    /// Ends the text or thinking streaming as a message joins the turn, so that what streams next, which answers the
    /// message, comes after it.
    pub(crate) fn steered(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        self.end_streaming(&mut steps);
        steps
    }

    /// Ends what the turn left open as it ends well: the text or thinking streaming, and each call, with what it had
    /// returned.
    pub(crate) fn end(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        self.end_streaming(&mut steps);
        let mut open: Vec<_> = self.calls.drain().map(|(_, call)| call).filter(|call| !call.ended).collect();
        open.sort_by_key(|call| call.key.0);
        for Call { key, content, .. } in open {
            for (media_type, content) in content {
                steps.push(Step::Attach { key, media_type, content });
            }
            steps.push(Step::Complete { key });
        }
        steps
    }
}

impl Call {
    /// What the call was asked to do, in the form T3 Code keeps for each kind of call: the command line a command runs,
    /// as its input names it, the paths an edit, a removal, or a move is about, and else the input as Antigravity
    /// gave it; or nothing, while Antigravity has said none of these.
    fn given(&self) -> Option<Given> {
        let command = self.input.as_ref().and_then(|input| {
            ["CommandLine", "command_line", "commandLine", "command"].iter().find_map(|wanted| {
                let (_, text) = input.texts.iter().find(|(name, _)| name == wanted)?;
                Some(text.clone()).filter(|text| !text.trim().is_empty())
            })
        });
        match (self.kind.as_deref(), command) {
            (Some("execute") | None, Some(command)) => Some(Given::Command(command)),
            (Some("edit" | "delete" | "move"), _) if !self.paths.is_empty() => Some(Given::Edit(self.paths.clone())),
            _ => self.input.as_ref().map(|input| Given::Tool(input.json.clone())),
        }
    }
}

/// What a tool returned, as content for its item, each part that could not be read said to be skipped.
fn parts(content: Each<ToolContent>, steps: &mut Vec<Step>) -> Vec<(String, Vec<u8>)> {
    let mut parts = Vec::new();
    for (number, part) in content.0.into_iter().enumerate() {
        let part = match part {
            Maybe::Expected(ToolContent::Content { content: Block::Text { text } }) => ("text/plain".to_owned(), text),
            Maybe::Expected(ToolContent::Diff { path, new_text }) => {
                ("text/plain".to_owned(), format!("The new text of {path}:\n{new_text}"))
            }
            // A terminal is one Lithium does not offer, and an image or resource is not yet shown.
            Maybe::Expected(ToolContent::Content { content: Block::Other } | ToolContent::Other) => continue,
            Maybe::Unexpected(_) => {
                let number = number + 1;
                steps.push(Step::Skipped(format!(
                    "part {number} of what a tool returned, which is not of the expected shape"
                )));
                continue;
            }
        };
        if !part.1.is_empty() {
            parts.push((part.0, part.1.into_bytes()));
        }
    }
    parts
}

/// What Antigravity said, in answer to `initialize`, of how it speaks the protocol.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Agreed {
    /// The version of the protocol it speaks.
    pub version: u64,
    /// Whether it resumes a session without replaying it, or else loads one, replaying it.
    pub resume: bool,
    pub load: bool,
    /// What it takes in a prompt besides text.
    pub prompts: Prompts,
    /// Whether a prompt sent while a turn runs joins that turn, as `agy` from 1.5.0 takes one, where before it
    /// refused one.
    pub steers: bool,
    /// Whether it adds what a session is opened with under `_meta.antigravity.systemPrompt.append` to the session's
    /// own prompt, as it says under its capabilities' `_meta`.
    pub appends: bool,
}

/// What the result of `initialize` says, or `None` if it does not say which version of the protocol Antigravity
/// speaks.
pub(crate) fn initialized(result: &RawValue) -> Option<Agreed> {
    let answer: InitializeAnswer = serde_json::from_str(result.get()).ok()?;
    let capabilities = answer.agent_capabilities.unwrap_or_default();
    let resume = capabilities.session_capabilities.and_then(|session| session.resume);
    let resume = matches!(resume, Some(serde_json::Value::Object(_) | serde_json::Value::Bool(true)));
    let prompts = capabilities.prompt_capabilities.unwrap_or_default();
    let prompts = Prompts {
        image: prompts.image.unwrap_or(false),
        audio: prompts.audio.unwrap_or(false),
        embedded: prompts.embedded_context.unwrap_or(false),
    };
    let steers = answer.agent_info.and_then(|info| info.version).is_some_and(|version| steers(&version));
    let appends = capabilities.meta.as_ref().and_then(|meta| meta.pointer("/antigravity/systemPrompt/append"));
    Some(Agreed {
        version: answer.protocol_version,
        resume,
        load: capabilities.load_session.unwrap_or(false),
        prompts,
        steers,
        appends: appends == Some(&serde_json::Value::Bool(true)),
    })
}

/// Whether `agy` of `version` takes a prompt sent while a turn runs into that turn, as T3 Code reads the version:
/// from the three numbers it starts with.
fn steers(version: &str) -> bool {
    let mut rest = version.trim();
    let mut number = |last: bool| {
        let end = rest.find(|character: char| !character.is_ascii_digit()).unwrap_or(rest.len());
        let (digits, after) = rest.split_at(end);
        rest = if last { after } else { after.strip_prefix('.')? };
        digits.parse::<u64>().ok()
    };
    let (Some(major), Some(minor), Some(patch)) = (number(false), number(false), number(true)) else { return false };
    (major, minor, patch) >= (1, 5, 0)
}

/// The session the result of `session/new` names, if it names one.
pub(crate) fn opened(result: &RawValue) -> Option<String> {
    Some(serde_json::from_str::<NewSessionAnswer>(result.get()).ok()?.session_id).filter(|id| !id.is_empty())
}

/// What a session can be set to run on, and what it runs on, as Antigravity last said.
#[derive(Debug, Default)]
pub(crate) struct Configurable {
    /// The id of the option that sets the session's mode, if Antigravity offers one; otherwise a mode is set by the
    /// protocol's own call for it.
    pub mode_option: Option<String>,
    /// The ids of the modes the session can run in.
    pub modes: Vec<String>,
    /// The names Antigravity gives the modes, by their ids.
    names: HashMap<String, String>,
    pub mode: Option<String>,
    /// The id of the option that sets the model, if Antigravity offers one.
    pub model_option: Option<String>,
    pub models: Vec<Model>,
    pub model: Option<String>,
    /// The commands the session offers, as Antigravity last said, until they are taken.
    pub commands: Option<Vec<Command>>,
    /// How hard the model the session runs on thinks, as Antigravity offers it beside the model, if it does.
    pub thinking: Option<Thinking>,
    /// The thinking each model offered when a session ran on it, by the model's id, as T3 Code learns them, shared by
    /// every session of the daemon's Antigravity.
    pub levels: Levels,
}

/// The thinking each model offered beside it, by the model's id, as Antigravity's sessions said: each model's option
/// as the first session on it offered it, its default the level that session ran at, or none for a model that offered
/// none.
pub(crate) type Levels = Arc<Mutex<HashMap<String, Option<ModelOption>>>>;

/// The option of a session that sets how hard its model thinks, of the protocol's `thought_level` category.
#[derive(Clone, Debug)]
pub(crate) struct Thinking {
    pub option: ModelOption,
    /// The level the session runs at.
    pub current: Option<String>,
}

impl Configurable {
    /// Nothing yet said of a session, whose thinking is to be kept in `levels`.
    pub(crate) fn observing(levels: Levels) -> Self {
        Self { levels, ..Self::default() }
    }

    /// What the session runs on, in the thread's words: the model, as the value of the option of the model's
    /// category, and the mode, by the name Antigravity gives it, or else, if it gives none or a blank one, its id.
    pub(crate) fn settings(&self) -> Settings {
        let mode = self.mode.as_ref().and_then(|mode| {
            let named = self.names.get(mode).and_then(|name| Setting::new(name.to_lowercase()));
            named.or_else(|| Setting::new(mode.clone()))
        });
        Settings { model: self.model.clone().and_then(Setting::new), mode, runtime_mode: None, plan: false }
    }

    /// The option that sets the session's thinking, and the level of it in `chosen` to set it to, as T3 Code sets an
    /// option chosen beside the model: only one the session offers now, at a value it offers, where the session runs
    /// at another.
    pub(crate) fn thinking_chosen(&self, chosen: &Options) -> Option<(String, String)> {
        let thinking = self.thinking.as_ref()?;
        let level = chosen.get(&thinking.option.id)?;
        let offered = thinking.option.values.iter().any(|value| value.id == level.id);
        (offered && thinking.current.as_ref() != Some(&level.id))
            .then(|| (thinking.option.id.clone(), level.id.clone()))
    }

    /// Takes what `result` says, the result of opening a session or of setting one of its options.
    pub(crate) fn hear_answer(&mut self, result: &RawValue) {
        let Ok(answer) = serde_json::from_str::<SessionAnswer>(result.get()) else { return };
        if let Some(ModeState { current_mode_id, available_modes }) = answer.modes {
            let modes: Vec<_> = available_modes.into_iter().flat_map(|modes| modes.0).filter_map(expected).collect();
            if !modes.is_empty() {
                self.modes = modes.iter().map(|mode| mode.id.clone()).collect();
            }
            for ModeInfo { id, name } in modes {
                if let Some(name) = name {
                    self.names.insert(id, name);
                }
            }
            self.mode = Some(current_mode_id);
        }
        if let Some(options) = answer.config_options {
            self.hear_options(options);
        }
    }

    /// Takes what the parameters of a `session/update` notification of the session `session` say of the session's
    /// mode or options, if they say anything.
    pub(crate) fn hear_update(&mut self, session: &str, params: Option<&RawValue>) {
        let Some(Ok(params)) = params.map(|params| serde_json::from_str::<UpdateParams>(params.get())) else { return };
        if params.session_id != session {
            return;
        }
        match serde_json::from_str::<Configured>(params.update.get()) {
            Ok(Configured::CurrentModeUpdate { current_mode_id }) => self.mode = Some(current_mode_id),
            Ok(Configured::ConfigOptionUpdate { config_options }) => self.hear_options(config_options),
            Ok(Configured::AvailableCommandsUpdate { available_commands }) => {
                self.commands = Some(offered(available_commands));
            }
            Ok(Configured::Other) | Err(_) => {}
        }
    }

    fn hear_options(&mut self, options: Each<ConfigOption>) {
        let mut thinking = None;
        for option in options.0.into_iter().filter_map(expected) {
            let ConfigOption { id: Some(id), category: Some(category), current_value, options, name } = option else {
                continue;
            };
            let choices: Vec<Choice> = options
                .into_iter()
                .flat_map(|options| options.0)
                .filter_map(expected)
                .flat_map(|listed| match listed {
                    Listed::One(choice) => vec![choice],
                    Listed::Group { options } => options.0.into_iter().filter_map(expected).collect(),
                })
                .collect();
            match category.as_str() {
                "mode" => {
                    self.mode_option = Some(id);
                    self.mode = current_value.or(self.mode.take());
                    if !choices.is_empty() {
                        self.modes = choices.iter().map(|choice| choice.value.clone()).collect();
                    }
                    for Choice { value, name, .. } in choices {
                        if let Some(name) = name {
                            self.names.insert(value, name);
                        }
                    }
                }
                "model" => {
                    self.model_option = Some(id);
                    self.model = current_value.or(self.model.take());
                    if !choices.is_empty() {
                        self.models = choices
                            .into_iter()
                            .map(|Choice { value, name, description }| Model {
                                name: name.unwrap_or_else(|| value.clone()),
                                id: value,
                                description: description.unwrap_or_default(),
                            })
                            .collect();
                    }
                }
                "thought_level" if !choices.is_empty() => {
                    let values = (choices.into_iter())
                        .map(|Choice { value, name, description }| OptionValue {
                            label: name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| value.clone()),
                            default: current_value.as_ref() == Some(&value),
                            id: value,
                            description: description.unwrap_or_default(),
                        })
                        .collect();
                    let label = name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| "Thinking".to_owned());
                    thinking = Some(Thinking { option: ModelOption { id, label, values }, current: current_value });
                }
                _ => {}
            }
        }
        // An update names every option the session has, so one that names no thinking says the model has none.
        self.thinking = thinking;
        self.observe();
    }

    /// Takes the thinking the session's model offers now as what that model offers, keeping as its default the level
    /// the first session on it ran at, where it is still offered, as T3 Code keeps it.
    fn observe(&self) {
        let Some(model) = &self.model else { return };
        let mut levels = self.levels.lock().expect("the levels are consistent");
        let offered = self.thinking.as_ref().map(|thinking| thinking.option.clone());
        let kept = match (levels.get(model), offered) {
            (Some(Some(before)), Some(mut now)) => {
                let default = before.values.iter().find(|value| value.default).map(|value| value.id.clone());
                if let Some(default) = default.filter(|default| now.values.iter().any(|value| value.id == *default)) {
                    now.values.iter_mut().for_each(|value| value.default = value.id == default);
                }
                Some(now)
            }
            (_, now) => now,
        };
        levels.insert(model.clone(), kept);
    }
}

/// The mode a session runs in for what the user chose, of the modes `modes`, as T3 Code puts it: Plan while the user
/// plans first, Antigravity's own Auto in Auto, each where the session has it, and otherwise its default, in which
/// Antigravity asks before what its own settings say and Lithium answers as the user's mode does.
pub(crate) fn mode_for(selection: &Selection, modes: &[String]) -> String {
    // A mode may be named by an address that ends in its name.
    let named = |name: &str| modes.iter().find(|mode| mode.rsplit('#').next() == Some(name));
    let planning = if selection.plan { named("plan").or_else(|| named("architect")) } else { None };
    let auto = if selection.mode == RuntimeMode::Auto { named("auto") } else { None };
    planning.or(auto).cloned().unwrap_or_else(|| "default".to_owned())
}

/// Whether a permission request for a call of the kind `kind`, of the daemon's own tool server if `ours`, is allowed
/// without asking the user in `mode`, as T3 Code decides it: a read never asks but in Auto, where Antigravity's own
/// Auto has judged already what it asks, an edit does not in Auto-accept edits, the daemon's own tools do not in
/// either, as the daemon checks what they may do itself, and nothing does in Full access.
pub(crate) fn allowed_unasked(mode: RuntimeMode, kind: Option<&str>, ours: bool) -> bool {
    let reads = matches!(kind, Some("read" | "search" | "think"));
    let edits = matches!(kind, Some("edit" | "delete" | "move"));
    match mode {
        RuntimeMode::ApprovalRequired => reads,
        RuntimeMode::AutoAcceptEdits => reads || edits || ours,
        RuntimeMode::Auto => ours,
        RuntimeMode::FullAccess => true,
    }
}

/// Why a turn ended, when Antigravity gives a reason Lithium does not know, or none.
pub(crate) const UNKNOWN_REASON: &str = "Antigravity ended the turn for a reason Lithium does not know.";

/// How the turn whose prompt has the result `result` ended: well, or else why not, in words for the user.
pub(crate) fn turn_ended(result: &RawValue) -> Result<(), &'static str> {
    let reason = serde_json::from_str::<PromptAnswer>(result.get()).ok().and_then(|answer| answer.stop_reason);
    match reason.as_deref() {
        Some("end_turn") => Ok(()),
        Some("cancelled") => Err("Antigravity cancelled the turn."),
        Some("max_tokens") => Err("Antigravity ended the turn because its reply reached the longest it may be."),
        Some("max_turn_requests") => {
            Err("Antigravity ended the turn because it reached the most requests a turn may make.")
        }
        Some("refusal") => Err("Antigravity refused to go on with the turn."),
        _ => Err(UNKNOWN_REASON),
    }
}

// The parts of Antigravity's messages this module reads. Every other field and kind is left unread.

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeAnswer {
    protocol_version: u64,
    #[serde(default, deserialize_with = "lenient")]
    agent_capabilities: Option<AgentCapabilities>,
    #[serde(default, deserialize_with = "lenient")]
    agent_info: Option<AgentInfo>,
}

#[derive(Deserialize)]
struct AgentInfo {
    #[serde(default, deserialize_with = "lenient")]
    version: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentCapabilities {
    #[serde(default, deserialize_with = "lenient")]
    load_session: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    session_capabilities: Option<SessionCapabilities>,
    #[serde(default, deserialize_with = "lenient")]
    prompt_capabilities: Option<PromptCapabilities>,
    #[serde(rename = "_meta", default)]
    meta: Option<serde_json::Value>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptCapabilities {
    #[serde(default, deserialize_with = "lenient")]
    image: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    audio: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    embedded_context: Option<bool>,
}

#[derive(Deserialize)]
struct SessionCapabilities {
    /// What the protocol gives as an object of resuming's own options, and what a `false` turns off.
    #[serde(default)]
    resume: Option<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewSessionAnswer {
    session_id: String,
}

/// The parts of a session's answer that say what it runs on.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionAnswer {
    #[serde(default, deserialize_with = "lenient")]
    modes: Option<ModeState>,
    #[serde(default, deserialize_with = "lenient")]
    config_options: Option<Each<ConfigOption>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModeState {
    current_mode_id: String,
    #[serde(default, deserialize_with = "lenient")]
    available_modes: Option<Each<ModeInfo>>,
}

#[derive(Deserialize)]
struct ModeInfo {
    id: String,
    #[serde(default, deserialize_with = "lenient")]
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigOption {
    #[serde(default, deserialize_with = "lenient")]
    id: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    name: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    category: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    current_value: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    options: Option<Each<Listed>>,
}

/// A choice of an option, or a group of them.
#[derive(Deserialize)]
#[serde(untagged)]
enum Listed {
    One(Choice),
    Group { options: Each<Choice> },
}

#[derive(Deserialize)]
struct Choice {
    value: String,
    #[serde(default, deserialize_with = "lenient")]
    name: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    description: Option<String>,
}

/// The commands `available` lists, as T3 Code takes them: each named once, the first time, and none without a name.
fn offered(available: Each<Offered>) -> Vec<Command> {
    let mut named = HashSet::new();
    let text = |text: Option<String>| text.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty());
    available
        .0
        .into_iter()
        .filter_map(expected)
        .filter(|command| !command.name.trim().is_empty() && named.insert(command.name.clone()))
        .map(|command| Command {
            name: command.name,
            description: text(command.description),
            hint: text(command.input.and_then(|input| input.hint)),
        })
        .collect()
}

/// The updates that say what a session runs on or offers.
#[derive(Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
enum Configured {
    #[serde(rename_all = "camelCase")]
    CurrentModeUpdate { current_mode_id: String },
    #[serde(rename_all = "camelCase")]
    ConfigOptionUpdate { config_options: Each<ConfigOption> },
    #[serde(rename_all = "camelCase")]
    AvailableCommandsUpdate { available_commands: Each<Offered> },
    #[serde(other)]
    Other,
}

/// A command the session offers, which runs where a prompt starts with `/` and its name.
#[derive(Deserialize)]
struct Offered {
    name: String,
    #[serde(default, deserialize_with = "lenient")]
    description: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    input: Option<Hinted>,
}

#[derive(Deserialize)]
struct Hinted {
    #[serde(default, deserialize_with = "lenient")]
    hint: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptAnswer {
    #[serde(default, deserialize_with = "lenient")]
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateParams {
    session_id: String,
    update: Box<RawValue>,
}

#[derive(Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
enum SessionUpdate {
    AgentMessageChunk {
        content: Block,
    },
    AgentThoughtChunk {
        content: Block,
    },
    ToolCall(CallUpdate),
    ToolCallUpdate(CallUpdate),
    UserMessageChunk,
    Plan,
    AvailableCommandsUpdate,
    CurrentModeUpdate,
    ConfigOptionUpdate,
    SessionInfoUpdate,
    UsageUpdate {
        #[serde(default, deserialize_with = "lenient")]
        used: Option<u64>,
        #[serde(default, deserialize_with = "lenient")]
        size: Option<u64>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CallUpdate {
    #[serde(rename = "toolCallId")]
    id: String,
    #[serde(default, deserialize_with = "lenient")]
    title: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    status: Option<Status>,
    #[serde(default, deserialize_with = "lenient")]
    raw_input: Option<Input>,
    #[serde(default, deserialize_with = "lenient")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    locations: Option<Each<Location>>,
    /// Read apart from the rest, so that content of a shape the types do not expect costs only itself.
    #[serde(default)]
    content: Option<Maybe<Each<ToolContent>>>,
    /// What the call returned, where it is text, as Antigravity says why a call failed.
    #[serde(default, deserialize_with = "lenient")]
    raw_output: Option<String>,
    #[serde(default, rename = "_meta", deserialize_with = "lenient")]
    meta: Option<CallMeta>,
}

/// What Antigravity says of a call beside the protocol's fields.
#[derive(Deserialize)]
struct CallMeta {
    #[serde(default, deserialize_with = "lenient")]
    is_mcp_tool_call: Option<bool>,
}

/// A file a tool call is about.
#[derive(Deserialize)]
struct Location {
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Completed,
    Failed,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Text {
        text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToolContent {
    Content {
        content: Block,
    },
    Diff {
        path: String,
        #[serde(rename = "newText")]
        new_text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PermissionParams {
    session_id: String,
    tool_call: RequestedCall,
    options: Each<PermissionOption>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestedCall {
    #[serde(rename = "toolCallId")]
    id: String,
    #[serde(default, deserialize_with = "lenient")]
    title: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    raw_input: Option<Input>,
    #[serde(default, deserialize_with = "lenient")]
    kind: Option<String>,
}

/// A permission request's call, as far as telling whether it is of the daemon's own tool server.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Naming {
    tool_call: NamedCall,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NamedCall {
    #[serde(default, deserialize_with = "lenient")]
    title: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    raw_input: Option<Named>,
}

/// What a call's input names: the server and tool of a call through Antigravity's `call_mcp_tool`, or the command a
/// call runs.
#[derive(Deserialize)]
struct Named {
    #[serde(default, rename = "ServerName", deserialize_with = "lenient")]
    server: Option<String>,
    #[serde(default, rename = "ToolName", deserialize_with = "lenient")]
    tool: Option<String>,
    #[serde(default, rename = "CommandLine", deserialize_with = "lenient")]
    command: Option<String>,
}

impl NamedCall {
    /// Whether the call is of a tool of the daemon's own tool server, as T3 Code tells one of its own: by the server
    /// and tool the input of `call_mcp_tool`, titled `MCP Tool <tool>`, names, or else by a title of `Run
    /// mcp_<server>_<tool>` on a call that runs no command.
    fn ours(&self) -> bool {
        let title = self.title.as_deref().unwrap_or("").trim();
        let tool = |prefix: &str| {
            let tool = title.strip_prefix(prefix)?;
            let tool = tool.strip_suffix('?').unwrap_or(tool);
            let named = !tool.is_empty() && tool.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            (named && crate::tools::serves(tool)).then_some(tool)
        };
        let named = self.raw_input.as_ref();
        if title.starts_with("MCP Tool ") {
            return tool("MCP Tool ").is_some_and(|tool| {
                named.is_some_and(|named| {
                    named.server.as_deref() == Some(super::TOOL_SERVER) && named.tool.as_deref() == Some(tool)
                })
            });
        }
        named.is_none_or(|named| named.command.is_none()) && tool(&format!("Run mcp_{}_", super::TOOL_SERVER)).is_some()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PermissionOption {
    option_id: String,
    kind: String,
}

/// A list read item by item, so that an item of a shape the types do not expect costs only itself.
#[derive(Deserialize)]
#[serde(transparent)]
struct Each<T>(Vec<Maybe<T>>);

#[derive(Deserialize)]
#[serde(untagged)]
enum Maybe<T> {
    Expected(T),
    Unexpected(#[allow(dead_code, reason = "read only to tell it from what is expected")] IgnoredAny),
}

/// What `maybe` holds, if it is of the shape expected.
fn expected<T>(maybe: Maybe<T>) -> Option<T> {
    match maybe {
        Maybe::Expected(value) => Some(value),
        Maybe::Unexpected(_) => None,
    }
}

/// A value of the shape `T`, or else `None`, as for a value that is missing.
fn lenient<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    Ok(match Option::<Maybe<T>>::deserialize(deserializer)? {
        Some(Maybe::Expected(value)) => Some(value),
        Some(Maybe::Unexpected(_)) | None => None,
    })
}

/// A tool's input, which is never blank: an input that would show nothing, as `{}`, `""`, or `null`, is no input, and
/// fails to read.
#[derive(Clone)]
struct Input {
    /// As it is shown: an object's fields each on a line of its own, in the order Antigravity wrote them, as its name
    /// and its text, or its JSON if it is not text; a string as itself; and any other value as its JSON.
    shown: String,
    /// As the JSON Antigravity gave, an object's fields in the order it wrote them.
    json: String,
    /// The fields of an object that are text, by name.
    texts: Vec<(String, String)>,
}

impl<'de> Deserialize<'de> for Input {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Shown;

        impl Shown {
            fn shown<E: serde::de::Error>(
                shown: String,
                json: String,
                texts: Vec<(String, String)>,
            ) -> Result<Input, E> {
                if shown.trim().is_empty() {
                    Err(E::custom("an input that shows nothing"))
                } else {
                    Ok(Input { shown, json, texts })
                }
            }

            fn value<E: serde::de::Error>(value: serde_json::Value) -> Result<Input, E> {
                let json = value.to_string();
                Self::shown(json.clone(), json, Vec::new())
            }
        }

        impl<'de> Visitor<'de> for Shown {
            type Value = Input;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a tool's input")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Input, A::Error> {
                let (mut lines, mut json, mut texts) = (Vec::new(), Vec::new(), Vec::new());
                while let Some((name, value)) = fields.next_entry::<String, serde_json::Value>()? {
                    json.push(format!("{}:{value}", serde_json::Value::from(name.as_str())));
                    lines.push(match value {
                        serde_json::Value::String(text) => {
                            let line = format!("{name}: {text}");
                            texts.push((name, text));
                            line
                        }
                        value => format!("{name}: {value}"),
                    });
                }
                Self::shown(lines.join("\n"), format!("{{{}}}", json.join(",")), texts)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Input, A::Error> {
                let mut read = Vec::new();
                while let Some(item) = items.next_element()? {
                    read.push(item);
                }
                Self::value(serde_json::Value::Array(read))
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Input, E> {
                Self::shown(text.to_owned(), serde_json::Value::from(text).to_string(), Vec::new())
            }

            fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Input, E> {
                Self::value(value.into())
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Input, E> {
                Self::value(value.into())
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Input, E> {
                Self::value(value.into())
            }

            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Input, E> {
                Self::value(value.into())
            }
        }

        deserializer.deserialize_any(Shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn raw(value: &Value) -> Box<RawValue> {
        RawValue::from_string(value.to_string()).unwrap()
    }

    /// The model is the current value of the option of the model's category, whatever its id, and the mode is named
    /// as Antigravity names it, or by its id where Antigravity gives it no name; what is not there, or not of the shape
    /// expected, is not said, and leaves the rest as said.
    #[test]
    fn a_sessions_answer_says_its_model_by_the_models_option_and_its_mode_by_name() {
        let mode = |id: &str| {
            json!({"currentModeId": id, "availableModes": [
                {"id": "default", "name": "Default"}, {"id": "accept-edits", "name": "Accept edits"}, {"id": "plan"}, 7,
                {"id": "blank", "name": " "}
            ]})
        };
        let model = |value: Value| json!([{"category": "mode", "currentValue": "plan"}, {"id": "chosen", "category": "model", "currentValue": value}]);
        let answers = [
            json!({"modes": mode("accept-edits"), "configOptions": model(json!("model one"))}),
            json!({"modes": mode("plan"), "configOptions": model(json!(3))}),
            json!({"modes": mode("blank")}),
            json!({"modes": mode("unlisted")}),
            json!({"modes": {"availableModes": []}, "configOptions": model(json!("model two"))}),
            json!({"modes": {"currentModeId": " ", "availableModes": []}, "configOptions": model(json!("\n"))}),
            json!({"sessionId": "only"}),
            json!("no answer"),
        ];

        let heard = |answer| {
            let mut config = Configurable::default();
            config.hear_answer(&raw(answer));
            config.settings()
        };
        let settings: Vec<_> = answers.iter().map(heard).collect();

        let said = |model: Option<&str>, mode: Option<&str>| Settings {
            model: model.and_then(Setting::new),
            mode: mode.and_then(Setting::new),
            runtime_mode: None,
            plan: false,
        };
        assert_eq!(
            settings,
            [
                said(Some("model one"), Some("accept edits")),
                said(None, Some("plan")),
                said(None, Some("blank")),
                said(None, Some("unlisted")),
                said(Some("model two"), None),
                said(None, None),
                said(None, None),
                said(None, None),
            ]
        );
    }

    fn update(update: Value) -> Box<RawValue> {
        raw(&json!({"sessionId": "s", "update": update}))
    }

    /// A call is given what it was asked to do as T3 Code keeps it, once for each time that changes: a command its
    /// command line, an edit the files it is about, and any other call its input as Antigravity wrote it.
    #[test]
    fn a_call_is_given_its_command_its_files_or_its_input_as_written_each_time_that_changes() {
        let mut translator = Translator::new("s");
        let mut read = |update: &str| {
            let line = format!(r#"{{"sessionId":"s","update":{update}}}"#);
            let steps = translator.update(Some(&RawValue::from_string(line).unwrap()));
            steps.into_iter().filter(|step| matches!(step, Step::Input { .. })).collect::<Vec<_>>()
        };
        let run = r#"{"sessionUpdate":"tool_call","toolCallId":"r","kind":"execute","title":"touch a",
            "rawInput":{"CommandLine":"touch a","WaitMsBeforeAsync":5000}}"#;
        let ran = r#"{"sessionUpdate":"tool_call_update","toolCallId":"r","status":"completed",
            "rawInput":{"CommandLine":"touch a","WaitMsBeforeAsync":5000}}"#;
        let edit = r#"{"sessionUpdate":"tool_call","toolCallId":"e","kind":"edit","title":"Edit a",
            "locations":[{"path":"/work/a.txt","line":3}],"rawInput":{"TargetFile":"/work/a.txt"}}"#;
        let other = r#"{"sessionUpdate":"tool_call","toolCallId":"o","kind":"other","title":"Run schedule",
            "rawInput":{"Prompt":"tick","DurationSeconds":30}}"#;
        let changed = r#"{"sessionUpdate":"tool_call_update","toolCallId":"o","rawInput":{"Prompt":"tock"}}"#;

        let given = [run, ran, edit, other, changed].map(|update| read(&update.replace('\n', "")));

        let input = |key, given| vec![Step::Input { key: Key(key), given }];
        assert_eq!(
            given,
            [
                input(1, Given::Command("touch a".to_owned())),
                vec![],
                input(2, Given::Edit(vec!["/work/a.txt".to_owned()])),
                input(3, Given::Tool(r#"{"Prompt":"tick","DurationSeconds":30}"#.to_owned())),
                input(3, Given::Tool(r#"{"Prompt":"tock"}"#.to_owned())),
            ]
        );
    }

    fn read_all(updates: &[Value]) -> Vec<Step> {
        let mut translator = Translator::new("s");
        updates.iter().flat_map(|value| translator.update(Some(&update(value.clone())))).collect()
    }

    fn chunk(kind: &str, text: &str) -> Value {
        json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}})
    }

    fn start(key: u64, kind: ItemKind, text: &str) -> Step {
        Step::Start { key: Key(key), kind, text: text.to_owned() }
    }

    /// Pieces of one kind make one item, a piece of the other kind or a new tool call ends it, and no item is ever
    /// only whitespace.
    #[test]
    fn pieces_of_a_kind_stream_into_one_item_until_another_kind_or_a_call_comes() {
        let steps = read_all(&[
            chunk("agent_thought_chunk", "Thinking"),
            chunk("agent_message_chunk", "\n"),
            chunk("agent_message_chunk", "Ran "),
            chunk("agent_message_chunk", "it."),
            json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "ls", "status": "in_progress"}),
            chunk("agent_message_chunk", "  "),
        ]);

        assert_eq!(
            steps,
            [
                start(1, ItemKind::Thinking, "Thinking"),
                Step::Complete { key: Key(1) },
                start(2, ItemKind::AssistantText, "\nRan "),
                Step::Append { key: Key(2), text: "it.".to_owned() },
                Step::Complete { key: Key(2) },
                start(3, ItemKind::ToolCall, "ls"),
            ]
        );
    }

    /// Antigravity's update of a call does not interrupt the reply streaming beside it, as when a call that waits on
    /// a timer completes while the reply goes on.
    #[test]
    fn an_update_of_a_call_leaves_the_reply_streaming_and_a_call_ends_with_what_it_returned_last() {
        let call = |status: &str, text: &str| {
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": status,
                "content": [{"type": "content", "content": {"type": "text", "text": text}}]})
        };
        let steps = read_all(&[
            json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "Run schedule", "status": "in_progress"}),
            chunk("agent_message_chunk", "Scheduled"),
            call("in_progress", "waiting"),
            call("completed", "done"),
            chunk("agent_message_chunk", " tick"),
        ]);

        assert_eq!(
            steps,
            [
                start(1, ItemKind::ToolCall, "Run schedule"),
                start(2, ItemKind::AssistantText, "Scheduled"),
                Step::Attach { key: Key(1), media_type: "text/plain".to_owned(), content: b"done".to_vec() },
                Step::Complete { key: Key(1) },
                Step::Append { key: Key(2), text: " tick".to_owned() },
            ]
        );
    }

    #[test]
    fn a_call_that_failed_fails_with_why_and_one_with_no_title_still_shows() {
        let steps = read_all(&[
            json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": " ", "status": "pending"}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "failed",
                "content": [{"type": "content", "content": {"type": "text", "text": "denied"}},
                    {"type": "diff", "path": "/x", "newText": "new"}, {"type": "terminal", "terminalId": "t"}]}),
        ]);

        assert_eq!(
            steps,
            [
                start(1, ItemKind::ToolCall, UNTITLED),
                Step::Attach { key: Key(1), media_type: "text/plain".to_owned(), content: b"denied".to_vec() },
                Step::Attach {
                    key: Key(1),
                    media_type: "text/plain".to_owned(),
                    content: b"The new text of /x:\nnew".to_vec()
                },
                Step::Fail { key: Key(1) },
            ]
        );
    }

    /// A newer Antigravity may send an update of a kind, or a part of a shape, that this version does not know. That
    /// one is passed over and said to be, by where it was, never by what it held, and everything else is still read.
    #[test]
    fn what_cannot_be_read_is_passed_over_by_itself_and_said_to_be_without_quoting_it() {
        let steps = read_all(&[
            json!({"sessionUpdate": "made_up_update", "text": "MARKER-7Q"}),
            json!({"sessionUpdate": "agent_message_chunk", "content": "MARKER-7Q"}),
            json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "ls", "status": "completed",
                "content": [{"type": "content", "content": "MARKER-7Q"}, {"type": "content", "content": {"type": "text", "text": "kept"}}]}),
            json!({"sessionUpdate": "usage_update", "used": 1, "size": 2}),
        ]);

        let skipped: Vec<_> = steps
            .iter()
            .filter_map(|step| if let Step::Skipped(what) = step { Some(what.as_str()) } else { None })
            .collect();
        assert_eq!(
            skipped,
            [
                "an update of a kind Lithium does not know",
                "an update of a known kind that is not of the expected shape",
                "part 1 of what a tool returned, which is not of the expected shape",
            ]
        );
        assert!(!format!("{steps:?}").contains("MARKER"), "{steps:?}");
        assert!(steps.contains(&Step::Attach {
            key: Key(1),
            media_type: "text/plain".to_owned(),
            content: b"kept".to_vec()
        }));
        let context = Step::Context(Context { used: 1, size: Some(2) });
        assert!(steps.ends_with(&[Step::Complete { key: Key(1) }, context]), "{steps:?}");
    }

    #[test]
    fn an_update_for_another_session_changes_nothing() {
        let mut translator = Translator::new("s");
        let other = raw(&json!({"sessionId": "t", "update": chunk("agent_message_chunk", "Hi")}));

        assert_eq!(translator.update(Some(&other)), [Step::Skipped("an update for another session".to_owned())]);
    }

    /// A request reads as the call it is about, with the input it would run with in the order written, and names the
    /// options that allow once, allow always, and reject once.
    #[test]
    fn a_permission_request_names_its_call_its_input_in_order_and_its_once_options() {
        let mut translator = Translator::new("s");
        translator.update(Some(&update(json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "touch a"}))));
        // Written out, since the fields' order matters, which a JSON object built here would not keep.
        let request = r#"{"sessionId":"s","toolCall":{"toolCallId":"c","title":"touch a","rawInput":{"CommandLine":"touch a","WaitMsBeforeAsync":5000}},"options":[{"optionId":"always","kind":"allow_always"},{"optionId":"allow","kind":"allow_once"},{"optionId":"deny","kind":"reject_once"},7]}"#;

        let asked = translator.permission(Some(&RawValue::from_string(request.to_owned()).unwrap())).unwrap();

        assert_eq!(
            asked,
            Asked {
                text: "touch a".to_owned(),
                detail: "CommandLine: touch a\nWaitMsBeforeAsync: 5000".to_owned(),
                call: Some(Key(1)),
                kind: None,
                ours: false,
                allow_once: Some("allow".to_owned()),
                allow_always: Some("always".to_owned()),
                reject_once: Some("deny".to_owned()),
            }
        );
    }

    /// A request that names only its call shows what the call's updates said it would run; where the request says
    /// it too, the request wins.
    #[test]
    fn a_request_that_names_only_its_call_shows_the_input_the_calls_updates_gave() {
        let mut translator = Translator::new("s");
        let call = json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "Run command",
            "rawInput": {"CommandLine": "rm -rf x"}});
        translator.update(Some(&update(call)));
        let only_the_call = raw(&json!({"sessionId": "s", "toolCall": {"toolCallId": "c"},
            "options": [{"optionId": "allow", "kind": "allow_once"}]}));
        let its_own =
            raw(&json!({"sessionId": "s", "toolCall": {"toolCallId": "c", "rawInput": {"CommandLine": "ls"}},
            "options": []}));

        let asked = translator.permission(Some(&only_the_call)).unwrap();
        let own = translator.permission(Some(&its_own)).unwrap();

        assert_eq!((asked.text.as_str(), asked.detail.as_str()), ("Run command", "CommandLine: rm -rf x"));
        assert_eq!(own.detail, "CommandLine: ls");
    }

    /// A call is of the daemon's own tool server, which Auto and Auto-accept edits allow unasked, only as T3 Code
    /// tells one: by its title naming the server and one of the daemon's tools, or by the server and tool
    /// `call_mcp_tool` names; never a command, another server's tool, or a tool the daemon does not serve.
    #[test]
    fn only_a_call_of_one_of_the_daemons_own_tools_is_taken_for_one() {
        let ours = |title: &str, input: Value| {
            let request = json!({"sessionId": "s", "toolCall": {"toolCallId": "c", "title": title, "rawInput": input},
                "options": []});
            Translator::new("s").permission(Some(&raw(&request))).unwrap().ours
        };
        let through = |server: &str| json!({"ServerName": server, "ToolName": "task_status"});

        assert!(ours("Run mcp_lithium_task_status?", json!({"task": "t"})));
        assert!(ours("MCP Tool task_status", through("lithium")));
        assert!(!ours("MCP Tool task_status", through("docs")));
        assert!(!ours("Run mcp_lithium_task_status", json!({"CommandLine": "rm -rf x"})));
        assert!(!ours("Run mcp_docs_task_status", json!({})));
        assert!(!ours("Run mcp_lithium_rm", json!({})));
    }

    /// What is known of a call is kept until the turn ends, so a request about a call that has already ended still
    /// shows its title and input.
    #[test]
    fn a_request_about_a_call_that_has_ended_shows_what_was_known_of_it() {
        let mut translator = Translator::new("s");
        let call = json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "Run command",
            "rawInput": {"CommandLine": "rm -rf x"}});
        translator.update(Some(&update(call)));
        translator
            .update(Some(&update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "failed"}))));
        let request = raw(&json!({"sessionId": "s", "toolCall": {"toolCallId": "c"}, "options": []}));

        let asked = translator.permission(Some(&request)).unwrap();

        assert_eq!((asked.text.as_str(), asked.detail.as_str()), ("Run command", "CommandLine: rm -rf x"));
        assert_eq!(translator.end(), [], "a call that ended is ended again");
    }

    /// Content of a shape the types do not expect costs only itself: the update's status still ends the call.
    #[test]
    fn content_of_an_unexpected_shape_costs_only_itself() {
        let steps = read_all(&[
            json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "ls"}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed", "content": "MARKER-7Q"}),
        ]);

        assert_eq!(
            steps,
            [
                start(1, ItemKind::ToolCall, "ls"),
                Step::Skipped("what a tool returned, which is not of the expected shape".to_owned()),
                Step::Complete { key: Key(1) },
            ]
        );
    }

    /// A call still open as the turn ends well ends with what it had returned.
    #[test]
    fn a_call_open_as_the_turn_ends_well_ends_with_what_it_had_returned() {
        let mut translator = Translator::new("s");
        let call = json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "ls", "status": "in_progress",
            "content": [{"type": "content", "content": {"type": "text", "text": "so far"}}]});
        translator.update(Some(&update(call)));

        assert_eq!(
            translator.end(),
            [
                Step::Attach { key: Key(1), media_type: "text/plain".to_owned(), content: b"so far".to_vec() },
                Step::Complete { key: Key(1) },
            ]
        );
    }

    #[test]
    fn a_permission_request_of_an_unexpected_shape_is_said_to_be_without_quoting_it() {
        let mut translator = Translator::new("s");
        let request = raw(&json!({"sessionId": "s", "toolCall": "MARKER-7Q", "options": []}));

        let why = translator.permission(Some(&request)).unwrap_err();

        assert_eq!(why, "a permission request that is not of the expected shape");
    }

    /// How Antigravity speaks the protocol is read as far as Lithium needs it, whatever else the answer holds.
    #[test]
    fn the_answer_to_initialize_says_the_version_and_how_a_session_is_resumed_or_else_nothing() {
        let read = |answer: Value| initialized(&raw(&answer));

        let resumes = json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true,
            "sessionCapabilities": {"resume": {}, "made_up": 7}}, "authMethods": [{"made": "up"}]});
        assert_eq!(read(resumes), Some(Agreed { version: 1, resume: true, load: true, ..Agreed::default() }));
        let odd = json!({"protocolVersion": 2, "agentCapabilities": {"loadSession": "yes", "sessionCapabilities": 7}});
        assert_eq!(read(odd), Some(Agreed { version: 2, resume: false, load: false, ..Agreed::default() }));
        let turned_off = json!({"protocolVersion": 1, "agentCapabilities": {"sessionCapabilities": {"resume": false}}});
        assert_eq!(read(turned_off), Some(Agreed { version: 1, resume: false, load: false, ..Agreed::default() }));
        let null = json!({"protocolVersion": 1, "agentCapabilities": {"sessionCapabilities": {"resume": null}}});
        assert_eq!(read(null), Some(Agreed { version: 1, resume: false, load: false, ..Agreed::default() }));
        let steers = |version: &str| {
            let answer = json!({"protocolVersion": 1, "agentInfo": {"name": "agy", "version": version}});
            read(answer).is_some_and(|agreed| agreed.steers)
        };
        assert!(steers("1.5.0") && steers(" 1.10.2-beta") && steers("2.0.0"));
        assert!(!steers("1.4.9") && !steers("1.5") && !steers("v1.5.0") && !steers(""));
        assert_eq!(read(json!({"protocolVersion": "1"})), None);
        assert_eq!(read(json!({})), None);
    }

    #[test]
    fn the_answer_to_session_new_names_the_session_or_else_nothing() {
        assert_eq!(opened(&raw(&json!({"sessionId": "s", "models": {}}))), Some("s".to_owned()));
        assert_eq!(opened(&raw(&json!({"sessionId": ""}))), None);
        assert_eq!(opened(&raw(&json!({}))), None);
    }

    /// Only Antigravity saying the turn ended as it should is success: any other reason, one Lithium does not know,
    /// or none, fails the turn, saying why.
    #[test]
    fn a_turn_ends_well_only_when_antigravity_says_it_ended_as_it_should() {
        let ended = |answer: Value| turn_ended(&raw(&answer));

        assert_eq!(ended(json!({"stopReason": "end_turn", "usage": {"totalTokens": 3}})), Ok(()));
        assert_eq!(ended(json!({"stopReason": "cancelled"})), Err("Antigravity cancelled the turn."));
        assert!(ended(json!({"stopReason": "max_tokens"})).is_err());
        assert_eq!(ended(json!({"stopReason": "made_up"})), Err(UNKNOWN_REASON));
        assert_eq!(ended(json!({"stopReason": 7})), Err(UNKNOWN_REASON));
        assert_eq!(ended(json!({})), Err(UNKNOWN_REASON));
    }
}
