# Sources

The text in `mod.rs` beside this file is adapted from T3 Code, `github.com/pingdotgg/t3code`, at commit `66cc44d75b95b76933443b6864054a5354d52c27`, and keeps its MIT notice, which is in `LICENSE` beside this file.

| Text here | Source in T3 Code |
| --- | --- |
| `Guidance::runtime`, the `<runtime_info>` line | `buildRuntimeInstructions` in `packages/provider-core/src/server/runtimeInstructions.ts` |
| `PULL_REQUEST_LINKING` | `PULL_REQUEST_LINKING_INSTRUCTIONS` in the same file |
| `ORCHESTRATION` | `t3CodeOrchestrationSections` in `packages/provider-core/src/server/orchestrationInstructions.ts`, with native subagents |
| `BACKGROUND_WAIT` | `CLAUDE_BACKGROUND_WAIT_INSTRUCTIONS` in `apps/server/src/orchestration-v2/Adapters/ClaudeAdapterV2.ts`, but for its last sentence, at commit `e00ef1f0eeca006ae43be6dd54be6ca069ea0a4a` |
| `DEFERRED` | The last sentence of `CLAUDE_BACKGROUND_WAIT_INSTRUCTIONS` |
| `LICENSE` | `LICENSE`, unchanged |

How Claude and Codex are handed the text follows T3 Code too: Claude's in `makeClaudeQueryOptions` in `apps/server/src/orchestration-v2/Adapters/ClaudeAdapterV2.ts`, and Codex's in `apps/server/src/provider/CodexDeveloperInstructions.ts` and `buildCodexTurnStartParams` in `apps/server/src/orchestration-v2/Adapters/CodexAdapterV2.ts`. No code is copied from those; Lithium's adapters do what they describe.

Antigravity is handed it otherwise than in T3 Code. T3 Code has `agy` add only the pull request block to a session's own prompt, through `antigravitySessionMeta` in `apps/server/src/provider/acp/AntigravityAcpSupport.ts`, and sends the rest with the user's message, through `resolvePromptParts` and the delivery state around it in `packages/provider-acp/src/server/adapter.ts`. Lithium has `agy` add all of it to the session's prompt, so that the user's message goes as written and nothing need be sent again once a session compacts its context. An `agy` that adds nothing to a session's prompt is told nothing.

## What was changed

T3 Code's sentences are kept wherever they are true of Lithium, with "T3 Code" and "T3" made "Lithium" and each tool named as Lithium names it, without the `t3_` prefix. The rest was changed as follows.

- The `<runtime_info>` line says images can be embedded where T3 Code's says images, video, and audio: Lithium's interface shows no video and plays no audio. It leaves out the sentence on linking every other file for T3 Code's files viewer.
- The pull request block says to use the pull request tools "not gh", leaving out "or cafe", a tool Lithium does not know.
- The same block directs agents to Lithium’s issue and Linear tools when they are listed, as it and T3 Code say of the pull request tools. Lithium lists them only for a project with a team in Linear, where T3 Code always lists its own. T3 Code asks agents to link issues regardless of how they worked on them and leaves the choice of tool open.
- T3 Code's agent feedback line and its list of a thread's other folders are left out: Lithium has no feedback tool and no thread of several folders.
- The first orchestration section says modes go in `runtimeMode` and `interactionMode`, beside `target`, after T3 Code's own sentence that settings go in `target.options`.
- Its last point, for a subagent or child, adds that a question it asks goes to the agent that delegated to it, and to ask only when it cannot go on without the answer. T3 Code wakes the delegating agent for such a question and tells the child nothing of it.
- The second section:
  - names `thread_launch` alone, since Lithium has no `create_threads`;
  - explains the option to isolate the current files of a project, including one without Git.
  - describes how `project_checkout` can clone, copy current files or link an existing folder on another machine.
  - says a worktree thread starts from the commit the project's folder is at, in place of T3 Code's sentences on choosing its base, which Lithium's `thread_launch` cannot;
  - leaves out `t3_thread_organize`, `t3_thread_handoff`, `t3_environment_link`, `request_secret` and its sudo steps, `t3_mcp_server_update`, and mentioning a thread by its `link`, none of which Lithium has;
  - says which of Lithium's tools take a linked machine's `environmentId`, where T3 Code's all do;
  - says an unlinked machine is paired with `lithium pair`, in place of linking it from the chat or in T3 Code's settings.
- The third section, on visuals and preview, is left out: Lithium has none of its tools.
- The `<runtime_info>` line names no model to Antigravity, where T3 Code's names the one the session runs on: the session's prompt is set as the session opens, and the user may change the model after.
- Of what T3 Code tells Agent Client Protocol agents alone, in the block it puts around the user's message, none is kept:
  - the interaction mode sections, Default and Plan, since Lithium sets Antigravity's own Plan mode for a thread that plans, and its default otherwise, which tells the agent;
  - the paragraph on deferred tools reached through `tool_search` and `tool_call`, since Lithium attaches its tool server to the session directly and holds no tool back;
  - the fallback that calls the tools through the terminal, since Lithium has no such command;
  - the browser and device sections, since Lithium has none of their tools.
- Lithium also says a delegate that still runs is redirected with `thread_send`, which T3 Code leaves to the tool's own description: Claude Code holds Lithium's tools back until an agent loads them, so an agent that has not loaded this one would not know.
- Lithium also asks agents to finish required commands or register a wait before handing back. Claude checks that the wait matched. Agents can explain outstanding work from the live activity reported by the tools.
- Of the two sections T3 Code adds for Claude alone, the one on `t3_background_wait` is kept, naming a background command and not a Monitor, which Lithium's `background_wait` has not been run against. The one on `send_to_user` is left out: Lithium has no such tool.
