//! The limit on open files applies to the whole process, so this test has a process of its own.

#![cfg(unix)]

#[path = "daemon/client/mod.rs"]
mod client;

use client::{Client, Run, SocketPath, temp_folder};
use lithium_protocol::{ItemKind, Thread, ThreadId};
use lithiumd::{Agents, REPLY, TestAgent};
use std::io;
use std::time::Duration;

const LIMIT: u64 = 64;

fn limit_open_files() {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: both calls only read and change this process's own limit, from a value valid for it.
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0, "{}", io::Error::last_os_error());
        limit.rlim_cur = LIMIT;
        assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0, "{}", io::Error::last_os_error());
    }
}

fn quick() -> TestAgent {
    TestAgent::new(Duration::ZERO)
}

fn items(thread: &Thread) -> Vec<(ItemKind, &str)> {
    thread.items.iter().map(|item| (item.kind, item.text.as_str())).collect()
}

#[test]
fn a_daemon_whose_threads_outnumber_the_files_it_may_open_loads_lists_serves_and_saves_them_all() {
    limit_open_files();
    let path = SocketPath::new();
    let agents = || Agents::new().register("test", |_, _| Box::new(quick()));
    let first = Run::start(&path, agents());
    let started: Vec<Thread> = first.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut started = Vec::new();
        for id in 1..=200 {
            let mut thread = client.start("test", &temp_folder()).await;
            if [1, 50, 100, 200].contains(&id) {
                client.exchange(&mut thread, "First").await;
            }
            started.push(thread);
        }
        started
    });
    first.stop();

    let second = Run::start(&path, agents());
    let (listed, talked) = second.block_on(async {
        let listed = Client::join(&path.0).await.list().await.len();
        let mut client = Client::join(&path.0).await;
        let mut talked = Vec::new();
        for id in [1, 100, 200] {
            let mut thread = client.open(ThreadId(id)).await;
            client.exchange(&mut thread, "Again").await;
            talked.push(thread);
        }
        (listed, talked)
    });
    second.stop();
    let third = Run::start(&path, agents());
    let reloaded: Vec<Thread> = third.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut reloaded = Vec::new();
        for id in [1, 50, 100, 200] {
            reloaded.push(client.open(ThreadId(id)).await);
        }
        reloaded
    });

    assert_eq!(listed, 200, "not every thread was listed");
    let exchange = |text| [(ItemKind::UserMessage, text), (ItemKind::AssistantText, REPLY)];
    for thread in &talked {
        assert_eq!(items(thread), [exchange("First"), exchange("Again")].concat(), "thread {}", thread.id.0);
    }
    assert_eq!(reloaded, [&talked[0], &started[49], &talked[1], &talked[2]].map(Clone::clone));
}
