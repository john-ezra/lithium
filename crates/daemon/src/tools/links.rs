//! `link_pull_request`, `link_pull_requests`, `unlink_pull_request`, `unlink_pull_requests`, and
//! `list_thread_pull_requests`: an agent keeps a pull request with a thread, or several, takes one away, or those last
//! read in some state, and lists those a thread holds, as T3 Code's agents do. A link's making waits for nothing of
//! GitHub: the pull request newly linked is read once it is, as T3 Code reads a link once it is made, so that the link
//! says how the pull request stands.

use super::Caller;
use super::mcp::{Access, Calling, Failure, NOT_ACTIVE, Tool};
use super::pull_requests::{CHILD_REPORT, arguments, identity, invalid, reread};
use crate::github::Target;
use crate::thread::Thread;
use nullcode_protocol::{LinkSource, PullRequestLink, PullRequestState, ThreadId};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

/// How many of a thread's pull requests one listing gives.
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
                  Use it instead of one `link_pull_request` per pull request. Addresses that are not pull requests \
                  come back in `invalidUrls`.",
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

/// The schema of a thread's id, which defaults to the caller's.
fn thread_schema() -> Value {
    json!({"type": "integer", "minimum": 0, "description": "The thread. Defaults to this one."})
}

/// The schema of a list of pull request states, of at least `fewest`.
fn states_schema(fewest: usize) -> Value {
    json!({"type": "array", "items": {"type": "string", "enum": ["open", "closed", "merged"]}, "minItems": fewest})
}

/// The schema of what names a pull request to link: its address, or its repository and number, with its host.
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

/// What names a pull request, and the thread it is of.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Named {
    thread_id: Option<u64>,
    url: Option<String>,
    repository: Option<String>,
    number: Option<u64>,
    host: Option<String>,
}

impl Named {
    /// The thread named, or the caller's.
    pub(super) fn thread(&self, caller: &Caller) -> Result<Arc<Thread>, Failure> {
        thread_of(caller, self.thread_id)
    }
}

/// The thread `id` names, or the caller's.
fn thread_of(caller: &Caller, id: Option<u64>) -> Result<Arc<Thread>, Failure> {
    let id = id.map_or(caller.thread, ThreadId);
    caller.daemon.thread(id).ok_or_else(|| match id == caller.thread {
        true => Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() },
        false => Failure { code: "thread_not_found", message: format!("Null Code has no thread {}.", id.0) },
    })
}

/// The pull request `named` names, as T3 Code finds one: by its address, or by its repository and number on the host
/// given, or else on the host of the repository of the thread's folder.
pub(super) async fn target(caller: &Caller, thread: &Thread, named: &Named) -> Result<Target, Failure> {
    if let Some(url) = &named.url {
        return Target::parse(url)
            .ok_or_else(|| invalid("This is not a recognised pull request URL. Pass repository and number instead."));
    }
    let (Some(repository), Some(number)) = (&named.repository, named.number) else {
        return Err(invalid("Pass either url, or both repository and number."));
    };
    let host = match &named.host {
        Some(host) => host.clone(),
        None => remote_host(caller, Path::new(&thread.folder()))
            .await
            .ok_or_else(|| invalid("This thread's project has no recognised remote. Pass host or url."))?,
    };
    Target::of(&host, repository, number).ok_or_else(|| invalid("Pass repository as owner/repo, without the host."))
}

/// The host of the primary remote of the repository `folder` is in, if it has one Null Code can read.
async fn remote_host(caller: &Caller, folder: &Path) -> Option<String> {
    let git = caller.daemon.git();
    let remote = git.primary_remote(folder).await?;
    let url = git.setting(folder, &format!("remote.{remote}.url")).await?;
    let rest = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
    let rest = rest.rsplit_once('@').map_or(rest, |(_, rest)| rest);
    let host = rest.split([':', '/']).next()?.to_lowercase();
    (!host.is_empty() && host.contains('.')).then_some(host)
}

/// A child thread's link asks for its report, since its parent learns of the pull request from that.
fn next_for(thread: &Thread, said: &mut Value) {
    if thread.delegated_from().is_some() {
        said["next"] = json!(CHILD_REPORT);
    }
}

fn link(caller: Caller, arguments_given: serde_json::Map<String, Value>) -> Calling {
    Box::pin(async move {
        let named: Named = arguments(arguments_given)?;
        let thread = thread_of(&caller, named.thread_id)?;
        let target = target(&caller, &thread, &named).await?;
        let already = thread.link_pull_request(agent_link(&target)).map_err(kept_not)?;
        let mut said = identity(&target);
        said["alreadyLinked"] = json!(already);
        next_for(&thread, &mut said);
        if !already {
            read_linked(caller, &thread, vec![target]);
        }
        Ok(said)
    })
}

