//! The text Null Code has written for the user, a new thread's title, a new worktree's branch's name, a commit's
//! message, and a pull request's title and description, written by the user's own provider under his own sign-in, as
//! T3 Code has its text generation write them: by the one provider and model the user chose for all of them, which
//! [`Writer`](nullcode_protocol::Writer) holds, each provider run as T3 Code runs it, once for each text, keeping no
//! session, with none of the user's tools, tool servers, or hooks, which could act on what it is given, and answering
//! in the shape a schema gives. What it is given goes to the provider through its own program, and nowhere else.

mod claude;
mod codex;

pub use claude::claude;
pub use codex::codex;

use crate::accounts::Launching;
use crate::agent::ListFuture;
use crate::attachments::Attached;
use nullcode_protocol::{Options, Writer as Chosen};
use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// How long a provider may take to write, as long as T3 Code gives each.
pub(crate) const WRITING_LIMIT: Duration = Duration::from_secs(180);

/// What one provider is asked to write, and on what, as its writer is handed it.
pub struct Writing {
    /// The folder it writes in, which is the thread's.
    pub folder: PathBuf,
    pub prompt: String,
    /// The JSON Schema of the object it is to answer with.
    pub schema: Value,
    /// The images the user attached to what it writes from, which it is shown where it takes them.
    pub images: Vec<Attached>,
    /// Whether it writes in a folder of its own rather than the thread's, as T3 Code has Claude write a thread's
    /// title.
    pub apart: bool,
    /// The model chosen, or none for the provider's own.
    pub model: Option<String>,
    /// The values chosen for the model's options, by the option's id.
    pub options: Options,
    /// Lists the models the provider offers.
    pub models: Arc<dyn Fn() -> ListFuture + Send + Sync>,
}

pub type WriteFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;

/// How one provider writes what it is asked: it answers with the object it wrote, or says, for the user, why it wrote
/// nothing.
pub type Write = Arc<dyn Fn(Writing) -> WriteFuture + Send + Sync>;

/// The provider asked for text, how it lists its models, and what it is chosen to write on, as the user chose.
#[derive(Clone)]
pub(crate) struct Writer {
    chosen: Chosen,
    /// The provider's name, as T3 Code names it in what it says of the writing.
    provider: String,
    write: Option<Write>,
    models: Arc<dyn Fn() -> ListFuture + Send + Sync>,
}

/// What is asked of the provider, and the shape of what it answers with.
pub(crate) struct Asked {
    pub(crate) prompt: String,
    /// The keys of the object it answers with, and what each holds.
    pub(crate) keys: &'static [(&'static str, Kind)],
    pub(crate) images: Vec<Attached>,
    pub(crate) apart: bool,
}

/// What an answer's key holds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Text,
    /// A boolean, which the provider may leave out, when it is false.
    Flag,
}

impl Asked {
    /// `prompt`, answered with the string keys `keys`.
    pub(crate) fn texts(prompt: String, keys: &'static [(&'static str, Kind)]) -> Self {
        Self { prompt, keys, images: Vec::new(), apart: false }
    }

    fn schema(&self) -> Value {
        let kind = |kind: Kind| match kind {
            Kind::Text => json!({ "type": "string" }),
            Kind::Flag => json!({ "type": "boolean" }),
        };
        let properties: serde_json::Map<String, Value> =
            self.keys.iter().map(|(key, of)| ((*key).to_owned(), kind(*of))).collect();
        let required: Vec<&str> = self.keys.iter().map(|(key, _)| *key).collect();
        json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
    }

    /// Whether `written` is an object of the shape asked.
    fn fits(&self, written: &Value) -> bool {
        self.keys.iter().all(|(key, kind)| match (kind, written.get(key)) {
            (Kind::Text, Some(value)) => value.is_string(),
            (Kind::Text, None) => false,
            (Kind::Flag, Some(value)) => value.is_boolean(),
            (Kind::Flag, None) => true,
        })
    }
}

impl Writer {
    /// The provider of `chosen`, named `provider`, which writes by `write`, or cannot write if it is `None`, and lists
    /// its models by `models`.
    pub(crate) fn new(
        chosen: Chosen,
        provider: String,
        write: Option<Write>,
        models: Arc<dyn Fn() -> ListFuture + Send + Sync>,
    ) -> Self {
        Self { chosen, provider, write, models }
    }

    /// Whether this daemon can have the provider write at all.
    pub(crate) fn can_write(&self) -> bool {
        self.write.is_some()
    }

    /// Has the provider write what `asked` asks, in `folder`, and returns the object it answered with. The error says,
    /// for the user, why nothing was written.
    pub(crate) async fn write(&self, folder: &Path, asked: &Asked) -> Result<Value, String> {
        let Some(write) = &self.write else {
            return Err(format!(
                "No text generation provider is available: this daemon cannot write with \"{}\".",
                self.chosen.agent
            ));
        };
        let writing = Writing {
            folder: folder.to_owned(),
            prompt: asked.prompt.clone(),
            schema: asked.schema(),
            images: asked.images.clone(),
            apart: asked.apart,
            model: self.chosen.model.as_ref().map(|model| model.id.clone()),
            options: self.chosen.options.clone(),
            models: Arc::clone(&self.models),
        };
        let written = write(writing).await?;
        match asked.fits(&written) {
            true => Ok(written),
            false => Err(format!("{} returned invalid structured output.", self.provider)),
        }
    }
}

