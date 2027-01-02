//! Adds a project of another machine's to this one: its repository cloned, its private files brought and its setup
//! command run. A machine with limited access waits for the initiating daemon to approve private files at the hub.
//! Both daemons keep going if the app closes.

use crate::child::watched::{Stopping, failure, watched};
use crate::daemon::Daemon;
use crate::delegation::remote;
use crate::git::checkout::STOPPED;
use crate::projects::Cloned;
use crate::setup;
use lithium_protocol::environment::{CheckoutAdded, CheckoutId, CheckoutStep};
use lithium_protocol::request::AddCheckout;
use lithium_protocol::{Ended, Failure, Streamed};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::watch;

/// Each checkout being added, by the folder as it was typed.
#[derive(Default)]
pub(crate) struct Adding(Mutex<HashMap<String, UnderWay>>);

struct UnderWay {
    told: watch::Receiver<Told>,
    stop: watch::Sender<bool>,
}

pub(crate) type Told = Streamed<CheckoutStep, CheckoutAdded>;

impl Adding {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, UnderWay>> {
        self.0.lock().expect("what is being added is only looked up")
    }

    pub(crate) fn stop(&self, folder: &str) {
        if let Some(under_way) = self.lock().get(folder) {
            under_way.stop.send_replace(true);
        }
    }
}

/// Where it stands, from now to its end. Follows what is already under way for the folder.
pub(crate) fn begin(daemon: &Arc<Daemon>, mut asked: AddCheckout) -> watch::Receiver<Told> {
    if let Some(limited) = asked.assign_to.take() {
        let (tell, told) = watch::channel(Told::Item(CheckoutStep::default()));
        let machines = daemon.machines.clone();
        tokio::spawn(async move {
            let added = remote::assign_checkout(&machines, limited, asked, &tell).await;
            let ended = added.map_or_else(|why| Ended::Failed(Failure::failed(why)), Ended::Completed);
            tell.send_replace(Streamed::End(ended));
        });
        return told;
    }
    let mut adding = daemon.adding.lock();
    let folder = asked.folder.clone();
    let told = adding.entry(folder.clone()).or_insert_with(|| {
        let (tell, told) = watch::channel(Told::Item(CheckoutStep::default()));
        let (stop, stopping) = Stopping::new();
        let daemon = daemon.clone();
        tokio::spawn(async move {
            let added = Steps { daemon: &daemon, stop: &stopping, tell: &tell }.add(asked).await;
            daemon.adding.lock().remove(&folder);
            let ended = added.map_or_else(|why| Ended::Failed(Failure::failed(why)), Ended::Completed);
            tell.send_replace(Streamed::End(ended));
        });
        UnderWay { told, stop }
    });
    let mut told = told.told.clone();
    told.mark_changed();
    told
}

struct Steps<'a> {
    daemon: &'a Arc<Daemon>,
    stop: &'a Stopping,
    tell: &'a watch::Sender<Told>,
}

impl Steps<'_> {
    fn say(&self, doing: &str, said: String) {
        self.tell.send_replace(Told::Item(CheckoutStep { doing: doing.to_owned(), said, awaiting_files: None }));
    }

    /// Fails only while the machine does not have the project: from then on, what does not come about is said beside it.
    async fn add(&self, asked: AddCheckout) -> Result<CheckoutAdded, String> {
        let AddCheckout { identity, register, remote, within, folder, from, files, setup, .. } = asked;
        let (git, projects) = (self.daemon.git(), self.daemon.projects());
        let cloned = if register {
            self.say("Linking the existing folder", String::new());
            projects.link_existing(folder, identity).await?
        } else {
            let say = |said| self.say("Cloning the repository", said);
            say(String::new());
            projects.clone_from(git, &remote, within.as_deref(), (folder, identity), self.stop, &say).await?
        };
        let mut unfinished = Vec::new();
        self.finish(&cloned, &from, files.as_ref(), setup.as_deref(), &mut unfinished).await;
        Ok(CheckoutAdded { folder: cloned.at.folder, unfinished })
    }

    async fn finish(
        &self,
        cloned: &Cloned,
        from: &CheckoutId,
        files: Option<&BTreeSet<String>>,
        setup: Option<&str>,
        unfinished: &mut Vec<String>,
    ) {
        let git = self.daemon.git();
        let top = Path::new(&cloned.top);
        if cloned.new
            && let Err(why) = git.submodules(top, self.stop, &|said| self.say("Fetching submodules", said)).await
        {
            let why = if self.stop.is_asked() { STOPPED.to_owned() } else { why };
            unfinished.push(format!(
                "Not every submodule was fetched. Run `git submodule update --init --recursive` there. {why}"
            ));
        }
        if let Some(files) = files {
            self.tell.send_replace(Told::Item(CheckoutStep {
                doing: "Bringing the private files".to_owned(),
                awaiting_files: Some(cloned.at.project),
                ..Default::default()
            }));
            let joining = self.daemon.machines.join_environment(cloned.at.project, from, files);
            let missing = tokio::select! {
                missing = joining => missing,
                () = self.stop.asked() => Err(STOPPED.into()),
            };
            let why = match missing {
                Ok(missing) if missing.is_empty() => None,
                Ok(missing) => {
                    let each: Vec<_> = missing.iter().map(|(file, why)| format!("{file}: {why}")).collect();
                    Some(each.join(" "))
                }
                Err(why) => Some(why),
            };
            if let Some(why) = why {
                unfinished
                    .push(format!("Not every private file is here. {why} See the project's environment in Settings."));
            }
        }
        let Some(command) = setup else { return };
        if !unfinished.is_empty() {
            unfinished.push("The setup command was not run, as it may need what is missing.".to_owned());
            return;
        }
        if let Err(why) = self.set_up(command, &cloned.at.folder).await {
            unfinished.push(why);
        }
    }

    async fn set_up(&self, line: &str, folder: &str) -> Result<(), String> {
        let git = self.daemon.git();
        let doing = format!("Running {line}");
        self.say(&doing, String::new());
        let printed = |lines: Vec<String>| self.say(&doing, lines.last().cloned().unwrap_or_default());
        let command = setup::command(git, line, folder, folder);
        let start = |command: &mut _| git.start_own(None, setup::NAMED, command);
        let (status, printed) = watched(command, start, self.stop.asked(), printed)
            .await
            .map_err(|error| format!("The setup command could not be started: {error}"))?;
        if self.stop.is_asked() {
            return Err("The setup command was stopped.".to_owned());
        }
        let Some(why) = failure(status) else { return Ok(()) };
        Err(format!("The setup command {why}. {}", printed.lines().join(" ")).trim_end().to_owned())
    }
}
