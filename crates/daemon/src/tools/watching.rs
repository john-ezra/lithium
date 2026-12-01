//! `watch_pull_request` and `unwatch_pull_request`: an agent has the daemon watch a pull request for its thread, and
//! stops it, as T3 Code's agents do; [`crate::watch`] says what a watch does. A child thread is told of neither, as
//! its parent owns the pull request.

use super::Caller;
use super::links::{Named, agent_link, kept_not, target, target_input};
use super::mcp::{Access, Calling, Tool};
use super::pull_requests::{arguments, identity, invalid};
use crate::github::pulls::checks_state;
use crate::github::watch::{Read, read};
use crate::thread::Thread;
use crate::watch::{self, WatchRead};
use lithium_protocol::PullRequestState;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::path::PathBuf;

pub(super) const WATCH: Tool = Tool {
    name: "watch_pull_request",
    title: "Watch pull request",
    description: "Watches an open pull request for this thread, linking it if it is not. Lithium wakes you when \
                  checks fail, when required checks pass, on new comments or reviews, on conflicts, and once on merge \
                  or close unless you did that with `gh`. Handle old comments first: only new ones wake you. After \
                  this call, end your turn. The watch stays on, so do not call this again on a wake. A wake is no \
                  decision to merge: check that the pull request is ready yourself.",
    input: || {
        let mut schema = target_input();
        schema["properties"]["until"] = json!({
            "type": "string",
            "enum": ["checks", "merged"],
            "description": "How long this thread stays working. Leave it out to keep what it was; a new watch starts \
                at \"checks\". \"checks\": until checks finish, for a pull request you hand to the user. \"merged\": \
                until it merges, closes, or is unwatched, when you act on it yourself, as by merging it once \
                approved.",
        });
        schema
    },
    access: Access::Acts,
    open_world: false,
    call: watch,
};

pub(super) const UNWATCH: Tool = Tool {
    name: "unwatch_pull_request",
    title: "Stop watching pull request",
    description: "Stops watching a pull request for this thread. It stays linked.",
    input: target_input,
    access: Access::Acts,
    open_world: false,
    call: unwatch,
};

/// Why a child thread cannot watch, in T3 Code's words.
const FROM_CHILD: &str = "This thread is a subagent, so it cannot watch pull requests. Its parent thread owns the pull \
                          request: finish your task and report back instead.";

/// What an agent is to do once checks already pass as the watch begins.
const CHECKS_ALREADY_PASSED: &str = "Checks already pass on this head, so no wake will come for them. Act on that \
                                     now; the watch still wakes you on later changes.";

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Until {
    Checks,
    Merged,
}

fn watch(caller: Caller, mut arguments_given: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let until = arguments_given.remove("until").map(serde_json::from_value::<Until>).transpose();
        let until = until.map_err(|_| invalid("Pass until as \"checks\" or \"merged\"."))?;
        let named: Named = arguments(arguments_given)?;
        let thread = named.thread(&caller)?;
        let target = target(&caller, &thread, &named).await?;
        let mut said = identity(&target);
        if thread.delegated_from().is_some() {
            return Err(invalid(FROM_CHILD));
        }
        let (host, repository, number) = (target.host.clone(), target.repository(), target.number);
        let link =
            |thread: &Thread| thread.pull_requests().into_iter().find(|link| link.names(&host, &repository, number));
        let before = link(&thread);
        let was_watching = before.as_ref().is_some_and(|link| link.watching().is_some());
        said["wasWatching"] = json!(was_watching);
        let ended = |said: &mut Value, state: PullRequestState| {
            let state = if state == PullRequestState::Merged { "merged" } else { "closed" };
            said["watching"] = json!(false);
            said["state"] = json!(state);
            said["next"] = json!(format!(
                "This PR is already {state}, so there is nothing to watch. Report that and end your turn."
            ));
        };
        // One read closed is read again, as it may have been reopened.
        if before
            .as_ref()
            .and_then(|link| link.snapshot.as_ref())
            .is_some_and(|read| read.state == PullRequestState::Merged)
        {
            ended(&mut said, PullRequestState::Merged);
            return Ok(said);
        }
        if was_watching {
            if let Some(until) = until {
                let until_merged = matches!(until, Until::Merged);
                thread
                    .change_watch(&host, &repository, number, |watch| watch.until_merged = until_merged)
                    .map_err(kept_not)?;
            }
            said["watching"] = json!(true);
            return Ok(said);
        }
        // A read that fails leaves the watch to read the pull request at the next look.
        let folder = PathBuf::from(thread.folder());
        let read = read(caller.daemon.git(), &folder, &target).await.ok();
        if let Some(read) = read.as_ref().filter(|read| read.state != PullRequestState::Open) {
            ended(&mut said, read.state);
            return Ok(said);
        }
        let checks = read.as_ref().and_then(|read| checks_state(&read.checks));
        let now = watch::now();
        let begun = watch::begin(
            before.as_ref().and_then(|link| link.watch.as_deref()),
            now,
            thread.latest_item(),
            matches!(until, Some(Until::Merged)),
            read.as_ref().map(|_| checks == Some("pending")),
        );
        let snapshot = read.as_ref().map(Read::snapshot);
        thread.begin_watch(agent_link(&target), begun.clone(), snapshot).map_err(kept_not)?;
        // The read is the watch's first, which T3 Code makes as the watch begins, so that checks finishing before
        // the next look are news.
        if let Some(read) = &read {
            let (watch, news) = watch::weigh(&begun, read, number, &target.url, now);
            thread.read_watches(vec![WatchRead {
                host: host.clone(),
                repository: repository.clone(),
                number,
                started: now,
                watch,
                snapshot: None,
                news,
            }]);
        }
        said["watching"] = json!(link(&thread).is_some_and(|link| link.watching().is_some()));
        if let Some(checks) = checks {
            said["checksState"] = json!(checks);
            if checks == "passing" {
                said["next"] = json!(CHECKS_ALREADY_PASSED);
            }
        }
        Ok(said)
    })
}

