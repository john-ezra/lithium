//! `lithiumd uninstall` asks the hub to remove this machine. No daemon runs by then, so the command asks for itself.
//! Nothing changes here, where cleaning up still reads what the group set up. A machine installed again hears of its
//! removal from the hub, as one that was away does.

use super::exchange::{Answer, Request, ask_direct};
use super::files;
use super::hub::{Change, Operation};
use super::noise::{PrivateKey, PublicKey};
use lithium_protocol::Home;
use std::net::SocketAddr;

pub(crate) enum Membership {
    /// The other machines' names. They have no one to remove this machine until one of them is the hub.
    Hub(Vec<String>),
    Member(Departure),
}

pub(crate) struct Departure {
    /// As the group knows this machine.
    pub(crate) name: String,
    pub(crate) hub: String,
    own: PrivateKey,
    group: [u8; 16],
    key: PublicKey,
    addresses: Vec<SocketAddr>,
}

impl Membership {
    /// `None` where no other machine lists this one.
    pub(crate) fn of(home: &Home) -> Option<Self> {
        let directory = home.userdata().join("machines");
        let own = files::read_key(&directory).ok()??;
        let roster = files::read_group(&directory).ok()?;
        let (key, group) = (roster.hub()?, roster.group_id()?);
        if key == own.public() {
            let others: Vec<_> = roster.members().map(|(_, local)| local.name.clone()).collect();
            return (!others.is_empty()).then_some(Self::Hub(others));
        }
        let (hub, local) = roster.members().find(|(entry, _)| entry.key == key)?;
        let name = roster.of(&own.public())?.entry.name.clone();
        let (hub, addresses) = (local.name.clone(), hub.dialed_at());
        Some(Self::Member(Departure { name, hub, own, group, key, addresses }))
    }
}

impl Departure {
    pub(crate) async fn leave(self) -> Result<(), String> {
        let change = Change::Remove { key: self.own.public() };
        let request = Request::Hub { operation: Box::new(Operation::Change { group: self.group, change }) };
        match ask_direct(&self.own, &self.key, self.addresses, &request).await {
            Ok(Answer::Hub { result }) => result.map(|_| ()),
            _ => Err(format!("its hub, {}, did not answer", self.hub)),
        }
    }
}
