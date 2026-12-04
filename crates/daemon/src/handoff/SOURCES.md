# Sources

How `mod.rs` beside this file selects and words a fork's history follows T3 Code's portable handoff, `github.com/pingdotgg/t3code`, at commit `a2ba869f2aa54e397011dc5d4b87bd303a11fcfb`, and keeps its MIT notice, which is in `LICENSE` beside this file. No code is copied; the sentences the agent is given are T3 Code's where they are true of Lithium.

| Here | Source in T3 Code |
| --- | --- |
| `BUDGET` | `DEFAULT_HANDOFF_TOKEN_CAP` and `HANDOFF_BYTE_CAP` in `packages/provider-core/src/server/handoffBudget.ts` |
| The order messages are chosen in, and that each goes whole or not at all | `selectHistory` in the same file |
| The line before each message | `renderHistoricalMessage` in the same file |
| The lines that say what was selected and omitted | `contextFor` in `selectHistory`, and `handoffCoverage` in `apps/server/src/orchestration-v2/ContextHandoffService.ts` |
| `with_history` | `withInlineContext` in `apps/server/src/orchestration-v2/ContextHandoffDelivery.ts` |
| Which items are carried | `historicalMessage` in `packages/provider-core/src/server/handoffBudget.ts` |
| `LICENSE` | `LICENSE`, unchanged |

## What was changed

- The budget is T3 Code's default and stays fixed: T3 Code narrows it to the room left in the target model's context window, which Lithium does not know before the fork's first turn.
- A tool call is carried as the line Lithium shows for it, where T3 Code carries a command's input, exit code, and output, and the paths a file change touched.
- Each message's line names its item alone, as Lithium's `thread_read` reads it, where T3 Code's also names the run, the provider's thread, and the status.
- The omitted items are read with Lithium's `thread_read` on the thread forked from, where T3 Code names `t3_thread_read` with a view and paging.
