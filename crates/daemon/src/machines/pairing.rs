//! After both machines have proved their identities, exactly one side asks its hub
//! to admit the other. The invitation is sent over that same authenticated channel.
use super::exchange::{receive, send};
use super::hub::Change;
use super::noise::PublicKey;
use super::roster::{MemberName, Shared};
use super::{Machines, named, said};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use tokio::net::TcpStream;

#[derive(Serialize, Deserialize)]
struct Offer {
    group: Option<[u8; 16]>,
    name: String,
    address: Option<SocketAddr>,
}

pub(super) struct Partner {
    pub key: PublicKey,
    pub naming: MemberName,
    pub at: Option<SocketAddr>,
    pub device: Option<String>,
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
        let Partner { key, naming, at, device } = peer;
        let own = self.key()?.public();
        let prior = self.roster()?;
        if prior.hub().is_none() && prior.members().next().is_some() && !replace {
            return Err("Migrate the group before pairing.".into());
        }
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
        let host = match (group, other.group) {
            (Some(_), None) => true,
            (None, Some(_)) => false,
            _ => !outgoing,
        };
        if host {
            if group.is_none() || (prior.hub() == Some(own) && prior.of(&own).is_none()) {
                let preferences =
                    super::preferences::Preferences::migrate(own, BTreeMap::from([(own, self.local_preferences()?)]))?;
                self.change(|roster| {
                    if roster.hub().is_none() {
                        if roster.members().next().is_some() {
                            return Err("Migrate the group first.".into());
                        }
                        roster.authority = Some(self.new_group(own, preferences)?);
                    }
                    roster.identify_self(own, &other.name);
                    if let Some(address) = other.address {
                        roster.found_at(own, address);
                    }
                    Ok(())
                })?;
            }
            let result = self.administer(Change::Admit { key, name: name.clone(), address: at, device }).await;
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
                self.exchange_with_all(true);
            }
            result
        }
    }
}
