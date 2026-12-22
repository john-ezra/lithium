use super::Machines;
use super::exchange::{Answer, ExchangeFailure, Request};
use lithium_protocol::edit_interface;
use lithium_protocol::machines::UpdateOffer;
use lithium_protocol::machines::{Channel, MachinesAnswer, ReleaseAction, ReleaseStatus};
use lithium_protocol::{ItemId, RESTART_PENDING, ThreadId};
use lithium_update::{Installer, next_release};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

#[derive(Default)]
pub(super) struct Updates {
    pub(super) threads: Weak<crate::daemon::ThreadTable>,
    checked: Mutex<Option<Plan>>,
}

struct Plan {
    offer: UpdateOffer,
    channel: Channel,
    installed: String,
    installer: Installer,
    launcher: PathBuf,
    work: Vec<Work>,
}

struct Work {
    thread: ThreadId,
    turn: Option<ItemId>,
    terminals: usize,
    starts: u64,
}

#[derive(Default, Deserialize, Serialize)]
struct Settings {
    #[serde(default)]
    update_channel: Channel,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

impl Machines {
    pub(super) async fn release(
        self: &Arc<Self>,
        machine: Option<String>,
        action: ReleaseAction,
    ) -> Result<MachinesAnswer, String> {
        let Some(name) = machine else {
            return self.handle_release(action).await.map(|status| MachinesAnswer::Release { status });
        };
        let (key, addresses) = self.settings_target(&name)?;
        match self.ask(&key, addresses, &Request::Release { action }).await {
            Ok(Answer::Release { result }) => result.map(|status| MachinesAnswer::Release { status }),
            Ok(_) => Err("Update Lithium on that machine first".into()),
            Err(ExchangeFailure::NotTaken) => Err("Connection refused".into()),
            // A restart drops the exchange. Let the client verify the running version.
            Err(_) => Ok(MachinesAnswer::Unreachable { reason: "No reply. Refresh to check this machine.".into() }),
        }
    }

    pub(super) async fn handle_release(self: &Arc<Self>, action: ReleaseAction) -> Result<ReleaseStatus, String> {
        let machines = self.clone();
        let restarting = matches!(action, ReleaseAction::Install { .. });
        let status = tokio::task::spawn_blocking(move || machines.own_release(action))
            .await
            .map_err(|_| "Update interrupted")??;
        if restarting && crate::service::on_open() {
            crate::service::RESTART.notify_one();
        } else if restarting {
            // Our manager stops us too. Waiting asynchronously lets shutdown drop this task.
            let launcher = std::env::args_os().next().ok_or("Cannot find the daemon launcher")?;
            tokio::process::Command::new(launcher)
                .args(["service", "restart"])
                .status()
                .await
                .map_err(|_| "Cannot restart the service")?;
            return Err("The daemon did not restart. Check the service.".into());
        }
        Ok(status)
    }

