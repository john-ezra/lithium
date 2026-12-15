mod session;
mod source;
pub(crate) use session::Library;

use super::{Machines, lock};
use crate::store;
use lithium_protocol::configuration::{AgentFolder, Configuration as Status, Configure};
use lithium_protocol::machines::MachinesAnswer;
use lithium_protocol::{Home, encode};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub(crate) struct Configuration {
    file: PathBuf,
    default: PathBuf,
    writing: Mutex<()>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    providers: lithium_protocol::configuration::Providers,
    #[serde(default)]
    enabled: std::collections::BTreeSet<String>,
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
        let status = tokio::task::spawn_blocking(move || machines.configuration.apply(action))
            .await
            .map_err(|_| "Agent configuration interrupted")?
            .map_err(|e| e.to_string())?;
        self.list.send(crate::thread::ListChange::ConfigurationChanged);
        Ok(MachinesAnswer::Configuration { status })
    }
}

impl Configuration {
    pub(super) fn new(home: &Home) -> Self {
        Self {
            file: home.userdata().join("agent-configuration.json"),
            default: home.path().join("agents"),
            writing: Mutex::new(()),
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

    fn apply(&self, action: Configure) -> io::Result<Status> {
        let _guard = lock(&self.writing);
        let before = self.read()?;
        let mut settings = before.clone();
        let mut notices = Vec::new();
        let mut selecting = false;
        match action {
            Configure::Create => {
                source::create(&self.default)?;
                settings.source = Some(self.default.clone());
                selecting = true;
            }
            Configure::Use(input) => {
                settings.source = Some(source::resolve(&input)?);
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
            let mut folder = match source::inspect(path) {
                Ok(folder) => folder,
                Err(e) if !selecting => {
                    notices.push(format!("Cannot read the folder. {e}"));
                    AgentFolder {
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
            if let Some(name) = &settings.instructions {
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
        }
        let mut providers = settings.providers.clone();
        providers.retain(|name, _| settings.enabled.contains(name));
        if before != settings {
            store::replace(&self.file, &encode(&Saved::V1(settings)))?;
        }
        Ok(Status { default_folder: self.default.display().to_string(), source, providers, notices })
    }
}