fn unwatch(caller: Caller, arguments_given: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let named: Named = arguments(arguments_given)?;
        let thread = named.thread(&caller)?;
        let target = target(&caller, &thread, &named).await?;
        let was = thread.change_watch(&target.host, &target.repository(), target.number, |watch| watch.ended = true);
        let mut said = identity(&target);
        said["watching"] = json!(false);
        said["wasWatching"] = json!(was.map_err(kept_not)?);
        Ok(said)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Agents;
    use crate::agent::{Agent, Given, Start, Turn, TurnFuture};
    use crate::daemon::Daemon;
    use crate::git::Git;
    use crate::git::tests::git;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::terminal::Terminals;
    use crate::test_agent::TestAgent;
    use crate::thread::Sent;
    use lithium_protocol::{ItemKind, SendId, ThreadEvent};
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    /// Stands in for `gh`, logging each call's arguments: GraphQL is answered with `pull.json` beside it, and a REST
    /// read with GitHub's head and the validator `"v1"`, or with GitHub's 304 where that validator is sent.
    const GH: &str = r#"#!/bin/sh
echo "$*" >> "$0.log"
case "$1 $2" in
  'api graphql') cat "$(dirname "$0")/pull.json";;
  'api --hostname') case "$*" in
      *'If-None-Match: "v1"'*) printf 'HTTP/2.0 304 Not Modified\r\n\r\n'; exit 1;;
    esac
    printf 'HTTP/2.0 200 OK\r\nEtag: "v1"\r\n\r\n{"head":{"sha":"abc1234"}}';;
  *) exit 1;;
