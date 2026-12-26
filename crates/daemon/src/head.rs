//! Where each thread's folder stands in Git.

use crate::daemon::ThreadTable;
use crate::git::Git;
use crate::rereads::Rereads;
use crate::thread::Thread;
use lithium_protocol::{Head, ThreadEvent};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

pub(crate) async fn refresh(thread: &Thread, git: &Git, threads: Option<&ThreadTable>) {
    let folder = PathBuf::from(thread.folder());
    let head = git.head(&folder).await;
    if let Some(at) = &head
        && let Some(table) = threads
        && thread.glance(|held| held.head != head) == Some(true)
        && let Some(top) = git.top(&folder).await
    {
        share(table, git, &folder, &top, at).await;
    } else {
        thread.set_head(head);
    }
}

pub(crate) async fn share(table: &ThreadTable, git: &Git, folder: &Path, top: &Path, head: &Head) {
    let mut sharing: HashMap<PathBuf, Vec<Arc<Thread>>> = HashMap::new();
    for served in table.lock().expect("the thread table is consistent").values() {
        served.thread.glance(|thread| {
            let path = Path::new(&thread.folder);
            if thread.head.as_ref() != Some(head) && (path == folder || path.starts_with(top)) {
                sharing.entry(path.to_owned()).or_default().push(served.thread.clone());
            }
        });
    }
    for (path, threads) in sharing {
        if path == top || path == folder || git.top(&path).await.as_deref() == Some(top) {
            for thread in threads {
                thread.set_head(Some(head.clone()));
            }
        }
    }
}

/// Reads each distinct folder once and tells every thread in it, rather than running `git` once per thread.
pub(crate) fn refresh_all(threads: &ThreadTable, git: Git) {
    let mut by_folder: HashMap<PathBuf, Vec<Weak<Thread>>> = HashMap::new();
    for served in threads.lock().expect("the thread table is consistent").values() {
        by_folder.entry(PathBuf::from(served.thread.folder())).or_default().push(Arc::downgrade(&served.thread));
    }
    for (folder, threads) in by_folder {
        let git = git.clone();
        tokio::spawn(async move {
            let head = git.head(&folder).await;
            for thread in threads {
                if let Some(thread) = thread.upgrade() {
                    thread.set_head(head.clone());
                }
            }
        });
    }
}

/// Read again as each turn ends. The thread is told once Git has said, and only if Git says otherwise than before. Must
/// be called inside a Tokio runtime.
pub(crate) fn follow(thread: &Arc<Thread>, git: Git, threads: Weak<ThreadTable>) -> Rereads {
    let ended = |event: &ThreadEvent| matches!(event, ThreadEvent::TurnCompleted { .. });
    Rereads::follow(thread, ended, move |thread| {
        let (git, table) = (git.clone(), threads.upgrade());
        async move { refresh(&thread, &git, table.as_deref()).await }
    })
}
