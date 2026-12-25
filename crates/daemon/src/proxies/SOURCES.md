# Sources

`api.rs` beside this file, and the readers it calls, `relayed` in `../claude/usage.rs` and in `../codex/usage.rs`, speak three protocols. What they know of each was learned from the two sources below. No code is copied from either: the requests and the reading of the answers are written for Lithium.

## T3 Code

`github.com/pingdotgg/t3code` at commit `cfb8b77f1fdb48f6babaded43c1e034411747373`, under the MIT notice in `LICENSE` beside this file. T3 Code reads a CLIProxyAPI proxy's pooled limits as one of its usage sources, and these follow how it does so.

| Here | Source in T3 Code |
| --- | --- |
| The two management calls, `auth-files` and `api-call`, the `$TOKEN$` placeholder, and which accounts are asked about | `apps/server/src/usage/cliproxyApi.ts` |
| The 15 second limit, redirects refused, a status outside 2xx as a failure, 16 accounts asked at a time, and failures told without a reply's body | the same file |
| How an address is kept: `http` or `https`, no user name or password, a closing `/management.html` and slash dropped, a path before it kept, one connection per address, and the key cleared when the address changes | `apps/server/src/usage/UsageLimitSources.ts` |
| Anthropic's usage endpoint, its `anthropic-beta` and `User-Agent` headers, and the `five_hour`, `seven_day` and `weekly_scoped` windows | `apps/server/src/provider/claudeUsageLimits.ts` |
| OpenAI's usage endpoint, its headers, the `Chatgpt-Account-Id` of a workspace, and a window read by `limit_window_seconds`, `reset_at` and `reset_after_seconds` | `apps/server/src/provider/codexUsageLimits.ts` |
| That one account failing keeps its last reading and leaves the others, and a failed proxy leaves only its failure | `packages/shared/src/usageLimits.ts` and `apps/server/src/usage/UsageLimitSources.ts` |
| `LICENSE` | `LICENSE`, unchanged |

## CLIProxyAPI

The shapes of the answers to `GET /v0/management/auth-files` and `POST /v0/management/api-call`, and that a wrong management key is answered 401, were observed from CLIProxyAPI 8.1.37. Nothing is taken from its source.

## What differs from T3 Code

- A proxy is a CLIProxyAPI connection of the machine, with a name, an address and a management key, where T3 Code has a usage source of one of two kinds. Lithium has no plain HTTP source.
- A pooled account shows the windows Lithium shows for an account of the machine's own. T3 Code's monthly spend row, plan name and Codex reset credits are left out, and a Codex window is named by its length alone.
- A Claude window that says only when it resets is kept, as Lithium keeps one from Claude Code's own answer. T3 Code drops a window without a utilization.
- A pooled account is told to interfaces by its provider and a number. What the proxy calls it, an email address, stays on the machine until the user asks to see accounts. T3 Code shows the address.
- An account of a provider that is switched off on the machine is not asked about. An account of a provider Lithium does not read is left out without being named as skipped.
- An account that is both pooled and signed in directly on the machine shows twice. T3 Code shows it once.
- The models each account serves, `auth-files/models`, are not asked for.
- The daemon's own HTTP proxy settings are not used to reach the proxy, so that the management key goes to the address it was typed for and nowhere else.
