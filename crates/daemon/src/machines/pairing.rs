//! After both machines have proved their identities, exactly one side asks its hub
//! to admit the other. The invitation is sent over that same authenticated channel.
use super::exchange::{receive, send};
use super::hub::Change;
use super::noise::PublicKey;
use super::roster::{MemberName, Shared};
use super::{Machines, named, said};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::TcpStream;

const ANSWERED_WITHIN: Duration = Duration::from_secs(5);

/// A machine that is up refuses at once, so silence is most often a firewall dropping the connection.
pub(super) async fn connect(address: SocketAddr) -> Result<TcpStream, String> {
    let Ok(connected) = tokio::time::timeout(ANSWERED_WITHIN, TcpStream::connect(address)).await else {
        let from = super::reachable::leaves_from(address.ip())
            .map_or_else(|| "this machine's address".to_owned(), |ip| ip.to_string());
        return Err(format!(
            "Nothing at {address} answered within {} seconds, so a firewall there may be dropping connections to port \
             {port}. With ufw on Linux, allow this machine there with: sudo ufw allow proto tcp from {from} to any \
             port {port}",
            ANSWERED_WITHIN.as_secs(),
            port = address.port(),
        ));
    };
    connected.map_err(|error| {
        format!(
            "Cannot reach {address} ({error}). On the other machine, open Settings > Environments, \
             select the first row and check Listening at."
        )
    })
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
                self.change(|roster| {
                    if roster.hub().is_none() {
                        roster.authority = Some(self.new_group(own)?);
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
                self.exchange_with_hub(true);
            }
            result
        }
    }
}
