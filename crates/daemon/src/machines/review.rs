//! Both transports send a description over an authenticated connection. A preview ends
//! there. Confirmation opens a fresh connection and checks the description before admission.
use super::approval::Invitation;
use super::noise::{receive, send};
use super::pairing::{Agreement, Consent, Contact};
use super::reachable::PreparedPairing;
use super::roster::MemberName;
use super::{Machines, PAIRED_WITHIN, lock, named, pre_shared_key, said};
use lithium_protocol::machines::{
    GroupPreview, MachineAccess, MachinesAnswer, PairingGoal, PairingPlan, PairingPreview, ReachableBy,
};
use serde::{Deserialize, Serialize};
use std::io;
use std::net::SocketAddr;

pub(super) const CODE: u8 = 0x44;
pub(super) const CHANGED: &str = "The machine or group changed. Review the invitation again.";
pub(super) const BUSY: &str = "A group change is already in progress.";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Description {
    name: Option<String>,
    access: MachineAccess,
    invited_as: Option<MachineAccess>,
    group: Option<GroupPreview>,
    can_pair: bool,
}

#[derive(Serialize, Deserialize)]
enum Decision {
    Inspect,
    Confirm { goal: PairingGoal, caller: Option<[u8; 16]>, port: Option<u16> },
}

fn agreement(
    goal: PairingGoal,
    here: Option<GroupPreview>,
    there: Option<[u8; 16]>,
    outgoing: bool,
) -> Result<Agreement, String> {
    use PairingGoal::{Add, FormHere, FormThere, Join};

    match (goal, outgoing, here, there) {
        (FormHere, true, None, None) | (FormThere, false, None, None) => Ok(Agreement::Invite(None)),
        (FormThere, true, None, None) | (FormHere, false, None, None) => Ok(Agreement::Join(None)),
        (Add, true, Some(group), None) | (Join, false, Some(group), None) => Ok(Agreement::Invite(Some(group))),
        (Join, true, None, Some(id)) | (Add, false, None, Some(id)) => Ok(Agreement::Join(Some(id))),
        _ => Err(CHANGED.into()),
    }
}

impl Contact {
    async fn description(&mut self, by_code: bool) -> Result<PairingPreview, String> {
        let Description { name, access, invited_as, mut group, can_pair } =
            receive::<Description>(&mut self.stream, &mut self.transport)
                .await
                .map_err(said)?
                .ok_or("Update Lithium on both machines to review pairing.")?;
        let name = name.unwrap_or_else(|| match &self.peer.naming {
            MemberName::Typed(name) | MemberName::Found(name) => name.clone(),
        });
        named(&name)?;
        // A group created by the CLI need not have named its hub until the first member joins.
        if let Some(group) = &mut group
            && group.hub.is_empty()
        {
            group.hub = name.clone();
            group.members.retain(|member| !member.is_empty());
            group.members.push(name.clone());
        }
        let address = self.peer.at.ok_or("Missing pairing address.")?;
        // A link can carry both addresses. Match the connection that worked, even when the user
        // pasted the link from a different network or the other machine requires a code on Tailscale.
        let local = self.stream.local_addr().map_err(said)?.ip().to_canonical();
        let over_tailscale = !by_code || crate::tailscale::status().await.is_ok_and(|s| s.addresses.contains(&local));
        Ok(PairingPreview {
            peer: self.peer.key.0,
            name,
            access,
            invited_as,
            group,
            address,
            can_pair,
            over_tailscale,
            local_group: None,
        })
    }

    pub(super) async fn preview(&mut self, by_code: bool) -> Result<PairingPreview, String> {
        let preview = self.description(by_code).await?;
        if preview.can_pair {
            send(&mut self.stream, &mut self.transport, &Decision::Inspect).await.map_err(said)?;
        }
        Ok(preview)
    }
}

impl Machines {
    fn describe(&self, invitation: Option<Invitation>) -> Result<Description, String> {
        let own = self.key()?.public();
        let roster = self.roster()?;
        let name =
            roster.of(&own).filter(|m| !m.entry.removed && !m.entry.name.is_empty()).map(|m| m.entry.name.clone());
        let standing = self.standing();
        let can_pair = roster.can_approve(own)
            && match invitation {
                Some(invitation) => !self.discovery_only() && invitation.group == roster.group_id(),
                None => standing.by == Some(ReachableBy::Tailscale),
            };
        Ok(Description {
            name,
            access: standing.access,
            invited_as: invitation.map(|i| i.access),
            group: roster.group_preview(),
            can_pair,
        })
    }

