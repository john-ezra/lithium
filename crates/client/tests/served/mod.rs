//! A daemon of the test's own, served from a folder of its own, with the built-in test agent.

#![allow(dead_code)]

use lithium_testing::TestFolder;
use lithiumd::{Agents, Git, ListenAddress, LocalSocket, Store, Terminals, TestAgent, serve};
use std::convert::Infallible;
use std::io;
use std::path::PathBuf;
use std::time::Duration;
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

pub const WAIT: Duration = Duration::from_secs(20);

const SOCKET: &str = "lithiumd.sock";

pub struct Places {
    pub folder: TestFolder,
}

impl Places {
    pub fn new(name: &str) -> Self {
        let folder = TestFolder::new(&format!("lithium-client-{name}"), "/".len() + SOCKET.len());
        for work in ["alpha", "beta"] {
            std::fs::create_dir_all(folder.path().join(work)).unwrap();
        }
        Self { folder }
    }

    pub fn socket(&self) -> PathBuf {
        self.folder.socket(SOCKET)
    }

    pub fn work(&self, name: &str) -> String {
        self.folder.path().join(name).into_os_string().into_string().unwrap()
    }
}

pub fn test_agent() -> Agents {
    Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::from_millis(1))))
}

/// In a runtime of its own, so that stopping it ends its connections as the end of its process would.
pub struct Daemon {
    runtime: Runtime,
    store: Store,
    git: Git,
    terminals: Terminals,
    serving: JoinHandle<io::Result<Infallible>>,
}

impl Daemon {
    pub fn start(places: &Places) -> Self {
        Self::with_agents(places, test_agent())
    }

    pub fn with_agents(places: &Places, agents: Agents) -> Self {
        Self::listening(places, agents, Vec::new())
    }

    pub fn listening(places: &Places, agents: Agents, listen: Vec<ListenAddress>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = Store::open(&places.folder.path().join("lithium")).unwrap();
        let socket = runtime.block_on(async { LocalSocket::bind(&places.socket()) }).unwrap();
        let git = Git::with_settings("/dev/null");
        let home = places.folder.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let terminals = Terminals::with_shell(lithium_testing::shell(&home, ""));
        let serving = runtime.spawn(serve(
            socket,
            store.clone(),
            agents,
            git.clone(),
            terminals.clone(),
            listen,
            lithiumd::SleepRequests::Disabled,
        ));
        Self { runtime, store, git, terminals, serving }
    }

    pub fn stop(self) {
        self.serving.abort();
        let _ = self.runtime.block_on(self.serving);
        self.store.close();
        self.runtime.block_on(async { tokio::join!(self.git.stop(), self.terminals.stop()) });
    }
}
