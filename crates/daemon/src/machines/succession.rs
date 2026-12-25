//! A member that slept through a move can authenticate the new hub without asking the retired one.
//! The old hub signs the successor's two public keys in the same write that retires it.
use super::hub::{Authority, Operation, Outcome};
use super::noise::PublicKey;
use super::{Machines, files, said};
use ring::hkdf::{HKDF_SHA256, Salt};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};

const PURPOSE: &[u8] = b"Lithium group hub transfer v1";
const MISSING: &str = "Cannot read the hub transfer identity.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Succession {
    verifier: [u8; 32],
    moves: Vec<Move>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Move {
    hub: PublicKey,
    verifier: [u8; 32],
    signature: Vec<u8>,
}

impl Move {
    fn message(&self, group: &[u8; 16], index: usize) -> Vec<u8> {
        [PURPOSE, group, &(index as u64).to_be_bytes(), &self.hub.0, &self.verifier].concat()
    }
}

impl Authority {
    pub(super) fn succeeds(&self, earlier: &Authority) -> bool {
        let history = &self.succession.moves;
        let known = &earlier.succession.moves;
        if earlier.group != self.group
            || self.revision <= earlier.revision
            || history.len() <= known.len()
            || !history.starts_with(known)
        {
            return false;
        }
        let mut key = earlier.succession.verifier;
        for (index, moved) in history.iter().enumerate().skip(known.len()) {
            if UnparsedPublicKey::new(&ED25519, key)
                .verify(&moved.message(&self.group, index), &moved.signature)
                .is_err()
            {
                return false;
            }
            key = moved.verifier;
        }
        key == self.succession.verifier && history.last().is_some_and(|last| last.hub == self.hub)
    }
}

impl Machines {
    // A separate signing key per group. Only public transfer records are kept or sent.
    fn signer(&self, group: &[u8; 16]) -> Result<Ed25519KeyPair, String> {
        let key = files::read_key(&self.directory).map_err(said)?.ok_or(MISSING)?;
        let secret = Salt::new(HKDF_SHA256, group).extract(&key.0);
        let mut seed = [0; 32];
        secret.expand(&[PURPOSE], HKDF_SHA256).and_then(|bytes| bytes.fill(&mut seed)).map_err(|_| MISSING)?;
        Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| MISSING.into())
    }

    pub(super) fn verifier(&self, group: &[u8; 16]) -> Result<[u8; 32], String> {
        self.signer(group)?.public_key().as_ref().try_into().map_err(|_| MISSING.into())
    }

    pub(super) fn succession(&self, group: &[u8; 16]) -> Result<Succession, String> {
        Ok(Succession { verifier: self.verifier(group)?, moves: vec![] })
    }

    pub(super) fn retire(&self, authority: &mut Authority, hub: PublicKey, verifier: [u8; 32]) -> Result<(), String> {
        let key = self.signer(&authority.group)?;
        if key.public_key().as_ref() != authority.succession.verifier {
            return Err(MISSING.into());
        }
        let mut moved = Move { hub, verifier, signature: vec![] };
        moved.signature =
            key.sign(&moved.message(&authority.group, authority.succession.moves.len())).as_ref().to_vec();
        authority.succession.moves.push(moved);
        authority.succession.verifier = verifier;
        authority.hub = hub;
        authority.revision = authority.revision.checked_add(1).ok_or("Group revision exhausted.")?;
        Ok(())
    }

    /// While the designated hub is unreachable, ask one known member at a time for a signed move.
    /// A failed connection alone can never confer authority.
    pub(super) async fn find_successor(&self, previous: PublicKey, attempt: usize) {
        let Ok(roster) = self.roster() else { return };
        let Some(group) = roster.group_id() else { return };
        if roster.hub() != Some(previous) || !roster.enabled(previous) {
            return;
        }
        let peers: Vec<_> = roster
            .members()
            .filter(|(entry, local)| entry.key != previous && !local.off && !entry.dialed_at().is_empty())
            .collect();
        if peers.is_empty() {
            return;
        }
        // After the first pass, spread discovery across normal retries.
        let round = if attempt < peers.len() {
            attempt
        } else {
            let extra = attempt - peers.len();
            if !extra.is_multiple_of(15) {
                return;
            }
            extra / 15
        };
        let (peer, _) = peers[round % peers.len()];
        if let Ok(Outcome::Applied(snapshot)) =
            self.operation(peer.key, peer.dialed_at(), Operation::Locate { group }).await
        {
            let _ = self.take(peer.key, *snapshot);
        }
    }
}
