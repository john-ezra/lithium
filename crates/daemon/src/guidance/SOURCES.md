# Sources

The text in `mod.rs` beside this file is adapted from T3 Code, `github.com/pingdotgg/t3code`, at commit `66cc44d75b95b76933443b6864054a5354d52c27`, and keeps its MIT notice, which is in `LICENSE` beside this file.

| Text here | Source in T3 Code |
| --- | --- |
| `Guidance::runtime`, the `<runtime_info>` line | `buildRuntimeInstructions` in `packages/provider-core/src/server/runtimeInstructions.ts` |
| `PULL_REQUEST_LINKING` | `PULL_REQUEST_LINKING_INSTRUCTIONS` in the same file |
| `ORCHESTRATION` | `t3CodeOrchestrationSections` in `packages/provider-core/src/server/orchestrationInstructions.ts`, with native subagents |
| `DEFERRED` | The last sentence of `CLAUDE_BACKGROUND_WAIT_INSTRUCTIONS` in `apps/server/src/orchestration-v2/Adapters/ClaudeAdapterV2.ts` |
| `Guidance::around`, the `<lithium_instructions>` and `<user_request>` blocks | `t3AcpPromptWithInstructions` in `packages/provider-core/src/server/orchestrationInstructions.ts` |
| `LICENSE` | `LICENSE`, unchanged |

How each provider is handed the text follows T3 Code too: Claude's in `makeClaudeQueryOptions` in `apps/server/src/orchestration-v2/Adapters/ClaudeAdapterV2.ts`; Codex's in `apps/server/src/provider/CodexDeveloperInstructions.ts` and `buildCodexTurnStartParams` in `apps/server/src/orchestration-v2/Adapters/CodexAdapterV2.ts`; and Antigravity's in `resolvePromptParts` and the delivery state around it in `packages/provider-acp/src/server/adapter.ts`, `antigravitySessionMeta` in `apps/server/src/provider/acp/AntigravityAcpSupport.ts`, and `makeAntigravityAcpAdapterFlavor` in `apps/server/src/orchestration-v2/Adapters/AntigravityAdapterV2.ts`. No code is copied from those; Lithium's adapters do what they describe.

## What was changed

T3 Code's sentences are kept wherever they are true of Lithium, with "T3 Code" and "T3" made "Lithium" and each tool named as Lithium names it, without the `t3_` prefix. The rest was changed as follows.

- The `<runtime_info>` line leaves out its two sentences on embedding images, video, and audio and on linking files for T3 Code's files viewer: Lithium's interface shows an image by its alt text alone and has no files viewer.
- The pull request block says to use the pull request tools "not gh", leaving out "or cafe", a tool Lithium does not know.
- T3 Code's agent feedback line and its list of a thread's other folders are left out: Lithium has no feedback tool and no thread of several folders.
- The first orchestration section says settings go in `runtimeMode` and `interactionMode`, beside `target`, where T3 Code's go in `target.options`, as Lithium's `delegate_task` takes them.
- The second section:
  - names `thread_launch` alone, since Lithium has no `create_threads`;
  - says a worktree thread starts from the commit the project's folder is at, in place of T3 Code's sentences on choosing its base, which Lithium's `thread_launch` cannot;
  - leaves out `t3_thread_organize`, `t3_thread_handoff`, `t3_environment_link`, `request_secret` and its sudo steps, `t3_mcp_server_update`, and mentioning a thread by its `link`, none of which Lithium has;
  - says which of Lithium's tools take a linked machine's `environmentId`, where T3 Code's all do;
  - says an unlinked machine is paired with `lithium pair`, in place of linking it from the chat or in T3 Code's settings.
- The third section, on visuals and preview, is left out: Lithium has none of its tools.
- The block around the user's message is `<lithium_instructions>` where T3 Code's is `<t3_code_instructions>`. It holds the orchestration sections alone. Of what else T3 Code puts in it, none is kept:
  - the interaction mode sections, Default and Plan, which T3 Code tells Agent Client Protocol agents alone, since Lithium sets Antigravity's own Plan mode for a thread that plans, and its default otherwise, which tells the agent;
  - the paragraph on deferred tools reached through `tool_search` and `tool_call`, since Lithium attaches its tool server to the session directly and holds no tool back;
  - the fallback that calls the tools through the terminal, since Lithium has no such command;
  - the browser and device sections, since Lithium has none of their tools.
- Of the two sections T3 Code adds for Claude alone, on `t3_background_wait` and on `send_to_user`, only the sentence saying the tools are deferred and loaded with ToolSearch is kept, since Claude Code holds Lithium's tools back too; Lithium has neither tool.
