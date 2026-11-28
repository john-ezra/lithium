//! Antigravity writing, as T3 Code runs it: an `agy acp` of its own, in an empty folder of the daemon's, with one new
//! session, in its default mode, on the model chosen, sent one prompt that asks for the object alone, and refused
//! every tool, file, terminal, and question it asks for, any of which ends the writing. The folder must hold nothing
//! more after than the empty folders Antigravity makes in it as it starts.

use super::rpc::{self, Calls, Incoming, Refusal};
use super::{API_KEY, Antigravity, cancelled, translate};
use crate::accounts::Setup;
use crate::child::Awaited;
use crate::git::actions::Scratch;
use crate::writer::{WRITING_LIMIT, Write, Writing, json_object};
use agent_client_protocol_schema::ProtocolVersion;
use agent_client_protocol_schema::v1::{
    AuthenticateRequest, CancelNotification, ContentBlock, ErrorCode, InitializeRequest, NewSessionRequest,
    PromptRequest, SetSessionConfigOptionRequest, SetSessionModeRequest, TextContent,
};
use serde::Serialize;
use serde_json::Value;
use serde_json::value::RawValue;
use std::path::Path;
use std::sync::Arc;

/// The most Antigravity may write, in characters, as T3 Code allows it.
const MOST_WRITTEN: usize = 128_000;

/// The model that leaves the session on the one Antigravity runs unless told otherwise, as T3 Code names it.
const DEFAULT_MODEL: &str = "antigravity-default";

const FAILED: &str = "Antigravity text generation failed.";
const SIGN_IN: &str = "Antigravity is not signed in. Run `agy` in a terminal and sign in there, then try again.";

/// What the prompt says before what is asked, as T3 Code's does.
const ONLY_THE_INPUT: &str = "Use only the input below. Do not use tools, read or write files, run commands, or ask \
                              questions.\nReturn only the requested JSON object.\n\n";

/// The folders Antigravity makes in the folder it starts in, empty, before its first prompt, as T3 Code knows them.
const ITS_OWN: [&str; 4] = [".agents", ".agents/skills", ".gemini", ".gemini/skills"];

impl Antigravity {
    /// How Antigravity writes, through an `agy` of its own for each text, saying why it did not with the account's
    /// values and key hidden.
    pub fn writer(&self) -> Write {
        let antigravity = self.clone();
        Arc::new(move |writing| {
            let antigravity = antigravity.clone();
            Box::pin(async move {
                let written = match tokio::time::timeout(WRITING_LIMIT, antigravity.write(writing)).await {
                    Ok(written) => written,
                    Err(_) => Err("Antigravity text generation timed out.".to_owned()),
                };
                written.map_err(|why| antigravity.launching.now().hidden(&why))
            })
        })
    }

    async fn write(&self, writing: Writing) -> Result<Value, String> {
        let scratch =
            Scratch::new().map_err(|error| format!("the daemon cannot make a folder to write in: {error}"))?;
        let folder = std::fs::canonicalize(&scratch.0).map_err(|error| format!("the daemon cannot write: {error}"))?;
        let text = self.converse(&folder, &writing).await?;
        if !holds_only_its_own(&folder) {
            return Err("Antigravity wrote files during text generation.".to_owned());
        }
        if text.is_empty() {
            return Err("Antigravity returned empty text generation output.".to_owned());
        }
        serde_json::from_str(json_object(&text))
            .map_err(|_| "Antigravity returned invalid structured output.".to_owned())
    }

