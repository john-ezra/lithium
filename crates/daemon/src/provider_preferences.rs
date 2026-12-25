//! Only settings that the two CLIs can use independently belong here. Their own files remain
//! authoritative for local edits, including a setting the user removed outside Lithium.
mod native;

use crate::Daemon;
use crate::store::replace;
use crate::thread::{ListChange, ListSender};
use lithium_protocol::{AccountPreference, PreferenceEdit, PreferenceSource as Source, ProviderSetting as Key};
use native::Native;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Defaults = BTreeMap<Key, Option<String>>;
type Displayed = BTreeMap<String, Vec<AccountPreference>>;
type History = BTreeMap<String, BTreeMap<Key, Previous>>;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Previous {
    Inherited(Option<String>),
    Override,
}

#[derive(Default)]
struct Snapshot {
    history: History,
    rows: Displayed,
}

pub(crate) struct Preferences {
    path: PathBuf,
    list: ListSender,
    // Writing native files can be slow. Listing a workspace never waits on it.
    writing: Mutex<()>,
    rows: Mutex<Displayed>,
}

struct Edit {
    account: String,
    before: AccountPreference,
    action: PreferenceEdit,
}

const CHANGED: &str = "This preference changed. Review its current value and source.";

pub(crate) async fn edit(
    daemon: Arc<Daemon>,
    account: String,
    before: AccountPreference,
    action: PreferenceEdit,
) -> Result<((), u64), String> {
    // A native edit can land while a prompt is open, before the next provider refresh.
    let local = daemon.clone();
    tokio::task::spawn_blocking(move || local.accounts().preferences.apply(&local, None))
        .await
        .map_err(|_| "Could not check native preferences.")??;
    let selected = daemon
        .accounts()
        .listed(daemon.agents())
        .into_iter()
        .find(|a| a.id == account && a.enabled && (a.isolated || a.is_first()))
        .ok_or("This account is no longer available.")?;
    if !selected.preferences.contains(&before) || matches!(before.source, Source::LocalOnly | Source::Unavailable) {
        return Err(CHANGED.into());
    }
    let group = matches!(before.source, Source::Group | Source::Unpublished);
    match &action {
        PreferenceEdit::Inherit if before.source.shared() => return Err(CHANGED.into()),
        PreferenceEdit::Inherit => (),
        PreferenceEdit::Set(value) => {
            if value.as_deref().is_some_and(|v| !before.key.accepts(&selected.provider, v)) {
                return Err(format!("Unsupported {} for this provider.", before.key.label().to_lowercase()));
            }
            if group {
                daemon.machines.set_provider_default(selected.provider, &before, value.clone()).await?;
            }
        }
    }
    let change = Edit { account, before, action };
    let result = tokio::task::spawn_blocking(move || daemon.accounts().preferences.apply(&daemon, Some(change)))
        .await
        .unwrap_or_else(|_| Err("Could not finish applying preferences.".into()));
    result.map(|at| ((), at)).map_err(|why| {
        if group { format!("The group default was saved. Check this machine’s settings. {why}") } else { why }
    })
}

impl Preferences {
    pub(crate) fn new(path: PathBuf, list: ListSender) -> Self {
        Self { path, list, writing: Mutex::new(()), rows: Mutex::default() }
    }

    pub(crate) fn listed(&self, account: &str) -> Vec<AccountPreference> {
        self.rows.lock().unwrap().get(account).cloned().unwrap_or_default()
    }

    pub(crate) fn refresh(&self, daemon: &Daemon) {
        // A provider's unreadable settings show as unavailable and must not prevent unrelated launches.
        let _ = self.apply(daemon, None);
    }

    fn history(&self) -> Result<History, String> {
        match std::fs::read(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(History::new()),
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "Cannot read provider preference history.".into()),
            Err(_) => Err("Cannot read provider preference history.".into()),
        }
    }

    fn apply(&self, daemon: &Daemon, edit: Option<Edit>) -> Result<u64, String> {
        let _writing = self.writing.lock().unwrap();
        let accounts = daemon.accounts();
        let mut homes = accounts.profile_homes();
        let enabled = accounts.enabled_harnesses();
        homes.retain(|(_, provider, _)| enabled.iter().any(|kind| kind.id() == provider));
        let mut snapshot = Snapshot::default();
        let mut failure = None;
        if !homes.is_empty() {
            let state = self.history().and_then(|before| Ok((before, daemon.machines.provider_defaults()?)));
            match state {
                Ok((before, group)) => {
                    snapshot.history = before.clone();
                    for provider in ["claude", "codex"] {
                        let profiles: Vec<_> = homes.iter().filter(|(_, kind, _)| kind == provider).collect();
                        if profiles.is_empty() {
                            continue;
                        }
                        let defaults = group.as_ref().map(|g| g.get(provider).cloned().unwrap_or_default());
                        let base = default_home(provider);
                        let mut shared =
                            snapshot.update(provider, provider, base.as_deref(), defaults.as_ref(), edit.as_ref());
                        // A custom or unreadable primary setting only affects that account.
                        shared.extend(defaults.unwrap_or_default());
                        for (id, _, home) in profiles {
                            snapshot.update(provider, id, Some(home), Some(&shared), edit.as_ref());
                        }
                    }
                    // Stopping a provider must preserve its overrides for when it is enabled again.
                    let all = accounts.profile_homes();
                    snapshot
                        .history
                        .retain(|id, _| all.iter().any(|(account, provider, _)| id == account || id == provider));
                    if snapshot.history != before {
                        let bytes = serde_json::to_vec(&snapshot.history).expect("preference keys are strings");
                        if replace(&self.path, &bytes).is_err() {
                            failure = Some("Could not save preference inheritance on this machine.".to_owned());
                        }
                    }
                }
                Err(why) => {
                    failure = Some(why);
                    for (id, provider, _) in homes {
                        snapshot.unavailable(&provider);
                        snapshot.unavailable(&id);
                    }
                }
            }
        }
        if let Some(edit) = edit
            && !snapshot.rows.get(&edit.account).is_some_and(|rows| {
                rows.iter().any(|row| {
                    row.key == edit.before.key
                        && match &edit.action {
                            PreferenceEdit::Inherit => row.source == Source::Inherited || row.source == Source::Group,
                            PreferenceEdit::Set(value) => {
                                row.value == *value
                                    && if edit.before.source.shared() {
                                        row.source.shared()
                                    } else {
                                        row.source == Source::Override
                                    }
                            }
                        }
                })
            })
        {
            failure = Some("Cannot apply this preference. Check the account’s native settings and try again.".into());
        }
        let mut shown = self.rows.lock().unwrap();
        let changed = *shown != snapshot.rows;
        *shown = snapshot.rows;
        drop(shown);
        let at = if changed { self.list.send(ListChange::Accounts) } else { self.list.count() };
        failure.map_or(Ok(at), Err)
    }
}

