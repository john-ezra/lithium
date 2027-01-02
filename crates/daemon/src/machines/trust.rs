//! What the owner should know about the group and act on. Nothing here grants or withholds access.

use super::noise::{self, PublicKey, read_frame, read_handshake, remote};
use super::{Machines, Roster, files, lock};
use lithium_protocol::machines::{GroupTrust, HANDSHAKE_FRAME};
use std::collections::BTreeSet;
use std::io;
use tokio::net::TcpStream;

#[derive(Default)]
pub(super) struct Noticed {
    /// Members whose daemon seems to predate this one's group exchange, until a handshake of this version with them.
    outdated: BTreeSet<PublicKey>,
    /// Kept until this daemon restarts, since nothing later can tell that the owner has looked.
    behind: bool,
}

impl Machines {
    pub(super) fn speaks_current(&self, peer: PublicKey) {
        if lock(&self.noticed).outdated.remove(&peer) {
            self.changed.send_replace(());
        }
    }

    /// It closed a handshake of this version, as an earlier daemon does, and as one that holds no record of this
    /// machine does.
    pub(super) fn seems_outdated(&self, peer: PublicKey) {
        if lock(&self.noticed).outdated.insert(peer) {
            self.changed.send_replace(());
        }
    }

    /// `stream` opened with `earlier`, as an earlier daemon opens a group exchange. It is sent nothing. Its first
    /// message still names the member, so that the owner can be told which machine to update.
    pub(super) async fn hear_outdated(&self, earlier: u8, mut stream: TcpStream) -> io::Result<()> {
        let Some(own) = files::read_key(&self.directory)? else { return Ok(()) };
        let mut handshake = noise::known_handshake(earlier, &own, None)?;
        let frame = read_frame(&mut stream, HANDSHAKE_FRAME).await?;
        if read_handshake(&mut handshake, &frame).is_ok() {
            let caller = remote(&handshake)?;
            if self.roster().is_ok_and(|roster| roster.is_member(&caller)) {
                self.seems_outdated(caller);
            }
        }
        Ok(())
    }

    /// This hub held an older group than a member with full access did, which only a hub that lost its own copy can.
    pub(super) fn fell_behind(&self) {
        if !std::mem::replace(&mut lock(&self.noticed).behind, true) {
            self.changed.send_replace(());
        }
    }

    pub(super) fn group_trust(&self, roster: &Roster, own: Option<PublicKey>) -> GroupTrust {
        let noticed = lock(&self.noticed);
        let outdated = roster.members().filter(|(entry, _)| noticed.outdated.contains(&entry.key));
        GroupTrust {
            incompatible: outdated.map(|(_, local)| local.name.clone()).collect(),
            behind: noticed.behind && own.is_some() && roster.hub() == own,
            replace_linear_key: roster.replace_key.is_some_and(|stamp| self.linear.key_generation() == Some(stamp)),
        }
    }
}