    /// What Antigravity wrote, in a session opened in `folder`, in answer to what `writing` asks.
    async fn converse(&self, folder: &Path, writing: &Writing) -> Result<String, String> {
        let (mut helper, opened) = Helper::open(self, folder, self.launching.now()).await.map_err(said)?;
        let session = translate::opened(&opened).filter(|session| is_uuid_v4(session));
        let Some(session) = session else {
            return Err("Antigravity returned an invalid text helper session ID.".to_owned());
        };
        let mut config = translate::Configurable::default();
        config.hear_answer(&opened);
        match config.mode_option.clone() {
            Some(option) => {
                helper
                    .call(
                        "session/set_config_option",
                        SetSessionConfigOptionRequest::new(session.clone(), option, "default"),
                    )
                    .await
                    .map_err(said)?;
            }
            None if !config.modes.is_empty() => {
                let set = SetSessionModeRequest::new(session.clone(), "default");
                helper.call("session/set_mode", set).await.map_err(said)?;
            }
            None => {}
        }
        if let Some(model) = writing.model.as_deref().filter(|model| *model != DEFAULT_MODEL) {
            if !config.models.is_empty() && !config.models.iter().any(|offered| offered.id == model) {
                return Err(format!(
                    "Antigravity model '{model}' is unavailable for this Google account. Select an available model."
                ));
            }
            if config.model.as_deref() != Some(model) {
                let option = config.model_option.clone().unwrap_or_else(|| "model".to_owned());
                let set = SetSessionConfigOptionRequest::new(session.clone(), option, model);
                let answered = helper.call("session/set_config_option", set).await.map_err(|halted| match halted {
                    Halted::SignIn => SIGN_IN.to_owned(),
                    _ => "Could not select the Antigravity model for text generation.".to_owned(),
                })?;
                config.model = Some(model.to_owned());
                config.hear_answer(&answered);
            }
        }
        // As a thread's session sets it: a level Antigravity refuses as invalid is passed over, leaving its own.
        if let Some((option, level)) = config.thinking_chosen(&writing.options) {
            let set = SetSessionConfigOptionRequest::new(session.clone(), option, level.as_str());
            match helper.call("session/set_config_option", set).await {
                Ok(_) | Err(Halted::Invalid) => {}
                Err(halted) => return Err(said(halted)),
            }
        }
        let text = format!("{ONLY_THE_INPUT}{}", writing.prompt);
        let prompt = PromptRequest::new(session.clone(), vec![ContentBlock::Text(TextContent::new(text))]);
        helper.prompt(&session, prompt).await
    }
}

/// An `agy` started for no thread, only to write or to say which models it offers.
pub(super) struct Helper {
    adapter: crate::child::Adapter,
    calls: Calls,
}

/// Why a helper's call got no result.
pub(super) enum Halted {
    /// `agy` would not start, for this reason.
    Unstarted(std::io::Error),
    /// It is not signed in.
    SignIn,
    /// It refused the call, did not answer it, or does not speak version 1 of the protocol.
    Failed,
    /// It refused the call's parameters as invalid.
    Invalid,
    /// It asked for something before it answered, which it was refused, ending the call, for this reason.
    Asked(&'static str),
}

/// What a halted writing says, as T3 Code says it.
fn said(halted: Halted) -> String {
    match halted {
        Halted::Unstarted(error) => format!("Antigravity would not start: {error}"),
        Halted::SignIn => SIGN_IN.to_owned(),
        Halted::Failed | Halted::Invalid => FAILED.to_owned(),
        Halted::Asked(refusal) => refusal.to_owned(),
    }
}

impl Helper {
    /// An `agy` of `antigravity`'s, started as `setup` says for no thread in `folder`, that has agreed on version 1
    /// of the protocol, signed in as the account says, and opened a session there offered no tools; and what opening
    /// it answered.
    pub(super) async fn open(
        antigravity: &Antigravity,
        folder: &Path,
        setup: Setup,
    ) -> Result<(Self, Box<RawValue>), Halted> {
        let keyed = setup.key.is_some();
        let adapter = (antigravity.launch)(None, folder.to_owned(), None, setup).await.map_err(Halted::Unstarted)?;
        let mut helper = Helper { adapter, calls: Calls::default() };
        let initialized = helper.call("initialize", InitializeRequest::new(ProtocolVersion::V1)).await?;
        if translate::initialized(&initialized).is_none_or(|agreed| agreed.version != 1) {
            return Err(Halted::Failed);
        }
        if keyed {
            helper.call("authenticate", AuthenticateRequest::new(API_KEY)).await?;
        }
        let opened = helper.call("session/new", NewSessionRequest::new(folder.to_owned())).await?;
        Ok((helper, opened))
    }