/// The variables of the account `launching` starts, each with its value as its program is given it, which a
/// provider's program writes under, as T3 Code runs an instance's text generation in the instance's environment.
pub(crate) fn variables(launching: &Launching) -> Vec<(String, OsString)> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    launching.now().variables(home.as_deref()).collect()
}

/// `variables` as a program is handed them besides the daemon's environment.
pub(crate) fn given(variables: &[(String, OsString)]) -> Vec<(&str, &OsStr)> {
    variables.iter().map(|(name, value)| (name.as_str(), value.as_os_str())).collect()
}

/// `value`, cut to `most` characters, saying so where it was, as T3 Code cuts each part of what it asks.
pub(crate) fn limited(value: &str, most: usize) -> String {
    match value.char_indices().nth(most) {
        Some((end, _)) => format!("{}\n\n[truncated]", &value[..end]),
        None => value.to_owned(),
    }
}

/// What the program a provider writes with said of why it failed: the end of what it said on its standard error, or
/// else of what it printed.
pub(crate) fn said(stderr: &[u8], stdout: &[u8]) -> String {
    let said = String::from_utf8_lossy(stderr).trim().to_owned();
    if said.is_empty() { String::from_utf8_lossy(stdout).trim().to_owned() } else { said }
}

/// The first JSON object in `text`, as T3 Code finds it in a provider's reply that may say more around it, or `text`
/// itself where it has none.
pub(crate) fn json_object(text: &str) -> &str {
    let text = text.trim();
    let Some(start) = text.find('{') else { return text };
    let (mut depth, mut in_string, mut escaping) = (0usize, false, false);
    for (index, c) in text[start..].char_indices() {
        if in_string {
            match c {
                _ if escaping => escaping = false,
                '\\' => escaping = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return &text[start..start + index + 1];
                }
            }
            _ => {}
        }
    }
    &text[start..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Git;
    use crate::store::tests::TestDirectory;
    use nullcode_protocol::ModelList;
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;

    /// A writer of Claude's, for the account `launching` starts, through a stand-in for `claude` in the folder it
    /// returns, which records its arguments beside it and answers as `claude -p` answers with a result's object.
    fn claude_stand_in(directory: &TestDirectory, launching: Launching) -> (Writer, PathBuf) {
        let bin = directory.beside("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let claude = bin.join("claude");
        let script = concat!(
            "#!/bin/sh\nfor argument in \"$@\"; do printf '[%s]' \"$argument\" >> \"$0.args\"; done\ncat > /dev/null\n",
            "echo '[{\"type\":\"system\"},{\"type\":\"result\",\"result\":\"Done.\",",
            "\"structured_output\":{\"subject\":\"Add the greeting\",\"body\":\"\"}}]'\n",
        );
        std::fs::write(&claude, script).unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let git = Git::with_settings("/dev/null").given(&[("PATH", OsStr::new(&path))]);
        let chosen = Chosen { agent: "claude".to_owned(), model: None, options: Options::new() };
        let unlisted =
            Arc::new(|| -> ListFuture { Box::pin(async { ModelList::Unavailable { reason: String::new() } }) });
        (Writer::new(chosen, "Claude".to_owned(), Some(claude_writer(&git, launching)), unlisted), bin)
    }

    /// Claude writes as T3 Code runs it, `claude -p` with no tools and no session, and what it wrote is the object
    /// its result carries, not the reply around it.
    #[tokio::test(flavor = "multi_thread")]
    async fn claude_writes_with_no_tools_and_answers_with_its_results_object() {
        let directory = TestDirectory::new();
        let (writer, bin) = claude_stand_in(&directory, Launching::default());

        let asked = Asked::texts("Write it.".to_owned(), &[("subject", Kind::Text), ("body", Kind::Text)]);
        let written = writer.write(&bin, &asked).await.unwrap();

        assert_eq!(written, json!({ "subject": "Add the greeting", "body": "" }));
        let args = std::fs::read_to_string(bin.join("claude.args")).unwrap();
        assert!(args.starts_with("[-p][--output-format][json][--json-schema]"), "{args}");
        let rest = "[--tools][][--disable-slash-commands][--no-session-persistence][--strict-mcp-config]\
                    [--permission-mode][dontAsk]";
        assert!(args.ends_with(rest) && !args.contains("[--model]"), "{args}");
    }

    /// Claude writes under the settings the account's own `--settings` names, which may name its endpoint or its
    /// credentials, with no hooks over them, as T3 Code merges them, so that nothing is written under another sign-in.
    #[tokio::test(flavor = "multi_thread")]
    async fn claude_writes_under_the_accounts_own_settings() {
        let directory = TestDirectory::new();
        let arguments = vec!["--settings".to_owned(), "account.json".to_owned()];
        let launching = Launching::of(crate::accounts::Setup { arguments, ..Default::default() });
        let (writer, bin) = claude_stand_in(&directory, launching);
        let account = r#"{
            // The account's own endpoint.
            "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:9" },
            "disableAllHooks": false,
        }"#;
        std::fs::write(bin.join("account.json"), account).unwrap();

        let asked = Asked::texts("Write it.".to_owned(), &[("subject", Kind::Text), ("body", Kind::Text)]);
        writer.write(&bin, &asked).await.unwrap();

        let args = std::fs::read_to_string(bin.join("claude.args")).unwrap();
        let settings = args.split_once("[--settings][").and_then(|(_, rest)| rest.split_once("][--tools]"));
        let settings: Value = serde_json::from_str(settings.expect("claude is given settings").0).unwrap();
        let expected = json!({ "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:9" }, "disableAllHooks": true });
        assert_eq!(settings, expected);
    }

    use super::claude as claude_writer;
}
