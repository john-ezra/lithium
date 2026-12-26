//! A machine without native library support can still hold the group's shared versions as hub.

use super::{LocalLibrary, Packet, Partner, PeerPlan, Pending, Reports};
use crate::machines::{Machines, noise::PublicKey, roster::Roster};
use lithium_protocol::configuration::{Configuration as Status, Configure, LibraryReport, PersonalSkills};
use std::io;
use std::sync::Arc;

const NO_LIBRARY: &str = "Agent configuration is not available on this machine.";

#[derive(Default)]
pub(in crate::machines) struct NoLocalLibrary(Reports);

impl LocalLibrary for NoLocalLibrary {
    fn allow_setup(&self) -> Result<(), &'static str> {
        Err(NO_LIBRARY)
    }

    fn peer_status(&self) -> &Reports {
        &self.0
    }

    fn participating(&self) -> bool {
        false
    }

    fn forget_peer(&self, peer: PublicKey) -> io::Result<()> {
        self.0.forget(peer);
        Ok(())
    }

    fn attach_accounts(&self, _: &Arc<crate::accounts::Accounts>) {}

    fn follow_distribution(&self, _: &Roster, _: &Machines) {}

    fn library_round(
        &self,
        _: &Machines,
        _: &Roster,
        _: Option<(PublicKey, Option<PeerPlan>)>,
        _: Partner<'_>,
    ) -> io::Result<(Packet, bool)> {
        Ok(Default::default())
    }

    fn is_library_merge(&self, _: &str) -> bool {
        false
    }

    fn configure(&self, action: Configure, roster: &Roster, machines: &Machines) -> io::Result<(Status, bool)> {
        if !matches!(action, Configure::Inspect | Configure::Status) {
            return Err(io::Error::other(NO_LIBRARY));
        }
        let report = LibraryReport { problem: Some(NO_LIBRARY.into()), ..machines.library_report(roster)? };
        Ok((Status { report: Some(Box::new(report)), ..Status::default() }, false))
    }

    fn personal_skills(&self) -> Pending<Result<PersonalSkills, String>> {
        Box::pin(async { Err(NO_LIBRARY.into()) })
    }

    fn watch_library(self: Arc<Self>, _: Arc<Machines>) -> Pending<()> {
        Box::pin(std::future::pending())
    }

    fn watch_native_skills(self: Arc<Self>, _: Arc<Machines>) -> Pending<()> {
        Box::pin(std::future::pending())
    }
}
