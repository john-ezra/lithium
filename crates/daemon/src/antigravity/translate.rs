//! Depends on nothing but what it is given, so a recorded session replays exactly. The protocol's own types are strict:
//! an update of a kind, or with a field, newer than the version Lithium was built with would fail to read whole. So
//! messages are read with this module's own types, which read only what Lithium uses, a part at a time.

use super::attach::Prompts;
use super::subagents::{self, Launch};
use crate::agent::ItemInput;
use crate::agent::item::{self, Key, Keys, TextBlock, image_type};
use crate::agent::reading::{Each, Fields, Maybe, lenient};
use lithium_protocol::{
    Bytes, Command, ContextUsage, ItemKind, Model, ModelOption, OptionValue, Options, RuntimeMode, Selection, Setting,
    Settings, Skill, Todo, TodoState, Tokens,
};
use serde::Deserialize;
use serde::de::value::MapAccessDeserializer;
use serde::de::{Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Item(item::Step<Key>),
    /// Where it was and how it failed, never what it held.
    Skipped(String),
    Context(ContextUsage),
    /// In place of showing as a call.
    Launched {
        call: String,
        launch: Launch,
    },
    LaunchFailed {
        call: String,
        why: Option<String>,
    },
    /// Antigravity's list of its own work, whole.
    Todos(Vec<Todo>),
    /// Antigravity marked the goal it works toward as ended: met, or given up as the user asked.
    GoalEnded {
        met: bool,
    },
}

impl From<item::Step<Key>> for Step {
    fn from(step: item::Step<Key>) -> Self {
        Self::Item(step)
    }
}