fn default_home(provider: &str) -> Option<PathBuf> {
    let variable = if provider == "claude" { "CLAUDE_CONFIG_DIR" } else { "CODEX_HOME" };
    std::env::var_os(variable)
        .map(PathBuf::from)
        .or_else(|| lithium_protocol::home().map(|root| root.join(format!(".{provider}"))))
        .filter(|path| path.is_absolute())
}

impl Snapshot {
    fn unavailable(&mut self, id: &str) {
        self.rows.insert(
            id.into(),
            Key::ALL
                .into_iter()
                .map(|key| AccountPreference { key, value: None, source: Source::Unavailable, default: None })
                .collect(),
        );
    }

    fn update(
        &mut self,
        provider: &str,
        id: &str,
        home: Option<&Path>,
        defaults: Option<&Defaults>,
        edit: Option<&Edit>,
    ) -> Defaults {
        let first = id == provider;
        let Some(mut file) = home.and_then(|home| Native::read(provider, home).ok()) else {
            self.unavailable(id);
            return Defaults::new();
        };
        let mut history = self.history.get(id).cloned().unwrap_or_default();
        let mut shared = Defaults::new();
        let mut rows = Vec::new();
        for key in Key::ALL {
            let mut row = AccountPreference { key, value: None, source: Source::LocalOnly, default: None };
            let Ok(current) = file.get(key) else {
                rows.push(row);
                continue;
            };
            let inherited = defaults.and_then(|settings| settings.get(&key));
            let requested = edit.filter(|e| e.account == id && e.before.key == key && e.before.value == current);
            if !first && inherited.is_none() {
                row.source = Source::Unavailable;
                rows.push(row);
                continue;
            }
            let base = inherited.unwrap_or(&current);
            let mut resolved = resolve(key, &current, base, history.get(&key), requested);
            if first {
                let source = if defaults.is_none() {
                    Source::Shared
                } else if inherited.is_none() {
                    Source::Unpublished
                } else {
                    Source::Group
                };
                if inherited.is_none() || requested.is_some_and(|e| e.before.source.shared()) {
                    let value = match requested {
                        Some(Edit { action: PreferenceEdit::Set(value), .. }) if defaults.is_none() => value.clone(),
                        _ => base.clone(),
                    };
                    resolved = AccountPreference { key, source, value: value.clone(), default: value };
                } else if resolved.source == Source::Inherited {
                    resolved.source = source;
                }
                shared.insert(key, resolved.default.clone());
            }
            if resolved.value != current && file.set(key, resolved.value.as_deref()).is_err() {
                self.unavailable(id);
                return Defaults::new();
            }
            // Until a group value exists, the first CLI's own settings are the source.
            // Treating them as inherited would overwrite an existing choice when another member first publishes.
            if first && inherited.is_none() {
                history.remove(&key);
            } else if resolved.source == Source::Override {
                history.insert(key, Previous::Override);
            } else {
                history.insert(key, Previous::Inherited(resolved.value.clone()));
            }
            rows.push(resolved);
        }
        if file.save().is_err() {
            self.unavailable(id);
            return Defaults::new();
        }
        self.history.insert(id.into(), history);
        self.rows.insert(id.into(), rows);
        shared
    }
}

fn resolve(
    key: Key,
    current: &Option<String>,
    default: &Option<String>,
    previous: Option<&Previous>,
    edit: Option<&Edit>,
) -> AccountPreference {
    let local = match previous {
        Some(Previous::Override) => true,
        Some(Previous::Inherited(written)) => current != written && current != default,
        None => current.is_some() && current != default,
    };
    let (source, value) = match edit {
        Some(Edit { action: PreferenceEdit::Set(value), .. }) => (Source::Override, value.clone()),
        None if local => (Source::Override, current.clone()),
        _ => (Source::Inherited, default.clone()),
    };
    AccountPreference { key, value, source, default: default.clone() }
}
