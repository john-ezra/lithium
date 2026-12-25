mod distribution;
mod native;
mod peers;
mod personal_skills;
mod source;

use super::library::{LocalLibrary, Packet, Partner, Pending, Reports};
use super::{Machines, lock, noise::PublicKey, roster::Roster};
use crate::store;
use lithium_protocol::configuration::{
    AgentFolder, Configuration as Status, Configure, Harness, PeerPlan, PersonalSkills,
};
use lithium_protocol::{Home, encode};
pub(crate) use native::UninstallLibrary;
use personal_skills::Profiles;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(super) struct Configuration {
    file: PathBuf,
    home: Home,
    writing: Mutex<()>,
    accounts: std::sync::OnceLock<Arc<crate::accounts::Accounts>>,
    distribution_error: Mutex<Option<String>>,
    peer_status: Reports,
    peers_active: tokio::sync::watch::Sender<bool>,
    native_active: tokio::sync::watch::Sender<bool>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    native_skills: BTreeMap<Harness, native::Managed>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    following: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    peers: Option<peers::Approval>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    peer_plans: BTreeMap<PublicKey, lithium_protocol::configuration::PeerPlan>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    blank_instructions: bool,
    source: Option<PathBuf>,
    instructions: Option<String>,
}

// Matching a path or a target alone must never authorize deleting a user's replacement link.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct LinkId {
    device: u64,
    inode: u64,
    changed: (i64, i64),
}

impl LinkId {
    fn at(path: &Path, target: &Path) -> io::Result<Self> {
        let meta = path.symlink_metadata()?;
        if !meta.is_symlink() || fs::read_link(path)? != target {
            return Err(io::Error::other("The native link has changed."));
        }
        Ok(Self { device: meta.dev(), inode: meta.ino(), changed: (meta.ctime(), meta.ctime_nsec()) })
    }

    fn owns(&self, path: &Path, target: &Path) -> bool {
        Self::at(path, target).as_ref().ok() == Some(self)
    }
}

#[derive(Serialize, Deserialize)]
enum Saved {
    V1(Settings),
}

impl LocalLibrary for Configuration {
    fn peer_status(&self) -> &Reports {
        &self.peer_status
    }

    fn participating(&self) -> bool {
        self.read().is_ok_and(|s| s.peers.is_some())
    }

    fn forget_peer(&self, peer: PublicKey) -> io::Result<()> {
        let _guard = lock(&self.writing);
        self.peer_status.forget(peer);
        let mut settings = self.read()?;
        if settings.peer_plans.remove(&peer).is_some() {
            self.save(settings)?;
        }
        Ok(())
    }

    fn attach_accounts(&self, accounts: &Arc<crate::accounts::Accounts>) {
        let _ = self.accounts.set(accounts.clone());
    }

    fn register_profiles(&self) {
        // A temporarily unavailable library must not prevent sign-in. Its watcher retries registration.
        let _ = self.register_additions(&mut None);
    }

    // Called under the roster write lock, or before the first connection at startup.
    fn follow_distribution(&self, roster: &Roster, machines: &Machines) {
        let _guard = lock(&self.writing);
        let result = self.enrol(roster, machines);
        *lock(&self.distribution_error) = result.err().map(|e| e.to_string());
    }

    fn library_round(
        &self,
        machines: &Machines,
        roster: &Roster,
        report: Option<(PublicKey, Option<PeerPlan>)>,
        partner: Partner<'_>,
    ) -> io::Result<(Packet, bool)> {
        self.peer_round(machines, roster, report, partner)
    }

    fn is_library_merge(&self, folder: &str) -> bool {
        self.holds_merge(folder)
    }

    fn configure(&self, action: Configure, roster: &Roster, machines: &Machines) -> io::Result<(Status, bool)> {
        self.apply(action, roster, machines)
    }

    fn personal_skills(&self) -> Pending<Result<PersonalSkills, String>> {
        Box::pin(personal_skills::preview())
    }