impl Step {
    /// How full the window is says nothing of which prompt Antigravity answers.
    pub(crate) fn answers(&self) -> bool {
        !matches!(self, Step::Skipped(_) | Step::Context(_))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PermissionPrompt {
    /// In one line.
    pub text: String,
    /// Field by field, or else [`UNSAID`].
    pub detail: String,
    pub call: Option<Key>,
    pub kind: Option<String>,
    /// A call of one of the daemon's own tools that only reads.
    pub own_read: bool,
    pub allow_once: Option<String>,
    pub allow_always: Option<String>,
    pub reject_once: Option<String>,
}

/// Fed each update and request, in order.
pub(crate) struct Translator {
    session: String,
    streaming: Option<TextBlock<Key>>,
    /// Kept until the turn ends, so that a request about one that has ended still shows what was known of it.
    calls: HashMap<String, Call>,
    /// With whether they failed.
    launches: HashMap<String, bool>,
    /// Calls of [`TODOS_TOOL`], which show as the list they say.
    todo_calls: HashSet<String>,
    keys: Keys,
    /// The end of the reply so far that may begin a goal's mark, shown only once what follows says it does not.
    held: String,
}

struct Call {
    key: Key,
    title: String,
    input: Option<Input>,
    kind: Option<String>,
    paths: Vec<String>,
    given: Option<ItemInput>,
    /// Each update that carries content replaces it.
    content: Vec<(String, Vec<u8>)>,
    ended: bool,
}

const UNTITLED: &str = "Tool call";

/// What Antigravity is told to write once the goal set by `/goal` is met, and what once the user asks it to stop, as
/// nothing else ends the prompt that set it. They are for Lithium, so the reply shows without them.
const GOAL_MARKS: [(&str, bool); 2] = [("<!-- GOAL_COMPLETE -->", true), ("<!-- GOAL_CANCELLED -->", false)];

/// Antigravity says its list of its own work only by calling this tool, never by the protocol's `plan` update.
const TODOS_TOOL: &str = "Run update_steps";

pub(crate) const UNSAID: &str = "Antigravity has not said what this would run.";

impl Translator {
    pub(crate) fn new(session: &str) -> Self {
        let (calls, launches, todo_calls) = (HashMap::new(), HashMap::new(), HashSet::new());
        let (keys, held) = (Keys::default(), String::new());
        Self { session: session.to_owned(), streaming: None, calls, launches, todo_calls, keys, held }
    }

    fn project(&mut self, update: SessionUpdate, steps: &mut Vec<Step>) {
        match update {
            SessionUpdate::AgentMessageChunk { content } => self.chunk(ItemKind::AssistantText, content, steps),
            SessionUpdate::AgentThoughtChunk { content } => self.chunk(ItemKind::Thinking, content, steps),
            SessionUpdate::ToolCall(call) => {
                self.end_streaming(steps);
                self.call(call, steps);
            }
            SessionUpdate::ToolCallUpdate(call) => {
                if !self.calls.contains_key(&call.id) && !self.launches.contains_key(&call.id) {
                    self.end_streaming(steps);
                }
                self.call(call, steps);
            }
            SessionUpdate::Unknown => steps.push(Step::Skipped("an update of a kind Lithium does not know".to_owned())),
            // Each says something of the session that the conversation does not show.
            SessionUpdate::UserMessageChunk
            | SessionUpdate::Plan
            | SessionUpdate::AvailableCommandsUpdate { .. }
            | SessionUpdate::CurrentModeUpdate { .. }
            | SessionUpdate::ConfigOptionUpdate { .. }
            | SessionUpdate::SessionInfoUpdate => {}
            SessionUpdate::UsageUpdate { used, size } => {
                if let Some(used) = used {
                    steps.push(Step::Context(ContextUsage { used, size: size.filter(|size| *size > 0) }));
                }
            }
        }
    }

    fn chunk(&mut self, kind: ItemKind, content: Block, steps: &mut Vec<Step>) {
        let Block::Text { text } = content else {
            steps.push(Step::Skipped("a piece of a reply that is not text".to_owned()));
            return;
        };
        if self.streaming.as_ref().is_some_and(|shown| shown.kind() != kind) {
            self.end_streaming(steps);
        }
        let text = if kind == ItemKind::AssistantText { self.unmarked(text, steps) } else { text };
        let keys = &mut self.keys;
        self.streaming.get_or_insert_with(|| TextBlock::new(kind)).show(&text, || keys.next(), steps);
    }

    /// `text` and what was held before it, without the goal's marks, and less what may begin one, which is held.
    fn unmarked(&mut self, text: String, steps: &mut Vec<Step>) -> String {
        let mut said = std::mem::take(&mut self.held) + &text;
        for (mark, met) in GOAL_MARKS {
            if let Some(at) = said.find(mark) {
                said.replace_range(at..at + mark.len(), "");
                steps.push(Step::GoalEnded { met });
            }
        }
        let begins_a_mark = |at: usize| GOAL_MARKS.iter().any(|(mark, _)| mark.starts_with(&said[at..]));
        let held = (0..said.len()).find(|at| said.is_char_boundary(*at) && begins_a_mark(*at));
        self.held = held.map(|at| said.split_off(at)).unwrap_or_default();
        said
    }

    fn end_streaming(&mut self, steps: &mut Vec<Step>) {
        let held = std::mem::take(&mut self.held);
        if let Some(mut block) = self.streaming.take() {
            block.show(&held, || self.keys.next(), steps);
            block.end(steps);
        }
    }

    /// What a later update says of its title or input is still kept. A call that starts subagents, as its first update
    /// says, shows as them instead, which only its failure ends.
    fn call(&mut self, update: CallUpdate, steps: &mut Vec<Step>) {
        if self.todos(&update, steps) {
            return;
        }
        let failed = matches!(update.status, Some(Status::Failed));
        let returned = update.raw_output.as_ref().and_then(Returned::words);
        if let Some(ended) = self.launches.get_mut(&update.id) {
            if failed && !std::mem::replace(ended, true) {
                steps.push(Step::LaunchFailed { call: update.id, why: returned.map(str::to_owned) });
            }
            return;
        }
        if !self.calls.contains_key(&update.id) {
            let mcp = update.meta.as_ref().is_some_and(|meta| meta.is_mcp_tool_call == Some(true));
            let input = update.raw_input.as_ref().map(|input| input.json.as_str());
            let title = update.title.as_deref().unwrap_or("").trim();
            let launch = subagents::launch(title, update.kind.as_deref(), mcp, input, returned);
            if let Some(launch) = launch {
                self.launches.insert(update.id.clone(), failed);
                steps.push(Step::Launched { call: update.id.clone(), launch });
                if failed {
                    steps.push(Step::LaunchFailed { call: update.id, why: returned.map(str::to_owned) });
                }
                return;
            }
        }
        let exit = update.raw_output.as_ref().and_then(Returned::exit);
        let content = match update.content {
            Some(Maybe::Expected(content)) => Some(parts(content, exit, steps)),
            Some(Maybe::Unexpected(_)) => {
                steps.push(Step::Skipped("what a tool returned, which is not of the expected shape".to_owned()));
                None
            }
            None => None,
        };
        let title = update.title.filter(|title| !title.trim().is_empty());
        if !self.calls.contains_key(&update.id) {
            let key = self.keys.next();
            let runs = update.raw_input.as_ref().is_some_and(|input| runs(update.kind.as_deref(), input).is_some());
            let text = match &title {
                // Antigravity titles a command with the command alone, and every other call with what it does.
                Some(command) if runs => format!("Run {command}"),
                Some(title) => title.clone(),
                None => UNTITLED.to_owned(),
            };
            let title = title.clone().unwrap_or_else(|| UNTITLED.to_owned());
            steps.push(Step::Item(item::Step::Start { key, kind: ItemKind::ToolCall, text }));
            let call = Call {
                key,
                title,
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
            call.paths = locations.readable().map(|location| location.path).collect();
        }
        if let Some(given) = call.given()
            && call.given.as_ref() != Some(&given)
        {
            call.given = Some(given.clone());
            steps.push(Step::Item(item::Step::Input { key: call.key, given }));
        }
        if call.ended {
            return;
        }
        if let Some(content) = content {
            call.content = content;
        }
        let failed = match update.status {
            // Antigravity calls a command completed however it exited.
            Some(Status::Completed) => exit.is_some_and(|code| code != 0),
            Some(Status::Failed) => true,
            _ => return,
        };
        call.ended = true;
        let key = call.key;
        for (media_type, content) in std::mem::take(&mut call.content) {
            steps.push(Step::Item(item::Step::Attach { key, media_type, content }));
        }
        for path in call.images().filter(|_| !failed) {
            steps.push(Step::Item(item::Step::View { key, path }));
        }
        steps.push(Step::Item(if failed { item::Step::Fail { key } } else { item::Step::Complete { key } }));
    }

    /// Whether the update is of a call of [`TODOS_TOOL`], which shows as the list its input says and as no call. Its
    /// updates after the first may name it by its id alone.
    fn todos(&mut self, update: &CallUpdate, steps: &mut Vec<Step>) -> bool {
        let named = update.title.as_deref() == Some(TODOS_TOOL)
            && update.kind.as_deref().is_none_or(|kind| kind == "other")
            && !self.calls.contains_key(&update.id);
        if !named && !self.todo_calls.contains(&update.id) {
            return false;
        }
        self.todo_calls.insert(update.id.clone());
        #[derive(Deserialize)]
        struct Said {
            steps: Vec<Maybe<Entry>>,
        }
        #[derive(Deserialize)]
        struct Entry {
            title: String,
            #[serde(default)]
            status: String,
        }
        let Some(said) = update.raw_input.as_ref().and_then(|input| serde_json::from_str::<Said>(&input.json).ok())
        else {
            return true;
        };
        let todo = |entry: Entry| {
            let state = match entry.status.as_str() {
                "done" | "completed" => TodoState::Done,
                "in_progress" => TodoState::InProgress,
                _ => TodoState::Pending,
            };
            Some(Todo { text: entry.title, state }).filter(|todo| !todo.text.trim().is_empty())
        };
        steps.push(Step::Todos(said.steps.into_iter().filter_map(Maybe::expected).filter_map(todo).collect()));
        true
    }

    pub(crate) fn permission(&mut self, params: Option<&RawValue>) -> Result<PermissionPrompt, String> {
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
        let (call, kind) = (call.map(|call| call.key), params.tool_call.kind);
        let own_read = naming.is_ok_and(|naming| naming.tool_call.own_read());
        Ok(PermissionPrompt { text, detail, call, kind, own_read, allow_once, allow_always, reject_once })
    }

    /// So that what streams next, which answers the message, comes after it.
    pub(crate) fn steered(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        self.end_streaming(&mut steps);
        steps
    }

    pub(crate) fn end(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        self.end_streaming(&mut steps);
        let mut open: Vec<_> = self.calls.drain().map(|(_, call)| call).filter(|call| !call.ended).collect();
        open.sort_by_key(|call| call.key.0);
        for Call { key, content, .. } in open {
            for (media_type, content) in content {
                steps.push(Step::Item(item::Step::Attach { key, media_type, content }));
            }
            steps.push(Step::Item(item::Step::Complete { key }));
        }
        steps
    }
}

impl Call {
    fn given(&self) -> Option<ItemInput> {
        let command = self.input.as_ref().and_then(|input| runs(self.kind.as_deref(), input));
        match (self.kind.as_deref(), command) {
            (_, Some(command)) => Some(ItemInput::Command(command)),
            (Some("edit" | "delete" | "move"), _) if !self.paths.is_empty() => {
                Some(ItemInput::Edit(self.paths.clone()))
            }
            _ => self.input.as_ref().map(|input| ItemInput::Tool(input.json.clone())),
        }
    }

    /// The images a call read, which Antigravity gives only as where they are. They are told by their names, so that
    /// the daemon opens no other file an agent reads.
    fn images(&self) -> impl Iterator<Item = PathBuf> {
        let named_an_image = |path: &&String| {
            let extension = Path::new(path).extension().and_then(|extension| extension.to_str());
            extension
                .is_some_and(|extension| IMAGE_EXTENSIONS.iter().any(|image| extension.eq_ignore_ascii_case(image)))
        };
        let read = self.kind.as_deref() == Some("read");
        self.paths.iter().filter(move |_| read).filter(named_an_image).map(PathBuf::from)
    }
}

/// Of the kinds of image [`image_type`] tells.
const IMAGE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

/// The command a call of `kind` given `input` runs, if it runs one.
fn runs(kind: Option<&str>, input: &Input) -> Option<String> {
    if !matches!(kind, Some("execute") | None) {
        return None;
    }
    ["CommandLine", "command_line", "commandLine", "command"].iter().find_map(|wanted| {
        let (_, text) = input.texts.iter().find(|(name, _)| name == wanted)?;
        Some(text.clone()).filter(|text| !text.trim().is_empty())
    })
}

/// What a command printed, where Antigravity opens it by saying how the command exited, which the call's ending says.
fn printed(text: &str, exit: i64) -> &str {
    text.strip_prefix(&format!("Command exited with code {exit}.\n\nCommand output:\n")).unwrap_or(text)
}

fn parts(content: Each<ToolContent>, exit: Option<i64>, steps: &mut Vec<Step>) -> Vec<(String, Vec<u8>)> {
    let mut parts = Vec::new();
    for (number, part) in content.0.into_iter().enumerate() {
        let part = match part {
            Maybe::Expected(ToolContent::Content { content: Block::Text { text } }) => {
                let text = exit.map_or(text.as_str(), |exit| printed(&text, exit)).to_owned();
                ("text/plain".to_owned(), text.into_bytes())
            }
            Maybe::Expected(ToolContent::Diff { path, new_text }) => {
                ("text/plain".to_owned(), format!("The new text of {path}:\n{new_text}").into_bytes())
            }
            Maybe::Expected(ToolContent::Content { content: Block::Image { data, mime_type } }) => (mime_type, data.0),
            Maybe::Expected(ToolContent::Content { content: Block::Resource { resource: Embedded { blob } } }) => {
                match blob.and_then(|blob| Some((image_type(&blob.0)?.to_owned(), blob.0))) {
                    Some(image) => image,
                    None => continue,
                }
            }
            // A terminal is one Lithium does not offer.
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
            parts.push(part);
        }
    }
    parts
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ServerCapabilities {
    pub version: u64,
    /// Resumes a session without replaying it; else `load` loads one, replaying it.
    pub resume: bool,
    pub load: bool,
    pub prompts: Prompts,
    /// As `agy` from 1.5.0 takes one; before, it refused one.
    pub steers: bool,
    /// Under `_meta.antigravity.systemPrompt.append`, as it says under its capabilities' `_meta`.
    pub appends: bool,
}

pub(crate) fn initialized(result: &RawValue) -> Option<ServerCapabilities> {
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
    Some(ServerCapabilities {
        version: answer.protocol_version,
        resume,
        load: capabilities.load_session.unwrap_or(false),
        prompts,
        steers,
        appends: appends == Some(&serde_json::Value::Bool(true)),
    })
}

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

pub(crate) fn opened(result: &RawValue) -> Option<String> {
    Some(serde_json::from_str::<NewSessionAnswer>(result.get()).ok()?.session_id).filter(|id| !id.is_empty())
}

#[derive(Debug, Default)]
pub(crate) struct Configurable {
    /// Otherwise a mode is set by the protocol's own call for it.
    pub mode_option: Option<String>,
    pub modes: Vec<String>,
    names: HashMap<String, String>,
    pub mode: Option<String>,
    pub model_option: Option<String>,
    pub models: Vec<Model>,
    pub model: Option<String>,
    /// Until they are taken.
    pub commands: Option<Commands>,
    pub thinking: Option<ThoughtLevel>,
    /// Shared by every session of the daemon's Antigravity.
    pub levels: Levels,
}

/// Each model's option as the first session on it offered it, its default the level that session ran at; `None` for a
/// model that offered none.
pub(crate) type Levels = Arc<Mutex<HashMap<String, Option<ModelOption>>>>;

/// Of the protocol's `thought_level` category.
#[derive(Clone, Debug)]
pub(crate) struct ThoughtLevel {
    pub option: ModelOption,
    pub current: Option<String>,
}

impl Configurable {
    pub(crate) fn observing(levels: Levels) -> Self {
        Self { levels, ..Self::default() }
    }

    pub(crate) fn settings(&self) -> Settings {
        let mode = self.mode.as_ref().and_then(|mode| {
            let named = self.names.get(mode).and_then(|name| Setting::new(name.to_lowercase()));
            named.or_else(|| Setting::new(mode.clone()))
        });
        Settings { model: self.model.clone().and_then(Setting::new), mode, runtime_mode: None, plan: false }
    }

    pub(crate) fn thinking_chosen(&self, chosen: &Options) -> Option<(String, String)> {
        let thinking = self.thinking.as_ref()?;
        let level = chosen.get(&thinking.option.id)?;
        let offered = thinking.option.values.iter().any(|value| value.id == level.id);
        (offered && thinking.current.as_ref() != Some(&level.id))
            .then(|| (thinking.option.id.clone(), level.id.clone()))
    }

    pub(crate) fn hear_answer(&mut self, result: &RawValue) {
        let Ok(answer) = serde_json::from_str::<SessionAnswer>(result.get()) else { return };
        if let Some(ModeState { current_mode_id, available_modes }) = answer.modes {
            let modes: Vec<_> = available_modes.into_iter().flat_map(Each::readable).collect();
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

    pub(crate) fn hear_update(
        &mut self,
        session: &str,
        params: Option<&RawValue>,
        turn: Option<&mut Translator>,
    ) -> Vec<Step> {
        let mut steps = Vec::new();
        let Some(Ok(params)) = params.map(|params| serde_json::from_str::<UpdateParams>(params.get())) else {
            steps.push(Step::Skipped("an update that is not of the expected shape".to_owned()));
            return steps;
        };
        if params.session_id != session {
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
            SessionUpdate::CurrentModeUpdate { current_mode_id: Some(mode) } => self.mode = Some(mode),
            SessionUpdate::ConfigOptionUpdate { config_options: Some(options) } => self.hear_options(options),
            SessionUpdate::AvailableCommandsUpdate { available_commands: Some(commands) } => {
                self.commands = Some(offered(commands));
            }
            other => {
                if let Some(turn) = turn {
                    turn.project(other, &mut steps);
                }
            }
        }
        steps
    }

    fn hear_options(&mut self, options: Each<ConfigOption>) {
        let mut thinking = None;
        for option in options.readable() {
            let ConfigOption { id: Some(id), category: Some(category), current_value, options, name } = option else {
                continue;
            };
            let choices: Vec<Choice> = options
                .into_iter()
                .flat_map(|options| options.0)
                .filter_map(Maybe::expected)
                .flat_map(|listed| match listed {
                    Listed::One(choice) => vec![choice],
                    Listed::Group { options } => options.readable().collect(),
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
                                project: None,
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
                    thinking = Some(ThoughtLevel { option: ModelOption { id, label, values }, current: current_value });
                }
                _ => {}
            }
        }
        // An update names every option the session has, so one that names no thinking says the model has none.
        self.thinking = thinking;
        self.observe();
    }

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

/// Otherwise the session's default, in which Antigravity asks as its own settings say and Lithium answers as the user's
/// mode does.
pub(crate) fn mode_for(selection: &Selection, modes: &[String]) -> String {
    // A mode may be named by an address that ends in its name.
    let named = |name: &str| modes.iter().find(|mode| mode.rsplit('#').next() == Some(name));
    let planning = if selection.plan { named("plan").or_else(|| named("architect")) } else { None };
    let auto = if selection.mode == RuntimeMode::Auto { named("auto") } else { None };
    planning.or(auto).cloned().unwrap_or_else(|| "default".to_owned())
}

/// A read is allowed unasked but in Auto, where Antigravity's own Auto has already judged what it asks. A read of the
/// daemon's own tools is allowed in every mode, as the other providers allow it, and one that acts is asked about as any
/// other.
pub(crate) fn allowed_unasked(mode: RuntimeMode, kind: Option<&str>, own_read: bool) -> bool {
    let reads = matches!(kind, Some("read" | "search" | "think"));
    let edits = matches!(kind, Some("edit" | "delete" | "move"));
    match mode {
        RuntimeMode::ApprovalRequired => reads || own_read,
        RuntimeMode::AutoAcceptEdits => reads || edits || own_read,
        RuntimeMode::Auto => own_read,
        RuntimeMode::FullAccess => true,
    }
}

pub(crate) const UNKNOWN_REASON: &str = "Antigravity ended the turn for a reason Lithium does not know.";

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

/// What the prompt answered used, or `None` where Antigravity does not say. Its subagents' is not in it, nor said
/// anywhere.
pub(crate) fn used(result: &RawValue) -> Option<Tokens> {
    let usage = serde_json::from_str::<PromptAnswer>(result.get()).ok()?.usage?;
    Some(Tokens {
        input: usage.input_tokens,
        cache_read: usage.cached_read_tokens.unwrap_or(0),
        cache_write: usage.cached_write_tokens.unwrap_or(0),
        output: usage.output_tokens,
        thinking: usage.thought_tokens,
    })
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
    /// The protocol gives an object of resuming's own options; a `false` turns it off.
    #[serde(default)]
    resume: Option<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewSessionAnswer {
    session_id: String,
}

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

/// Those Antigravity carries out itself; every other it offers is a prompt for the model, which is offered as a skill.
const CARRIED_OUT: [&str; 3] = ["compact", "goal", "schedule"];

/// As a session offers them, its commands and skills apart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Commands {
    pub commands: Vec<Command>,
    pub skills: Vec<Skill>,
}

fn offered(available: Each<AvailableCommand>) -> Commands {
    let mut named = HashSet::new();
    let text = |text: Option<String>| text.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty());
    let mut offered = Commands::default();
    let available = available.0.into_iter().filter_map(Maybe::expected);
    for command in available.filter(|command| !command.name.trim().is_empty() && named.insert(command.name.clone())) {
        let description = text(command.description);
        if CARRIED_OUT.contains(&command.name.as_str()) {
            let hint = text(command.input.and_then(|input| input.hint));
            offered.commands.push(Command { name: command.name, description, hint });
        } else {
            offered.skills.push(Skill { name: command.name, description });
        }
    }
    offered
}

/// Runs where a prompt starts with `/` and its name.
#[derive(Deserialize)]
struct AvailableCommand {
    name: String,
    #[serde(default, deserialize_with = "lenient")]
    description: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    input: Option<AvailableCommandInput>,
}

#[derive(Deserialize)]
struct AvailableCommandInput {
    #[serde(default, deserialize_with = "lenient")]
    hint: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptAnswer {
    #[serde(default, deserialize_with = "lenient")]
    stop_reason: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    usage: Option<PromptUsage>,
}

/// None of it is within another but for the thoughts, which are within the output.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptUsage {
    input_tokens: u64,
    output_tokens: u64,
    #[serde(default, deserialize_with = "lenient")]
    cached_read_tokens: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    cached_write_tokens: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    thought_tokens: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateParams<'a> {
    session_id: String,
    #[serde(borrow)]
    update: &'a RawValue,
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
    #[serde(rename_all = "camelCase")]
    AvailableCommandsUpdate {
        #[serde(default, deserialize_with = "lenient")]
        available_commands: Option<Each<AvailableCommand>>,
    },
    #[serde(rename_all = "camelCase")]
    CurrentModeUpdate {
        #[serde(default, deserialize_with = "lenient")]
        current_mode_id: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    ConfigOptionUpdate {
        #[serde(default, deserialize_with = "lenient")]
        config_options: Option<Each<ConfigOption>>,
    },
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
    #[serde(default, deserialize_with = "lenient")]
    raw_output: Option<Returned>,
    #[serde(default, rename = "_meta", deserialize_with = "lenient")]
    meta: Option<CallMeta>,
}

/// What Antigravity says a call returned, beside its content.
#[derive(Deserialize)]
#[serde(untagged)]
enum Returned {
    /// As it says why a call failed.
    Words(String),
    /// As it says how a command exited.
    Exited { exit_code: i64 },
}

impl Returned {
    fn words(&self) -> Option<&str> {
        match self {
            Returned::Words(words) => Some(words),
            Returned::Exited { .. } => None,
        }
    }

    fn exit(&self) -> Option<i64> {
        match self {
            Returned::Words(_) => None,
            Returned::Exited { exit_code } => Some(*exit_code),
        }
    }
}

#[derive(Deserialize)]
struct CallMeta {
    #[serde(default, deserialize_with = "lenient")]
    is_mcp_tool_call: Option<bool>,
}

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
    Image {
        data: Bytes,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
    Resource {
        resource: Embedded,
    },
    #[serde(other)]
    Other,
}

/// A resource's bytes, which may be an image's; one that holds text has none.
#[derive(Deserialize)]
struct Embedded {
    #[serde(default, deserialize_with = "lenient")]
    blob: Option<Bytes>,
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
    raw_input: Option<CallNames>,
}

/// The server and tool of a call through Antigravity's `call_mcp_tool`, or the command a call runs.
#[derive(Deserialize)]
struct CallNames {
    #[serde(default, rename = "ServerName", deserialize_with = "lenient")]
    server: Option<String>,
    #[serde(default, rename = "ToolName", deserialize_with = "lenient")]
    tool: Option<String>,
    #[serde(default, rename = "CommandLine", deserialize_with = "lenient")]
    command: Option<String>,
}

impl NamedCall {
    /// Of the daemon's tools, by the server and tool the input of `call_mcp_tool`, titled `MCP Tool <tool>`, names, or
    /// else by a title of `Run mcp_<server>_<tool>` on a call that runs no command.
    fn own_read(&self) -> bool {
        let title = self.title.as_deref().unwrap_or("").trim();
        let tool = |prefix: &str| {
            let tool = title.strip_prefix(prefix)?;
            let tool = tool.strip_suffix('?').unwrap_or(tool);
            let named = !tool.is_empty() && tool.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            (named && crate::tools::reading().any(|reading| reading == tool)).then_some(tool)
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

/// Never blank: an input that would show nothing, as `{}`, `""`, or `null`, is no input, and fails to read.
#[derive(Clone)]
struct Input {
    /// An object's fields each on a line of its own, in the order Antigravity wrote them.
    shown: String,
    /// An object's fields in the order Antigravity wrote them.
    json: String,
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

            fn visit_map<A: MapAccess<'de>>(self, fields: A) -> Result<Input, A::Error> {
                let fields = Fields::deserialize(MapAccessDeserializer::new(fields))?;
                let (shown, json) = (fields.lines(), fields.json());
                let texts = fields.0.into_iter().filter_map(|(name, value)| match value {
                    serde_json::Value::String(text) => Some((name, text)),
                    _ => None,
                });
                Self::shown(shown, json, texts.collect())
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

    impl Translator {
        fn update(&mut self, params: Option<&RawValue>) -> Vec<Step> {
            Configurable::default().hear_update(&self.session.clone(), params, Some(self))
        }
    }

    fn update(update: Value) -> Box<RawValue> {
        raw(&json!({"sessionId": "s", "update": update}))
    }

    #[test]
    fn a_call_is_given_its_command_its_files_or_its_input_as_written_each_time_that_changes() {
        let mut translator = Translator::new("s");
        let mut read = |update: &str| {
            let line = format!(r#"{{"sessionId":"s","update":{update}}}"#);
            let steps = translator.update(Some(&RawValue::from_string(line).unwrap()));
            steps.into_iter().filter(|step| matches!(step, Step::Item(item::Step::Input { .. }))).collect::<Vec<_>>()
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

        let input = |key, given| vec![Step::Item(item::Step::Input { key: Key(key), given })];
        assert_eq!(
            given,
            [
                input(1, ItemInput::Command("touch a".to_owned())),
                vec![],
                input(2, ItemInput::Edit(vec!["/work/a.txt".to_owned()])),
                input(3, ItemInput::Tool(r#"{"Prompt":"tick","DurationSeconds":30}"#.to_owned())),
                input(3, ItemInput::Tool(r#"{"Prompt":"tock"}"#.to_owned())),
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
        Step::Item(item::Step::Start { key: Key(key), kind, text: text.to_owned() })
    }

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
                Step::Item(item::Step::Complete { key: Key(1) }),
                start(2, ItemKind::AssistantText, "\nRan "),
                Step::Item(item::Step::Append { key: Key(2), text: "it.".to_owned() }),
                Step::Item(item::Step::Complete { key: Key(2) }),
                start(3, ItemKind::ToolCall, "ls"),
            ]
        );
    }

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
                Step::Item(item::Step::Attach {
                    key: Key(1),
                    media_type: "text/plain".to_owned(),
                    content: b"done".to_vec()
                }),
                Step::Item(item::Step::Complete { key: Key(1) }),
                Step::Item(item::Step::Append { key: Key(2), text: " tick".to_owned() }),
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
                Step::Item(item::Step::Attach {
                    key: Key(1),
                    media_type: "text/plain".to_owned(),
                    content: b"denied".to_vec()
                }),
                Step::Item(item::Step::Attach {
                    key: Key(1),
                    media_type: "text/plain".to_owned(),
                    content: b"The new text of /x:\nnew".to_vec()
                }),
                Step::Item(item::Step::Fail { key: Key(1) }),
            ]
        );
    }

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
        assert!(steps.contains(&Step::Item(item::Step::Attach {
            key: Key(1),
            media_type: "text/plain".to_owned(),
            content: b"kept".to_vec()
        })));
        let context = Step::Context(ContextUsage { used: 1, size: Some(2) });
        assert!(steps.ends_with(&[Step::Item(item::Step::Complete { key: Key(1) }), context]), "{steps:?}");
    }

    #[test]
    fn an_update_for_another_session_changes_nothing() {
        let mut translator = Translator::new("s");
        let other = raw(&json!({"sessionId": "t", "update": chunk("agent_message_chunk", "Hi")}));

        assert_eq!(translator.update(Some(&other)), [Step::Skipped("an update for another session".to_owned())]);
    }

    #[test]
    fn a_permission_request_names_its_call_its_input_in_order_and_its_once_options() {
        let mut translator = Translator::new("s");
        translator.update(Some(&update(json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "touch a"}))));
        // Written out, since the fields' order matters, which a JSON object built here would not keep.
        let request = r#"{"sessionId":"s","toolCall":{"toolCallId":"c","title":"touch a","rawInput":{"CommandLine":"touch a","WaitMsBeforeAsync":5000}},"options":[{"optionId":"always","kind":"allow_always"},{"optionId":"allow","kind":"allow_once"},{"optionId":"deny","kind":"reject_once"},7]}"#;

        let asked = translator.permission(Some(&RawValue::from_string(request.to_owned()).unwrap())).unwrap();

        assert_eq!(
            asked,
            PermissionPrompt {
                text: "touch a".to_owned(),
                detail: "CommandLine: touch a\nWaitMsBeforeAsync: 5000".to_owned(),
                call: Some(Key(1)),
                kind: None,
                own_read: false,
                allow_once: Some("allow".to_owned()),
                allow_always: Some("always".to_owned()),
                reject_once: Some("deny".to_owned()),
            }
        );
    }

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

    #[test]
    fn only_a_call_of_one_of_the_daemons_own_tools_that_reads_is_taken_for_one() {
        let own_read = |title: &str, input: Value| {
            let request = json!({"sessionId": "s", "toolCall": {"toolCallId": "c", "title": title, "rawInput": input},
                "options": []});
            Translator::new("s").permission(Some(&raw(&request))).unwrap().own_read
        };
        let through = |server: &str, tool: &str| json!({"ServerName": server, "ToolName": tool});

        assert!(own_read("Run mcp_lithium_task_status?", json!({"task": "t"})));
        assert!(own_read("MCP Tool task_status", through("lithium", "task_status")));
        assert!(!own_read("MCP Tool task_status", through("docs", "task_status")));
        assert!(!own_read("MCP Tool pull_request_merge", through("lithium", "pull_request_merge")));
        assert!(!own_read("Run mcp_lithium_task_status", json!({"CommandLine": "rm -rf x"})));
        assert!(!own_read("Run mcp_docs_task_status", json!({})));
        assert!(!own_read("Run mcp_lithium_rm", json!({})));
    }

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
                Step::Item(item::Step::Complete { key: Key(1) }),
            ]
        );
    }

    #[test]
    fn a_call_open_as_the_turn_ends_well_ends_with_what_it_had_returned() {
        let mut translator = Translator::new("s");
        let call = json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "ls", "status": "in_progress",
            "content": [{"type": "content", "content": {"type": "text", "text": "so far"}}]});
        translator.update(Some(&update(call)));

        assert_eq!(
            translator.end(),
            [
                Step::Item(item::Step::Attach {
                    key: Key(1),
                    media_type: "text/plain".to_owned(),
                    content: b"so far".to_vec()
                }),
                Step::Item(item::Step::Complete { key: Key(1) }),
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

    #[test]
    fn the_answer_to_initialize_says_the_version_and_how_a_session_is_resumed_or_else_nothing() {
        let read = |answer: Value| initialized(&raw(&answer));

        let resumes = json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true,
            "sessionCapabilities": {"resume": {}, "made_up": 7}}, "authMethods": [{"made": "up"}]});
        assert_eq!(
            read(resumes),
            Some(ServerCapabilities { version: 1, resume: true, load: true, ..ServerCapabilities::default() })
        );
        let odd = json!({"protocolVersion": 2, "agentCapabilities": {"loadSession": "yes", "sessionCapabilities": 7}});
        assert_eq!(
            read(odd),
            Some(ServerCapabilities { version: 2, resume: false, load: false, ..ServerCapabilities::default() })
        );
        let turned_off = json!({"protocolVersion": 1, "agentCapabilities": {"sessionCapabilities": {"resume": false}}});
        assert_eq!(
            read(turned_off),
            Some(ServerCapabilities { version: 1, resume: false, load: false, ..ServerCapabilities::default() })
        );
        let null = json!({"protocolVersion": 1, "agentCapabilities": {"sessionCapabilities": {"resume": null}}});
        assert_eq!(
            read(null),
            Some(ServerCapabilities { version: 1, resume: false, load: false, ..ServerCapabilities::default() })
        );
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
