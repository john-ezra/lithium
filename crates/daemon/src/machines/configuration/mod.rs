mod native;
mod source;

use super::{Machines, lock, personal_skills::Profiles};
use crate::store;
use lithium_protocol::configuration::{AgentFolder, Configuration as Status, Configure, Harness};
use lithium_protocol::machines::MachinesAnswer;
use lithium_protocol::{Home, encode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub(super) struct Configuration {
    file: PathBuf,
    home: Home,
    writing: Mutex<()>,
    native_active: tokio::sync::watch::Sender<bool>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    native_skills: BTreeMap<Harness, native::Managed>,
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
        Ok(MachinesAnswer::Configuration { status: Box::new(status) })
    }
}

impl Configuration {
    pub(super) fn new(home: &Home) -> Self {
        Self {
            file: home.userdata().join("agent-configuration.json"),
            home: home.clone(),
            writing: Mutex::new(()),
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
        let active = !settings.native_skills.is_empty();
        store::replace(&self.file, &encode(&Saved::V1(settings)))?;
        self.native_active.send_replace(active);
        Ok(())
    }

    fn apply(&self, action: Configure) -> io::Result<Status> {
        let _guard = lock(&self.writing);
        let before = self.read()?;
        let mut settings = before.clone();
        let mut notices = Vec::new();
        let mut selecting = false;
        let mut skill_preview = None;
        let mut import_preview = None;
        match action {
            Configure::Import(request) => {
                import_preview = settings.import(&Profiles::current()?, *request, self.home.path(), &mut notices)?;
            }
            Configure::NativeSkills(request) => {
                skill_preview = settings.native_action(*request, self.home.path(), &mut notices)?;
            }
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
        if before.source.is_some() && before.source != settings.source {
            settings.native_skills.clear();
        }
        let native_skills = settings.native_status(source.as_ref(), self.home.path());
        if before != settings {
            self.save(settings)?;
        }
        Ok(Status {
            native_skills,
            skill_preview,
            import_preview,
            default_folder: "~/Documents/Lithium".into(),
            source,
            notices,
        })
    }
}
