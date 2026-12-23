//! After both machines have proved their identities, exactly one side asks its hub
//! to admit the other. The invitation is sent over that same authenticated channel.
use super::exchange::{receive, send};
use super::hub::{Candidate, Change};
use super::noise::PublicKey;
use super::roster::{MemberName, Shared};
use super::{Machines, named, review, said};
use lithium_protocol::machines::GroupPreview;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::TcpStream;

const ANSWERED_WITHIN: Duration = Duration::from_secs(5);

pub(super) async fn connect(address: SocketAddr) -> Result<TcpStream, String> {
    let why = match tokio::time::timeout(ANSWERED_WITHIN, TcpStream::connect(address)).await {
        Ok(Ok(stream)) => return Ok(stream),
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
        "{address} closed the connection. Compare the running versions in Settings > Updates. \
         Stable and Dev can be incompatible. After changing channels, install the update. {check}"
    )
}

#[derive(Serialize, Deserialize)]
struct Offer {
    group: Option<[u8; 16]>,
    name: String,
    address: Option<SocketAddr>,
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
        outgoing: bool,
        replace: bool,
    },
    /// A new hub has no prior roster. A member inviting through a hub passes on the reviewed roster.
    Invite(Option<GroupPreview>),
    Join(Option<[u8; 16]>),
}

impl Machines {
    pub(super) async fn introduce(
        &self,
        stream: &mut TcpStream,
        transport: &mut snow::TransportState,
        peer: Partner,
        outgoing: bool,
        replace: bool,
    ) -> Result<String, String> {
        self.admit(stream, transport, peer, Agreement::Automatic { outgoing, replace }).await
    }

    pub(super) async fn admit(
        &self,
        stream: &mut TcpStream,
        transport: &mut snow::TransportState,
        peer: Partner,
        agreement: Agreement,
    ) -> Result<String, String> {
        let replace = matches!(agreement, Agreement::Automatic { replace: true, .. });
        let Partner { key, naming, at, device } = peer;
        let own = self.key()?.public();
        let prior = self.roster()?;
        let name = prior.pairing_name(key, naming)?;
        let group = if replace { None } else { prior.group_id() };
        let offer = Offer { group, name: name.clone(), address: at };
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
            Agreement::Automatic { outgoing, .. } => match (group, other.group) {
                (Some(_), None) => true,
                (None, Some(_)) => false,
                _ => !outgoing,
            },
            Agreement::Invite(expected) if other.group.is_none() && prior.group_preview() == *expected => true,
            Agreement::Join(expected) if group.is_none() && other.group == *expected => false,
            _ => return Err(review::CHANGED.into()),
        };
        if host {
            let candidate = Candidate { key, name: name.clone(), address: at, device };
            let result = if group.is_none() || (prior.hub() == Some(own) && prior.of(&own).is_none()) {
                // Creating the group and admitting its first member share one write, on the selected hub.
                self.rewrite(|roster| {
                    if roster.group_id() != group {
                        return Err(review::CHANGED.into());
                    }
                    if roster.hub().is_none() {
                        roster.authority = Some(self.new_group(own)?);
                    }
                    roster.identify_self(own, &other.name);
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
                if let Agreement::Join(group) = agreement {
                    let authority = shared.authority.as_ref().ok_or(review::CHANGED)?;
                    if group.map_or(authority.hub != key, |expected| authority.group != expected) {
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
