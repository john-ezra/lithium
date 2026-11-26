use crate::agent::{Agent, Constructor};
use crate::thread::Thread;
use nullcode_protocol::ThreadId;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// The agents a daemon can start threads on, each under the name a client asks for it by.
#[derive(Default)]
pub struct Agents(BTreeMap<String, Constructor>);

impl Agents {
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes `name` start threads on the agent `constructor` makes for each thread's folder.
    pub fn register(
        mut self,
        name: impl Into<String>,
        constructor: impl Fn(&Path) -> Box<dyn Agent> + Send + Sync + 'static,
    ) -> Self {
        self.0.insert(name.into(), Box::new(constructor));
        self
    }
}

/// The threads a daemon serves, and the agents it can start them on.
pub(crate) struct Daemon {
    agents: Agents,
    threads: Mutex<Threads>,
}

#[derive(Default)]
struct Threads {
    by_id: HashMap<ThreadId, Arc<Thread>>,
    last_id: u64,
}

impl Daemon {
    pub(crate) fn new(agents: Agents) -> Self {
        Self { agents, threads: Mutex::default() }
    }

    /// Starts a thread on the agent registered as `agent`, working in `folder`. The error says, for the user, why
    /// there is none. Must be called inside a Tokio runtime.
    pub(crate) fn start(&self, agent: &str, folder: &str) -> Result<Arc<Thread>, String> {
        let Some(constructor) = self.agents.0.get(agent) else {
            let known: Vec<&str> = self.agents.0.keys().map(String::as_str).collect();
            return Err(format!("this daemon has no agent named \"{agent}\"; it has {}", known.join(", ")));
        };
        let folder = resolve_folder(folder)?;
        let agent = constructor(Path::new(&folder));
        let mut threads = self.lock();
        threads.last_id += 1;
        let id = ThreadId(threads.last_id);
        let thread = Arc::new(Thread::start(id, agent, folder));
        threads.by_id.insert(id, thread.clone());
        Ok(thread)
    }

    pub(crate) fn thread(&self, id: ThreadId) -> Option<Arc<Thread>> {
        self.lock().by_id.get(&id).cloned()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Threads> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.threads.lock().expect("the thread table is consistent")
    }
}

/// The folder at the absolute path `folder`, with every link resolved, so that a thread names its folder the same
/// way however a client reached it.
fn resolve_folder(folder: &str) -> Result<String, String> {
    let path = Path::new(folder);
    if !path.is_absolute() {
        return Err(format!("the folder \"{folder}\" is not an absolute path"));
    }
    let resolved = std::fs::canonicalize(path).map_err(|error| format!("cannot open the folder {folder}: {error}"))?;
    if !resolved.is_dir() {
        return Err(format!("{folder} is not a folder"));
    }
    resolved.into_os_string().into_string().map_err(|_| format!("the folder {folder} has a name that is not UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{REPLY, TestAgent};
    use nullcode_protocol::ThreadEvent;
    use std::time::Duration;

    /// A client that subscribes mid-reply gets a snapshot and then exactly the events after it, with no gap or
    /// overlap, whenever it arrives.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_subscriber_that_arrives_mid_reply_ends_with_the_whole_conversation() {
        let daemon =
            Daemon::new(Agents::new().register("test", |_| Box::new(TestAgent::new(Duration::from_millis(10)))));
        let folder = std::env::temp_dir().into_os_string().into_string().unwrap();
        let thread = daemon.start("test", &folder).unwrap();
        let (_, mut first) = thread.subscribe();
        thread.send("Hi".to_owned());
        while !matches!(first.recv().await.unwrap(), ThreadEvent::TextAppended { .. }) {}

        let (mut seen, mut late) = thread.subscribe();
        assert!(seen.turn_running && !seen.items[1].complete, "subscribed after the reply: {seen:?}");
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), late.recv()).await.unwrap().unwrap();
            seen.apply(&event);
            if event == ThreadEvent::TurnCompleted {
                break;
            }
        }

        let texts: Vec<&str> = seen.items.iter().map(|item| item.text.as_str()).collect();
        assert_eq!(texts, ["Hi", REPLY]);
        assert!(seen.items.iter().all(|item| item.complete) && !seen.turn_running, "{seen:?}");
    }
}
