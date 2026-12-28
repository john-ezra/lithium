//! A child thread is offered neither tool: its parent owns the pull request.

use super::Caller;
use super::links::{LinkArguments, for_link, kept_not, target, target_input};
use super::mcp::{Access, CallFuture, Failure, Tool};
use super::pull_requests::{arguments, identity, invalid};
use crate::pull_requests::{self as acting, NotWatched};
use lithium_protocol::PullRequestState;
use serde::Deserialize;
use serde_json::{Map, Value, json};

pub(super) const WATCH: Tool = Tool {
    name: "watch_pull_request",
    title: "Watch pull request",
    description: "Watches an open pull request for this thread, linking it if it is not. Lithium wakes you when \
                  checks fail, when required checks pass, on new comments or reviews, on conflicts, and once on merge \
                  or close, unless you merged it yourself or closed it with `gh`. Handle old comments first: only new \
                  ones wake you. After this call, end your turn. The watch stays on, so do not call this again on a \
                  wake. A wake is no decision to merge: check that the pull request is ready yourself.",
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

const FROM_CHILD: &str = "This thread is a subagent, so it cannot watch pull requests. Its parent thread owns the pull \
                          request: finish your task and report back instead.";

const CHECKS_ALREADY_PASSED: &str = "Checks already pass on this head, so no wake will come for them. Act on that \
                                     now; the watch still wakes you on later changes.";

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Until {
    Checks,
    Merged,
}

fn watch(caller: Caller, mut arguments_given: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let until = arguments_given.remove("until").map(serde_json::from_value::<Until>).transpose();
        let until = until.map_err(|_| invalid("Pass until as \"checks\" or \"merged\"."))?;
        let named: LinkArguments = arguments(arguments_given)?;
        let thread = named.thread(&caller)?;
        let target = for_link(&caller, &thread, &named).await?;
        let until_merged = until.map(|until| matches!(until, Until::Merged));
        let watched = acting::watch(&caller.daemon, &thread, &target, until_merged).await.map_err(refused)?;
        let mut said = identity(&target);
        said["wasWatching"] = json!(watched.was_watching);
        said["watching"] = json!(watched.watching);
        if let Some(state) = watched.ended {
            let state = if state == PullRequestState::Merged { "merged" } else { "closed" };
            said["state"] = json!(state);
            said["next"] = json!(format!(
                "This PR is already {state}, so there is nothing to watch. Report that and end your turn."
            ));
        }
        if let Some(checks) = watched.checks {
            said["checksState"] = json!(checks);
            if checks == "passing" {
                said["next"] = json!(CHECKS_ALREADY_PASSED);
            }
        }
        Ok(said)
    })
}

fn unwatch(caller: Caller, arguments_given: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let named: LinkArguments = arguments(arguments_given)?;
        let thread = named.thread(&caller)?;
        let target = target(&caller, &thread, &named).await?;
        let was_watching = acting::unwatch(&thread, &target).map_err(kept_not)?;
        let mut said = identity(&target);
        said["watching"] = json!(false);
        said["wasWatching"] = json!(was_watching);
        Ok(said)
    })
}

fn refused(not: NotWatched) -> Failure {
    match not {
        NotWatched::FromChild => invalid(FROM_CHILD),
        NotWatched::NotKept(why) => kept_not(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Agents;
    use crate::agent::{Agent, ItemInput, Turn, TurnFuture, TurnStart};
    use crate::daemon::Daemon;
    use crate::git::Git;
    use crate::git::tests::git;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::terminal::Terminals;
    use crate::test_agent::TestAgent;
    use crate::thread::{Changes, SentMessage, Thread};
    use crate::watch;
    use lithium_protocol::{ItemKind, SendId, ThreadEvent};
    use std::ffi::OsStr;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Notify;

    const GH: &str = r#"#!/bin/sh
echo "$*" >> "$0.log"
case "$1 $2" in
  'api graphql') cat "$(dirname "$0")/pull.json";;
  'api --hostname') case "$*" in
      *'If-None-Match: "v1"'*) printf 'HTTP/2.0 304 Not Modified\r\n\r\n'; exit 1;;
    esac
    printf 'HTTP/2.0 200 OK\r\nEtag: "v1"\r\n\r\n{"head":{"sha":"abc1234"}}';;
  'pr view') if [ -e "$0.merged" ]; then state=MERGED; else state=OPEN; fi
    echo "{\"url\":\"https://github.com/owner/repo/pull/7\",\"state\":\"$state\",\"headRefOid\":\"abc1234\"}";;
  'pr merge') touch "$0.merged";;
  *) exit 1;;
