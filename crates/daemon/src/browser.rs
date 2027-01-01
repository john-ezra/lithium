//! The thread owns a single tab. Its viewers hold weak senders so leaving a page keeps it alive, but removing the
//! thread ends it even with a viewer still attached. Page state, pictures and control never enter the thread log.

mod engine;
mod page;

use lithium_protocol::{BrowserAction, BrowserEvent, BrowserSize, Ended, Failure, Streamed};
use page::Page;
use serde_json::Value;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, mpsc, oneshot};

#[derive(Default)]
pub(crate) struct Browser(Mutex<Option<Session>>);

struct Session {
    id: u64,
    next: u64,
    commands: mpsc::UnboundedSender<Command>,
    end: Arc<Notify>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.end.notify_one();
    }
}

type Event = Streamed<BrowserEvent, ()>;
type Events = mpsc::UnboundedSender<Event>;
type AgentReply = Result<Value, String>;

pub(crate) enum AgentAction {
    Inspect,
    Click { x: i32, y: i32 },
    Input(BrowserAction),
    Release,
}

enum Command {
    Join(u64, BrowserSize, Events),
    Input(u64, BrowserAction),
    Leave(u64),
    Agent(AgentAction, oneshot::Sender<AgentReply>),
}

pub(crate) struct Viewer {
    session: u64,
    id: u64,
    commands: mpsc::WeakUnboundedSender<Command>,
    end: Arc<Notify>,
}

fn gone() -> Failure {
    Failure::not_found("This browser session has ended.")
}

impl Browser {
    pub(crate) fn open(&self, size: BrowserSize) -> Result<(Viewer, mpsc::UnboundedReceiver<Event>), Failure> {
        let mut kept = self.0.lock().expect("browser session");
        if kept.as_ref().is_none_or(|s| s.commands.is_closed()) {
            // A delayed input must not reach a replacement, even after the daemon has restarted.
            let id = RandomState::new().build_hasher().finish();
            let (commands, receive) = mpsc::unbounded_channel();
            let end = Arc::new(Notify::new());
            tokio::spawn(run(id, receive, end.clone()));
            *kept = Some(Session { id, next: 0, commands, end });
        }
        let session = kept.as_mut().expect("opened above");
        session.next += 1;
        let viewer = Viewer {
            session: session.id,
            id: session.next,
            commands: session.commands.downgrade(),
            end: session.end.clone(),
        };
        let (events, receive) = mpsc::unbounded_channel();
        session.commands.send(Command::Join(viewer.id, size, events)).map_err(|_| gone())?;
        Ok((viewer, receive))
    }

    pub(crate) fn session(&self) -> Option<u64> {
        self.0.lock().expect("browser session").as_ref().filter(|s| !s.commands.is_closed()).map(|s| s.id)
    }

    pub(crate) fn end(&self) {
        self.0.lock().expect("browser session").take();
    }

    pub(crate) async fn agent(&self, action: AgentAction) -> AgentReply {
        let (answer, receive) = oneshot::channel();
        {
            let kept = self.0.lock().expect("browser session");
            let Some(session) = kept.as_ref().filter(|session| !session.commands.is_closed()) else {
                return Err("Ask the user to open Browser on this thread and choose Allow agent.".into());
            };
            session.commands.send(Command::Agent(action, answer)).map_err(|_| gone().message)?;
        }
        receive.await.map_err(|_| gone().message)?
    }
}

impl Viewer {
    pub(crate) fn input(&self, session: u64, action: BrowserAction) -> Result<(), Failure> {
        if session != self.session {
            return Err(gone());
        }
        let commands = self.commands.upgrade().ok_or_else(gone)?;
        if action == BrowserAction::Close {
            self.end.notify_one();
            return Ok(());
        }
        commands.send(Command::Input(self.id, action)).map_err(|_| gone())
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if let Some(commands) = self.commands.upgrade() {
            let _ = commands.send(Command::Leave(self.id));
        }
    }
}

#[derive(Default)]
struct Audience {
    watching: HashMap<u64, Screen>,
    last: Option<BrowserEvent>,
}

struct Screen {
    events: Events,
    in_flight: bool,
    missed: bool,
}

impl Screen {
    fn show(&mut self, frame: &BrowserEvent) {
        self.missed = self.in_flight;
        if !self.in_flight {
            let _ = self.events.send(Streamed::Item(frame.clone()));
            self.in_flight = true;
        }
    }
}

impl Audience {
    fn broadcast(&self, event: BrowserEvent) {
        for screen in self.watching.values() {
            let _ = screen.events.send(Streamed::Item(event.clone()));
        }
    }

