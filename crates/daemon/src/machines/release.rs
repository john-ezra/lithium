use super::Machines;
use super::exchange::{Answer, ExchangeFailure, Request};
use lithium_protocol::edit_interface;
use lithium_protocol::machines::{Channel, MachinesAnswer, PackageVersion, ReleaseAction, ReleaseStatus, UpdateOffer};
use lithium_protocol::{ItemId, RESTART_PENDING, ThreadId};
use lithium_update::{Components, Installer, channel, next_release};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

#[derive(Default)]
pub(super) struct Updates {
    pub(super) threads: Weak<crate::daemon::ThreadTable>,
    checked: Mutex<Option<Plan>>,
    pub(super) installed: Mutex<Vec<PackageVersion>>,
    /// The last offer to stop, by its number, and the work it counted.
    pub(super) stop: Mutex<Option<(u64, Ending)>>,
}

struct Plan {
    offer: UpdateOffer,
    channel: Channel,
    installed: String,
    proposed: Option<Components>,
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

/// The work the daemon's ending would end, as an offer counts and names it.
pub(super) struct Ending {
    work: Vec<Work>,
    pub(super) turns: usize,
    pub(super) terminals: usize,
    pub(super) threads: Vec<String>,
}

impl Ending {
    /// An earlier count can cover less work now, but never more.
    pub(super) fn covers(&self, now: &Self) -> bool {
        now.work.iter().all(|work| covered(&self.work, work))
    }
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
            Err(ExchangeFailure::NotTaken) => Err(format!(
                "Check that {name} is still paired. Update Lithium on that machine and review permissions on the hub."
            )),
            // A restart drops the exchange. Let the client verify the running version.
            Err(_) => Ok(MachinesAnswer::Unreachable { reason: "No reply. Refresh to check this machine.".into() }),
        }
    }

    pub(super) async fn handle_release(self: &Arc<Self>, action: ReleaseAction) -> Result<ReleaseStatus, String> {
        let machines = self.clone();
        let (status, restarting) = tokio::task::spawn_blocking(move || machines.own_release(action))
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

    fn own_release(&self, action: ReleaseAction) -> Result<(ReleaseStatus, bool), String> {
        let state = self.directory.parent().expect("machines is inside userdata");
        let running = lithium_protocol::PACKAGE_VERSION.to_owned();
        let launcher = self.launcher.clone()?;
        let program = lithium_protocol::canonical(&launcher).map_err(|_| "Cannot find the installed daemon")?;
        // A status request reads the local selection without invoking a package manager or contacting GitHub.
        let installer = Installer::at(&program);
        let components = installer.as_ref().map(Installer::components).transpose()?.flatten();
        let chosen = || match (&installer, &components) {
            (Some(installer), Some(installed)) => installer.channel(state, installed),
            _ => channel(state, Channel::default()),
        };
        let mut status = ReleaseStatus {
            running,
            channel: chosen()?,
            installed: components.as_ref().map(|c| c.versions.clone()).unwrap_or_default(),
            update: None,
        };
        let mut restarting = false;
        let lock = || self.updates.checked.try_lock().map_err(|_| "An update is already in progress");
        match action {
            ReleaseAction::Status => {}
            ReleaseAction::Check => {
                // A background lookup in another window must not block a confirmation while GitHub answers.
                let asked = Installer::of(Path::new("mise"), &program)?;
                let installed = components.as_ref();
                let mut next = self.updates.check(status.channel, &status.running, asked, launcher, installed)?;
                if let Some(plan) = &mut next
                    && let Some(proposed) = &plan.proposed
                    && proposed.threads != lithium_protocol::PROTOCOL_VERSION
                {
                    plan.offer.affected = self.members()?.into_iter().filter(|m| !m.off).map(|m| m.name).collect();
                }
                let mut checked = lock()?;
                if chosen()? != status.channel {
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
            ReleaseAction::Install { offer, target, changes } => {
                let mut checked = lock()?;
                if changes.is_empty() && !status.installed.is_empty() {
                    return Err("Update the controlling machine first so it can confirm individual packages.".into());
                }
                let plan = checked
                    .take_if(|p| p.offer.offer == offer && p.offer.target == target && p.offer.changes == changes)
                    .ok_or("The update changed. Check again.")?;
                if status.channel != plan.channel || plan.installer.selected()? != plan.installed {
                    return Err("The channel or installed version changed. Check again.".into());
                }
                restarting = plan.offer.restarts();
                self.updates.install(&plan, state)?;
                if let Some(proposed) = plan.proposed {
                    status.installed = proposed.versions;
                    if !restarting {
                        *super::lock(&self.updates.installed) = status.installed.clone();
                        self.changed.send_replace(());
                    }
                }
            }
            ReleaseAction::Choose(channel) => {
                let mut checked = lock()?;
                // One place keeps the choice: the owner's own where it has one, and the settings otherwise.
                let kept = installer.as_ref().map(|installer| installer.follow(channel)).transpose()?;
                if kept != Some(true) {
                    edit_interface(state, |settings: &mut Settings| settings.update_channel = channel)
                        .map_err(|_| "Cannot save update channel")?;
                }
                *checked = None;
                status.channel = channel;
            }
        }
        Ok((status, restarting))
    }
}

fn version(value: &str) -> Result<lithium_update::Version, String> {
    lithium_update::Version::parse(value).map_err(|_| format!("Unknown daemon version {value}"))
}

impl Updates {
    // An open app reconnecting after a daemon restart needs the same information as one
    // that saw an interface-only upgrade over its existing connection.
    pub(super) fn new() -> Self {
        let installed = std::env::current_exe()
            .and_then(lithium_protocol::canonical)
            .ok()
            .and_then(|p| Installer::at(&p))
            .and_then(|installer| installer.components().ok().flatten())
            .map(|c| c.versions)
            .unwrap_or_default();
        Self { installed: Mutex::new(installed), ..Self::default() }
    }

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

    pub(super) fn ending(&self) -> Result<Ending, String> {
        let (work, mut threads): (Vec<_>, Vec<_>) = self.work()?.into_iter().unzip();
        threads.truncate(4);
        let turns = work.iter().filter(|work| work.turn.is_some()).count();
        Ok(Ending { turns, terminals: work.iter().map(|work| work.terminals).sum(), threads, work })
    }

    fn check(
        &self,
        channel: Channel,
        running: &str,
        installer: Installer,
        launcher: PathBuf,
        components: Option<&Components>,
    ) -> Result<Option<Plan>, String> {
        let installed = installer.selected()?;
        let (target, proposed, changes) = if let Some(current) = components {
            // A previously installed daemon may still be waiting for consent to restart.
            if current.daemon() != running {
                if version(current.daemon())? < version(running)? {
                    return Err("The selected daemon is older than the one running.".into());
                }
                let daemon = current.versions.iter().find(|p| p.name == "lithiumd").unwrap().clone();
                (daemon.version.clone(), None, vec![daemon])
            } else {
                let proposed = installer.plan(channel)?;
                let changes = proposed.changes_from(current)?;
                if changes.is_empty() {
                    return Ok(None);
                }
                if proposed.channel != channel {
                    return Err("The installer chose another channel. Check again.".into());
                }
                (proposed.daemon().to_owned(), Some(proposed), changes)
            }
        } else {
            let current = version(&installed)?;
            let running = version(running)?;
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
            (target.to_string(), None, Vec::new())
        };
        let mut offer = UpdateOffer {
            target,
            changes,
            affected: Vec::new(),
            offer: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
                as u64,
            turns: 0,
            terminals: 0,
            threads: Vec::new(),
        };
        let mut work = Vec::new();
        if offer.restarts() {
            crate::service::require_restartable()?;
            let ending = self.ending()?;
            (work, offer.turns, offer.terminals, offer.threads) =
                (ending.work, ending.turns, ending.terminals, ending.threads);
        }
        Ok(Some(Plan { offer, channel, installed, proposed, installer, launcher, work }))
    }

    fn check_work(&self, plan: &Plan) -> Result<(), String> {
        if self.work()?.iter().any(|(work, _)| !plan.covers(work)) {
            return Err("New work started. Check again to confirm the restart.".into());
        }
        Ok(())
    }

    fn install(&self, plan: &Plan, state: &Path) -> Result<(), String> {
        // The offer can date from startup, and work can also start while the installer runs.
        if plan.offer.restarts() {
            self.check_work(plan)?;
        }
        let target = &plan.offer.target;
        if let Some(proposal) = &plan.proposed {
            plan.installer.install(proposal)?;
            if !plan.offer.restarts() {
                return Ok(());
            }
        } else if plan.offer.changes.is_empty() && plan.installed != *target {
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
        self.check_work(plan)
    }
}

impl Plan {
    // An earlier confirmation can cover less work now, but never more or a different release.
    fn still_applies_to(&self, next: &Self) -> bool {
        self.channel == next.channel
            && self.installed == next.installed
            && self.proposed == next.proposed
            && self.offer.changes == next.offer.changes
            && self.offer.affected == next.offer.affected
            && self.offer.target == next.offer.target
            && next.work.iter().all(|work| self.covers(work))
    }

    fn covers(&self, work: &Work) -> bool {
        covered(&self.work, work)
    }
}

fn covered(before: &[Work], work: &Work) -> bool {
    before.iter().any(|before| {
        before.thread == work.thread
            && (work.turn.is_none() || work.turn == before.turn)
            && (work.terminals == 0 || work.starts == before.starts)
    })
}
