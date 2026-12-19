//! The hub carries the user's choice of members. Only the selected machine can resolve its
//! own paths and create links. The peer exchange remains responsible for the actual files.
use super::{AgentFolder, Configuration, Harness, Machines, Roster, Settings, lock, source};
use crate::machines::files::read_key;
use lithium_protocol::configuration::{LibraryReport, PeerPlan, SkillDistribution};
use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

impl Roster {
    pub(super) fn distribution(&self) -> Option<&SkillDistribution> {
        self.authority.as_ref().map(|a| &a.distribution).filter(|d| d.source.is_some())
    }

    // Only the chosen folder publishes edits. A member may already have private local skills.
    pub(super) fn participation(&self, machines: &Machines) -> io::Result<Option<PeerPlan>> {
        let Some(plan) = self.distribution() else { return Ok(None) };
        let Some(key) = read_key(&machines.directory)? else { return Ok(None) };
        let id = key.public().member_id();
        Ok(plan
            .enabled
            .contains(&id)
            .then(|| PeerPlan { receive_only: plan.source.as_ref() != Some(&id), ..PeerPlan::default() }))
    }
}

impl Machines {
    pub(crate) fn attach_accounts(&self, accounts: &Arc<crate::accounts::Accounts>) {
        let _ = self.configuration.accounts.set(accounts.clone());
    }

    pub(in crate::machines) fn start_distribution(&self) {
        if let Ok(roster) = self.roster() {
            self.follow_distribution(&roster);
        }
    }

    // Called under the roster write lock, or before the first connection at startup.
    pub(in crate::machines) fn follow_distribution(&self, roster: &Roster) {
        let config = &self.configuration;
        let _guard = lock(&config.writing);
        let result = config.enrol(roster, self);
        *lock(&config.distribution_error) = result.err().map(|e| e.to_string());
    }
}

impl Configuration {
    pub(super) fn providers(&self) -> BTreeSet<Harness> {
        self.accounts.get().map(|accounts| accounts.enabled_harnesses()).unwrap_or_default()
    }

    fn enrol(&self, roster: &Roster, machines: &Machines) -> io::Result<()> {
        let mut settings = self.read()?;
        let Some(plan) = roster.participation(machines)? else {
            if settings.following || roster.distribution().is_some() && settings.peers.is_some() {
                if settings.following {
                    settings.native_skills.clear();
                }
                settings.following = false;
                settings.peers = None;
                self.save(settings)?;
            }
            return Ok(());
        };
        if settings.following {
            settings.approved_library()?;
            if settings.peers.as_ref().is_some_and(|p| p.plan == plan) {
                return Ok(());
            }
        }
        if settings.source.is_none() {
            if !plan.receive_only {
                return Err(io::Error::other("Choose the folder to share on this machine."));
            }
            let home = &self.home.path().canonicalize()?;
            let folder = source::inspect(home, home)?;
            if !folder.skills.is_empty() || !folder.documents.is_empty() || source::has_documents(home)? {
                return Err(io::Error::other("Files already exist in the default library. Choose the folder to use."));
            }
            settings.select_library(home.to_owned(), home, true)?;
            settings.instructions = Some("AGENTS.md".to_owned());
        }
        settings.follow(self.home.path(), plan)?;
        self.save(settings)
    }

    pub(super) fn report(
        &self,
        settings: &Settings,
        roster: &Roster,
        machines: &Machines,
        folder: Option<&AgentFolder>,
    ) -> io::Result<Box<LibraryReport>> {
        let member = read_key(&machines.directory)?.map(|key| key.public().member_id());
        let distribution = roster.authority.as_ref().map(|authority| authority.distribution.clone());
        Ok(Box::new(LibraryReport {
            member,
            distribution,
            providers: self.providers(),
            following: settings.following,
            observed: settings.observed(folder, self.home.path()),
            problem: lock(&self.distribution_error).clone(),
        }))
    }
}

impl Settings {
    pub(super) fn follow(&mut self, home: &std::path::Path, plan: PeerPlan) -> io::Result<()> {
        let root = self.source.as_ref().ok_or_else(|| io::Error::other("Choose a library."))?;
        let receiver = plan.receive_only;
        self.peers = Some(self.approve_peers(&root.display().to_string(), &self.instructions, plan, home)?);
        if receiver
            && self.instructions.is_none()
            && root.join("AGENTS.md").symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            // Reserve the destination without creating an empty global file in a user's existing library.
            self.instructions = Some("AGENTS.md".to_owned());
            self.blank_instructions = true;
        }
        self.following = true;
        Ok(())
    }
}
