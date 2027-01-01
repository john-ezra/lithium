//! The message box, under a conversation or on the new thread's page: what its field holds, kept in step with the
//! library's draft, what its buttons do as the page stands, and what is said where something sent was not taken. What each
//! comes to is the library's, in `lithium_client::message_box`. The app calls these on the thread it draws on, where its
//! field is, so that what they say is of what the field holds then.

use crate::new_thread::{self, Chooses, Opens, Starts};
use crate::session::Shared;
use lithium_client::chooser::{self, Facts};
use lithium_client::client::{Client, Notice, Snapshot};
use lithium_client::conversation::words::one_line;
use lithium_client::daemons::Page;
use lithium_client::down;
use lithium_client::keys::Command;
use lithium_client::machine::ThreadAt;
use lithium_client::message_box::typing::Typing;
use lithium_client::message_box::{PLACEHOLDER, Primary, SendMode, Sending, Stands, Stopping, not_taken, slash};
use lithium_client::phone::{said, sentence};
use lithium_client::unsent::DraftOf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The box of a page, for as long as the page is open.
#[derive(uniffi::Object)]
pub struct Writer {
    shared: Arc<Shared>,
    writes: Writes,
    /// Apart from what else is held of the page, so that typing never waits for a conversation's rows being made.
    typing: Mutex<Typing>,
    /// What the app was last given the new thread's page from. What it sends is checked against this and starts as this
    /// has it, whatever moved since.
    drawn: Mutex<Option<Arc<Snapshot>>>,
}

/// What the box writes to.
pub(crate) enum Writes {
    To(ThreadAt),
    New(Arc<new_thread::Held>),
}

/// What the box shows.
#[derive(uniffi::Record)]
pub struct MessageBox {
    /// What its field is to hold in place of what it does, as where words were put back in it.
    pub text: Option<String>,
    /// What an empty field says.
    pub placeholder: String,
    /// What the next message runs on: the model, its options and the mode, in a line. On the new thread's page, where
    /// each is chosen, `chooses` says it instead.
    pub runs_on: String,
    pub chooses: Vec<Opens>,
    /// What the new thread's page says around the box, on that page.
    pub starts: Option<Starts>,
    /// What its main button does as things stand, and what it says.
    pub does: Does,
    pub send: String,
    /// What the button beside it says while what is typed would join the turn that runs, and could wait for a turn of
    /// its own instead.
    pub queue: Option<String>,
    /// What the button that stops the thread says, where anything of it can be stopped.
    pub stop: Option<String>,
    /// What the button that takes up the thread's failed run of a workflow again says, where it can be.
    pub resume: Option<String>,
    /// Why the last message was not sent or not taken, or the run not taken up again, until the next is or its user closes it.
    pub untaken: Option<String>,
}

/// What the box's main button does, which the app draws it by, as the desktop app draws its own by the library's
/// [`Primary`]. What stops the thread is a button of its own here.
#[derive(uniffi::Enum)]
pub enum Does {
    Save,
    Resume,
    Queue,
    Steer,
    Send,
    /// Sending, which cannot go yet.
    Nothing,
}

impl From<Primary> for Does {
    fn from(primary: Primary) -> Self {
        match primary {
            Primary::Save => Self::Save,
            Primary::Resume => Self::Resume,
            Primary::Queue => Self::Queue,
            Primary::Steer => Self::Steer,
            Primary::Send => Self::Send,
            Primary::Idle | Primary::Halt(_) => Self::Nothing,
        }
    }
}

