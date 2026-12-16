use super::{Configuration, Machines, PublicKey, Roster, Settings, bundle::Bundle, lock};
use crate::machines::noise;
use crate::thread::ListChange;
use lithium_protocol::ContentHash;
use lithium_protocol::configuration::Destination as Status;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Destination {
    pub(super) enabled: bool,
    // A folder change suspends delivery without withdrawing the last working copy.
    #[serde(default)]
    pub(super) paused: bool,
    pub(super) excluded: BTreeSet<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Replica {
    pub(super) from: PublicKey,
    pub(super) digest: ContentHash,
    pub(super) names: BTreeSet<String>,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(in crate::machines) enum Have {
    Empty,
    Missing,
    Independent,
    Copy { digest: ContentHash, changed: bool },
}

#[derive(Serialize, Deserialize)]
pub(in crate::machines) struct Update {
    previous: Have,
    // None withdraws the copy when sharing ends.
    bundle: Option<Bundle>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(in crate::machines) enum Receipt {
    Current,
    Changed,
    Independent,
    Failed,
    Unavailable,
    Unsupported,
}

impl Settings {
    pub(super) fn sharing(&self) -> bool {
        self.replica.is_none()
            && self.source.is_some()
            && !self.enabled.is_empty()
            && self.destinations.values().any(|d| d.enabled)
    }

    fn have(&self, peer: PublicKey) -> Have {
        match &self.replica {
            Some(replica) if replica.from == peer => {
                if self.source.as_ref().is_some_and(|path| matches!(path.try_exists(), Ok(false))) {
                    return Have::Missing;
                }
                Have::Copy { digest: replica.digest, changed: !self.unchanged().unwrap_or(false) }
            }
            _ if self.source.is_some() => Have::Independent,
            _ => Have::Empty,
        }
    }
}

impl Configuration {
    pub(super) fn destinations(&self, settings: &Settings, roster: &Roster) -> Vec<Status> {
        let progress = lock(&self.progress);
        roster
            .members()
            .map(|(entry, local)| {
                let destination = settings.destinations.get(&entry.key).cloned().unwrap_or_default();
                let status = if destination.paused {
                    "Paused · folder changed"
                } else if !destination.enabled {
                    "Off"
                } else if local.off {
                    "Machine switched off"
                } else if settings.enabled.is_empty() {
                    "No providers enabled"
                } else {
                    progress.get(&entry.key).map(String::as_str).unwrap_or("Waiting for sync")
                };
                Status {
                    machine: local.name.clone(),
                    enabled: destination.enabled,
                    excluded: destination.excluded,
                    status: status.into(),
                }
            })
            .collect()
    }

    pub(in crate::machines) fn exchanges_with(&self, peer: PublicKey) -> bool {
        self.read().is_ok_and(|s| {
            s.replica.is_some_and(|r| r.from == peer) || s.destinations.get(&peer).is_some_and(|d| d.enabled)
        })
    }

    fn offer(&self, peer: PublicKey, have: Have) -> io::Result<Option<Update>> {
        let settings = self.read()?;
        let destination = settings.destinations.get(&peer);
        if destination.is_some_and(|d| d.paused) {
            return Ok(None);
        }
        let Some(destination) = destination.filter(|d| d.enabled && settings.sharing()) else {
            return Ok(
                matches!(have, Have::Copy { .. } | Have::Missing).then_some(Update { previous: have, bundle: None })
            );
        };
        match have {
            Have::Independent => self.report(peer, Receipt::Independent),
            Have::Copy { changed: true, .. } => self.report(peer, Receipt::Changed),
            _ => {
                let bundle = match settings.bundle(self.home.path(), &destination.excluded) {
                    Ok(data) => data,
                    Err(e) => {
                        lock(&self.progress).insert(peer, format!("Check source. {e}"));
                        return Ok(None);
                    }
                };
                if matches!(have,Have::Copy{digest,..} if digest==bundle.digest()) {
                    self.report(peer, Receipt::Current);
                } else {
                    lock(&self.progress).insert(peer, "Sending".into());
                    return Ok(Some(Update { previous: have, bundle: Some(bundle) }));
                }
            }
        }
        Ok(None)
    }

    pub(in crate::machines) fn report(&self, peer: PublicKey, receipt: Receipt) {
        let message = match receipt {
            Receipt::Current => "Up to date",
            Receipt::Changed => "Local changes on destination",
            Receipt::Independent => "Already has a source",
            Receipt::Failed => "Could not save copy",
            Receipt::Unavailable => "Waiting for reconnect",
            Receipt::Unsupported => "Update Lithium on destination",
        };
        lock(&self.progress).insert(peer, message.into());
    }

    // A running turn and the skill viewer may still hold paths from before an update.
    pub(super) fn published(&self, settings: &Settings) -> io::Result<std::path::PathBuf> {
        let root = settings.source.as_ref().ok_or_else(|| io::Error::other("No source"))?;
        if settings.replica.is_none() {
            return Ok(root.clone());
        }
        let link = self.file.with_file_name("agent-copy");
        if fs::read_link(&link).is_ok_and(|path| path == *root) {
            return Ok(link);
        }
        if link.symlink_metadata().is_ok_and(|m| !m.is_symlink()) {
            return Err(io::Error::other("The path for agent-copy is already in use."));
        }
        let temporary = root.with_extension("link");
        std::os::unix::fs::symlink(root, &temporary)?;
        fs::rename(temporary, &link)?;
        Ok(link)
    }

    fn unpublish(&self, old: &Settings) {
        let link = self.file.with_file_name("agent-copy");
        if fs::read_link(&link).is_ok_and(|path| Some(&path) == old.source.as_ref()) {
            let _ = fs::remove_file(link);
        }
        old.remove_unchanged_copy();
    }

    fn receive(&self, peer: PublicKey, update: Update) -> io::Result<Receipt> {
        let _guard = lock(&self.writing);
        let old = self.read()?;
        let current = old.have(peer);
        if current == Have::Independent {
            return Ok(Receipt::Independent);
        }
        if current != update.previous
            || (update.bundle.is_some() && matches!(current, Have::Copy { changed: true, .. }))
        {
            return Ok(Receipt::Changed);
        }
        let mut next = Settings::default();
        if let Some(bundle) = update.bundle {
            // The settings file commits the whole generation at once. Readers never see a partly written tree.
            let name = format!("agent-copy-{:032x}", u128::from_le_bytes(noise::random_id()?));
            let path = self.file.with_file_name(name);
            fs::DirBuilder::new().mode(0o700).create(&path)?;
            let install = || {
                bundle.write(&path)?;
                next.replica = Some(Replica { from: peer, digest: bundle.digest(), names: bundle.names() });
                next.source = Some(path.clone());
                next.instructions = bundle.instructions;
                next.enabled = bundle.providers.keys().cloned().collect();
                next.providers = bundle.providers;
                if !next.unchanged()? {
                    return Err(io::Error::other("Could not verify the new copy."));
                }
                self.save(next.clone())
            };
            if let Err(e) = install() {
                let _ = fs::remove_dir_all(path);
                return Err(e);
            }
            self.published(&next)?;
            old.remove_unchanged_copy();
        } else if old.replica.is_some() {
            self.save(next)?;
            self.unpublish(&old);
        }
        Ok(Receipt::Current)
    }
}

impl Settings {
    fn remove_unchanged_copy(&self) {
        if self.replica.is_some()
            && let Some(path) = &self.source
            && self.unchanged().unwrap_or(false)
        {
            let _ = fs::remove_dir_all(path);
        }
    }
}

impl Machines {
    pub(super) fn configuration_changed(&self) {
        {
            let _guard = lock(&self.writing);
            self.exchanges.revise();
        }
        self.changed.send_replace(());
        self.exchange_with_all(true);
    }

    pub(in crate::machines) fn forget_configuration(&self, key: PublicKey) -> io::Result<()> {
        let config = &self.configuration;
        let _guard = lock(&config.writing);
        config.peer_status.forget(key);
        let mut settings = config.read()?;
        if settings.replica.as_ref().is_some_and(|copy| copy.from == key) {
            config.save(Settings::default())?;
            config.unpublish(&settings);
            self.list.send(ListChange::ConfigurationChanged);
        } else {
            let had_plan = settings.peer_plans.remove(&key).is_some();
            if settings.destinations.remove(&key).is_some() || had_plan {
                config.save(settings)?;
            }
        }
        Ok(())
    }

    // Only an opted-in source watches local metadata. Idle groups never dial each other on a timer.
    pub(in crate::machines) async fn watch_configuration(self: Arc<Self>) {
        let config = &self.configuration;
        let mut watching = config.watching.subscribe();
        {
            let _guard = lock(&config.writing);
            config.watching.send_replace(config.read().is_ok_and(|s| s.watching()));
        }
        let mut last = None;
        loop {
            if !*watching.borrow_and_update() {
                last = None;
                if watching.changed().await.is_err() {
                    return;
                }
                continue;
            }
            let shared = config.clone();
            let now = tokio::task::spawn_blocking(move || {
                shared
                    .read()
                    .and_then(|s| {
                        if s.peers.is_some() { s.peer_stamp(shared.home.path()) } else { s.stamp(shared.home.path()) }
                    })
                    .ok()
            })
            .await
            .unwrap_or_default();
            if last.replace(now).is_some_and(|old| old != now) {
                lock(&config.progress).clear();
                self.list.send(ListChange::ConfigurationChanged);
                self.configuration_changed();
            }
            tokio::select! {
                _=watching.changed()=>{},
                _=tokio::time::sleep(Duration::from_secs(3))=>{},
            }
        }
    }

    // Check membership again after the handshake, including a removal learned from this exchange.
    pub(super) async fn with_configuration<T: Send + 'static>(
        self: &Arc<Self>,
        peer: PublicKey,
        op: impl FnOnce(&Configuration) -> io::Result<T> + Send + 'static,
    ) -> Result<T, String> {
        let machines = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = lock(&machines.writing);
            if machines.roster()?.of(&peer).and_then(|m| m.here.as_ref()).is_none_or(|l| l.off) {
                return Err("Machine is unavailable".to_owned());
            }
            op(&machines.configuration).map_err(|e| e.to_string())
        })
        .await
        .map_err(|_| "Reading agent configuration was interrupted")?
    }

    pub(in crate::machines) async fn have(self: &Arc<Self>, peer: PublicKey) -> Result<Have, String> {
        self.with_configuration(peer, move |config| Ok(config.read()?.have(peer))).await
    }

    pub(in crate::machines) async fn offer(
        self: &Arc<Self>,
        peer: PublicKey,
        have: Have,
    ) -> Result<Option<Update>, String> {
        self.with_configuration(peer, move |config| config.offer(peer, have)).await
    }

    pub(in crate::machines) async fn receive_configuration(
        self: &Arc<Self>,
        peer: PublicKey,
        update: Update,
    ) -> Receipt {
        let receipt =
            self.with_configuration(peer, move |config| config.receive(peer, update)).await.unwrap_or(Receipt::Failed);
        if matches!(receipt, Receipt::Current) {
            self.list.send(ListChange::ConfigurationChanged);
        }
        receipt
    }
}
