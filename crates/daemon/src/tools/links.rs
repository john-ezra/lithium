//! A link's making waits for nothing of GitHub: [`crate::sync`] reads a newly linked pull request once it is linked.

use super::Caller;
use super::mcp::{Access, CallFuture, Failure, Tool};
use super::pull_requests::{CHILD_REPORT, arguments, identity, invalid};
use crate::github::{Target, remote_host};
use crate::pull_requests::agent_link;
use crate::thread::Thread;
use lithium_protocol::{LinkSource, PullRequestLink, PullRequestState, ThreadId};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

const PAGE: usize = 50;

pub(super) const LINK: Tool = Tool {
    name: "link_pull_request",
    title: "Link pull request to thread",
    description: "Keeps a pull request with a thread, this one unless `threadId` names another, by its `url`, or by \
                  `repository` and `number`. Linking one already linked changes nothing.",
    input: target_input,
    access: Access::Acts,
    open_world: false,
    call: link,
};

pub(super) const LINK_MANY: Tool = Tool {
    name: "link_pull_requests",
    title: "Link pull requests to thread",
    description: "Keeps several pull requests with a thread, this one unless `threadId` names another, by their `urls`. \
                  Use it instead of one `link_pull_request` per pull request. Invalid or unauthorized addresses come \
                  back in `invalidUrls`.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": thread_schema(),
                "urls": {"type": "array", "items": {"type": "string", "minLength": 1}, "minItems": 1},
            },
            "required": ["urls"],
            "additionalProperties": false,
        })
    },
    access: Access::Acts,
    open_world: false,
    call: link_many,
};

pub(super) const UNLINK: Tool = Tool {
    name: "unlink_pull_request",
    title: "Unlink pull request from thread",
    description: "Takes a pull request's link away from a thread. One that was not linked comes back with `wasLinked` \
                  false.",
    input: target_input,
    access: Access::Acts,
    open_world: false,
    call: unlink,
};

pub(super) const UNLINK_MANY: Tool = Tool {
    name: "unlink_pull_requests",
    title: "Unlink pull requests by state",
    description: "Takes away a thread's links to the pull requests last read in one of `states`. Use it instead of one \
                  `unlink_pull_request` per pull request. Those never read stay linked.",
    input: || {
        json!({
            "type": "object",
            "properties": {"threadId": thread_schema(), "states": states_schema(1)},
            "required": ["states"],
            "additionalProperties": false,
        })
    },
    access: Access::Acts,
    open_world: false,
    call: unlink_many,
};

pub(super) const LIST: Tool = Tool {
    name: "list_thread_pull_requests",
    title: "List thread pull requests",
    description: "Lists the pull requests linked to a thread, in the order they were linked, as each was last read, \
                  and whether the thread watches it. It is no check that work is done.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": thread_schema(),
                "states": states_schema(0),
                "cursor": {"type": "string", "description": "A `nextCursor` from the last listing."},
            },
            "additionalProperties": false,
        })
    },
    access: Access::Reads,
    open_world: false,
    call: list,
};

fn thread_schema() -> Value {
    json!({"type": "integer", "minimum": 0, "description": "The thread. Defaults to this one."})
}

fn states_schema(fewest: usize) -> Value {
    json!({"type": "array", "items": {"type": "string", "enum": ["open", "closed", "merged"]}, "minItems": fewest})
}

pub(super) fn target_input() -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": {
            "url": {"type": "string", "minLength": 1},
            "repository": {"type": "string", "minLength": 1, "description": "As `owner/name`, with `number`, when \
                there is no `url`."},
            "number": {"type": "integer", "minimum": 1, "description": "With `repository`, when there is no `url`."},
            "host": {"type": "string", "minLength": 1, "description": "Defaults to the host of this thread's \
                repository."},
        },
        "additionalProperties": false,
    });
    schema["properties"]["threadId"] = thread_schema();
    schema
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct LinkArguments {
    thread_id: Option<u64>,
    url: Option<String>,
    repository: Option<String>,
    number: Option<u64>,
    host: Option<String>,
}

impl LinkArguments {
    pub(super) fn thread(&self, caller: &Caller) -> Result<Arc<Thread>, Failure> {
        caller.acting_on(self.thread_id.map_or(caller.thread, ThreadId))
    }
}