    fn watch_library(self: Arc<Self>, machines: Arc<Machines>) -> Pending<()> {
        Box::pin(machines.watch_library(self))
    }

    fn watch_native_skills(self: Arc<Self>, machines: Arc<Machines>) -> Pending<()> {
        Box::pin(machines.watch_native(self))
    }
}

impl Settings {
    fn waiting_for_instructions(&self) -> bool {
        self.blank_instructions
            && self.source.as_ref().is_some_and(|root| match root.join("AGENTS.md").symlink_metadata() {
                Ok(meta) => meta.len() == 0,
                Err(error) => error.kind() == io::ErrorKind::NotFound,
            })
    }

    fn select_library(&mut self, path: PathBuf, home: &Path, create: bool) -> io::Result<()> {
        self.blank_instructions = create && source::create(&path, home)?;
        self.source = Some(path);
        Ok(())
    }
}

impl Configuration {
    pub(super) fn new(home: &Home) -> Self {
        Self {
            file: home.userdata().join("agent-configuration.json"),
            home: home.clone(),
            writing: Mutex::new(()),
            accounts: std::sync::OnceLock::new(),
            distribution_error: Mutex::default(),
            peer_status: Reports::default(),
            peers_active: tokio::sync::watch::channel(false).0,
            native_active: tokio::sync::watch::channel(false).0,
        }
    }

    fn read(&self) -> io::Result<Settings> {
        match fs::read(&self.file) {
            Ok(bytes) => {
                let Saved::V1(settings) = serde_json::from_slice(&bytes).map_err(|_| {
                    io::Error::other("Cannot read agent-configuration.json. The file has been left alone.")
                })?;
                Ok(settings)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e),
        }
    }

    fn save(&self, settings: Settings) -> io::Result<()> {
        let active = settings.following || !settings.native_skills.is_empty();
        let peers = settings.peers.is_some();
        store::replace(&self.file, &encode(&Saved::V1(settings)))?;
        self.native_active.send_replace(active);
        self.peers_active.send_replace(peers);
        Ok(())
    }