    fn own_release(&self, action: ReleaseAction) -> Result<ReleaseStatus, String> {
        let state = self.directory.parent().expect("machines is inside userdata");
        let running = lithium_protocol::PACKAGE_VERSION.to_owned();
        let mut status = ReleaseStatus { running, channel: Channel::Stable, update: None };
        let lock = || self.updates.checked.try_lock().map_err(|_| "An update is already in progress");
        match action {
            ReleaseAction::Status => status.channel = read_channel(state)?,
            ReleaseAction::Check => {
                status.channel = read_channel(state)?;
                // A background lookup in another window must not block a confirmation while GitHub answers.
                let mut next = self.updates.check(status.channel, &status.running)?;
                let mut checked = lock()?;
                if read_channel(state)? != status.channel {
                    return Err("The channel changed. Check again.".into());
                }
                if let Some(plan) = &mut next {
                    if let Some(previous) = checked.as_ref()
                        && previous.still_applies_to(plan)
                    {
                        plan.offer.offer = previous.offer.offer;
                    }
                    status.update = Some(plan.offer.clone());
                }
                *checked = next;
            }
            ReleaseAction::Install { offer, target } => {
                let mut checked = lock()?;
                let plan = checked
                    .take_if(|p| p.offer.offer == offer && p.offer.target == target)
                    .ok_or("The update changed. Check again.")?;
                status.channel = read_channel(state)?;
                if status.channel != plan.channel || plan.installer.version()? != plan.installed {
                    return Err("The channel or installed version changed. Check again.".into());
                }
                self.updates.install(plan, state)?;
            }
            ReleaseAction::Choose(channel) => {
                let mut checked = lock()?;
                edit_interface(state, |settings: &mut Settings| settings.update_channel = channel)
                    .map_err(|_| "Cannot save update channel")?;
                *checked = None;
                status.channel = channel;
            }
        }
        Ok(status)
    }
}

fn read_channel(state: &Path) -> Result<Channel, String> {
    Ok(match std::fs::read(state.join("interface.json")) {
        Ok(bytes) => {
            serde_json::from_slice::<Settings>(&bytes).map_err(|_| "Cannot read update channel")?.update_channel
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Channel::Stable,
        Err(_) => return Err("Cannot read update channel".into()),
    })
}

impl Updates {
    fn work(&self) -> Result<Vec<(Work, String)>, String> {
        let threads = self.threads.upgrade().ok_or("Cannot check active threads")?;
        let threads = super::lock(&threads);
        Ok(threads
            .values()
            .filter_map(|served| {
                let starts = served.thread.terminals().starts();
                served.thread.glance(|thread| {
                    if thread.running_turn.is_none() && thread.terminals.is_empty() {
                        return None;
                    }
                    let work = Work {
                        thread: thread.id,
                        turn: thread.running_turn,
                        terminals: thread.terminals.len(),
                        starts,
                    };
                    Some((work, thread.title().chars().take(60).collect()))
                })?
            })
            .collect())
    }

    fn check(&self, channel: Channel, running: &str) -> Result<Option<Plan>, String> {
        crate::service::require_restartable()?;
        // The launcher keeps the path through current or latest even after it moves.
        let launcher = std::env::args_os()
            .next()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or("Cannot find the daemon launcher")?;
        let program = lithium_protocol::canonical(&launcher).map_err(|_| "Cannot find the installed daemon")?;
        let installer = Installer::of(Path::new("mise"), &program)?;
        let installed = installer.version()?;
        let current = lithium_update::Version::parse(&installed).map_err(|_| "Unknown installed version")?;
        let running = lithium_update::Version::parse(running).map_err(|_| "Unknown running version")?;
        let target = if current > running && (channel == Channel::Dev) != current.pre.is_empty() {
            current
        } else if current < running {
            return Err("The installer selects an older version. Check the version pin.".into());
        } else if let Some(next) = next_release(channel, &installed)? {
            next
        } else if current != running {
            return Err("A restart is pending on another channel. Check that channel or use lithium update.".into());
        } else {
            return Ok(None);
        };
        let (work, mut threads): (Vec<_>, Vec<_>) = self.work()?.into_iter().unzip();
        threads.truncate(4);
        let offer = UpdateOffer {
            target: target.to_string(),
            offer: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
                as u64,
            turns: work.iter().filter(|w| w.turn.is_some()).count(),
            terminals: work.iter().map(|w| w.terminals).sum(),
            threads,
        };
        Ok(Some(Plan { offer, channel, installer, installed, launcher, work }))
    }

    fn check_work(&self, plan: &Plan) -> Result<(), String> {
        if self.work()?.iter().any(|(work, _)| !plan.covers(work)) {
            return Err("New work started. Check again to confirm the restart.".into());
        }
        Ok(())
    }

    fn install(&self, plan: Plan, state: &Path) -> Result<(), String> {
        // The offer can date from startup, and work can also start while the installer runs.
        self.check_work(&plan)?;
        let target = &plan.offer.target;
        if plan.installed != *target {
            let version = lithium_update::Version::parse(target).map_err(|_| "Unknown target version")?;
            plan.installer.upgrade(Some(&version))?;
            if plan.installer.version()? != *target {
                return Err("The installer selected another version. Check the version pin.".into());
            }
        }
        crate::store::replace(&state.join(RESTART_PENDING), format!("{target}\n").as_bytes())
            .map_err(|_| "Cannot record pending restart")?;
        let selected = std::process::Command::new(&plan.launcher)
            .arg("--version")
            .output()
            .map_err(|_| "Cannot verify the daemon version")?;
        if !selected.status.success()
            || String::from_utf8_lossy(&selected.stdout).trim() != format!("lithiumd {target}")
        {
            return Err("The daemon launcher does not follow the new version. Check the install path or pin.".into());
        }
        self.check_work(&plan)
    }
}

impl Plan {
    // An earlier confirmation can cover less work now, but never more or a different release.
    fn still_applies_to(&self, next: &Self) -> bool {
        self.channel == next.channel
            && self.installed == next.installed
            && self.offer.target == next.offer.target
            && next.work.iter().all(|work| self.covers(work))
    }

    fn covers(&self, work: &Work) -> bool {
        self.work.iter().any(|before| {
            before.thread == work.thread
                && (work.turn.is_none() || work.turn == before.turn)
                && (work.terminals == 0 || work.starts == before.starts)
        })
    }
}
