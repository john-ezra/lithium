//! Edit just the portable preference. Re-encoding either file could change unrelated settings or lose comments.

use crate::claude::launch::{uncommented, without_trailing_commas};
use lithium_protocol::{ProviderSetting, SendId, private_folder};
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, openat, renameat_with, unlinkat};
use rustix::io::Errno;
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::ops::Range;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const LOCAL: &str = "This preference uses a local value that cannot be shared.";
const INVALID: &str = "The provider settings file could not be parsed. It was left alone.";
const CHANGED: &str = "Provider settings changed. Refresh and try again.";

pub(super) struct Native {
    home: PathBuf,
    original: Option<String>,
    document: Document,
}

enum Document {
    Claude(Json),
    Codex(Box<toml_edit::Document<String>>),
}

impl Native {
    pub(super) fn read(provider: &str, home: &Path) -> Result<Self, String> {
        let (file, empty) = match provider {
            "claude" => ("settings.json", "{}\n"),
            "codex" => ("config.toml", ""),
            _ => return Err("Unsupported provider.".into()),
        };
        let original = match directory(home) {
            Ok(dir) => contents(&dir, file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
        .map_err(|_| format!("Cannot safely read {file}. Check that the folder and file are not links."))?;
        let document = Document::parse(provider, original.clone().unwrap_or_else(|| empty.into()))?;
        Ok(Self { home: home.to_owned(), original, document })
    }

    pub(super) fn get(&self, key: ProviderSetting) -> Result<Option<String>, String> {
        let value = match &self.document {
            Document::Claude(json) => json.get(key)?,
            Document::Codex(doc) => {
                let Some(item) = codex_item(doc, key)? else { return Ok(None) };
                let value = item.as_str().ok_or(LOCAL)?;
                if key == ProviderSetting::Attribution {
                    if !value.is_empty() {
                        return Err(LOCAL.into());
                    }
                    Some("off".into())
                } else {
                    Some(value.to_owned())
                }
            }
        };
        match value {
            Some(value) if !key.accepts(self.document.provider(), &value) => Err(LOCAL.into()),
            _ => Ok(value),
        }
    }

    pub(super) fn set(&mut self, key: ProviderSetting, value: Option<&str>) -> Result<(), String> {
        let provider = self.document.provider();
        if value.is_some_and(|v| !key.accepts(provider, v)) {
            return Err(LOCAL.into());
        }
        if self.get(key)?.as_deref() == value {
            return Ok(());
        }
        let edited = match &self.document {
            Document::Claude(json) => json.edit(key, value)?,
            Document::Codex(doc) => edit_codex(doc, key, value)?,
        };
        self.document = Document::parse(provider, edited)?;
        Ok(())
    }

    pub(super) fn save(self) -> Result<(), String> {
        let (file, text) = match &self.document {
            Document::Claude(json) => ("settings.json", json.text.as_str()),
            Document::Codex(doc) => ("config.toml", doc.raw()),
        };
        if self.original.as_deref() == Some(text)
            || self.original.is_none() && ProviderSetting::ALL.into_iter().all(|key| matches!(self.get(key), Ok(None)))
        {
            return Ok(());
        }
        let failed = |_| format!("Cannot safely update {file}.");
        if self.original.is_none() {
            private_folder().recursive(true).create(&self.home).map_err(failed)?;
        }
        let folder = directory(&self.home).map_err(failed)?;
        install(&folder, file, self.original.as_deref(), text).map_err(|error| error.to_string())
    }
}

impl Document {
    fn parse(provider: &str, text: String) -> Result<Self, String> {
        if provider == "claude" {
            Ok(Self::Claude(Json::parse(text)?))
        } else {
            Ok(Self::Codex(Box::new(toml_edit::Document::parse(text).map_err(|_| INVALID)?)))
        }
    }

    fn provider(&self) -> &'static str {
        match self {
            Self::Claude(_) => "claude",
            Self::Codex(_) => "codex",
        }
    }
}

fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

fn claude_key(key: ProviderSetting) -> &'static str {
    match key {
        ProviderSetting::Model => "model",
        ProviderSetting::Effort => "effortLevel",
        ProviderSetting::Theme => "theme",
        ProviderSetting::Attribution => "attribution",
    }
}

struct Json {
    text: String,
    clean: String,
    values: BTreeMap<String, Range<usize>>,
}

