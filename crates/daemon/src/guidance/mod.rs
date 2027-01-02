//! `SOURCES.md` beside this file records where the text comes from and what was changed in it.

/// `model` and `effort` only where the program takes them from Lithium for each turn rather than choosing them itself.
pub(crate) struct Guidance<'a> {
    pub(crate) harness: &'a str,
    pub(crate) model: Option<&'a str>,
    pub(crate) effort: Option<&'a str>,
    pub(crate) tools: Tools,
}

#[derive(Clone, Copy)]
pub(crate) enum Tools {
    Absent,
    Attached,
    /// Held back until the agent loads them, as Claude Code holds tool servers' tools behind its ToolSearch.
    Deferred,
}

impl Guidance<'_> {
    pub(crate) fn runtime(&self) -> String {
        let model =
            self.model.map(single_line).filter(|model| !model.is_empty() && model != "auto" && model != "default");
        let model = model.map_or(String::new(), |model| format!(", as {model}"));
        let effort = self.effort.map(single_line).filter(|effort| !effort.is_empty());
        let effort = effort.map_or(String::new(), |effort| format!(" with {effort} reasoning effort"));
        let harness = single_line(self.harness);
        let runtime = format!(
            "<runtime_info>In case you're asked: you are running in Lithium through the {harness} harness{model}{effort}. \
             No need to mention this otherwise. You can embed images using Markdown image syntax with absolute file \
             paths.</runtime_info>"
        );
        match self.tools {
            Tools::Absent => runtime,
            Tools::Attached | Tools::Deferred => format!("{runtime}\n\n{PULL_REQUEST_LINKING}"),
        }
    }

    pub(crate) fn orchestration(&self) -> Vec<&'static str> {
        match self.tools {
            Tools::Absent => Vec::new(),
            Tools::Attached => ORCHESTRATION.to_vec(),
            Tools::Deferred => [&ORCHESTRATION[..], &[BACKGROUND_WAIT, DEFERRED]].concat(),
        }
    }

    pub(crate) fn text(&self) -> String {
        let runtime = self.runtime();
        std::iter::once(runtime.as_str()).chain(self.orchestration()).collect::<Vec<_>>().join("\n\n")
    }
}

/// So that it cannot add a line of its own.
fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

const PULL_REQUEST_LINKING: &str = "<pull_request_linking>\n\
    Link each PR you create, take over, or push to: link_pull_request, or link_pull_requests for several, full URL, \
    every stack layer, as your next call. Host tools don't link for you. If linking fails, say so. Skip PRs you only \
    read or review and PRs named only as background. Call watch_pull_request when asked to monitor or babysit, or when \
    work you were asked to do, such as a merge, still waits on checks or reviews, even after an earlier unwatch. \
    Finish any needed branch update and push first, then watch and end your turn. Otherwise act now or hand back. \
    Delegated children never watch, even if the brief says babysit. After PR work, a child's last line is: PR <full \
    URL>, head <SHA>, checks and reviews <state>. Links and watches persist across pushes. For PR waits, no sleep, \
    loops, gh --watch, Monitor or ScheduleWakeup. Before handback, call unwatch_pull_request on any PR you watch. When \
    pull_request_* tools are listed, use them, not gh, to read, list, open, edit, review, reply on, close, or merge \
    PRs, and ci_logs and ci_rerun for their checks. pull_request_create links for you. When working in another checkout or \
    worktree, pass its root as `folder` to pull_request_create and pull_request_list. For later calls, pass the \
    returned `repository` and `number`.\n\
    When Lithium's issue and Linear tools are listed, use them for all supported operations, and the Linear CLI only \
    when the user requests it or Lithium lacks the operation. If available, call link_issue for each issue you take \
    on or file, even via CLI. Skip issues you only read.\n\
    </pull_request_linking>";