#[uniffi::export]
impl Writer {
    /// The box as it stands, whose field holds `holds`.
    pub fn message_box(&self, holds: String) -> Option<MessageBox> {
        let client = self.shared.client()?;
        let snapshot = client.snapshot();
        let text = self.typing().follow(&snapshot, self.draft(), &holds);
        let page = self.page(&snapshot);
        let stands = self.stands(&snapshot, text.as_deref().unwrap_or(&holds));
        let primary = stands.primary(None);
        let runs = snapshot.runs_on(page).unwrap_or_default();
        let options = runs.options_said();
        let (mut runs_on, mut chooses, mut starts, mut does) = (String::new(), Vec::new(), None, primary.into());
        match &self.writes {
            Writes::To(_) => {
                let parts = [runs.model, options, runs.mode].into_iter().filter(|part| !part.is_empty());
                runs_on = parts.collect::<Vec<_>>().join(" · ");
            }
            // Until the library has the page as it opened, what it holds is of the page before.
            Writes::New(held) if !held.settled(&self.shared, &snapshot) => {
                (does, starts) = (Does::Nothing, Some(Starts::unsettled()));
                *self.drawn() = None;
            }
            Writes::New(held) => {
                let facts = new_thread::facts(&snapshot);
                let asks = chooser::can_choose(&facts, Command::Model) && !chooser::needs_provider(&facts);
                // The agent's own choice of model has no name until it says one.
                let unnamed = if asks { chooser::title(&facts, Command::Model) } else { "" };
                let model = if runs.model.is_empty() { unnamed } else { &runs.model }.to_owned();
                let parts = [(model, Chooses::Model), (options, Chooses::Effort)].into_iter();
                let parts = parts.filter(|(said, _)| !said.is_empty());
                chooses = parts.map(|(said, what)| Opens { said, what }).collect();
                starts = Some(held.around(&snapshot, Some(&runs.mode), &self.shared));
                if !facts.shows_what_starts() {
                    does = Does::Nothing;
                }
                *self.drawn() = Some(snapshot.clone());
            }
        }
        let resumes = snapshot.here(page, &stands, |here| slash::unavailable(Command::ResumeRun, here).is_none());
        Some(MessageBox {
            text,
            placeholder: PLACEHOLDER.to_owned(),
            runs_on,
            chooses,
            starts,
            does,
            send: primary.word(),
            queue: (primary == Primary::Steer).then(|| Primary::Queue.word()),
            stop: snapshot.stopping(page, &stands).map(|_| Primary::Halt(Command::Stop).word()),
            resume: resumes.then(|| Primary::Resume.word()),
            untaken: self.shared.untaken(self.draft()),
        })
    }

    /// The field holds `text`, as its user typed it.
    pub fn typed(&self, text: String) {
        if let Some(client) = self.shared.client() {
            self.typing().typed(&client, self.draft(), text);
        }
    }

    /// Sends what the field holds, `text`, or lets the messages held go on where it holds nothing: joining the turn
    /// that runs, or `queued` for one of its own. On the new thread's page the thread starts with it, as and where the
    /// page last said. `/resume` takes up the failed run again, as [`Self::resume_run`] does. Whether the box is now
    /// empty, as what it held is on its way.
    pub fn send(&self, text: String, queued: bool) -> bool {
        let Some(client) = self.shared.client() else { return false };
        let drawn = match self.writes {
            Writes::To(_) => Some(client.snapshot()),
            Writes::New(_) => self.drawn().clone(),
        };
        let Some(snapshot) = drawn else { return false };
        let stands = self.stands(&snapshot, &text);
        let sending = stands.sending(if queued { SendMode::Queued } else { SendMode::Steering });
        if matches!(sending, Sending::Send { .. }) && self.asks_to_resume(&snapshot, &stands, &text) {
            self.typing().typed(&client, self.draft(), String::new());
            self.resume_run();
            return true;
        }
        if matches!(sending, Sending::Send { .. } | Sending::Start { .. })
            && let Some(why) = self.refuses(&snapshot, &stands, &text)
        {
            self.shared.tell_untaken(self.draft(), Some(why));
            return false;
        }
        match (sending, &self.writes) {
            (Sending::Resume, Writes::To(at)) => _ = client.resume_thread(*at),
            (Sending::Send { steer, .. }, Writes::To(at)) => _ = client.send_draft(*at, steer),
            (Sending::Start { .. }, Writes::New(_)) if new_thread::facts(&snapshot).shows_what_starts() => {
                _ = client.start_drawn(snapshot.new_thread());
            }
            _ => return false,
        }
        if sending != Sending::Resume {
            self.typing().typed(&client, self.draft(), String::new());
            self.shared.sent_from(self.page(&snapshot), &snapshot);
        }
        self.shared.tell_untaken(self.draft(), None);
        true
    }

    /// Stops the thread, or ends its turn.
    pub fn stop(&self) {
        let Some(client) = self.shared.client() else { return };
        let snapshot = client.snapshot();
        match snapshot.stopping(self.page(&snapshot), &self.stands(&snapshot, "")) {
            Some((at, Stopping::Stop)) => _ = client.stop_thread(at),
            Some((at, Stopping::Interrupt(turn))) => _ = client.interrupt_turn(at, turn),
            None => {}
        }
    }