    /// Only one picture per viewer can be on the wire. A slow viewer jumps to the newest picture on its next ack.
    fn frame(&mut self, frame: BrowserEvent) {
        for screen in self.watching.values_mut() {
            screen.show(&frame);
        }
        self.last = Some(frame);
    }

    fn ack(&mut self, id: u64) {
        if let Some(screen) = self.watching.get_mut(&id) {
            screen.in_flight = false;
            if screen.missed
                && let Some(frame) = &self.last
            {
                screen.show(frame);
            }
        }
    }

    fn tell(&self, id: u64, event: BrowserEvent) {
        if let Some(screen) = self.watching.get(&id) {
            let _ = screen.events.send(Streamed::Item(event));
        }
    }

    async fn control(&mut self, page: &mut Page, allowed: bool) -> Result<(), String> {
        page.agent_allowed = allowed;
        if !allowed && page.resize(page.requested).await? {
            self.last = None;
        }
        self.broadcast(page.state());
        Ok(())
    }

    fn finish(&self, result: Result<(), String>) {
        for screen in self.watching.values() {
            let end = match &result {
                Ok(()) => Ended::Completed(()),
                Err(why) => Ended::Failed(Failure::failed(why)),
            };
            let _ = screen.events.send(Streamed::End(end));
        }
    }
}

async fn run(session: u64, mut commands: mpsc::UnboundedReceiver<Command>, end: Arc<Notify>) {
    let Some(Command::Join(id, size, events)) = commands.recv().await else { return };
    let mut audience = Audience::default();
    audience.watching.insert(id, Screen { events, in_flight: false, missed: false });
    // Closing or archiving cuts off even a stalled navigation, before any queued inputs can run.
    let result = tokio::select! {
        biased;
        _ = end.notified() => Ok(()),
        result = serve(session, size, &mut commands, &mut audience) => result,
    };
    commands.close();
    while let Ok(command) = commands.try_recv() {
        if let Command::Join(id, _, events) = command {
            audience.watching.insert(id, Screen { events, in_flight: false, missed: false });
        }
    }
    audience.finish(result);
}

async fn serve(
    session: u64,
    size: BrowserSize,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    audience: &mut Audience,
) -> Result<(), String> {
    let mut page = Page::start(session, size).await?;
    audience.broadcast(page.state());
    loop {
        let command = tokio::select! {
            event = page.engine.event() => {
                if let Some(event) = page.event(event?).await? {
                    match event {
                        BrowserEvent::Frame { .. } => audience.frame(event),
                        _ => audience.broadcast(event),
                    }
                }
                continue;
            }
            command = commands.recv() => command,
        };
        match command {
            None => return Ok(()),
            Some(Command::Join(id, size, events)) => {
                let hidden = audience.watching.is_empty();
                audience.watching.insert(id, Screen { events, in_flight: false, missed: false });
                if hidden {
                    page.resize(size).await?;
                    page.stream(true).await?;
                }
                audience.tell(id, page.state());
                if let Some(frame) = &audience.last {
                    audience.watching.get_mut(&id).expect("just joined").show(frame);
                }
            }
            Some(Command::Leave(id)) => {
                audience.watching.remove(&id);
                if audience.watching.is_empty() {
                    audience.last = None;
                    page.stream(false).await?;
                }
            }
            Some(Command::Input(id, BrowserAction::Ack)) => audience.ack(id),
            Some(Command::Input(_, BrowserAction::AllowAgent(allowed))) => {
                audience.control(&mut page, allowed).await?;
            }
            Some(Command::Input(_, BrowserAction::Resize(size))) => {
                if page.resize(size).await? {
                    audience.last = None;
                    audience.broadcast(page.state());
                }
            }
            Some(Command::Input(id, action)) => {
                if page.agent_allowed {
                    audience.tell(id, BrowserEvent::Problem("Take control before using this page.".into()));
                } else if matches!(action, BrowserAction::Pick { .. } | BrowserAction::PickFocused) {
                    let point = if let BrowserAction::Pick { x, y } = action { Some((x, y)) } else { None };
                    let picked = page.pick(point).await.unwrap_or_else(BrowserEvent::Problem);
                    audience.tell(id, picked);
                } else if let Err(why) = page.input(action).await {
                    audience.tell(id, BrowserEvent::Problem(why));
                }
            }
            Some(Command::Agent(action, reply)) => {
                if reply.is_closed() {
                    continue;
                }
                let answer = if !page.agent_allowed {
                    Err("The user has control. They can choose Allow agent in this thread's Browser pane.".into())
                } else if matches!(action, AgentAction::Release) {
                    audience.control(&mut page, false).await?;
                    Ok(serde_json::json!({"released":true}))
                } else {
                    page.act(action).await
                };
                let _ = reply.send(answer);
            }
        }
    }
}
