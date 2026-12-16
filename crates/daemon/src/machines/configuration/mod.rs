mod bundle;
pub(super) mod peers;
mod sharing;
pub(super) use sharing::{Have, Receipt, Update};
mod session;
mod source;
pub(crate) use session::Library;

use super::{Machines, lock, noise::PublicKey, roster::Roster};
use crate::store;
use lithium_protocol::configuration::{AgentFolder, Configuration as Status, Configure};
use lithium_protocol::machines::MachinesAnswer;
use lithium_protocol::{Home, encode};
use serde::{Deserialize, Serialize};
use sharing::{Destination, Replica};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub(crate) struct Configuration {
    file: PathBuf,
    home: Home,
    writing: Mutex<()>,
    pub(super) peer_status: peers::Reports,
    progress: Mutex<BTreeMap<PublicKey, String>>,
    watching: tokio::sync::watch::Sender<bool>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    providers: lithium_protocol::configuration::Providers,
    #[serde(default)]
    enabled: std::collections::BTreeSet<String>,
    #[serde(default)]
    destinations: BTreeMap<PublicKey, Destination>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    peers: Option<lithium_protocol::configuration::PeerPlan>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    peer_plans: BTreeMap<PublicKey, lithium_protocol::configuration::PeerPlan>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    blank_instructions: bool,
    replica: Option<Replica>,
    source: Option<PathBuf>,
    instructions: Option<String>,
}

#[derive(Serialize, Deserialize)]
enum Saved {
    V1(Settings),
}

impl Machines {
    pub(super) async fn configure(self: &Arc<Self>, action: Configure) -> Result<MachinesAnswer, String> {
        let machines = self.clone();
        let (status, changed) = tokio::task::spawn_blocking(move || {
            if matches!(action, Configure::Peers { plan: Some(_), .. }) {
                machines.key()?;
            }
            let _guard = lock(&machines.writing);
            let roster = machines.roster()?;
            machines.configuration.apply(action, &roster, &machines).map_err(|e| e.to_string())
        })
        .await
        .map_err(|_| "Agent configuration interrupted")??;
        if changed
            || status.peers.is_some()
            || status.received_from.is_some()
            || status.destinations.iter().any(|d| d.enabled)
        {
            self.configuration_changed();
        }
        self.list.send(crate::thread::ListChange::ConfigurationChanged);
        Ok(MachinesAnswer::Configuration { status: Box::new(status) })
    }
}

impl Configuration {
    pub(super) fn new(home: &Home) -> Self {
        Self {
            file: home.userdata().join("agent-configuration.json"),
            home: home.clone(),
            writing: Mutex::new(()),
            peer_status: peers::Reports::default(),
            progress: Mutex::default(),
            watching: tokio::sync::watch::channel(false).0,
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
        let watching = settings.watching();
        store::replace(&self.file, &encode(&Saved::V1(settings)))?;
        self.watching.send_replace(watching);
        Ok(())
    }

    fn apply(&self, action: Configure, roster: &Roster, machines: &Machines) -> io::Result<(Status, bool)> {
        let _guard = lock(&self.writing);
        let before = self.read()?;
        let mut settings = before.clone();
        let mut notices = Vec::new();
        let mut selecting = false;
        let creating = matches!(action, Configure::CreateAt(_));
        if before.replica.is_some() && !matches!(action, Configure::Status) {
            return Err(io::Error::other("Edit the configuration on its source machine."));
        }
        match action {
            Configure::Peers { folder, instructions, plan } => {
                if plan.is_some() {
                    settings.approve_peers(&folder, &instructions, self.home.path())?;
                }
                settings.peers = plan;
            }
            Configure::Share { machine, enabled } => {
                if enabled && settings.peers.is_some() {
                    return Err(io::Error::other("Stop peer updates before sharing a one-way copy."));
                }
                let (entry, local) = roster.member(&machine).ok_or_else(|| io::Error::other(super::NOT_A_MEMBER))?;
                if enabled && (local.off || settings.enabled.is_empty()) {
                    return Err(io::Error::other("Turn on the machine and at least one provider first."));
                }
                let destination = settings.destinations.entry(entry.key).or_default();
                destination.enabled = enabled;
                destination.paused = false;
            }
            Configure::MachineSkill { machine, name, enabled } => {
                let (entry, _) = roster.member(&machine).ok_or_else(|| io::Error::other(super::NOT_A_MEMBER))?;
                let excluded = &mut settings.destinations.entry(entry.key).or_default().excluded;
                if enabled {
                    excluded.remove(&name);
                } else {
                    excluded.insert(name);
                }
            }
            // Previous interfaces cannot ask where the library should be created.
            Configure::Create => return Err(io::Error::other("Update Lithium to choose a library folder.")),
            Configure::CreateAt(input) => {
                let path = source::resolve(&input, self.home.path())?;
                source::create(&path)?;
                settings.source = Some(path);
                selecting = true;
            }
            Configure::Use(input) => {
                settings.source = Some(source::resolve(&input, self.home.path())?);
                selecting = true;
            }
            Configure::Instructions(name) => settings.instructions = name,
            Configure::Provider { provider, enabled } => {
                if enabled {
                    settings.enabled.insert(provider.clone());
                    settings.providers.entry(provider).or_default();
                } else {
                    settings.enabled.remove(&provider);
                }
            }
            Configure::Skill { provider, name, enabled } => {
                let excluded = settings
                    .providers
                    .get_mut(&provider)
                    .ok_or_else(|| io::Error::other("Enable this provider first."))?;
                if enabled {
                    excluded.remove(&name);
                } else {
                    excluded.insert(name);
                }
            }
            Configure::Disconnect => settings = Settings::default(),
            Configure::Status => {}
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
            if selecting && before.source.is_none() {
                settings.instructions = ["GLOBAL-AGENTS.md", "AGENTS.md"]
                    .iter()
                    .find_map(|name| folder.documents.iter().find(|doc| doc == name).cloned());
            }
            if !folder.unavailable
                && let Some(name) = &settings.instructions
            {
                if folder.documents.contains(name) {
                    folder.instructions = Some(name.clone());
                } else if before.instructions != settings.instructions {
                    return Err(io::Error::other("Select a Markdown file in the source folder."));
                } else {
                    notices.push(format!("{name} is missing. Check the source folder."));
                }
            }
            source = Some(folder);
        }
        if before.source != settings.source {
            settings.enabled.clear();
            for destination in settings.destinations.values_mut() {
                if destination.enabled {
                    destination.enabled = false;
                    destination.paused = true;
                }
            }
        }
        if before.source != settings.source || before.instructions != settings.instructions {
            settings.peers = None;
            settings.blank_instructions = creating;
        }
        let changed = before != settings;
        if changed {
            self.save(settings.clone())?;
            lock(&self.progress).clear();
        }
        let received_from = settings.replica.as_ref().map(|r| {
            roster
                .of(&r.from)
                .and_then(|m| m.here.as_ref())
                .map(|local| local.name.clone())
                .unwrap_or_else(|| "former member".into())
        });
        if settings.replica.is_some() && !settings.unchanged().unwrap_or(false) {
            notices
                .push("Local changes. Move this folder aside to keep your edits and refresh from the source.".into());
        }
        let destinations = self.destinations(&settings, roster);
        let peers = self.peer_updates(&settings, roster, machines, source.as_ref());
        let status = Status {
            default_folder: "~/Documents/Lithium".into(),
            source,
            peers,
            providers: settings.providers(),
            notices,
            destinations,
            received_from,
        };
        Ok((status, changed))
    }
}