/// Reads each of `targets`, pull requests just linked to `thread`, without the call that linked them waiting on it.
fn read_linked(caller: Caller, thread: &Thread, targets: Vec<Target>) {
    let folder = thread.folder();
    tokio::spawn(async move {
        for target in &targets {
            reread(&caller, Path::new(&folder), target).await;
        }
    });
}

/// The link an agent makes to `target`.
pub(super) fn agent_link(target: &Target) -> PullRequestLink {
    PullRequestLink {
        host: target.host.clone(),
        repository: target.repository(),
        number: target.number,
        url: target.url.clone(),
        source: LinkSource::Agent,
        snapshot: None,
        watch: None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Many {
    thread_id: Option<u64>,
    urls: Vec<String>,
}

fn link_many(caller: Caller, arguments_given: serde_json::Map<String, Value>) -> Calling {
    Box::pin(async move {
        let many: Many = arguments(arguments_given)?;
        let thread = thread_of(&caller, many.thread_id)?;
        let (mut targets, mut invalid_urls): (Vec<Target>, Vec<String>) = (Vec::new(), Vec::new());
        for url in many.urls {
            match Target::parse(&url) {
                None => invalid_urls.push(url),
                Some(target) if !targets.iter().any(|seen| same(seen, &target)) => targets.push(target),
                Some(_) => {}
            }
        }
        let (mut linked, mut already) = (Vec::new(), Vec::new());
        for target in &targets {
            match thread.link_pull_request(agent_link(target)).map_err(kept_not)? {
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
        read_linked(caller, &thread, linked.into_iter().cloned().collect());
        Ok(said)
    })
}

/// Whether `one` and `other` name the same pull request.
fn same(one: &Target, other: &Target) -> bool {
    (&one.host, &one.owner, &one.name, one.number) == (&other.host, &other.owner, &other.name, other.number)
}

/// The numbers of `targets`, by their repository, in the order each repository first comes.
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

fn unlink(caller: Caller, arguments_given: serde_json::Map<String, Value>) -> Calling {
    Box::pin(async move {
        let named: Named = arguments(arguments_given)?;
        let thread = thread_of(&caller, named.thread_id)?;
        let target = target(&caller, &thread, &named).await?;
        let was = thread.unlink_pull_request(&target.host, &target.repository(), target.number).map_err(kept_not)?;
        Ok(json!({"host": target.host, "repository": target.repository(), "number": target.number, "wasLinked": was}))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ByState {
    thread_id: Option<u64>,
    states: Vec<PullRequestState>,
}

fn unlink_many(caller: Caller, arguments_given: serde_json::Map<String, Value>) -> Calling {
    Box::pin(async move {
        let by_state: ByState = arguments(arguments_given)?;
        let thread = thread_of(&caller, by_state.thread_id)?;
        let links = thread.pull_requests();
        let matching: Vec<(&PullRequestLink, PullRequestState)> = (links.iter())
            .filter_map(|link| Some((link, link.snapshot.as_ref()?.state)))
            .filter(|(_, state)| by_state.states.contains(state))
            .collect();
        let mut groups: Vec<(&str, &str, PullRequestState, Vec<u64>)> = Vec::new();
        for (link, state) in &matching {
            thread.unlink_pull_request(&link.host, &link.repository, link.number).map_err(kept_not)?;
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
struct Listing {
    thread_id: Option<u64>,
    states: Option<Vec<PullRequestState>>,
    cursor: Option<String>,
}

fn list(caller: Caller, arguments_given: serde_json::Map<String, Value>) -> Calling {
    Box::pin(async move {
        let listing: Listing = arguments(arguments_given)?;
        let thread = thread_of(&caller, listing.thread_id)?;
        let from = match &listing.cursor {
            Some(cursor) => cursor
                .parse::<usize>()
                .map_err(|_| invalid("This cursor is not from this tool. Pass a nextCursor from its last result."))?,
            None => 0,
        };
        // One never read is taken as open, as T3 Code takes one.
        let state = |link: &PullRequestLink| link.snapshot.as_ref().map_or(PullRequestState::Open, |read| read.state);
        let linked: Vec<PullRequestLink> = (thread.pull_requests().into_iter())
            .filter(|link| listing.states.as_ref().is_none_or(|states| states.contains(&state(link))))
            .collect();
        let page: Vec<Value> = linked.iter().skip(from).take(PAGE).map(entry).collect();
        let next = (linked.len() > from + PAGE).then(|| (from + PAGE).to_string());
        Ok(json!({"pullRequests": page, "chains": [], "nextCursor": next}))
    })
}

/// A linked pull request as a listing of a thread's tells of it.
fn entry(link: &PullRequestLink) -> Value {
    let source = match link.source {
        LinkSource::Created => "created",
        LinkSource::Agent => "agent",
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