pub(super) async fn target(caller: &Caller, thread: &Thread, named: &LinkArguments) -> Result<Target, Failure> {
    if let Some(url) = &named.url {
        return Target::link(url)
            .ok_or_else(|| invalid("This is not a recognised pull request URL. Pass repository and number instead."));
    }
    let (Some(repository), Some(number)) = (&named.repository, named.number) else {
        return Err(invalid("Pass either url, or both repository and number."));
    };
    let host = match &named.host {
        Some(host) => host.clone(),
        None => remote_host(caller.daemon.git(), Path::new(&thread.folder()))
            .await
            .ok_or_else(|| invalid("This thread's project has no recognised remote. Pass host or url."))?,
    };
    Target::of(&host, repository, number).ok_or_else(|| invalid("Pass repository as owner/repo, without the host."))
}

pub(super) async fn for_link(caller: &Caller, thread: &Thread, named: &LinkArguments) -> Result<Target, Failure> {
    let target = target(caller, thread, named).await?;
    if !target.allowed(caller.daemon.git(), Path::new(&thread.folder())).await {
        return Err(invalid("Use this thread's remote host or a host where GitHub CLI is signed in."));
    }
    Ok(target)
}

/// A child thread's link asks for its report, since its parent learns of the pull request from that.
fn next_for(thread: &Thread, said: &mut Value) {
    if thread.delegated_from().is_some() {
        said["next"] = json!(CHILD_REPORT);
    }
}

fn link(caller: Caller, arguments_given: serde_json::Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let named: LinkArguments = arguments(arguments_given)?;
        let thread = named.thread(&caller)?;
        let target = for_link(&caller, &thread, &named).await?;
        let already = thread.pull_requests().link(agent_link(&target)).map_err(kept_not)?;
        let mut said = identity(&target);
        said["alreadyLinked"] = json!(already);
        next_for(&thread, &mut said);
        Ok(said)
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Many {
    thread_id: Option<u64>,
    urls: Vec<String>,
}

fn link_many(caller: Caller, arguments_given: serde_json::Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let many: Many = arguments(arguments_given)?;
        let thread = caller.acting_on(many.thread_id.map_or(caller.thread, ThreadId))?;
        let (mut targets, mut invalid_urls): (Vec<Target>, Vec<String>) = (Vec::new(), Vec::new());
        let mut hosts = std::collections::HashMap::new();
        let folder = thread.folder();
        for url in many.urls {
            let Some(target) = Target::link(&url) else {
                invalid_urls.push(url);
                continue;
            };
            let allowed = match hosts.get(&target.host) {
                Some(allowed) => *allowed,
                None => {
                    let allowed = target.allowed(caller.daemon.git(), Path::new(&folder)).await;
                    hosts.insert(target.host.clone(), allowed);
                    allowed
                }
            };
            if !allowed {
                invalid_urls.push(url);
            } else if !targets.iter().any(|seen| same(seen, &target)) {
                targets.push(target);
            }
        }
        let (mut linked, mut already) = (Vec::new(), Vec::new());
        for target in &targets {
            match thread.pull_requests().link(agent_link(target)).map_err(kept_not)? {
                true => already.push(target),
                false => linked.push(target),
            }
        }
        let mut said = json!({
            "linked": by_repository(&linked),
            "alreadyLinked": by_repository(&already),
            "linkedCount": targets.len(),
        });
        if !invalid_urls.is_empty() {
            said["invalidUrls"] = json!(invalid_urls);
        }
        next_for(&thread, &mut said);
        Ok(said)
    })
}

fn same(one: &Target, other: &Target) -> bool {
    (&one.host, &one.owner, &one.name, one.number) == (&other.host, &other.owner, &other.name, other.number)
}

fn by_repository(targets: &[&Target]) -> Vec<Value> {
    let mut groups: Vec<(String, String, Vec<u64>)> = Vec::new();
    for target in targets {
        let repository = target.repository();
        match groups.iter_mut().find(|(host, held, _)| *host == target.host && *held == repository) {
            Some((.., numbers)) => numbers.push(target.number),
            None => groups.push((target.host.clone(), repository, vec![target.number])),
        }
    }
    let group = |(host, repository, numbers)| json!({"host": host, "repository": repository, "numbers": numbers});
    groups.into_iter().map(group).collect()
}

