//! After both machines have proved their identities, exactly one side asks its hub
//! to admit the other. The invitation is sent over that same authenticated channel.
use super::approval::Invitation;
use super::hub::{Candidate, Change};
use super::noise::{self, PublicKey, send};
use super::roster::{MemberName, Roster, Shared};
use super::{Machines, PAIRED_WITHIN, dial, named, review, said};
use lithium_protocol::machines::{GroupPreview, MachineAccess};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::TcpStream;

const ANSWERED_WITHIN: Duration = Duration::from_secs(5);

pub(super) async fn connect(address: SocketAddr) -> Result<TcpStream, String> {
    let why = match tokio::time::timeout(ANSWERED_WITHIN, TcpStream::connect(address)).await {
        Ok(Ok(stream)) => {
            dial::send_at_once(&stream);
            return Ok(stream);
        }
        Ok(Err(error)) => error.to_string(),
        Err(_) => "no answer after five seconds".into(),
    };
    Err(format!(
        "Cannot reach {address} ({why}). Check that Lithium is running on the other machine and both use the same \
         Tailscale account or local network. Check its firewall allows TCP port {} from this machine.",
        address.port(),
    ))
}

// A peer that speaks an older pairing protocol also closes without a reply.
pub(super) fn no_reply(address: SocketAddr, check: &str) -> String {
    format!(
        "{address} closed the connection. Compare versions under Updates in each machine’s settings. \
         Stable and Dev can be incompatible. After changing channels, install the update. {check}"
    )
}

#[derive(Serialize, Deserialize)]
struct Offer {
    group: Option<[u8; 16]>,
    /// What the sender asks to be in the group, or is in the one it has. `None` leaves it to whoever approves.
    access: Option<MachineAccess>,
    /// What the sender grants the other machine where it is the one that invites.
    invitee: MachineAccess,
    name: String,
    address: Option<SocketAddr>,
    #[serde(default)]
    waits: bool,
}

#[derive(Serialize, Deserialize)]
enum Decision {
    // Keep the representation of Result, which an invitation's answer is sent as.
    Ok(MachineAccess),
    Err(String),
    Pending(u32),
}

async fn receive<T: for<'de> Deserialize<'de>>(
    stream: &mut TcpStream,
    transport: &mut snow::TransportState,
) -> std::io::Result<Option<T>> {
    tokio::time::timeout(PAIRED_WITHIN, noise::receive(stream, transport)).await?
}

/// What the other side approved. It is what this machine expected, limited or full, though whoever approved it may
/// have changed the work switches that were asked for.
async fn approved_access(
    stream: &mut TcpStream,
    transport: &mut snow::TransportState,
    progress: Option<super::PairingProgress>,
    expected: Option<MachineAccess>,
) -> Result<MachineAccess, String> {
    let decision = receive::<Decision>(stream, transport).await.map_err(said)?.ok_or("Pairing interrupted.")?;
    let pending = matches!(decision, Decision::Pending(_));
    let approved = match decision {
        Decision::Ok(approved) => approved,
        Decision::Err(reason) => return Err(reason),
        Decision::Pending(id) => {
            let progress = progress.ok_or("Unexpected request for pairing approval.")?;
            let (cancel, cancelled) = tokio::sync::oneshot::channel();
            progress.send((id, cancel)).map_err(|_| "Pairing cancelled.")?;
            tokio::select! {
                biased;
                _ = cancelled => return Err("Pairing cancelled.".into()),
                decision = noise::receive::<Result<MachineAccess, String>>(stream, transport) => {
                    decision.map_err(said)?.ok_or("Pairing interrupted.")??
                }
            }
        }
    };
    if expected.is_some_and(|expected| !expected.same_access(approved)) {
        return Err(review::CHANGED.into());
    }
    if pending {
        send(stream, transport, &()).await.map_err(said)?;
    }
    Ok(approved)
}

pub(super) enum Consent {
    Calling { access: Option<MachineAccess>, invitee: MachineAccess, progress: Option<super::PairingProgress> },
    Accepting(Option<Invitation>),
}

impl Consent {
    pub(super) fn calling(access: Option<MachineAccess>) -> Self {
        Self::Calling { access, invitee: MachineAccess::Limited, progress: None }
    }
}

pub(super) struct Contact {
    pub stream: TcpStream,
    pub transport: snow::TransportState,
    pub peer: Partner,
}

pub(super) struct Partner {
    pub key: PublicKey,
    pub naming: MemberName,
    pub at: Option<SocketAddr>,
    pub device: Option<String>,
}

