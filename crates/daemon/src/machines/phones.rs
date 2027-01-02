//! The phones that work through this daemon. A phone is no member: it has no access of a member's and no place in the
//! roster, and the hub is not told of it. This machine alone pairs it, keeps its key and removes it.

use super::link::Channel;
use super::noise::{PublicKey, read_transport, receive, send, write_transport};
use super::streams::{Streams, carry};
use super::{Admits, Code, Machines, files, lock, named, said, since_epoch};
use lithium_protocol::machines::{
    GRANTED, HANDSHAKE_FRAME, LONGEST_NAME, MachinesAnswer, PHONE, PHONE_LEAVING, PHONE_PAIRING, PHONES_HELD,
    PairedPhone, PhoneCode, Phones as Told, REFUSED, name_fault,
};
use lithium_remote::phone::{Introduced, Introduction, Welcome};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::watch;

const TAKEN: &str = "a paired phone already has that name: remove it with lithium pair --forget-phone, or use another";

const NO_SUCH_PHONE: &str = "no paired phone has that name: lithium pair --phones lists them";

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Kept {
    phones: Vec<Phone>,
    /// So that a phone removed while it was away is told so when it next calls, and stops trying.
    #[serde(default)]
    removed: BTreeSet<PublicKey>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Phone {
    #[serde(flatten)]
    shown: PairedPhone,
    key: PublicKey,
}

impl Kept {
    fn holds(&self, key: PublicKey) -> bool {
        self.phones.iter().any(|phone| phone.key == key)
    }

    fn holds_or_removed(&self, key: PublicKey) -> bool {
        self.holds(key) || self.removed.contains(&key)
    }

    fn named(&self, name: &str) -> Option<usize> {
        self.phones.iter().position(|phone| phone.shown.name == name)
    }

    /// `own`, or where a phone has it, that with the lowest number no phone has it with, as in "iPhone 2".
    fn free_name(&self, own: &str) -> String {
        let numbered = |number: u32| {
            let number = format!(" {number}");
            let kept: String = own.chars().take(LONGEST_NAME - number.len()).collect();
            format!("{}{number}", kept.trim_end())
        };
        let mut names = std::iter::once(own.to_owned()).chain((2..).map(numbered));
        names.find(|name| self.named(name).is_none()).expect("there are more numbers than phones")
    }

    fn remove(&mut self, at: usize) {
        let phone = self.phones.remove(at);
        self.removed.insert(phone.key);
    }
}

/// What `phones.json` holds. Each phone's connection watches it, and ends once the phone is not in it.
pub(super) struct Phones(watch::Sender<Kept>);

/// What is asked about a machine's phones: by an app of its own, or of it by a member with full access through the
/// group, which its own app could as well have asked.
#[derive(Serialize, Deserialize)]
pub(super) enum PhoneAction {
    /// The phones as they stand where they are not those the asker knows, and else once they change or
    /// [`PHONES_HELD`] has passed.
    Follow(Option<Told>),
    /// A code for a phone to be kept under the name, or under its own for itself.
    Allow(Option<String>),
    /// The phone kept under the name.
    Forget(String),
    /// A code not yet used, by its number.
    Revoke(u64),
}

impl Phones {
    pub(super) fn load(directory: &Path) -> Self {
        let kept = files::read_phones(directory).unwrap_or_else(|error| {
            eprintln!("lithiumd: cannot read the paired phones, so none can connect: {error}");
            Kept::default()
        });
        Self(watch::channel(kept).0)
    }
}

impl Machines {
    pub(super) async fn phones_asked(&self, action: PhoneAction) -> Result<MachinesAnswer, String> {
        match action {
            PhoneAction::Follow(known) => {
                let Told { paired, codes } = self.phones_unlike(known).await;
                Ok(MachinesAnswer::Phones { phones: paired, codes })
            }
            PhoneAction::Allow(name) => self.allow_phone(name).await,
            PhoneAction::Forget(name) => self.forget_phone(&name),
            PhoneAction::Revoke(code) => self.revoke(code),
        }
    }

    /// A code that runs out changes nothing told, so the asker hears of it when the hold ends, and counts it down
    /// itself meanwhile.
    async fn phones_unlike(&self, known: Option<Told>) -> Told {
        let mut changed = self.changed.subscribe();
        let unlike = async {
            loop {
                let phones = self.told_phones();
                if known.as_ref() != Some(&phones) || changed.changed().await.is_err() {
                    return phones;
                }
            }
        };
        tokio::time::timeout(PHONES_HELD, unlike).await.unwrap_or_else(|_| self.told_phones())
    }

    async fn allow_phone(&self, name: Option<String>) -> Result<MachinesAnswer, String> {
        if let Some(name) = &name {
            named(name)?;
            if self.phones.0.borrow().named(name).is_some() {
                return Err(TAKEN.to_owned());
            }
        }
        lock(&self.codes).retain(|code| !matches!(&code.admits, Admits::Phone { name: other } if *other == name));
        self.make_code(Admits::Phone { name }).await
    }

    fn paired_phones(&self) -> Vec<PairedPhone> {
        self.phones.0.borrow().phones.iter().map(|phone| phone.shown.clone()).collect()
    }

    /// What an app of this machine is told of its phones, again whenever [`Machines::follow`] says the group changed,
    /// and what a member with full access that asks is.
    pub(crate) fn told_phones(&self) -> Told {
        let now = SystemTime::now();
        let unused = |code: &Code| match &code.admits {
            Admits::Phone { name } if code.expires > now => {
                Some(PhoneCode { id: code.id, name: name.clone(), expires: since_epoch(code.expires) })
            }
            _ => None,
        };
        let codes = lock(&self.codes).iter().filter_map(unused).collect();
        Told { paired: self.paired_phones(), codes }
    }

    fn forget_phone(&self, name: &str) -> Result<MachinesAnswer, String> {
        self.change_phones(|kept| {
            kept.remove(kept.named(name).ok_or(NO_SUCH_PHONE)?);
            Ok(())
        })?;
        Ok(MachinesAnswer::Done)
    }

    /// The phone that asks is the one removed: its key is the one the handshake proved, and nothing else is read.
    pub(super) async fn leave_phone(&self, stream: TcpStream) -> io::Result<()> {
        let known = |key: &PublicKey| self.phones.0.borrow().holds_or_removed(*key);
        let accepted = self.accept(PHONE_LEAVING, stream, |_, key| known(key)).await?;
        let Some((mut stream, mut transport, key)) = accepted else { return Ok(()) };
        // Until the phone has sent something of its own, its handshake could be a recorded one played again.
        read_transport(&mut stream, &mut transport, HANDSHAKE_FRAME).await?;
        let remove = |kept: &mut Kept| {
            if let Some(at) = kept.phones.iter().position(|phone| phone.key == key) {
                kept.remove(at);
            }
            Ok(())
        };
        self.change_phones(remove).map_err(io::Error::other)?;
        write_transport(&mut stream, &mut transport, &[GRANTED]).await?;
        stream.shutdown().await
    }

    /// Reads the file again first, so that one this daemon could not read is never written over.
    fn change_phones(&self, change: impl FnOnce(&mut Kept) -> Result<(), String>) -> Result<(), String> {
        let _writing = lock(&self.writing);
        let mut kept = files::read_phones(&self.directory).map_err(said)?;
        change(&mut kept)?;
        files::write_phones(&self.directory, &kept).map_err(said)?;
        self.phones.0.send_replace(kept);
        self.changed.send_replace(());
        Ok(())
    }

    pub(super) async fn pair_phone(&self, mut stream: TcpStream) -> io::Result<()> {
        let Some((psk, key, mut transport)) = self.proved_code(PHONE_PAIRING, &mut stream).await? else {
            return Ok(());
        };
        let Some(Introduction { name: device }) = receive(&mut stream, &mut transport).await? else { return Ok(()) };
        if name_fault(&device).is_some() {
            return Ok(());
        }
        let Some(Code { admits: Admits::Phone { name }, .. }) = self.consume_code(&psk) else { return Ok(()) };
        let answer = match self.keep_phone(name, device, key) {
            Ok(()) => Introduced::Welcome(Welcome { name: self.name_for_phones(), addresses: self.published() }),
            Err(reason) => Introduced::Refused { reason },
        };
        send(&mut stream, &mut transport, &answer).await?;
        stream.shutdown().await
    }

    /// Under the `name` the user gave it, or its own. The error is for the phone to show.
    fn keep_phone(&self, name: Option<String>, device: String, key: PublicKey) -> Result<(), String> {
        let paired = since_epoch(SystemTime::now());
        self.change_phones(|kept| {
            let name = match name {
                Some(name) if kept.named(&name).is_some() => {
                    let machine = self.name_for_phones();
                    return Err(format!(
                        "{machine} already has a phone called {name}. Run lithium pair --phone there for another link."
                    ));
                }
                Some(name) => name,
                None => kept.free_name(&device),
            };
            kept.phones.push(Phone { shown: PairedPhone { name, device, paired }, key });
            Ok(())
        })
    }

    /// What the group calls this machine, or in no group what the system does.
    fn name_for_phones(&self) -> String {
        let grouped = self.list().ok().and_then(|list| list.local_name);
        grouped.or_else(system_name).unwrap_or_else(|| "Lithium".to_owned())
    }

    pub(super) async fn accept_phone(self: &Arc<Self>, stream: TcpStream) -> io::Result<()> {
        let mut kept = self.phones.0.subscribe();
        let known = |key: &PublicKey| self.phones.0.borrow().holds_or_removed(*key);
        let Some((mut stream, mut transport, key)) = self.accept(PHONE, stream, |_, key| known(key)).await? else {
            return Ok(());
        };
        if !kept.borrow().holds(key) {
            write_transport(&mut stream, &mut transport, &[REFUSED]).await?;
            return stream.shutdown().await;
        }
        write_transport(&mut stream, &mut transport, &[GRANTED]).await?;
        let Some(incoming) = self.work.incoming.get().cloned() else { return Ok(()) };
        // Apart from the listener, which starts over whenever the user changes how this machine is reached.
        tokio::spawn(async move {
            // Only the phone opens streams.
            let (_, driver) = Streams::pair(false);
            let serve = |stream| {
                incoming.send(Channel { stream, key, phone: true }).map_err(|_| io::ErrorKind::BrokenPipe.into())
            };
            tokio::select! {
                _ = kept.wait_for(|kept| !kept.holds(key)) => {}
                () = incoming.closed() => {}
                _ = carry(driver, (stream, transport), serve) => {}
            }
        });
        Ok(())
    }
}

/// Without the domain some systems give with it.
fn system_name() -> Option<String> {
    #[cfg(unix)]
    let whole = rustix::system::uname().nodename().to_str().ok()?.to_owned();
    #[cfg(windows)]
    let whole = std::env::var("COMPUTERNAME").ok()?;
    let name = whole.split('.').next()?;
    name_fault(name).is_none().then(|| name.to_owned())
}
