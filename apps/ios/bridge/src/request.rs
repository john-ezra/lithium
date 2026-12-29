//! What an agent asks of the user, as a conversation's page shows it: a line that says what waits, and once the user
//! reviews it, the request itself in the message box's place. Which request asks, what each tap does and sends, and the
//! answers begun and kept are the library's, in `lithium_client::review`. The app calls these on the thread it draws on,
//! and every tap names the request it was drawn for, so that none answers another.

use crate::conversation::{Conversation, Held};
use lithium_client::chooser::Facts;
use lithium_client::client::{Client, Notice, Snapshot};
use lithium_client::conversation::words::one_line;
use lithium_client::daemons::Page;
use lithium_client::data::Thread;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::phone::said;
use lithium_client::review::details::Details;
use lithium_client::review::question::{self, Row};
use lithium_client::review::{
    self, Answering, Answers, Decision, NOT_ANSWERED, OFFLINE, OWN_ANSWER, REVIEW, Review, Reviewed, SUBMIT, WHY_DENY,
    unanswered,
};
use lithium_client::search::capitalized;
use std::sync::Arc;

/// What asks, or waits for an answer.
#[derive(uniffi::Record)]
pub struct Request {
    /// Names the request in each tap on it. Another request has another, and so has this one once it reads otherwise.
    pub number: u64,
    /// What waits, in a line.
    pub waits: String,
    /// What a tap on that line does, where it does anything.
    pub review: Option<String>,
    /// In place of that: why nothing can be answered, that the answer is on its way, or where it is answered.
    pub instead: Option<String>,
    /// While it is reviewed.
    pub asked: Option<RequestAsks>,
    /// What the line the user writes in holds.
    pub line: String,
    /// While the user writes: why an approval is denied, or an answer of their own.
    pub writes: Option<Writes>,
}

/// The line the user writes in: what it says while it is empty, the button that gives what it holds and whether that
/// changes anything, and the button that leaves it with nothing changed.
#[derive(uniffi::Record)]
pub struct Writes {
    pub placeholder: String,
    pub give: String,
    pub gives: bool,
    pub back: String,
}

#[derive(uniffi::Enum)]
pub enum RequestAsks {
    /// Leave for something. `details` moves whenever what [`Conversation::details`] gives does, and `status` says how
    /// reading them whole stands while they show cut short.
    Approval { asks: String, details: u64, status: Option<String>, retry: Option<String>, offers: Vec<Offer> },
    /// The question at `tab` of a call, over which `heading` stands where it is alone and `tabs` where it is not.
    Question {
        heading: String,
        tabs: Vec<QuestionTab>,
        tab: u32,
        asks: String,
        several: bool,
        rows: Vec<QuestionRow>,
        next: Option<String>,
    },
    /// Every answer of a call, before they are sent together, under the same `heading`.
    Answers { heading: String, tabs: Vec<QuestionTab>, tab: u32, given: Vec<GivenAnswer>, submit: String },
}

/// A response an approval can take.
#[derive(uniffi::Record)]
pub struct Offer {
    pub decision: Decision,
    pub word: String,
}

#[derive(uniffi::Record)]
pub struct QuestionTab {
    pub name: String,
    pub answered: bool,
}

#[derive(uniffi::Record)]
pub struct QuestionRow {
    pub text: String,
    /// Empty where the agent gives none.
    pub description: String,
    pub chosen: bool,
    /// The user's own answer, which says how to begin one while it is `unwritten`.
    pub own: bool,
    pub unwritten: bool,
}

/// The answer held for a question, or that there is none.
#[derive(uniffi::Record)]
pub struct GivenAnswer {
    pub name: String,
    pub answer: String,
    pub missing: bool,
}

/// What a finger touches, each as it was drawn.
#[derive(uniffi::Enum)]
pub enum Tap {
    Decide { decision: Decision },
    Back,
    Give,
    Row { tab: u32, row: u32 },
    Tab { tab: u32, to: u32 },
    Submit,
}

impl From<Tap> for review::Tap {
    fn from(tap: Tap) -> Self {
        match tap {
            Tap::Decide { decision } => Self::Decide(decision),
            Tap::Back => Self::Back,
            Tap::Give => Self::Give,
            Tap::Row { tab, row } => Self::Row { tab: tab as usize, row: row as usize },
            Tap::Tab { tab, to } => Self::Tab { tab: tab as usize, to: to as usize },
            Tap::Submit => Self::Submit,
        }
    }
}

/// The review of what asks in a conversation while it is open.
pub(crate) struct Reviewing {
    review: Review,
    line: String,
    details: Details,
    /// Moves as what the details show does.
    shown: u64,
}