esac
"#;

    const URL: &str = "https://github.com/owner/repo/pull/7";

    fn pull(state: &str, checks: &[Value], reviews: Value) -> String {
        let pull = json!({
            "state": state, "title": "Add the greeting", "isDraft": false, "headRefName": "work",
            "baseRefName": "main", "headRefOid": "abc1234", "mergeable": "MERGEABLE", "author": {"login": "me"},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"nodes": checks}}}}]},
            "comments": {"nodes": []}, "reviews": {"nodes": reviews}, "reviewThreads": {"nodes": []},
        });
        json!({"data": {"viewer": {"login": "me"}, "repository": {"pullRequest": pull}}}).to_string()
    }

    fn running() -> Value {
        json!({"__typename": "CheckRun", "name": "build", "status": "IN_PROGRESS"})
    }

    async fn watching(directory: &TestDirectory, agents: Agents) -> (Arc<Daemon>, Arc<Thread>, Value, PathBuf) {
        let root = directory.beside("watch");
        let (folder, bin) = (root.join("folder"), root.join("bin"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        git(&folder, &["init", "--quiet"]);
        git(&folder, &["remote", "add", "origin", "git@github.com:owner/repo.git"]);
        lithium_testing::program(&bin, "gh", GH);
        std::fs::write(bin.join("pull.json"), pull("OPEN", &[running()], json!([]))).unwrap();
        let path = lithium_testing::path_with(&bin);
        let runs = Git::with_settings("/dev/null").with_variables(&[("PATH", OsStr::new(&path))]);
        let store = Store::open(&directory.0).unwrap();
        let daemon = Arc::new(Daemon::open(store, agents, runs, Terminals::with_shell(["/bin/false"])).unwrap());
        let thread = daemon.start(SendId::new().unwrap(), None, folder.to_str().unwrap(), None, None).await.unwrap();
        let caller = Caller { daemon: daemon.clone(), thread: thread.id() };
        let Value::Object(arguments) = json!({"url": URL}) else { unreachable!() };
        let said = (WATCH.call)(caller, arguments).await.map_err(|failure| failure.message).unwrap();
        (daemon, thread, said, bin)
    }

    async fn turn_ends(events: &mut Changes) {
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
    }

    fn quick() -> Agents {
        Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO)))
    }

    fn summaries(thread: &Thread) -> Vec<String> {
        let (snapshot, _) = thread.subscribe().unwrap();
        snapshot.watch_wakes.iter().map(|wake| wake.summary.clone()).collect()
    }

    #[tokio::test]
    async fn an_unrelated_host_cannot_be_watched_or_linked_for_polling() {
        let directory = TestDirectory::new();
        let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
        let (daemon, thread, _, bin) = watching(&directory, agents).await;
        let caller = Caller { daemon, thread: thread.id() };
        let url = "https://other.example/owner/repo/pull/8";
        let _ = (WATCH.call)(caller.clone(), json!({"url": url}).as_object().unwrap().clone()).await;
        let many = json!({"urls": [URL, url]});
        let _ = (super::super::links::LINK_MANY.call)(caller, many.as_object().unwrap().clone()).await;

        let calls = std::fs::read_to_string(bin.join("gh.log")).unwrap();
        assert!(!calls.lines().any(|line| line.starts_with("api ") && line.contains("other.example")), "{calls}");
        assert_eq!(thread.pull_requests().links().len(), 1);
    }

    #[tokio::test]
    async fn a_restricted_thread_cannot_stop_a_broader_threads_watch() {
        let directory = TestDirectory::new();
        let agents =
            Agents::new().register_choosing("test", |_, _| Box::new(TestAgent::default()), TestAgent::lister());
        let (daemon, thread, _, _) = watching(&directory, agents).await;
        let other = daemon.start(SendId::new().unwrap(), None, &thread.folder(), None, None).await.unwrap();
        other.select(lithium_protocol::Selection { plan: true, ..Default::default() });
        let caller = Caller { daemon, thread: other.id() };
        let args = json!({"url": URL, "threadId": thread.id().0});
        let result = (UNWATCH.call)(caller, args.as_object().unwrap().clone()).await;

        assert!(thread.pull_requests().links()[0].watching().is_some());
        assert_eq!(result.err().map(|error| error.code), Some("interaction_mode_escalation_denied"));
    }

    // The runtime ends before the folder goes, so that no task still holds a file in it, which Windows keeps until
    // it is closed.
    #[test]
    fn a_watched_pull_request_wakes_its_thread_once_for_each_change() {
        let directory = TestDirectory::new();
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (daemon, thread, said, bin) = watching(&directory, quick()).await;
            let (_, mut events) = thread.subscribe().unwrap();
            let reads = || std::fs::read_to_string(bin.join("gh.log")).unwrap().matches("api graphql").count();

            let failed = json!({"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "FAILURE"});
            let review = json!({
                "id": "r1", "body": "Please rename this.", "submittedAt": "2099-01-01T00:00:00Z", "state": "CHANGES_REQUESTED",
                "author": {"login": "reviewer"},
            });
            std::fs::write(bin.join("pull.json"), pull("OPEN", &[failed], json!([review]))).unwrap();
            let mut memory = watch::Memory::default();
            watch::look(&daemon, &mut memory, watch::Scope::All, watch::now()).await;
            turn_ends(&mut events).await;
            watch::look(&daemon, &mut memory, watch::Scope::All, watch::now()).await;

            assert_eq!((&said["watching"], &said["checksState"]), (&json!(true), &json!("pending")), "{said}");
            assert_eq!(summaries(&thread), ["#7: checks failed, new comments"]);
            let (snapshot, _) = thread.subscribe().unwrap();
            // The wake waits, or has been given to the agent, which makes it an item.
            let waiting = snapshot.waiting.iter().map(|message| (message.id, message.text.as_str()));
            let items = snapshot.items.iter().map(|item| (item.id, item.text.as_str()));
            let text: String = waiting.chain(items).filter(|(id, _)| snapshot.is_wake(*id)).map(|(_, text)| text).collect();
            assert!(text.contains("reviewer") && !text.contains("Please rename this."), "{text}");
            assert_eq!(reads(), 2, "the start read and the first look's alone");
        });
    }

    #[test]
    fn the_last_check_to_finish_wakes_the_thread_though_an_optional_one_failed() {
        let directory = TestDirectory::new();
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (daemon, thread, _, bin) = watching(&directory, quick()).await;
            let (_, mut events) = thread.subscribe().unwrap();
            let done = |name: &str, conclusion: &str| {
                let required = name == "check";
                json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": conclusion, "isRequired": required})
            };
            let (check, build) = (done("check", "SUCCESS"), done("build", "SUCCESS"));
            let (failed, passed) = (done("optional", "FAILURE"), done("optional", "SUCCESS"));
            let mut memory = watch::Memory::default();
            let mut now = watch::now();
            let reads = [[&check, &failed, &running()], [&check, &failed, &build], [&check, &passed, &build]];
            for checks in reads.map(|read| read.map(Value::clone)) {
                std::fs::write(bin.join("pull.json"), pull("OPEN", &checks, json!([]))).unwrap();
                // The stand-in answers every probe with 304, so only the long refresh reads it again.
                now += 60 * 60_000;
                watch::look(&daemon, &mut memory, watch::Scope::All, now).await;
                turn_ends(&mut events).await;
            }

            // The optional check ran again before the last read.
            let told = ["#7: checks failed, checks passed", "#7: checks finished", "#7: checks passed"];
            assert_eq!(summaries(&thread), told);
        });
    }

    /// Leaves the pull request open, as a base with a merge queue would.
    struct Merging;

    impl Agent for Merging {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                turn.handing_over()?;
                let call = turn.start_item(ItemKind::ToolCall, "Bash");
                turn.give_input(&call, ItemInput::Command("gh pr merge 7 --squash".to_owned())).await;
                turn.complete(call);
                Ok(())
            })
        }
    }

    #[test]
    fn a_merge_the_agent_only_queued_wakes_its_thread_when_it_merges() {
        let directory = TestDirectory::new();
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let agents = Agents::new().register("merging", |_, _| Box::new(Merging));
            let (daemon, thread, _, bin) = watching(&directory, agents).await;
            let (_, mut events) = thread.subscribe().unwrap();
            thread.send(SentMessage::typed("Merge it.")).unwrap();
            turn_ends(&mut events).await;
            let mut memory = watch::Memory::default();
            watch::look(&daemon, &mut memory, watch::Scope::All, watch::now()).await;

            std::fs::write(bin.join("pull.json"), pull("MERGED", &[running()], json!([]))).unwrap();
            // The stand-in answers every probe with 304, so only the long refresh reads it again.
            watch::look(&daemon, &mut memory, watch::Scope::All, watch::now() + 60 * 60_000).await;

            assert_eq!(summaries(&thread), ["#7: merged, stopped watching"]);
        });
    }

    #[test]
    fn a_merge_the_agent_made_with_the_tool_wakes_nothing() {
        let directory = TestDirectory::new();
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
            let (daemon, thread, _, bin) = watching(&directory, agents).await;
            let caller = Caller { daemon: daemon.clone(), thread: thread.id() };
            let asked = json!({"number": 7, "repository": "owner/repo", "expectedHeadSha": "abc1234"});
            let merged = (super::super::pull_requests::MERGE.call)(caller, asked.as_object().unwrap().clone()).await;
            assert_eq!(merged.map_err(|failure| failure.message).unwrap()["state"], "merged");

            std::fs::write(bin.join("pull.json"), pull("MERGED", &[running()], json!([]))).unwrap();
            watch::look(&daemon, &mut watch::Memory::default(), watch::Scope::All, watch::now()).await;

            assert_eq!(summaries(&thread), [""; 0]);
        });
    }

    /// Its turn lasts until it is told to end it.
    struct Working(Arc<Notify>);

    impl Agent for Working {
        fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                turn.handing_over()?;
                let reply = turn.start_item(ItemKind::AssistantText, "Working.");
                self.0.notified().await;
                turn.complete(reply);
                Ok(())
            })
        }
    }

    #[test]
    fn what_changes_during_a_turn_is_told_once_it_ends_as_it_then_stands() {
        let directory = TestDirectory::new();
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let ending = Arc::new(Notify::new());
            let working = ending.clone();
            let agents = Agents::new().register("working", move |_, _| Box::new(Working(working.clone())));
            let (daemon, thread, _, bin) = watching(&directory, agents).await;
            let mut memory = watch::Memory::default();
            let began = watch::now();
            watch::look(&daemon, &mut memory, watch::Scope::All, began).await;
            let (_, mut events) = thread.subscribe().unwrap();
            thread.send(SentMessage::typed("Carry on.")).unwrap();
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnStarted { .. }) {}

            let done = |conclusion: &str| {
                json!({"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": conclusion})
            };
            for (hours, conclusion) in [(1, "FAILURE"), (2, "SUCCESS")] {
                std::fs::write(bin.join("pull.json"), pull("OPEN", &[done(conclusion)], json!([]))).unwrap();
                // The stand-in answers every probe with 304, so only the long refresh would read it again.
                watch::look(&daemon, &mut memory, watch::Scope::All, began + hours * 60 * 60_000).await;
            }
            ending.notify_one();
            turn_ends(&mut events).await;
            // With neither a refresh due nor a change GitHub tells of, only the news owed asks for this read.
            watch::look(&daemon, &mut memory, watch::Scope::Owed, began).await;

            assert_eq!(summaries(&thread), ["#7: checks passed"]);
        });
    }

    #[test]
    fn multiple_watched_pull_requests_on_one_thread_combine_into_one_wake() {
        let directory = TestDirectory::new();
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (daemon, thread, _, bin) = watching(&directory, quick()).await;
            let caller = Caller { daemon: daemon.clone(), thread: thread.id() };
            let second = json!({"url": "https://github.com/owner/repo/pull/8"});
            (WATCH.call)(caller, second.as_object().unwrap().clone()).await.map_err(|failure| failure.message).unwrap();
            let (_, mut events) = thread.subscribe().unwrap();

            let failed =
                json!({"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "FAILURE"});
            std::fs::write(bin.join("pull.json"), pull("OPEN", &[failed], json!([]))).unwrap();
            let mut memory = watch::Memory::default();
            let now = watch::now();
            watch::look(&daemon, &mut memory, watch::Scope::All, now).await;
            turn_ends(&mut events).await;

            assert_eq!(summaries(&thread), ["#7: checks failed; #8: checks failed"]);

            let before = std::fs::read_to_string(bin.join("gh.log")).unwrap();
            watch::look(&daemon, &mut memory, watch::Scope::Owed, now).await;
            assert_eq!(std::fs::read_to_string(bin.join("gh.log")).unwrap(), before);

            watch::look(&daemon, &mut memory, watch::Scope::All, now).await;
            let after = std::fs::read_to_string(bin.join("gh.log")).unwrap();
            assert_eq!(after.matches("api graphql").count(), before.matches("api graphql").count());
        });
    }
}
