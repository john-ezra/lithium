//! What an agent is told of where it runs and of how to use the daemon's tools, in T3 Code's words, from its
//! `runtimeInstructions.ts` and `orchestrationInstructions.ts`, with Lithium's name and tools in place of T3 Code's
//! and every sentence about a tool or feature Lithium lacks left out, as `SOURCES.md` beside this file records. Each
//! provider's adapter says only how its program is handed this.

/// What an agent of one session is told: of the program it runs in, `harness`; of `model` and `effort`, where its
/// program takes them from Lithium for each turn rather than choosing them itself; and how to use the daemon's tools,
/// where they are attached to the session.
pub(crate) struct Guidance<'a> {
    pub(crate) harness: &'a str,
    pub(crate) model: Option<&'a str>,
    pub(crate) effort: Option<&'a str>,
    pub(crate) tools: Tools,
}

/// Whether the daemon's tools are attached to a session, and how its program offers them to the agent.
#[derive(Clone, Copy)]
pub(crate) enum Tools {
    Absent,
    /// Offered with the program's own.
    Attached,
    /// Held back until the agent loads them, as Claude Code holds back tool servers' tools behind its ToolSearch.
    Deferred,
}

impl Guidance<'_> {
    /// Where the agent runs, and, with the tools attached, how it links pull requests.
    pub(crate) fn runtime(&self) -> String {
        let runtime = self.runtime_info();
        match self.pull_request_linking() {
            Some(linking) => format!("{runtime}\n\n{linking}"),
            None => runtime,
        }
    }

    /// Where the agent runs, alone, for a program that carries how to link pull requests in the session's own prompt.
    pub(crate) fn runtime_info(&self) -> String {
        let model =
            self.model.map(single_line).filter(|model| !model.is_empty() && model != "auto" && model != "default");
        let model = model.map_or(String::new(), |model| format!(", as {model}"));
        let effort = self.effort.map(single_line).filter(|effort| !effort.is_empty());
        let effort = effort.map_or(String::new(), |effort| format!(" with {effort} reasoning effort"));
        let harness = single_line(self.harness);
        format!(
            "<runtime_info>In case you're asked: you are running in Lithium through the {harness} harness{model}{effort}. \
             No need to mention this otherwise.</runtime_info>"
        )
    }

    /// How the agent links pull requests, with the tools attached, which is the same for the whole session.
    pub(crate) fn pull_request_linking(&self) -> Option<&'static str> {
        match self.tools {
            Tools::Absent => None,
            Tools::Attached | Tools::Deferred => Some(PULL_REQUEST_LINKING),
        }
    }

    /// How to use the daemon's tools, in sections each short enough for Codex to take as one entry of its context, or
    /// none without the tools.
    pub(crate) fn orchestration(&self) -> Vec<&'static str> {
        match self.tools {
            Tools::Absent => Vec::new(),
            Tools::Attached => ORCHESTRATION.to_vec(),
            Tools::Deferred => [&ORCHESTRATION[..], &[DEFERRED]].concat(),
        }
    }

    /// The whole, as one text, for a program that takes it so.
    pub(crate) fn text(&self) -> String {
        let runtime = self.runtime();
        std::iter::once(runtime.as_str()).chain(self.orchestration()).collect::<Vec<_>>().join("\n\n")
    }

    /// `prompt`, the user's message, with how to use the daemon's tools before it, each marked as what it is, for a
    /// program with no field for a client's instructions; or `None` without the tools.
    pub(crate) fn around(&self, prompt: &str) -> Option<String> {
        let orchestration = self.orchestration();
        if orchestration.is_empty() {
            return None;
        }
        let instructions = orchestration.join("\n\n");
        Some(format!(
            "<lithium_instructions>\n{instructions}\n</lithium_instructions>\n\n<user_request>\n{prompt}\n</user_request>"
        ))
    }
}

/// `text` on one line, its runs of whitespace each made one space, so that it cannot add a line of its own.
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
    PRs, and ci_logs and ci_rerun for their checks. pull_request_create links for you.\n\
    If available, call link_issue for each issue you take on or file, even via CLI; skip issues you only read.\n\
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
     or a user-named provider change. Settings go in `runtimeMode` and `interactionMode`, beside `target`. Provider or \
     model unavailable: say so. Never switch unasked or fall back to native tools, Workflow or CLIs. Never make a \
     child's checkout in the shell or in `task`.\n\
     - Every new delegate review or re-check is a new `delegate_task` (brief, findings, objections), never a \
     `thread_send`. Fix small review findings yourself; start no delegate for them. When told to proceed without a \
     delegate, or to run fewer, `task_cancel` the extras. Start no replacement.\n\
     - Follow a running delegate's `next`. Don't poll it (`task_status`, `sleep`, watchers, Monitor, ScheduleWakeup). \
     Stop a delegate run you replace or no longer need with `task_cancel`, never `thread_interrupt` on a \
     `childThreadId`.\n\
     - As a subagent or child, do the work yourself. Start no subagents unless your task says to.",
    "- `thread_launch` makes new top-level threads, only when the user asks for a new thread. \"Subagent\", \
     \"delegate\", and \"parallel\" never mean one. Worktree thread: set `workspaceStrategy`; it starts from the \
     commit the project's folder is at. Shell worktrees don't bind it, and no checkout setup in its prompt. No \
     `workspaceStrategy`: project root, not your worktree.\n\
     - Given a thread id, `thread_read` it before you answer about it.\n\
     - Another machine: `environment_links` lists linked ones. Pass its `environmentId` to \
     `orchestrator_capabilities`, to `delegate_task` as `target.environmentId`, and with that machine's `threadId` to \
     `thread_read`.\n\
     - Unlinked (\"delegate this to my vps\"): say the user pairs it with `lithium pair`, never ask for a pairing code \
     in chat.\n\
     - Asked only to schedule: `schedule_task` without running its prompt.\n\
     - Lithium tools may load late. Try the name once before you call it absent.",
];

/// Told only where the tools are held back, as T3 Code tells Claude, whose Claude Code holds them back.
const DEFERRED: &str = "Lithium MCP tools are deferred: load one with ToolSearch before you call it.";
