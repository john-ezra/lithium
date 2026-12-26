//! The hub carries the user's choice of members. Only the selected machine can resolve its
//! own paths and create links. The peer exchange remains responsible for the actual files.
use super::{AgentFolder, Configuration, Harness, Machines, Roster, Settings, lock, source};
use crate::machines::files::read_key;
use lithium_protocol::configuration::{LibraryReport, PeerPlan};
use std::collections::BTreeSet;
use std::io;

impl Roster {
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

impl Configuration {
    pub(super) fn providers(&self) -> BTreeSet<Harness> {
        self.accounts.get().map(|accounts| accounts.enabled_harnesses()).unwrap_or_default()
    }

    pub(super) fn enrol(&self, roster: &Roster, machines: &Machines) -> io::Result<()> {
        let mut settings = self.read()?;
        let publication = roster.publication();
        // Bind a pre-upgrade approval to its existing group without moving its history.
        if let Some(approval) = settings.peers.as_mut()
            && approval.publication.is_none()
            && publication.is_some_and(|p| p.number == 0)
        {
            approval.publication = publication;
            self.save(settings.clone())?;
        }
        let changed = settings.peers.as_ref().is_some_and(|p| p.publication != publication);
        if changed {
            settings.peer_plans.clear();
        }
        let Some(plan) = roster.participation(machines)? else {
            if changed || settings.following || roster.distribution().is_some() && settings.peers.is_some() {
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
            if !changed && settings.peers.as_ref().is_some_and(|p| p.plan == plan) {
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
        settings.follow(self.home.path(), plan, roster)?;
        self.save(settings)
    }

    pub(super) fn report(
        &self,
        settings: &Settings,
        roster: &Roster,
        machines: &Machines,
        folder: Option<&AgentFolder>,
    ) -> io::Result<Box<LibraryReport>> {
        let group = machines.library_report(roster)?;
        Ok(Box::new(LibraryReport {
            providers: self.providers(),
            following: settings.following,
            observed: settings.observed(folder, self.home.path()),
            problem: lock(&self.distribution_error).clone(),
            ..group
        }))
    }
}

impl Settings {
    pub(super) fn follow(&mut self, home: &std::path::Path, plan: PeerPlan, roster: &Roster) -> io::Result<()> {
        let root = self.source.as_ref().ok_or_else(|| io::Error::other("Choose a library."))?;
        let receiver = plan.receive_only;
        self.peers = Some(self.approve_peers(
            &root.display().to_string(),
            &self.instructions,
            plan,
            home,
            roster.publication(),
        )?);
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
