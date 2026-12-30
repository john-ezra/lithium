//! A phone paired with a real daemon, through what a phone's app calls and nothing else.

mod served;

use lithium_client::client::{Client, Notice, Observer, Outcome, Snapshot, StartFailed, Ticket};
use lithium_client::daemons::{Page, Shown};
use lithium_client::data::{AccountChange, MachineKind};
use lithium_client::link::{Link, Outage};
use lithium_client::machine::Machine;
use lithium_client::new_thread::NewThread;
use lithium_client::phone::{PairedDaemon, pair};
use lithium_client::reopen::Typed;
use lithium_client::response::Response;
use lithium_client::response::machines::MachinesResponse;
use lithium_client::unsent::DraftOf;
use lithiumd::ListenAddress;
use served::{Daemon, Places, WAIT, test_agent};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Told(Mutex<Sender<Notice>>);

impl Observer for Told {
    fn notice(&self, notice: Notice) {
        _ = self.0.lock().unwrap().send(notice);
    }
}

struct Phone {
    client: Client,
    told: Receiver<Notice>,
}

impl Phone {
    fn start(paired: &PairedDaemon) -> Result<Self, StartFailed> {
        let (sender, told) = channel();
        let observer = Box::new(Told(Mutex::new(sender)));
        Ok(Self { client: Client::start_paired(paired.clone(), None, observer, Typed::default())?, told })
    }

    fn until<T>(&self, found: impl Fn(&Notice, &Snapshot) -> Option<T>) -> T {
        loop {
            let notice = self.told.recv_timeout(WAIT).expect("the library went quiet");
            if let Some(found) = found(&notice, &self.client.snapshot()) {
                return found;
            }
        }
    }
}

fn listening(places: &Places) -> Daemon {
    Daemon::listening(places, test_agent(), vec![ListenAddress::At("127.0.0.1:0".parse().unwrap())])
}

/// What `lithium pair` asks, on the machine itself.
fn on_the_machine(places: &Places, ask: impl AsyncFnOnce(&mut Link) -> Response) -> MachinesResponse {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let response =
        runtime.block_on(async { ask(&mut Link::connect_for_machines(&places.socket()).await.unwrap()).await });
    let Response::Machines(response) = response else { panic!("{response:?}") };
    response
}

fn paired(places: &Places) -> PairedDaemon {
    let made = on_the_machine(places, async |link| link.make_phone_code(Some("Pocket".to_owned())).await);
    let MachinesResponse::Code { code, listening, .. } = made else { panic!("{made:?}") };
    pair(&code.phone_link(&listening), "Ada's phone").unwrap()
}

#[test]
fn a_paired_phone_lists_the_threads_starts_one_and_reads_its_reply() {
    let places = Places::new("phone");
    let daemon = listening(&places);
    let paired = paired(&places);
    let begin = |phone: &Phone, first: &str| {
        phone.client.open_new_thread(NewThread::named(Some("test".to_owned()), places.work("alpha")));
        phone.client.type_into(DraftOf::New, first.to_owned());
        phone.client.start_new(Machine::HERE, false);
        let at = phone.until(|notice, _| if let Notice::Started(at) = notice { Some(*at) } else { None });
        phone.client.show(Shown { page: Page::Thread(at), ..Shown::default() });
        let texts = phone.until(|_, snapshot| {
            let thread = snapshot.thread(at)?.thread();
            let texts: Vec<_> = thread.items.iter().map(|item| item.text.clone()).collect();
            (thread.running_turn.is_none() && texts.len() == 2 && texts[1] == lithiumd::REPLY).then_some(texts)
        });
        assert_eq!(texts[0], first);
        at
    };
    let phone = Phone::start(&paired).unwrap();
    let earlier = begin(&phone, "first");
    drop(phone);

    let phone = Phone::start(&paired).unwrap();
    phone.until(|_, snapshot| snapshot.list().threads.contains_key(&earlier).then_some(()));
    begin(&phone, "second");
    daemon.stop();
}

#[test]
fn a_removed_phone_loses_its_connection_at_once_and_is_told_so_when_it_dials() {
    let places = Places::new("phone-removed");
    let daemon = listening(&places);
    let paired = paired(&places);
    let phone = Phone::start(&paired).unwrap();

    let forgotten = on_the_machine(&places, async |link| link.forget_phone("Pocket".to_owned()).await);
    assert!(matches!(forgotten, MachinesResponse::Done), "{forgotten:?}");
    phone.until(|_, snapshot| {
        let down = snapshot.machines().into_iter().find_map(|machine| machine.down)?;
        (down.outage == Outage::Removed).then_some(())
    });
    assert_eq!(Phone::start(&paired).err().map(|failed| failed.outage), Some(Outage::Removed));
    daemon.stop();
}