fn unlink(caller: Caller, arguments_given: serde_json::Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let named: LinkArguments = arguments(arguments_given)?;
        let thread = named.thread(&caller)?;
        let target = target(&caller, &thread, &named).await?;
        let was = thread.pull_requests().unlink(&target.host, &target.repository(), target.number).map_err(kept_not)?;
        Ok(json!({"host": target.host, "repository": target.repository(), "number": target.number, "wasLinked": was}))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ByState {
    thread_id: Option<u64>,
    states: Vec<PullRequestState>,
}

fn unlink_many(caller: Caller, arguments_given: serde_json::Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let by_state: ByState = arguments(arguments_given)?;
        let thread = caller.acting_on(by_state.thread_id.map_or(caller.thread, ThreadId))?;
        let links = thread.pull_requests().links();
        let matching: Vec<(&PullRequestLink, PullRequestState)> = (links.iter())
            .filter_map(|link| Some((link, link.snapshot.as_ref()?.state)))
            .filter(|(_, state)| by_state.states.contains(state))
            .collect();
        let mut groups: Vec<(&str, &str, PullRequestState, Vec<u64>)> = Vec::new();
        for (link, state) in &matching {
            thread.pull_requests().unlink(&link.host, &link.repository, link.number).map_err(kept_not)?;
            let (host, repository) = (link.host.as_str(), link.repository.as_str());
            match groups.iter_mut().find(|group| (group.0, group.1, group.2) == (host, repository, *state)) {
                Some(group) => group.3.push(link.number),
                None => groups.push((host, repository, *state, vec![link.number])),
            }
        }
        let unlinked: Vec<Value> = (groups.into_iter())
            .map(|(host, repository, state, numbers)| {
                json!({"host": host, "repository": repository, "state": state, "numbers": numbers})
            })
            .collect();
        Ok(json!({
            "unlinked": unlinked,
            "unlinkedCount": matching.len(),
            "remaining": links.len() - matching.len(),
        }))
    })
}

pub(super) fn kept_not(why: &str) -> Failure {
    Failure { code: "internal_error", message: why.to_owned() }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListArguments {
    thread_id: Option<u64>,
    states: Option<Vec<PullRequestState>>,
    cursor: Option<String>,
}

fn list(caller: Caller, arguments_given: serde_json::Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let listing: ListArguments = arguments(arguments_given)?;
        let thread = caller.thread(listing.thread_id.map_or(caller.thread, ThreadId))?;
        let from = match &listing.cursor {
            Some(cursor) => cursor
                .parse::<usize>()
                .map_err(|_| invalid("This cursor is not from this tool. Pass a nextCursor from its last result."))?,
            None => 0,
        };
        let state = |link: &PullRequestLink| link.snapshot.as_ref().map_or(PullRequestState::Open, |read| read.state);
        let linked: Vec<PullRequestLink> = (thread.pull_requests().links().into_iter())
            .filter(|link| listing.states.as_ref().is_none_or(|states| states.contains(&state(link))))
            .collect();
        let page: Vec<Value> = linked.iter().skip(from).take(PAGE).map(entry).collect();
        let next = (linked.len() > from + PAGE).then(|| (from + PAGE).to_string());
        Ok(json!({"pullRequests": page, "chains": [], "nextCursor": next}))
    })
}

fn entry(link: &PullRequestLink) -> Value {
    let source = match link.source {
        LinkSource::Created => "created",
        LinkSource::Agent => "agent",
        LinkSource::Branch => "branch",
    };
    let read = link.snapshot.as_ref();
    json!({
        "host": link.host,
        "repository": link.repository,
        "number": link.number,
        "url": link.url,
        "source": source,
        "watching": link.watching().is_some(),
        "state": read.map(|read| read.state),
        "title": read.map(|read| &read.title),
        "headBranch": read.map(|read| &read.head_branch),
        "baseBranch": read.map(|read| &read.base_branch),
        "isDraft": read.map(|read| read.is_draft),
        "stack": null,
    })
}
