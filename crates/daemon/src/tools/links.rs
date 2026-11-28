//! `link_pull_request`, `unlink_pull_request`, and `list_thread_pull_requests`: an agent keeps a pull request with a
//! thread, takes it away, and lists those a thread holds, as T3 Code's agents do. Linking asks nothing of GitHub.

use super::Caller;
use super::mcp::{Access, Calling, Failure, NOT_ACTIVE, Tool};
use super::pull_requests::{CHILD_REPORT, arguments, identity, invalid};
use crate::github::Target;
use crate::thread::Thread;
use nullcode_protocol::{LinkSource, PullRequestLink, ThreadId};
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

pub(super) const LIST: Tool = Tool {
    name: "list_thread_pull_requests",
    title: "List thread pull requests",
    description: "Lists the pull requests linked to a thread, in the order they were linked. It says nothing of how \
                  they stand on GitHub now: it is no check that work is done.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": thread_schema(),
                "states": {"type": "array", "items": {"type": "string", "enum": ["open", "closed", "merged"]}},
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

/// The schema of what names a pull request to link: its address, or its repository and number, with its host.
fn target_input() -> Value {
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
struct Named {
    thread_id: Option<u64>,
    url: Option<String>,
    repository: Option<String>,
    number: Option<u64>,
    host: Option<String>,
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
async fn target(caller: &Caller, thread: &Thread, named: &Named) -> Result<Target, Failure> {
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
        let link = PullRequestLink {
            host: target.host.clone(),
            repository: target.repository(),
            number: target.number,
            url: target.url.clone(),
            source: LinkSource::Agent,
        };
        let already = thread.link_pull_request(link).map_err(kept_not)?;
        let mut said = identity(&target);
        said["alreadyLinked"] = json!(already);
        next_for(&thread, &mut said);
        Ok(said)
    })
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

fn kept_not(why: &str) -> Failure {
    Failure { code: "internal_error", message: why.to_owned() }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Listing {
    thread_id: Option<u64>,
    states: Option<Vec<String>>,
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
        // No link holds a pull request's state yet, so each is taken as open, as T3 Code takes one not yet read.
        let linked: Vec<PullRequestLink> = thread
            .pull_requests()
            .into_iter()
            .filter(|_| listing.states.as_ref().is_none_or(|states| states.iter().any(|state| state == "open")))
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
    json!({
        "host": link.host,
        "repository": link.repository,
        "number": link.number,
        "url": link.url,
        "source": source,
        "watching": false,
        "state": null,
        "title": null,
        "headBranch": null,
        "baseBranch": null,
        "isDraft": null,
        "stack": null,
    })
}