    fn apply(&self, action: Configure, roster: &Roster, machines: &Machines) -> io::Result<(Status, bool)> {
        let _guard = lock(&self.writing);
        let before = self.read()?;
        let mut settings = before.clone();
        let mut notices = Vec::new();
        let mut selecting = false;
        let mut skill_preview = None;
        let mut conflict = None;
        let mut resolved = false;
        let mut import_preview = None;
        let inspect = matches!(action, Configure::Inspect);
        let mut refresh = matches!(action, Configure::Status);
        let participation = roster.participation(machines)?;
        if roster.distribution().is_some() && matches!(action, Configure::Peers { .. }) {
            return Err(io::Error::other("Use Skills enabled to change which machines share the library."));
        }
        if let Some(plan) = &participation
            && (matches!(action, Configure::Disconnect | Configure::Instructions(_))
                || (!plan.receive_only || settings.following)
                    && matches!(action, Configure::Use(_) | Configure::CreateAt(_))
                || settings.source.is_none() && matches!(action, Configure::Import(_)))
        {
            return Err(io::Error::other("Turn off sharing before changing the library or its global file."));
        }
        match action {
            Configure::Delete(key) => {
                let notice = self.removal(&settings, machines, roster, key, peers::Removal::Delete)?;
                notices.push(notice.into());
                resolved = true;
            }
            Configure::Restore { key, backup } => {
                let notice = self.removal(&settings, machines, roster, key, peers::Removal::Restore(backup))?;
                notices.push(notice.into());
                resolved = true;
            }
            Configure::Import(request) => {
                import_preview = settings.import(&Profiles::current()?, *request, self.home.path(), &mut notices)?;
                selecting = before.source.is_none() && settings.source.is_some();
                refresh = import_preview.is_none() && settings.peers.is_some();
            }
            Configure::Resolve(request) => {
                conflict = self.resolve(&settings, machines, roster, *request)?;
                resolved = conflict.is_none();
                if resolved {
                    notices.push("Resolution accepted. Peer updates will share this version.".into());
                }
            }
            Configure::Peers { folder, instructions, plan } => {
                settings.peers = plan
                    .map(|plan| {
                        settings.approve_peers(&folder, &instructions, plan, self.home.path(), roster.publication())
                    })
                    .transpose()?;
            }
            Configure::NativeSkills(request) => {
                skill_preview =
                    settings.native_action(*request, self.home.path(), &self.profile_homes(), &mut notices)?;
            }
            Configure::CreateAt(input) => {
                let path = source::resolve(&input, self.home.path())?;
                settings.select_library(path, self.home.path(), true)?;
                selecting = true;
            }
            Configure::Use(input) => {
                let path = source::library(&input, self.home.path())?;
                settings.select_library(path, self.home.path(), false)?;
                selecting = true;
            }
            Configure::Instructions(name) => settings.instructions = name,
            Configure::Disconnect => settings = Settings::default(),
            Configure::Status | Configure::Inspect => {}
            Configure::Distribute(_) => unreachable!("group choices go to the hub"),
        }
        let mut source = None;
        if let Some(path) = &settings.source {
            let mut folder = match source::inspect(path, self.home.path()) {
                Ok(folder) => folder,
                Err(e) if !selecting => {
                    notices.push(format!("Cannot read the library. {e}"));
                    AgentFolder {
                        unavailable: true,
                        path: path.display().to_string(),
                        instructions: None,
                        documents: vec![],
                        skills: vec![],
                    }
                }
                Err(e) => return Err(e),
            };
            if selecting
                && before.source != settings.source
                && !settings.instructions.as_ref().is_some_and(|name| folder.documents.contains(name))
            {
                settings.instructions = source::default_document(&folder);
            }
            if !folder.unavailable
                && let Some(name) = &settings.instructions
                && !(settings.following && settings.waiting_for_instructions())
            {
                if folder.documents.contains(name) {
                    folder.instructions = Some(name.clone());
                } else if before.instructions != settings.instructions {
                    return Err(io::Error::other("Select a global file from the library."));
                } else {
                    if settings.peers.is_some() {
                        // Keep the approved filename available for selection changes
                        // and recovery, even after a group deletion.
                        folder.instructions = Some(name.clone());
                    }
                    notices.push(format!("The selected global file {name} is missing."));
                }
            }
            source = Some(folder);
        }
        if before.source.is_some() && before.source != settings.source {
            settings.native_skills.clear();
        }
        let changed = before.source != settings.source || before.instructions != settings.instructions;
        if selecting && let Some(plan) = participation {
            settings.follow(self.home.path(), plan, roster)?;
            refresh = true;
        } else if changed {
            settings.peers = None;
        }
        settings.blank_instructions &= settings.instructions.as_deref() == Some("AGENTS.md");
        let default_folder = match std::env::var_os("HOME") {
            Some(home) if Path::new(&home).join(".lithium") == self.home.path() => "~/.lithium".into(),
            _ => self.home.path().display().to_string(),
        };
        if before != settings {
            self.save(settings.clone())?;
        }
        if settings.following && (selecting || changed) {
            *lock(&self.distribution_error) = None;
        }
        let native_skills = settings.native_status(source.as_ref(), self.home.path());
        let peers = self.peer_updates(&settings, roster, machines, source.as_ref());
        let exchange = resolved || before.peers != settings.peers || refresh && peers.is_some();
        let report = (inspect || roster.authority.is_some())
            .then(|| self.report(&settings, roster, machines, source.as_ref()))
            .transpose()?;
        let status = Status {
            report,
            conflict,
            native_skills,
            skill_preview,
            import_preview,
            default_folder,
            source,
            notices,
            peers,
        };
        Ok((status, exchange))
    }
}