impl Reviewing {
    pub(crate) fn new(at: ThreadAt, answers: Answers) -> Self {
        Self { review: Review::new(at.machine, answers), line: String::new(), details: Details::default(), shown: 0 }
    }

    /// Up to the thread as the library holds it. Where what is reviewed went or reads otherwise, or nothing can be
    /// answered now, the review closes without answering, and keeps what the user began.
    fn follow(&mut self, snapshot: &Snapshot, at: ThreadAt) -> Option<Arc<Thread>> {
        let thread = snapshot.thread(at)?.thread();
        let (delegated, private) = snapshot.asks_under(at);
        self.review.set_delegated(delegated, private);
        if self.review.follow(&thread, &self.line).renewed {
            self.line.clear();
            self.shown += 1;
        }
        if !snapshot.facts(Page::Thread(at)).reachable() {
            self.leave();
        }
        Some(thread)
    }

    /// Closes the review without answering, keeping what the user began.
    pub(crate) fn leave(&mut self) {
        self.review.leave(&self.line);
        self.line.clear();
    }

    /// An approval's details are read whole as it is reviewed, unasked, so that nothing is allowed that could not be
    /// read first.
    fn read_whole(&mut self, client: &Client, machine: Machine) {
        let Some(asking) = self.review.asking().filter(|asking| asking.reviewing) else { return };
        if self.details.unread(&asking.shown) && self.details.read(Some(client), machine, &asking.shown) {
            self.shown += 1;
        }
    }

    /// Whether the notice changed anything of it.
    pub(crate) fn heard(&mut self, notice: &Notice) -> bool {
        let read = self.details.heard(notice);
        self.shown += u64::from(read);
        self.review.heard(notice) || read
    }

    fn writes(&self, placeholder: &str, give: String) -> Writes {
        let (placeholder, back) = (placeholder.to_owned(), said::BACK.to_owned());
        Writes { placeholder, give, gives: self.review.gives(&self.line), back }
    }

    fn request(&self, thread: &Thread, reachable: bool) -> Option<Request> {
        let asking = self.review.asking();
        let waits = self.review.waits(asking, thread, one_line)?;
        let mut request = Request {
            number: asking.map_or(0, |asking| asking.number),
            waits,
            review: None,
            instead: None,
            asked: None,
            line: self.line.clone(),
            writes: None,
        };
        match asking {
            // A private request has a dialog of its own in the other apps.
            None => request.instead = Some(said::ANSWER_ELSEWHERE.to_owned()),
            Some(_) if !reachable => request.instead = Some(OFFLINE.to_owned()),
            Some(asking) if asking.sent => request.instead = Some(said::ANSWERING.to_owned()),
            Some(asking) if !asking.reviewing => request.review = Some(REVIEW.to_owned()),
            Some(asking) => match &asking.answering {
                Answering::Approval(approval) => {
                    let offer = |decision: &Decision| Offer { decision: *decision, word: decision.label().to_owned() };
                    request.asked = Some(RequestAsks::Approval {
                        asks: self.review.asks(asking, one_line),
                        details: self.shown,
                        status: self.details.status(&asking.shown),
                        retry: self.details.failed(&asking.shown).then(|| said::TRY_AGAIN.to_owned()),
                        offers: approval.choices.iter().map(offer).collect(),
                    });
                    request.writes = approval.writing.then(|| self.writes(WHY_DENY, said::SEND_DENIAL.to_owned()));
                }
                Answering::Question(call) => {
                    let (_, questions) = unanswered(&asking.shown)?;
                    let asker = self.review.asker(asking);
                    let single = question::single(questions);
                    let named = questions.iter().enumerate().map(|(at, question)| QuestionTab {
                        name: question::tab_name(at, &one_line(&question.header)),
                        answered: call.reply(at).is_some(),
                    });
                    let submit = QuestionTab { name: SUBMIT.to_owned(), answered: false };
                    let tabs = if single { Vec::new() } else { named.chain([submit]).collect() };
                    let tab = u32::try_from(call.tab()).unwrap_or_default();
                    let task = asker.as_deref().map(one_line).unwrap_or_default();
                    let Some(shown) = call.question(questions) else {
                        let given = questions.iter().enumerate().map(|(at, question)| {
                            let reply = call.reply(at);
                            let words = reply.as_ref().map(|reply| question::reply_words(question, reply, one_line));
                            GivenAnswer {
                                name: question::named(question, one_line),
                                missing: words.is_none(),
                                answer: words.unwrap_or_else(|| NOT_ANSWERED.to_owned()),
                            }
                        });
                        let given = given.collect();
                        let submit = SUBMIT.to_owned();
                        request.asked = Some(RequestAsks::Answers { heading: task, tabs, tab, given, submit });
                        return Some(request);
                    };
                    let rows = question::rows(shown).into_iter().map(|row| match row {
                        Row::Choice(at) => {
                            let choice = &shown.choices[at as usize];
                            QuestionRow {
                                text: one_line(&choice.label),
                                description: one_line(&choice.description),
                                chosen: call.picked().contains(&at),
                                own: false,
                                unwritten: false,
                            }
                        }
                        Row::Own => {
                            let (words, chosen) = call.words();
                            let words = one_line(words);
                            let unwritten = words.is_empty();
                            let text = if unwritten { OWN_ANSWER.to_owned() } else { words };
                            QuestionRow { text, description: String::new(), chosen, own: true, unwritten }
                        }
                    });
                    request.asked = Some(RequestAsks::Question {
                        heading: match single {
                            true => question::heading(asker.as_deref(), shown, one_line),
                            false => task,
                        },
                        tabs,
                        tab,
                        asks: shown.text.clone(),
                        several: shown.several,
                        rows: rows.collect(),
                        next: (!single).then(|| said::NEXT.to_owned()),
                    });
                    let give = || match self.review.takes_back(&self.line) {
                        true => said::CLEAR_ANSWER.to_owned(),
                        false => capitalized(question::gives(shown, single)),
                    };
                    request.writes = call.writing().then(|| self.writes(OWN_ANSWER, give()));
                }
            },
        }
        Some(request)
    }
}