esac
"#;

    const URL: &str = "https://github.com/owner/repo/pull/7";

    /// The pull request as GitHub's GraphQL tells of it, in the state `state`, its one check `build` as `check`, and
    /// its reviews `reviews`.
    fn pull(state: &str, check: Value, reviews: Value) -> String {
        let pull = json!({
            "state": state, "title": "Add the greeting", "isDraft": false, "headRefName": "work",
            "baseRefName": "main", "headRefOid": "abc1234", "mergeable": "MERGEABLE", "author": {"login": "me"},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"nodes": [check]}}}}]},
            "comments": {"nodes": []}, "reviews": {"nodes": reviews}, "reviewThreads": {"nodes": []},
        });
        json!({"data": {"viewer": {"login": "me"}, "repository": {"pullRequest": pull}}}).to_string()
    }

    fn running() -> Value {
        json!({"__typename": "CheckRun", "name": "build", "status": "IN_PROGRESS"})
    }

    /// A daemon of `agents` whose `gh` is [`GH`], in a folder of `directory`, with a thread whose agent has called
    /// [`WATCH`] on the pull request at [`URL`], open with its check running; and the folder of the stand-in.
    async fn watching(directory: &TestDirectory, agents: Agents) -> (Arc<Daemon>, Arc<Thread>, Value, PathBuf) {
        let root = directory.beside("watch");
        let (folder, bin) = (root.join("folder"), root.join("bin"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        git(&folder, &["init", "--quiet"]);
        std::fs::write(bin.join("gh"), GH).unwrap();
        std::fs::set_permissions(bin.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(bin.join("pull.json"), pull("OPEN", running(), json!([]))).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let runs = Git::with_settings("/dev/null").given(&[("PATH", OsStr::new(&path))]);
        let store = Store::open(&directory.0).unwrap();
        let daemon = Arc::new(Daemon::open(store, agents, runs, Terminals::with_shell(["/bin/false"])).unwrap());
        let thread = daemon.start(SendId::new().unwrap(), None, folder.to_str().unwrap(), None, None).await.unwrap();
        let caller = Caller { daemon: daemon.clone(), thread: thread.id() };
        let Value::Object(arguments) = json!({"url": URL}) else { unreachable!() };
        let said = (WATCH.call)(caller, arguments).await.map_err(|failure| failure.message).unwrap();
        (daemon, thread, said, bin)
    }

    fn summaries(thread: &Thread) -> Vec<String> {
        let (snapshot, _) = thread.subscribe().unwrap();
        snapshot.watch_wakes.iter().map(|wake| wake.summary.clone()).collect()
    }

    /// A watched pull request wakes its thread's agent once with what changed since the watch began, the failure of a
    /// check that was running then and a review by someone else, and an unchanged one, which GitHub answers with 304
    /// alone, is not read again and wakes nothing more.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_watched_pull_request_wakes_its_thread_once_for_each_change() {
        let directory = TestDirectory::new();
        let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
        let (daemon, thread, said, bin) = watching(&directory, agents).await;
        let reads = || std::fs::read_to_string(bin.join("gh.log")).unwrap().matches("api graphql").count();

        let failed = json!({"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "FAILURE"});
        let review = json!({
            "id": "r1", "body": "Please rename this.", "submittedAt": "2099-01-01T00:00:00Z", "state": "CHANGES_REQUESTED",
            "author": {"login": "reviewer"},
        });
        std::fs::write(bin.join("pull.json"), pull("OPEN", failed, json!([review]))).unwrap();
        let mut memory = watch::Memory::default();
        watch::look(&daemon, &mut memory, watch::now()).await;
        watch::look(&daemon, &mut memory, watch::now()).await;

        assert_eq!((&said["watching"], &said["checksState"]), (&json!(true), &json!("pending")), "{said}");
        assert_eq!(summaries(&thread), ["#7: checks failed, new comments"]);
        let (snapshot, _) = thread.subscribe().unwrap();
        // The wake waits, or has been given to the agent, which makes it an item.
        let waiting = snapshot.waiting.iter().map(|message| (message.id, message.text.as_str()));
        let items = snapshot.items.iter().map(|item| (item.id, item.text.as_str()));
        let text: String = waiting.chain(items).filter(|(id, _)| snapshot.is_wake(*id)).map(|(_, text)| text).collect();
        assert!(text.contains("  - build") && text.contains("reviewer: \"Please rename this.\""), "{text}");
        assert_eq!(reads(), 2, "the start read and the first look's alone");
    }

    /// An agent that runs `gh pr merge` on the pull request watched, which leaves it open, as on a base with a merge
    /// queue.
    struct Merging;

    impl Agent for Merging {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                turn.handing_over()?;
                let call = turn.start_item(ItemKind::ToolCall, "Bash");
                turn.give_input(&call, Given::Command("gh pr merge 7 --squash".to_owned())).await;
                turn.complete(call);
                Ok(())
            })
        }
    }

    /// The agent's `gh pr merge` that a read after it finds left the pull request open, as one queued or left to merge
    /// later, did not merge it: the merge that comes later wakes the thread.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_merge_the_agent_only_queued_wakes_its_thread_when_it_merges() {
        let directory = TestDirectory::new();
        let agents = Agents::new().register("merging", |_, _| Box::new(Merging));
        let (daemon, thread, _, bin) = watching(&directory, agents).await;
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send(Sent::typed("Merge it.")).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
        let mut memory = watch::Memory::default();
        watch::look(&daemon, &mut memory, watch::now()).await;

        std::fs::write(bin.join("pull.json"), pull("MERGED", running(), json!([]))).unwrap();
        // The stand-in answers every probe with 304, so only the long refresh reads it again.
        watch::look(&daemon, &mut memory, watch::now() + 60 * 60_000).await;

        assert_eq!(summaries(&thread), ["#7: merged, stopped watching"]);
    }
}