    /// Takes up the thread's failed run again, going on from where it failed. Why it could not be is then `untaken`.
    pub fn resume_run(&self) {
        if let (Writes::To(at), Some(client)) = (&self.writes, self.shared.client()) {
            self.shared.tell_untaken(self.draft(), None);
            _ = client.resume_run(*at);
        }
    }

    /// Its user has read why the last message was not sent, or the run not taken up again.
    pub fn close_untaken(&self) {
        self.shared.tell_untaken(self.draft(), None);
    }
}

impl Writer {
    pub(crate) fn of(shared: Arc<Shared>, writes: Writes) -> Arc<Self> {
        Arc::new(Self { shared, writes, typing: Mutex::default(), drawn: Mutex::default() })
    }

    fn typing(&self) -> MutexGuard<'_, Typing> {
        self.typing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn drawn(&self) -> MutexGuard<'_, Option<Arc<Snapshot>>> {
        self.drawn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn page(&self, snapshot: &Snapshot) -> Page {
        match self.writes {
            Writes::To(at) => Page::Thread(at),
            Writes::New(_) => new_thread::page(snapshot),
        }
    }

    fn draft(&self) -> DraftOf {
        match self.writes {
            Writes::To(at) => DraftOf::Thread(at),
            Writes::New(_) => DraftOf::New,
        }
    }

    fn stands(&self, snapshot: &Snapshot, text: &str) -> Stands {
        snapshot.stands(self.page(snapshot), &snapshot.draft(self.draft()), text)
    }

    /// Whether the text is `/resume` with nothing after it, where the thread's run can be taken up again.
    fn asks_to_resume(&self, snapshot: &Snapshot, stands: &Stands, text: &str) -> bool {
        snapshot.here(self.page(snapshot), stands, |here| {
            matches!(slash::typed(text, here), slash::Typed::Carried(Command::ResumeRun, ""))
        })
    }

    /// Why the text cannot go, though the thread takes messages: it is one of Lithium's own commands, of which a phone
    /// carries out `/resume` alone and with nothing after it, or one Lithium never sends, or nothing would run it.
    fn refuses(&self, snapshot: &Snapshot, stands: &Stands, text: &str) -> Option<String> {
        let page = self.page(snapshot);
        let command = text.split_whitespace().next().unwrap_or_default();
        let resumes = command.eq_ignore_ascii_case("/resume");
        let typed = snapshot.here(page, stands, |here| match slash::typed(text, here) {
            slash::Typed::Sent => None,
            slash::Typed::Refused(name) => Some(slash::refused(name)),
            slash::Typed::Carried(Command::ResumeRun, _) => Some(sentence(&slash::alone(Command::ResumeRun))),
            slash::Typed::Unavailable(why) if resumes => Some(sentence(why)),
            slash::Typed::Carried(..) | slash::Typed::Unavailable(_) => Some(said::command_elsewhere(command)),
        });
        let facts = snapshot.facts(page);
        let no_agent = || chooser::needs_provider(&facts).then(|| said::no_agent(&facts.machine_name(page.machine())));
        typed.or_else(no_agent).or_else(|| down::provider_notice(&facts))
    }
}

/// Of the boxes whose message, or whose thread's run, the notice says was not taken, what to say of each. The library has put the words back.
pub(crate) fn untaken(notice: &Notice, client: &Arc<Client>) -> Vec<(DraftOf, String)> {
    let refused = |of: DraftOf| client.snapshot().refused_action(of);
    match notice {
        Notice::NotKept { at, reason, .. } => {
            let (of, reason) = (DraftOf::Thread(*at), not_taken::reason(one_line(reason)));
            vec![(of, sentence(&not_taken::not_kept(&reason, refused(of).as_deref())))]
        }
        Notice::NotResumed { at, reason } => {
            vec![(DraftOf::Thread(*at), sentence(&not_taken::reason(one_line(reason))))]
        }
        Notice::NotStarted { reason } => {
            let reason = not_taken::reason(one_line(reason));
            vec![(DraftOf::New, sentence(&not_taken::not_started(&reason, refused(DraftOf::New).as_deref())))]
        }
        Notice::Dropped { machine, given_back, start_given_back, .. } => {
            let threads = given_back.iter().map(|thread| DraftOf::Thread(ThreadAt::new(*machine, *thread)));
            let given_back = threads.chain(start_given_back.then_some(DraftOf::New));
            given_back.map(|of| (of, not_taken::given_up(refused(of).as_deref()))).collect()
        }
        _ => Vec::new(),
    }
}
