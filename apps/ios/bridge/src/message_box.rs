//! The message box under a conversation: what its field holds, kept in step with the library's draft of the thread, what
//! its buttons do as the thread stands, and what is said where something sent was not taken. What each comes to is the
//! library's, in `lithium_client::message_box`. The app calls these on the thread it draws on, where its field is, so
//! that what they say is of what the field holds then.

use crate::conversation::Conversation;
use lithium_client::client::{Client, Notice, Snapshot};
use lithium_client::conversation::words::one_line;
use lithium_client::daemons::Page;
use lithium_client::down;
use lithium_client::keys::Command;
use lithium_client::machine::ThreadAt;
use lithium_client::message_box::{PLACEHOLDER, Primary, SendMode, Sending, Stands, Stopping, not_taken, slash};
use lithium_client::phone::{said, sentence};
use lithium_client::unsent::DraftOf;
use std::sync::Arc;

/// What the box shows.
#[derive(uniffi::Record)]
pub struct MessageBox {
    /// What its field is to hold in place of what it does, as where words were put back in it.
    pub text: Option<String>,
    /// What an empty field says.
    pub placeholder: String,
    /// What the next message runs on: the model, its options and the mode, in a line.
    pub runs_on: String,
    /// What its main button does as things stand, and what it says.
    pub does: Does,
    pub send: String,
    /// What the button beside it says while what is typed would join the turn that runs, and could wait for a turn of
    /// its own instead.
    pub queue: Option<String>,
    /// What the button that stops the thread says, where anything of it can be stopped.
    pub stop: Option<String>,
    /// Why the last message was not sent or not taken, until the next is or its user closes it.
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
impl Conversation {
    /// The box as it stands, whose field holds `holds`.
    pub fn message_box(&self, holds: String) -> Option<MessageBox> {
        let client = self.shared.client()?;
        let snapshot = client.snapshot();
        let text = self.held.typing().follow(&snapshot, self.draft(), &holds);
        let page = self.page();
        let stands = self.stands(&snapshot, text.as_deref().unwrap_or(&holds));
        let primary = stands.primary(None);
        let runs = snapshot.runs_on(page).unwrap_or_default();
        let parts = [runs.options_said(), runs.mode].into_iter();
        let parts = std::iter::once(runs.model).chain(parts).filter(|part| !part.is_empty());
        Some(MessageBox {
            text,
            placeholder: PLACEHOLDER.to_owned(),
            runs_on: parts.collect::<Vec<_>>().join(" · "),
            does: primary.into(),
            send: primary.word(),
            queue: (primary == Primary::Steer).then(|| Primary::Queue.word()),
            stop: snapshot.stopping(page, &stands).map(|_| Primary::Halt(Command::Stop).word()),
            untaken: self.shared.untaken(self.held.at),
        })
    }

    /// The field holds `text`, as its user typed it.
    pub fn typed(&self, text: String) {
        if let Some(client) = self.shared.client() {
            self.held.typing().typed(&client, self.draft(), text);
        }
    }

    /// Sends what the field holds, `text`, or lets the messages held go on where it holds nothing: joining the turn
    /// that runs, or `queued` for one of its own. Whether the box is now empty, as what it held is on its way.
    pub fn send(&self, text: String, queued: bool) -> bool {
        let Some(client) = self.shared.client() else { return false };
        let snapshot = client.snapshot();
        let stands = self.stands(&snapshot, &text);
        let at = self.held.at;
        match stands.sending(if queued { SendMode::Queued } else { SendMode::Steering }) {
            Sending::Resume => _ = client.resume_thread(at),
            Sending::Send { steer, .. } => {
                if let Some(why) = self.refuses(&snapshot, &stands, &text) {
                    self.shared.tell_untaken(at, Some(why));
                    return false;
                }
                client.send_draft(at, steer);
                self.held.typing().typed(&client, self.draft(), String::new());
            }
            Sending::Nothing | Sending::Start { .. } | Sending::Save => return false,
        }
        self.shared.tell_untaken(at, None);
        true
    }

    /// Stops the thread, or ends its turn.
    pub fn stop(&self) {
        let Some(client) = self.shared.client() else { return };
        let snapshot = client.snapshot();
        match snapshot.stopping(self.page(), &self.stands(&snapshot, "")) {
            Some((at, Stopping::Stop)) => _ = client.stop_thread(at),
            Some((at, Stopping::Interrupt(turn))) => _ = client.interrupt_turn(at, turn),
            None => {}
        }
    }

    /// Its user has read why the last message was not sent.
    pub fn close_untaken(&self) {
        self.shared.tell_untaken(self.held.at, None);
    }
}

impl Conversation {
    fn page(&self) -> Page {
        Page::Thread(self.held.at)
    }

    fn draft(&self) -> DraftOf {
        DraftOf::Thread(self.held.at)
    }

    fn stands(&self, snapshot: &Snapshot, text: &str) -> Stands {
        snapshot.stands(self.page(), &snapshot.draft(self.draft()), text)
    }

    /// Why the text cannot go, though the thread takes messages: it is one of Lithium's own commands, which a phone does
    /// not carry out yet, or one Lithium never sends, or what would run it was removed.
    fn refuses(&self, snapshot: &Snapshot, stands: &Stands, text: &str) -> Option<String> {
        let typed = snapshot.here(self.page(), stands, |here| match slash::typed(text, here) {
            slash::Typed::Sent => None,
            slash::Typed::Refused(name) => Some(slash::refused(name)),
            slash::Typed::Carried(..) | slash::Typed::Unavailable(_) => {
                Some(said::command_elsewhere(text.split_whitespace().next().unwrap_or_default()))
            }
        });
        typed.or_else(|| down::provider_notice(&snapshot.facts(self.page())))
    }
}

/// Of the threads whose message the notice says was not taken, what to say of each. The library has put the words back.
pub(crate) fn untaken(notice: &Notice, client: &Arc<Client>) -> Vec<(ThreadAt, String)> {
    let refused = |at: ThreadAt| client.snapshot().refused_action(DraftOf::Thread(at));
    match notice {
        Notice::NotKept { at, reason, .. } => {
            let reason = not_taken::reason(one_line(reason));
            vec![(*at, sentence(&not_taken::not_kept(&reason, refused(*at).as_deref())))]
        }
        Notice::Dropped { machine, given_back, .. } => {
            let given_back = given_back.iter().map(|thread| ThreadAt::new(*machine, *thread));
            given_back.map(|at| (at, not_taken::given_up(refused(at).as_deref()))).collect()
        }
        _ => Vec::new(),
    }
}