    /// The result of a call of `method`, which `agy` owes at once, refusing whatever it asks meanwhile.
    async fn call(&mut self, method: &'static str, params: impl Serialize) -> Result<Box<RawValue>, Halted> {
        let (id, line) = self.calls.call(method, params);
        let owed = self.adapter.ask(&line);
        loop {
            let Awaited::Line(line) = self.adapter.awaiting(Some(&owed)).await else { return Err(Halted::Failed) };
            match self.calls.read(&line) {
                Ok(Incoming::Answer { id: answered, outcome }) if answered == id => {
                    return outcome.map_err(|refusal| match refusal.code {
                        ErrorCode::AuthRequired => Halted::SignIn,
                        ErrorCode::InvalidParams => Halted::Invalid,
                        _ => Halted::Failed,
                    });
                }
                Ok(Incoming::Request { id, method, .. }) => {
                    let refusal = refusal_of(&method);
                    self.refuse(id, &method);
                    return Err(Halted::Asked(refusal));
                }
                _ => {}
            }
        }
    }

    /// What Antigravity wrote in answer to `prompt` in `session`, ended at the first tool, file, terminal, or question
    /// it asks for.
    async fn prompt(&mut self, session: &str, prompt: PromptRequest) -> Result<String, String> {
        let (id, line) = self.calls.call("session/prompt", prompt);
        self.adapter.send(&line);
        let mut written = String::new();
        let rejected = loop {
            let Awaited::Line(line) = self.adapter.awaiting(None).await else { return Err(FAILED.to_owned()) };
            match self.calls.read(&line) {
                Ok(Incoming::Answer { id: answered, outcome }) if answered == id => {
                    let result = outcome.map_err(refused)?;
                    let stopped: Value = serde_json::from_str(result.get()).unwrap_or_default();
                    if stopped["stopReason"] == "cancelled" {
                        return Err("Antigravity text generation was cancelled.".to_owned());
                    }
                    return Ok(written.trim().to_owned());
                }
                Ok(Incoming::Request { id, method, .. }) => {
                    let refusal = refusal_of(&method);
                    self.refuse(id, &method);
                    break refusal;
                }
                Ok(Incoming::Notification { method, params }) if method == "session/update" => {
                    let params: Value =
                        params.and_then(|params| serde_json::from_str(params.get()).ok()).unwrap_or_default();
                    let update = &params["update"];
                    match update["sessionUpdate"].as_str() {
                        Some("tool_call" | "tool_call_update") => {
                            break "Antigravity attempted tool work during text generation.";
                        }
                        Some("agent_message_chunk")
                            if params["sessionId"] == session && update["content"]["type"] == "text" =>
                        {
                            let text = update["content"]["text"].as_str().unwrap_or_default();
                            if written.chars().count() + text.chars().count() > MOST_WRITTEN {
                                break "Antigravity text generation exceeded the output limit.";
                            }
                            written.push_str(text);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        };
        self.adapter.send(&rpc::notify("session/cancel", CancelNotification::new(session.to_owned())));
        let _ = self.adapter.write_out().await;
        Err(rejected.to_owned())
    }

    /// Answers `agy`'s request `id`, of `method`, so that it asks no more: a permission request as cancelled, and any
    /// other as one Null Code does not serve.
    fn refuse(&mut self, id: agent_client_protocol_schema::v1::RequestId, method: &str) {
        match method {
            "session/request_permission" => self.adapter.send(&rpc::reply(id, cancelled())),
            _ => self.adapter.send(&rpc::refuse(id)),
        }
    }
}

/// Why the writing ended at a request of `method`, as T3 Code says.
fn refusal_of(method: &str) -> &'static str {
    match method {
        "session/request_permission" => "Antigravity text generation requested a tool permission or user input.",
        _ => "Antigravity text generation requested a tool or user input.",
    }
}

/// Why the writing ended at a call `agy` refused.
fn refused(refusal: Refusal) -> String {
    match refusal.code {
        ErrorCode::AuthRequired => SIGN_IN.to_owned(),
        _ => FAILED.to_owned(),
    }
}

/// Whether `session` is a version 4 UUID, as the session of a helper of T3 Code's must be.
fn is_uuid_v4(session: &str) -> bool {
    let parts: Vec<&str> = session.split('-').collect();
    let sized = parts.iter().map(|part| part.len()).eq([8, 4, 4, 4, 12]);
    let hex = parts.iter().all(|part| part.chars().all(|c| c.is_ascii_hexdigit()));
    let variant = parts.get(3).and_then(|part| part.chars().next()).is_some_and(|c| "89abAB".contains(c));
    sized && hex && parts[2].starts_with('4') && variant
}

/// Whether `folder` holds nothing but the empty folders Antigravity makes in it, none of them a link.
fn holds_only_its_own(folder: &Path) -> bool {
    let mut folders = vec![folder.to_owned()];
    while let Some(next) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else { return false };
        for entry in entries {
            let Ok(entry) = entry else { return false };
            let path = entry.path();
            let named =
                path.strip_prefix(folder).ok().and_then(Path::to_str).is_some_and(|name| ITS_OWN.contains(&name));
            if !named || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                return false;
            }
            folders.push(path);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::child::tests::{Script, playing};
    use nullcode_protocol::{ModelList, Options};
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, Mutex};

    /// Antigravity asked to write that starts on tool work instead has the writing end there, refused and cancelled,
    /// writing nothing, as T3 Code ends it, whatever it would have written after.
    #[tokio::test]
    async fn antigravity_that_starts_on_tool_work_has_the_writing_end_there() {
        let session = "0b6b8a3e-2c1f-4d5e-9a7b-1c2d3e4f5a6b";
        let opened = format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"sessionId\":\"{session}\"}}}}\n");
        let update = |update: &str| {
            format!(
                "{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"{session}\",\"update\":{update}}}}}\n"
            )
        };
        let prompted = [
            update(r#"{"sessionUpdate":"tool_call","toolCallId":"1","title":"Read"}"#),
            update(r#"{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"{\"title\":\"x\"}"}}"#),
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"stopReason\":\"end_turn\"}}\n".to_owned(),
        ]
        .concat();
        let initialized = b"{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"protocolVersion\":1}}\n".to_vec();
        let script = Script { writes: vec![initialized, opened.into_bytes(), prompted.into_bytes()], closing: false };
        let sent = Arc::new(Mutex::new(Vec::new()));
        let launch = playing("Antigravity's agy", vec![script], Arc::clone(&sent), Arc::new(AtomicUsize::new(0)));
        let write = Antigravity::new(move |_| launch()).writer();
        let unlisted = Arc::new(|| -> crate::agent::ListFuture {
            Box::pin(async { ModelList::Unavailable { reason: String::new() } })
        });
        let writing = Writing {
            folder: "/".into(),
            prompt: "Name it.".to_owned(),
            schema: serde_json::json!({}),
            images: Vec::new(),
            apart: false,
            model: None,
            options: Options::new(),
            models: unlisted,
        };

        let written = write(writing).await;

        assert_eq!(written, Err("Antigravity attempted tool work during text generation.".to_owned()));
        let cancelled = || sent.lock().unwrap()[0].last().is_some_and(|line| line.contains("\"session/cancel\""));
        let heard = async {
            while !cancelled() {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), heard).await.expect("the prompt was not cancelled");
        let sent = sent.lock().unwrap()[0].clone();
        assert!(
            sent.iter().any(|line| line.contains("\"session/prompt\"") && line.contains("Use only the input below."))
        );
    }
}