impl Json {
    fn parse(text: String) -> Result<Self, String> {
        let clean = uncommented(&text);
        let plain = without_trailing_commas(&clean);
        let raw: BTreeMap<String, &RawValue> = serde_json::from_str(&plain).map_err(|_| INVALID)?;
        let values = raw
            .into_iter()
            .map(|(key, value)| {
                let span = plain.substr_range(value.get()).expect("a borrowed JSON value is part of its source");
                (key, span.into())
            })
            .collect();
        Ok(Self { text, clean, values })
    }

    fn get(&self, key: ProviderSetting) -> Result<Option<String>, String> {
        let Some(span) = self.values.get(claude_key(key)) else { return Ok(None) };
        let value = &self.clean[span.clone()];
        if key == ProviderSetting::Attribution {
            let attribution: BTreeMap<String, String> =
                serde_json::from_str(&without_trailing_commas(value)).map_err(|_| LOCAL)?;
            if attribution.len() != 2
                || !["commit", "pr"].iter().all(|key| attribution.get(*key).is_some_and(String::is_empty))
            {
                return Err(LOCAL.into());
            }
            return Ok(Some("off".into()));
        }
        Ok(Some(serde_json::from_str(value).map_err(|_| LOCAL)?))
    }

    fn edit(&self, key: ProviderSetting, value: Option<&str>) -> Result<String, String> {
        let name = claude_key(key);
        let mut text = self.text.clone();
        let value = value.map(|value| match key {
            ProviderSetting::Attribution => r#"{"commit": "", "pr": ""}"#.to_owned(),
            _ => format!(r#""{value}""#),
        });
        match (self.values.get(name), value) {
            (Some(span), Some(value)) => text.replace_range(span.clone(), &value),
            (Some(span), None) => {
                let key = self.clean[..span.start].trim_end().strip_suffix(':').ok_or(INVALID)?.trim_end();
                let start = key.strip_suffix('"').ok_or(INVALID)?.rfind('"').ok_or(INVALID)?;
                remove_member(&mut text, &self.clean, start..span.end);
            }
            (None, Some(value)) => {
                let at = self.clean.find('{').ok_or(INVALID)? + 1;
                let rest = &text[at..];
                let spacing = &rest[..rest.len() - rest.trim_start().len()];
                let pair = format!(r#""{name}": {value}"#);
                let nl = newline(&text);
                let field = if self.values.is_empty() {
                    let trailing = if spacing.contains('\n') { "" } else { nl };
                    format!("{nl}  {pair}{trailing}")
                } else if let Some((_, indent)) = spacing.rsplit_once('\n') {
                    format!("{nl}{indent}{pair},")
                } else {
                    format!("{spacing}{pair},")
                };
                text.insert_str(at, &field);
            }
            (None, None) => {}
        }
        Ok(text)
    }
}

fn remove_member(text: &mut String, clean: &str, span: Range<usize>) {
    let after = clean[span.end..].trim_start();
    let before = clean[..span.start].trim_end();
    if after.starts_with(',') {
        text.remove(clean.len() - after.len());
    }
    let line = text[..span.start].rfind('\n').map_or(0, |at| at + 1);
    let end = text[span.end..].find('\n').map(|at| span.end + at + 1);
    if let Some(end) = end
        && text[line..span.start].trim().is_empty()
        && text[span.end..end].trim().is_empty()
    {
        text.replace_range(line..end, "");
    } else {
        text.replace_range(span, "");
    }
    if !after.starts_with(',') && before.ends_with(',') {
        text.remove(before.len() - 1);
    }
}

fn codex_key(key: ProviderSetting) -> &'static str {
    match key {
        ProviderSetting::Model => "model",
        ProviderSetting::Effort => "model_reasoning_effort",
        ProviderSetting::Theme => "theme",
        ProviderSetting::Attribution => "commit_attribution",
    }
}

fn codex_item(doc: &toml_edit::Document<String>, key: ProviderSetting) -> Result<Option<&toml_edit::Item>, String> {
    if key == ProviderSetting::Theme {
        let Some(tui) = doc.get("tui") else { return Ok(None) };
        Ok(tui.as_table_like().ok_or(LOCAL)?.get("theme"))
    } else {
        Ok(doc.get(codex_key(key)))
    }
}

fn edit_codex(doc: &toml_edit::Document<String>, key: ProviderSetting, value: Option<&str>) -> Result<String, String> {
    let mut text = doc.raw().to_owned();
    let nl = newline(&text);
    let name = codex_key(key);
    let value = value.map(|value| if key == ProviderSetting::Attribution { "" } else { value });
    let tui = (key == ProviderSetting::Theme).then(|| doc.get("tui")).flatten();
    if let Some(item) = codex_item(doc, key)? {
        let span = item.span().ok_or(INVALID)?;
        if let Some(value) = value {
            text.replace_range(span, &format!(r#""{value}""#));
        } else if let Some(table) = tui.and_then(toml_edit::Item::as_inline_table) {
            let start = table.key(name).and_then(|key| key.span()).ok_or(INVALID)?.start;
            remove_member(&mut text, doc.raw(), start..span.end);
        } else {
            let start = text[..span.start].rfind('\n').map_or(0, |pos| pos + 1);
            let rest = &text[span.end..];
            let end = match rest.find('\n') {
                Some(at) if rest[..at].trim().is_empty() => span.end + at + 1,
                _ => span.end,
            };
            text.replace_range(start..end, "");
        }
    } else if let Some(value) = value {
        let pair = format!(r#"{name} = "{value}""#);
        if key != ProviderSetting::Theme {
            text.insert_str(0, &format!("{pair}{nl}"));
        } else if let Some(table) = tui.and_then(toml_edit::Item::as_inline_table) {
            let at = table.span().ok_or(INVALID)?.start + 1;
            let comma = if table.is_empty() { "" } else { ", " };
            text.insert_str(at, &format!("{pair}{comma}"));
        } else if let Some(table) = tui.and_then(toml_edit::Item::as_table)
            && !table.is_implicit()
            && !table.is_dotted()
        {
            let start = table.span().ok_or(INVALID)?.start;
            if let Some(end) = text[start..].find('\n') {
                text.insert_str(start + end + 1, &format!("{pair}{nl}"));
            } else {
                text.push_str(&format!("{nl}{pair}"));
            }
        } else {
            text.insert_str(0, &format!("tui.{pair}{nl}"));
        }
    }
    Ok(text)
}

fn directory(home: &Path) -> io::Result<File> {
    File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(home)
}

fn contents(folder: &File, name: &str) -> io::Result<Option<String>> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut file = match openat(folder, name, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(io::Error::other("Expected an independent settings file."));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(Some(text))
}

fn install(folder: &File, name: &str, original: Option<&str>, text: &str) -> io::Result<()> {
    let temp = format!(".lithium-{}.tmp", SendId::new()?);
    let mut file = File::from(openat(
        folder,
        temp.as_str(),
        OFlags::WRONLY | OFlags::CLOEXEC | OFlags::CREATE | OFlags::EXCL,
        Mode::RUSR | Mode::WUSR,
    )?);
    let mut keep = false;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        if contents(folder, name)?.as_deref() != original {
            return Err(io::Error::other(CHANGED));
        }
        let flags = if original.is_some() { RenameFlags::EXCHANGE } else { RenameFlags::NOREPLACE };
        renameat_with(folder, temp.as_str(), folder, name, flags)?;
        // An editor may have saved between the comparison and the exchange. Preserve that edit too.
        if original.is_some() && !matches!(contents(folder, &temp), Ok(old) if old.as_deref() == original) {
            keep = true;
            if contents(folder, name)?.as_deref() != Some(text)
                || renameat_with(folder, temp.as_str(), folder, name, RenameFlags::EXCHANGE).is_err()
            {
                return Err(io::Error::other(format!("The previous settings were preserved in {temp}.")));
            }
            keep = false;
            return Err(io::Error::other(CHANGED));
        }
        Ok(())
    })();
    if !keep {
        let _ = unlinkat(folder, temp.as_str(), AtFlags::empty());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_the_default_model_keeps_local_instructions_and_nested_model_choices() {
        let home = lithium_testing::TestFolder::new("preferences", 0);
        for (provider, file, before, after) in [
            (
                "claude",
                "settings.json",
                r#"{/* café */ "hooks": [{"model":"old", "command":"foo // bar"}], "model": "#,
                r#", "permissions": {"deny": ["Read(.env)"]},}"#,
            ),
            (
                "codex",
                "config.toml",
                "# My default\nmodel  =  ",
                "  # Subagents may differ\n[profiles.review]\nmodel = 'old'\n",
            ),
        ] {
            let path = home.path().join(file);
            std::fs::write(&path, format!(r#"{before}"old"{after}"#)).unwrap();
            let mut settings = Native::read(provider, home.path()).unwrap();
            settings.set(ProviderSetting::Model, Some("new")).unwrap();
            settings.save().unwrap();

            let saved = std::fs::read_to_string(path).unwrap();
            assert!(saved.starts_with(before) && saved.ends_with(after));
            let changed = Native::read(provider, home.path()).unwrap();
            assert_eq!(changed.get(ProviderSetting::Model).unwrap().as_deref(), Some("new"));
        }
    }
}