#[test]
fn a_phone_cannot_administer_the_machine_it_is_paired_with() {
    let places = Places::new("phone-refused");
    let daemon = listening(&places);
    let phone = Phone::start(&paired(&places)).unwrap();
    let client = &phone.client;
    let switch = AccountChange::SetProviderEnabled { provider: "test".to_owned(), enabled: false };
    let asked: [&dyn Fn() -> Ticket; 4] = [
        &|| client.make_pairing_code("Accomplice".to_owned(), MachineKind::Both),
        &|| client.set_lan(true),
        &|| client.set_kind(None, MachineKind::Worker),
        &|| client.change_account(Machine::HERE, switch.clone()),
    ];
    for ask in asked {
        let ticket = ask();
        let outcome = phone.until(|notice, _| match notice {
            Notice::Answered { ticket: answered, outcome, .. } if *answered == ticket => Some(outcome.clone()),
            _ => None,
        });
        assert!(matches!(outcome, Outcome::Response(Response::Refused(_))), "{outcome:?}");
    }
    let kept = on_the_machine(&places, async |link| link.list_machines().await);
    assert!(matches!(&kept, MachinesResponse::Machines { codes, .. } if codes.is_empty()), "{kept:?}");
    daemon.stop();
}

#[test]
fn an_app_on_the_machine_is_told_of_its_phones_as_they_change_and_a_phone_of_none() {
    let places = Places::new("phone-told");
    let daemon = listening(&places);
    let (sender, told) = channel();
    let socket = places.socket().to_string_lossy().into_owned();
    let client = Client::start(socket, None, Box::new(Told(Mutex::new(sender))), Typed::default()).unwrap();
    // An app of the machine's own, heard as a phone is.
    let app = Phone { client, told };
    let names = |snapshot: &Snapshot| {
        let phones = snapshot.machines_listed()?.phones?;
        Some(phones.paired.into_iter().map(|phone| phone.name).collect::<Vec<_>>())
    };
    app.until(|_, snapshot| names(snapshot)?.is_empty().then_some(()));

    let phone = Phone::start(&paired(&places)).unwrap();
    app.until(|_, snapshot| (names(snapshot)? == ["Pocket"]).then_some(()));
    let told = phone.until(|_, snapshot| snapshot.machines_listed());
    assert_eq!(told.phones, None);

    on_the_machine(&places, async |link| link.forget_phone("Pocket".to_owned()).await);
    app.until(|_, snapshot| names(snapshot)?.is_empty().then_some(()));
    daemon.stop();
}

/// Carries a phone's connection to the daemon until it is held, then carries nothing and closes nothing, as a network a
/// phone slept on or left does.
struct Relay {
    address: SocketAddr,
    held: Arc<AtomicBool>,
}

impl Relay {
    fn to(daemon: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (address, held) = (listener.local_addr().unwrap(), Arc::new(AtomicBool::new(false)));
        let holding = held.clone();
        std::thread::spawn(move || {
            for phone in listener.incoming() {
                let phone = phone.unwrap();
                let daemon = TcpStream::connect(daemon).unwrap();
                for (mut from, mut to) in [(phone.try_clone().unwrap(), daemon.try_clone().unwrap()), (daemon, phone)] {
                    let held = holding.clone();
                    std::thread::spawn(move || {
                        let mut bytes = [0; 4096];
                        while let Ok(read) = from.read(&mut bytes)
                            && read > 0
                        {
                            while held.load(Ordering::Relaxed) {
                                std::thread::sleep(Duration::from_millis(50));
                            }
                            if to.write_all(&bytes[..read]).is_err() {
                                return;
                            }
                        }
                    });
                }
            }
        });
        Self { address, held }
    }

    fn hold(&self) {
        self.held.store(true, Ordering::Relaxed);
    }
}

#[test]
fn a_phone_back_in_front_finds_at_once_that_its_connection_went_silent() {
    let places = Places::new("phone-woke");
    let daemon = listening(&places);
    let mut paired = paired(&places);
    let relay = Relay::to(paired.addresses[0].parse().unwrap());
    paired.addresses = vec![relay.address.to_string()];
    let phone = Phone::start(&paired).unwrap();

    relay.hold();
    phone.client.woke();
    // Sooner than the daemon's silence would tell it, which is longer than `until` waits.
    phone.until(|_, snapshot| snapshot.machines().into_iter().find_map(|machine| machine.down).map(|_| ()));
    daemon.stop();
}
