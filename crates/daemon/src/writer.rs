//! Each provider runs once per text, keeping no session, with none of the user's tools, tool servers, or hooks, which
//! could act on what it is given. What it is given goes to the provider through its own program, and nowhere else.

mod claude;
mod codex;

pub use claude::claude;
pub use codex::codex;

use crate::accounts::LaunchSetup;
use crate::agent::ListFuture;
use crate::attachments::Attached;
use lithium_protocol::{Options, Writer as Chosen};
use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

pub(crate) const WRITING_LIMIT: Duration = Duration::from_secs(180);

pub struct WriteInput {
    pub folder: PathBuf,
    pub prompt: String,
    pub schema: Value,
    /// Shown to it only where it takes images.
    pub images: Vec<Attached>,
    /// Writes in a folder of its own rather than the thread's.
    pub apart: bool,
    /// `None` for the provider's own default.
    pub model: Option<String>,
    pub options: Options,
    pub models: Arc<dyn Fn() -> ListFuture + Send + Sync>,
}

pub type WriteFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;

/// The error is for the user, saying why nothing was written.
pub type WriteFn = Arc<dyn Fn(WriteInput) -> WriteFuture + Send + Sync>;

#[derive(Clone)]
pub(crate) struct Writer {
    chosen: Chosen,
    provider: String,
    write: Option<WriteFn>,
    models: Arc<dyn Fn() -> ListFuture + Send + Sync>,
}

pub(crate) struct WriteRequest {
    pub(crate) prompt: String,
    pub(crate) keys: &'static [(&'static str, Kind)],
    pub(crate) images: Vec<Attached>,
    pub(crate) apart: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Text,
    /// The provider may leave it out when it is false.
    Flag,
}

impl WriteRequest {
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
    pub(crate) fn new(
        chosen: Chosen,
        provider: String,
        write: Option<WriteFn>,
        models: Arc<dyn Fn() -> ListFuture + Send + Sync>,
    ) -> Self {
        Self { chosen, provider, write, models }
    }

    pub(crate) fn for_machine(mut self, standing: crate::machines::Standing) -> Self {
        if !standing.takes_work() {
            self.write = None;
        }
        self
    }

    pub(crate) fn can_write(&self) -> bool {
        self.write.is_some()
    }

    pub(crate) async fn write(&self, folder: &Path, asked: &WriteRequest) -> Result<Value, String> {
        let Some(write) = &self.write else {
            return Err(format!(
                "No text generation provider is available: this daemon cannot write with \"{}\".",
                self.chosen.agent
            ));
        };
        let writing = WriteInput {
            folder: folder.to_owned(),
            prompt: asked.prompt.clone(),
            schema: asked.schema(),
            images: asked.images.clone(),
            apart: asked.apart,
            model: self.chosen.model.clone(),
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

/// A provider's program writes under these, so that nothing is written under another sign-in.
pub(crate) fn variables(launching: &LaunchSetup) -> Vec<(String, OsString)> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    launching.now().variables(home.as_deref()).collect()
}

pub(crate) fn variable_pairs(variables: &[(String, OsString)]) -> Vec<(&str, &OsStr)> {
    variables.iter().map(|(name, value)| (name.as_str(), value.as_os_str())).collect()
}

pub(crate) fn limited(value: &str, most: usize) -> String {
    match value.char_indices().nth(most) {
        Some((end, _)) => format!("{}\n\n[truncated]", &value[..end]),
        None => value.to_owned(),
    }
}

pub(crate) fn printed_text(stderr: &[u8], stdout: &[u8]) -> String {
    let said = String::from_utf8_lossy(stderr).trim().to_owned();
    if said.is_empty() { String::from_utf8_lossy(stdout).trim().to_owned() } else { said }
}

/// A provider's reply may say more around the object. `text` itself where it has none.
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
    use lithium_protocol::ModelList;
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;

    fn claude_stand_in(directory: &TestDirectory, launching: LaunchSetup) -> (Writer, PathBuf) {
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
        let git = Git::with_settings("/dev/null").with_variables(&[("PATH", OsStr::new(&path))]);
        let chosen = Chosen { agent: "claude".to_owned(), model: None, options: Options::new() };
        let unlisted =
            Arc::new(|| -> ListFuture { Box::pin(async { ModelList::Unavailable { reason: String::new() } }) });
        (Writer::new(chosen, "Claude".to_owned(), Some(claude_writer(&git, launching)), unlisted), bin)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn claude_writes_with_no_tools_and_answers_with_its_results_object() {
        let directory = TestDirectory::new();
        let (writer, bin) = claude_stand_in(&directory, LaunchSetup::default());

        let asked = WriteRequest::texts("Write it.".to_owned(), &[("subject", Kind::Text), ("body", Kind::Text)]);
        let written = writer.write(&bin, &asked).await.unwrap();

        assert_eq!(written, json!({ "subject": "Add the greeting", "body": "" }));
        let args = std::fs::read_to_string(bin.join("claude.args")).unwrap();
        assert!(args.starts_with("[-p][--output-format][json][--json-schema]"), "{args}");
        let rest = "[--tools][][--disable-slash-commands][--no-session-persistence][--strict-mcp-config]\
                    [--permission-mode][dontAsk]";
        assert!(args.ends_with(rest) && !args.contains("[--model]"), "{args}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn claude_writes_under_the_accounts_own_settings() {
        let directory = TestDirectory::new();
        let arguments = vec!["--settings".to_owned(), "account.json".to_owned()];
        let launching = LaunchSetup::of(crate::accounts::Setup { arguments, ..Default::default() });
        let (writer, bin) = claude_stand_in(&directory, launching);
        let account = r#"{
            // The account's own endpoint.
            "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:9" },
            "disableAllHooks": false,
        }"#;
        std::fs::write(bin.join("account.json"), account).unwrap();

        let asked = WriteRequest::texts("Write it.".to_owned(), &[("subject", Kind::Text), ("body", Kind::Text)]);
        writer.write(&bin, &asked).await.unwrap();

        let args = std::fs::read_to_string(bin.join("claude.args")).unwrap();
        let settings = args.split_once("[--settings][").and_then(|(_, rest)| rest.split_once("][--tools]"));
        let settings: Value = serde_json::from_str(settings.expect("claude is given settings").0).unwrap();
        let expected = json!({ "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:9" }, "disableAllHooks": true });
        assert_eq!(settings, expected);
    }

    use super::claude as claude_writer;
}