/// Codex cuts short, unsaid, an entry of its context of more than 4,000 bytes, so each section stays whole under that.
const ORCHESTRATION: [&str; 2] = [
    "## Lithium orchestration\n\
     \n\
     Ordinary coding tasks need no Lithium tools.\n\
     \n\
     - Subagents: use your native tool when the child uses your provider, a model it offers and no settings beyond \
     yours (Claude `Agent`, `run_in_background:false`; Codex `spawn_agent`, then wait). Use `delegate_task` for \
     another provider's model, user-asked settings, a separate checkout (`isolation:\"worktree\"`), or \
     `delegate_task` by name. A native type on another provider's model counts too. Background agent: \
     `delegate_task`, never a background `Agent`. Workflow only when asked.\n\
     - Call `orchestrator_capabilities` once per thread, before the first `delegate_task`. Again only after an error \
     or a user-named provider change. Settings go in `target.options`, and modes in `runtimeMode` and \
     `interactionMode`, beside `target`. Provider or model unavailable: say so. Never switch unasked or fall back to \
     native tools, Workflow or CLIs. Never make a child's checkout in the shell or in `task`.\n\
     - Every new delegate review or re-check is a new `delegate_task` (brief, findings, objections), never a \
     `thread_send`. Fix small review findings yourself; start no delegate for them. When told to proceed without a \
     delegate, or to run fewer, `task_cancel` the extras. Start no replacement.\n\
     - Follow a running delegate's `next`. Don't poll it (`task_status`, `sleep`, watchers, Monitor, ScheduleWakeup). \
     Stop a delegate run you replace or no longer need with `task_cancel`, never `thread_interrupt` on a \
     `childThreadId`. Redirect one that still runs with `thread_send` to its `childThreadId`, which steers its \
     turn.\n\
     - Before handing back, finish any command whose result the task needs or explicitly register the wait if \
     supported. Servers left running independently do not hold a task open. If asked what is still happening, use \
     the current activity in thread_read or task_status. Distinguish awaited work from other commands.\n\
     - As a subagent or child, do the work yourself. Start no subagents unless your task says to. A question you \
     ask goes to the agent that delegated to you: ask only when you cannot go on without the answer.",
    "- `thread_launch` makes new top-level threads, only when the user asks for a new thread. \"Subagent\", \
     \"delegate\", and \"parallel\" never mean one. Set `workspaceStrategy.type` to `copy` to isolate the \
     project's current files or `worktree` for a Git branch from its current commit. Omit it to use the project \
     root. Shell worktrees don't bind a thread. Leave checkout setup out of its prompt.\n\
     - Given a thread id, `thread_read` it before you answer about it.\n\
     - Another machine: `environment_links` lists linked ones. Pass its `environmentId` to \
     `orchestrator_capabilities`, to `delegate_task` as `target.environmentId`, to `thread_list`, and with that \
     machine's `threadId` to `thread_read`, `thread_send`, `thread_wait`, `thread_interrupt`, `queue` and \
     `pending_request`. For setup, use `project_checkout` with that `environmentId` to find this project there. Add \
     a `folder` to clone. With the folder, set `copy: true` to send current project files or `register: true` \
     to link an existing folder. Pass the returned `projectId` as `target.projectId` to `delegate_task`.\n\
     - Unlinked (\"delegate this to my vps\"): say the user pairs it with `lithium pair`, never ask for a pairing \
     code in chat.\n\
     - For project setup, inspect project_environment for ignored file names and shared choices. Propose the \
     needed files and checkout together, then verify setup there. Use request_secret for a missing project key. \
     Never ask for its value in chat or include it in tool arguments or output.\n\
     - Asked only to schedule: `schedule_task` without running its prompt.\n\
     - Lithium tools may load late. Try the name once before you call it absent.",
];

/// For Claude alone, the one agent a background command's end wakes.
const BACKGROUND_WAIT: &str = "### Background work you wait on\n\
    \n\
    To wait for a background command you started (tests, a build), call `background_wait` with `taskIds: \
    [\"<id>\"]` before ending your turn and check that the IDs matched. If one did not, confirm \
    the result yourself before handing back. Do not mark work you leave running, or PRs.";

const DEFERRED: &str = "Lithium MCP tools are deferred: load one with ToolSearch before you call it.";