pub(super) enum Agreement {
    Automatic {
        replace: bool,
    },
    /// A new hub has no prior roster. A member inviting through a hub passes on the reviewed roster.
    Invite(Option<GroupPreview>),
    Join(Option<[u8; 16]>),
}

impl Machines {
    /// The guard keeps this machine in the group the request was made to. That group can gain and lose members while the
    /// request waits, which is a change only to a caller who reviewed them.
    fn hold_approved(
        &self,
        prior: &Roster,
        agreement: &Agreement,
        access: Option<MachineAccess>,
    ) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        let held = self.lifecycle.try_lock().map_err(|_| review::BUSY)?;
        let now = self.roster()?;
        let same = match agreement {
            Agreement::Invite(reviewed) => now.group_preview() == *reviewed,
            _ => now.group_id() == prior.group_id(),
        };
        if !same || !self.pairs_over_tailnet() || Some(self.standing().access) != access {
            return Err(review::CHANGED.into());
        }
        Ok(held)
    }

    async fn authorize(
        &self,
        stream: &mut TcpStream,
        transport: &mut snow::TransportState,
        offer: &Offer,
        other: &Offer,
        host: bool,
        invitation: Option<Invitation>,
    ) -> Result<MachineAccess, String> {
        let joining_as = (!host).then_some(other.invitee);
        self.validate_pairing(offer.group, joining_as, other.access)?;
        let allowed = match invitation {
            Some(invitation) if invitation.group == offer.group => invitation.access,
            Some(_) => return Err(review::CHANGED.into()),
            None if !other.waits => {
                return Err("Update lithiumd on the requesting machine to wait for approval.".into());
            }
            None => {
                let request = self.pairing_request(offer.name.clone(), joining_as, other.access)?;
                send(stream, transport, &Decision::Pending(request.id)).await.map_err(said)?;
                let mut byte = [0u8];
                tokio::select! {
                    biased;
                    _ = stream.peek(&mut byte) => return Err("Pairing cancelled.".into()),
                    decision = self.tailnet_approval(offer.group, request) => decision?,
                }
            }
        };
        if joining_as.is_some() && !allowed.has_full_access() {
            return Err(
                "An invitation that grants limited access cannot make the caller a hub or join its group.".into()
            );
        }
        if other.access.is_some_and(|requested| !requested.same_access(allowed)) {
            return Err("The invitation grants different access. Check the invitation and try again.".into());
        }
        Ok(joining_as.unwrap_or(allowed))
    }

    pub(super) async fn introduce(
        &self,
        stream: &mut TcpStream,
        transport: &mut snow::TransportState,
        peer: Partner,
        consent: Consent,
        replace: bool,
    ) -> Result<String, String> {
        self.admit(stream, transport, peer, consent, Agreement::Automatic { replace }).await
    }

    pub(super) async fn admit(
        &self,
        stream: &mut TcpStream,
        transport: &mut snow::TransportState,
        peer: Partner,
        consent: Consent,
        agreement: Agreement,
    ) -> Result<String, String> {
        let replace = matches!(agreement, Agreement::Automatic { replace: true, .. });
        let Partner { key, naming, at, device } = peer;
        let own = self.key()?.public();
        let prior = self.roster()?;
        let name = prior.pairing_name(key, naming)?;
        let group = if replace { None } else { prior.group_id() };
        let (access, invitee) = match consent {
            Consent::Calling { access, invitee, .. } if group.is_some() => {
                let current = prior.access_of(own).ok_or(review::CHANGED)?;
                if access.is_some_and(|requested| requested != current) {
                    return Err("Pairing cannot change the access this machine has in its group.".into());
                }
                (Some(current), invitee)
            }
            Consent::Calling { access, invitee, .. } => (access, invitee),
            Consent::Accepting(_) => (Some(self.standing().access), MachineAccess::Limited),
        };
        let offer = Offer { group, access, invitee, name: name.clone(), address: at, waits: true };
        send(stream, transport, &offer).await.map_err(said)?;
        let other =
            receive::<Offer>(stream, transport).await.map_err(said)?.ok_or("Update Lithium on both machines.")?;
        named(&other.name)?;
        if group.is_some() && other.group.is_some() && group != other.group {
            return Err("These machines already belong to different groups.".into());
        }
        if replace && (other.group.is_none() || other.group == prior.group_id()) {
            return Err("A replacement group must have a different identity.".into());
        }
        let host = match &agreement {
            Agreement::Automatic { .. } => match (group, other.group) {
                (Some(_), None) => true,
                (None, Some(_)) => false,
                _ => matches!(consent, Consent::Accepting(_)),
            },
            Agreement::Invite(expected) if other.group.is_none() && prior.group_preview() == *expected => true,
            Agreement::Join(expected) if group.is_none() && other.group == *expected => false,
            _ => return Err(review::CHANGED.into()),
        };
        // The caller may be the host. Both machines must wait for the accepting user's
        // decision before either one creates a group or asks its hub to admit a member.
        let _changing;
        let approved = match consent {
            Consent::Accepting(invitation) => {
                let mut decision = self.authorize(stream, transport, &offer, &other, host, invitation).await;
                if invitation.is_none() && decision.is_ok() {
                    match self.hold_approved(&prior, &agreement, access) {
                        Ok(held) => _changing = held,
                        Err(why) => decision = Err(why),
                    }
                }
                send(stream, transport, &decision).await.map_err(said)?;
                let approved = decision?;
                // A sleeping laptop may leave TCP open. Do not admit it until it has
                // received this approval and confirmed it is still joining.
                if invitation.is_none() {
                    receive::<()>(stream, transport).await.map_err(said)?.ok_or("Pairing interrupted.")?;
                }
                approved
            }
            // The machine this one invites has nothing to change in what it is offered.
            Consent::Calling { progress, .. } if host => {
                let approved = approved_access(stream, transport, progress, Some(invitee)).await?;
                if approved != invitee {
                    return Err(review::CHANGED.into());
                }
                approved
            }
            Consent::Calling { progress, .. } => approved_access(stream, transport, progress, access).await?,
        };
        if host {
            let access = access.ok_or(review::CHANGED)?;
            if !prior.can_approve(own) || !access.has_full_access() {
                return Err(super::approval::INVITING_DENIED.into());
            }
            let candidate = Candidate { key, access: approved, name: name.clone(), address: at, device };
            let result = if group.is_none()
                || (prior.hub() == Some(own) && prior.of(&own).is_none_or(|m| m.entry.name.is_empty()))
            {
                // Creating the group and admitting its first member share one write, on the selected hub.
                self.rewrite(|roster| {
                    if roster.group_id() != group {
                        return Err(review::CHANGED.into());
                    }
                    if roster.hub().is_none() {
                        roster.authority = Some(self.new_group(own)?);
                    }
                    roster.identify_self(own, &other.name);
                    if group.is_none() {
                        roster.grant(own, access);
                    }
                    if let Some(address) = other.address {
                        roster.found_at(own, address);
                    }
                    roster.accept_change(own, own, Change::Admit(candidate))
                })
                .map(|saved| saved.roster)
            } else {
                let change = match agreement {
                    Agreement::Invite(Some(expected)) => Change::Approve { candidate, expected },
                    _ => Change::Admit(candidate),
                };
                self.administer(change).await
            };
            let result = result.map(|roster| roster.told_to(&key));
            send(stream, transport, &result).await.map_err(said)?;
            result?;
            receive::<Result<(), String>>(stream, transport).await.map_err(said)?.ok_or("Pairing interrupted.")??;
            self.change(|roster| roster.name_here(key, name))
        } else {
            let shared = receive::<Result<Shared, String>>(stream, transport)
                .await
                .map_err(said)?
                .ok_or("Pairing interrupted.")??;
            let result = self.change(|roster| {
                if group.is_none() {
                    let authority = shared.authority.as_ref().ok_or(review::CHANGED)?;
                    if other.group.map_or(authority.hub != key, |expected| authority.group != expected) {
                        return Err(review::CHANGED.into());
                    }
                }
                if prior.group_id() != roster.group_id() {
                    return Err("The group changed while pairing.".into());
                }
                if replace {
                    roster.leave_for_replacement();
                }
                // Reserve the chosen local name before assigning aliases to the rest of the group.
                roster.join(key, MemberName::Typed(name.clone()), at)?;
                if group.is_some() {
                    // Repairing an existing link never lets a member replace the hub's roster.
                    roster.receive(shared, own, key)?;
                } else {
                    roster.install(shared, own)?;
                    if roster.access_of(own) != Some(approved)
                        || !roster.full(key)
                        || roster.access_of(key) != other.access
                    {
                        return Err(review::CHANGED.into());
                    }
                }
                if let Some(address) = at {
                    roster.found_at(key, address);
                }
                if let Some(device) = device {
                    roster.identify(key, &device);
                }
                roster.name_here(key, name)
            });
            send(stream, transport, &result.as_ref().map(|_| ()).map_err(Clone::clone)).await.map_err(said)?;
            if result.is_ok() {
                self.exchange_with_hub(true);
            }
            result
        }
    }
}