    pub(super) async fn accept_reviewed(
        &self,
        contact: Contact,
        code: Option<([u8; 32], Invitation)>,
    ) -> io::Result<()> {
        let Contact { mut stream, mut transport, mut peer } = contact;
        let invitation = code.map(|(_, invitation)| invitation);
        let shown = self.describe(invitation).map_err(io::Error::other)?;
        send(&mut stream, &mut transport, &shown).await?;
        if !shown.can_pair {
            return Ok(());
        }
        let confirmation = receive(&mut stream, &mut transport);
        let Some(Decision::Confirm { goal, caller, port }) =
            tokio::time::timeout(PAIRED_WITHIN, confirmation).await??
        else {
            return Ok(());
        };
        let _changing = code.map(|_| self.lifecycle.try_lock().map_err(|_| io::Error::other(BUSY))).transpose()?;
        if shown != self.describe(invitation).map_err(io::Error::other)? {
            return Err(io::Error::other(CHANGED));
        }
        let agreement = agreement(goal, shown.group, caller, false).map_err(io::Error::other)?;
        if port == Some(0) || (goal == PairingGoal::FormHere && port.is_none()) {
            return Err(io::Error::other("The selected hub needs a listening address."));
        }
        let source = stream.peer_addr()?.ip().to_canonical();
        peer.at = port.map(|port| SocketAddr::new(source, port));
        if let Some((psk, _)) = code
            && self.consume_code(&psk).is_none()
        {
            return Ok(());
        }
        self.admit(&mut stream, &mut transport, peer, Consent::Accepting(invitation), agreement)
            .await
            .map_err(io::Error::other)?;
        Ok(())
    }

    pub(super) async fn confirm_pairing(
        &self,
        plan: &PairingPlan,
        progress: Option<super::PairingProgress>,
    ) -> Result<MachinesAnswer, String> {
        let _changing = self.lifecycle.try_lock().map_err(|_| BUSY)?;
        let within = if plan.code.is_none() { self.lifetime + PAIRED_WITHIN } else { PAIRED_WITHIN };
        let (answer, settings) = tokio::time::timeout(within, self.admit_reviewed(plan, progress))
            .await
            .map_err(|_| "Pairing timed out. Check both machines.")??;
        if let Some(settings) = settings {
            settings.apply().await.map_err(|why| {
                format!(
                    "This machine joined the group, but Lithium could not apply its access and network settings. {why}"
                )
            })?;
        }
        Ok(answer)
    }

    async fn admit_reviewed(
        &self,
        plan: &PairingPlan,
        progress: Option<super::PairingProgress>,
    ) -> Result<(MachinesAnswer, Option<PreparedPairing>), String> {
        let address = plan.preview.address;
        let mut contact = match &plan.code {
            Some(code) => {
                Self::reach_code(address, &self.key()?, &pre_shared_key(code), plan.preview.name.clone(), CODE).await?
            }
            None => tokio::time::timeout(PAIRED_WITHIN, self.reach_tailnet(address))
                .await
                .map_err(|_| "Pairing timed out.")??,
        };
        let mut preview = tokio::time::timeout(PAIRED_WITHIN, contact.description(plan.code.is_some()))
            .await
            .map_err(|_| "Pairing timed out.")??;
        let here = self.roster()?.group_preview();
        preview.local_group = here.as_ref().map(|g| g.id);
        if !preview.can_pair {
            return Err("Enable Tailscale pairing on the other machine and search again.".into());
        }
        if preview != plan.preview {
            return Err(CHANGED.into());
        }
        let caller = preview.local_group;
        let agreement = agreement(plan.goal, here, preview.group.map(|g| g.id), true)?;
        let Contact { mut stream, mut transport, mut peer } = contact;
        peer.naming = MemberName::Found(preview.name);
        let settings = self.prepare_pairing(plan).await?;
        let local = stream.local_addr().map_err(said)?.ip().to_canonical();
        let port_at = |addresses: &[SocketAddr]| {
            addresses
                .iter()
                .find(|bound| {
                    bound.ip().to_canonical() == local
                        || bound.ip().is_unspecified() && bound.ip().is_ipv4() == local.is_ipv4()
                })
                .map(SocketAddr::port)
        };
        let port = match &settings {
            Some(settings) => port_at(&settings.listening),
            None => port_at(&lock(&self.listening)),
        };
        if plan.goal == PairingGoal::FormHere && port.is_none() {
            return Err("Enable listening on this network before making this machine the hub.".into());
        }
        send(&mut stream, &mut transport, &Decision::Confirm { goal: plan.goal, caller, port }).await.map_err(said)?;
        let consent = Consent::Calling { access: Some(plan.access), invitee: plan.invitee, progress };
        let name = self.admit(&mut stream, &mut transport, peer, consent, agreement).await?;
        Ok((MachinesAnswer::Paired { name, address }, settings))
    }
}