#[uniffi::export]
impl Conversation {
    /// What asks now, brought up to the thread as it stands.
    pub fn request(&self) -> Option<Request> {
        let client = self.shared.client()?;
        let snapshot = client.snapshot();
        let (at, mut reviewing) = (self.held.at, self.held.reviewing());
        let thread = reviewing.follow(&snapshot, at)?;
        reviewing.read_whole(&client, at.machine);
        reviewing.request(&thread, snapshot.facts(Page::Thread(at)).reachable())
    }

    /// What an approval would run with, as its text stands now.
    pub fn details(&self) -> Vec<String> {
        let reviewing = self.held.reviewing();
        reviewing.review.asking().map(|asking| reviewing.details.texts(&asking.shown)).unwrap_or_default()
    }

    /// The user reviews the request numbered `number`, with what they had begun of its answer.
    pub fn review(&self, number: u64) {
        self.reviewed(|reviewing, _| {
            if reviewing.review.asking().is_some_and(|asking| asking.number == number)
                && let Some(line) = reviewing.review.start()
            {
                reviewing.line = line;
            }
            Reviewed::Taken
        });
    }

    /// The review closes without answering, and what the user began is kept.
    pub fn leave_review(&self) {
        self.held.reviewing().leave();
    }

    /// The line the user writes in holds `line`.
    pub fn wrote(&self, line: String) {
        self.held.reviewing().line = line;
    }

    /// A tap on the request drawn as `number`. Nothing comes of it where that request is no longer the one that asks.
    pub fn tap(&self, number: u64, tap: Tap) {
        self.reviewed(|reviewing, thread| reviewing.review.tap(thread, number, tap.into(), &reviewing.line));
    }

    /// Reads an approval's details again, where they could not be read whole.
    pub fn read_details(&self) {
        let Some(client) = self.shared.client() else { return };
        let mut reviewing = self.held.reviewing();
        let Reviewing { review, details, shown, .. } = &mut *reviewing;
        if let Some(asking) = review.asking() {
            *shown += u64::from(details.read(Some(&client), self.held.at.machine, &asking.shown));
        }
    }
}

impl Conversation {
    /// `act` on the review as the thread stands at this moment, where it can be answered, and what that sends.
    fn reviewed(&self, act: impl FnOnce(&mut Reviewing, &Thread) -> Reviewed) {
        let Some(client) = self.shared.client() else { return };
        let snapshot = client.snapshot();
        let (at, mut reviewing) = (self.held.at, self.held.reviewing());
        let Some(thread) = reviewing.follow(&snapshot, at) else { return };
        if !snapshot.facts(Page::Thread(at)).reachable() {
            return;
        }
        match act(&mut reviewing, &thread) {
            Reviewed::Writes(words) => reviewing.line = words,
            reviewed if reviewed.sends() => {
                reviewing.line.clear();
                let ticket = reviewed.send(&client, at.machine);
                reviewing.review.sending(ticket);
            }
            _ => {}
        }
    }
}

impl Drop for Held {
    /// What the user began of an answer is kept as they leave the conversation.
    fn drop(&mut self) {
        self.reviewing().leave();
    }
}
