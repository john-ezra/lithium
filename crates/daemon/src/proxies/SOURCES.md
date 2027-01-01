# Sources

`api.rs` beside this file, and the readers it calls, `relayed` in `../claude/usage.rs` and in `../codex/usage.rs`, speak three protocols. What they know of each was learned from the three sources below. No code is copied from any of them: the requests and the reading of the answers are written for Lithium.

`../proxies.rs` also knows what each provider's program must be started with to run through the proxy, which was observed from the programs themselves, as the last section says.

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

The shapes of the answers to `GET /v0/management/auth-files`, `POST /v0/management/api-call` and `GET /v0/management/api-keys`, and that a wrong management key is answered 401, were observed from CLIProxyAPI 8.1.37. Nothing is taken from its source.

CLIProxyAPI 8.2.0 (observed on 2026-12-31 from Prxy 8.2.0 and its `docs/management-api-v8.md`) retired the built-in `/v0/management/*` endpoints so they answer 404 without authentication, replacing them with:

- `GET /v8/management/credentials` with the same `{"files": [...]}` answer as `auth-files`.
- `POST /v8/management/requests/api-call` with the same request and `{"status_code", "body"}` answer as `api-call`.
- `GET /v8/management/config/access/api-keys`, which answers the client key list `[...]` directly (or `null` when empty, or 404 when `access.api-keys` is absent from the configuration), where v0 `api-keys` answered `{"api-keys": [...]}`.

Lithium tries the `/v8/management/*` routes first and falls back to `/v0/management/*` on 404 so proxies older than v8 keep working.

## Prxy

`github.com/john-ezra/prxy`, a proxy built on CLIProxyAPI, at commit `a85c15f2379806bfc485bbd021562cb06645be46`. `GET /v8/management/routing/session-affinity?session_id=<id>` is as its `docs/management-api-v8.md` describes it, and was observed on 2026-12-26 from that commit with Claude Code 2.1.358 and Codex 0.180.0. Nothing is taken from its source.

- It answers `{"active": <bool>, "bindings": [{"auth_index", "provider", "model", ...}]}`, the most recently used first. There is one binding for each model and each client key it has served the conversation for. `auth_index` is the one `auth-files` lists the account by.
- `bindings` is empty for a conversation it has not served, and while affinity is off. A proxy without the call answers 404 with no body.
- A Claude conversation is bound under the `session_id` Claude Code gives in its `init` line, and a Codex one under the id `thread/start` or `thread/fork` answers. Both are the ids Lithium resumes the conversations by.
- Claude Code names a model with its larger window as `claude-sonnet-4-6[1m]` in its `init` line, and without the ending in its requests, which is how the binding names it. It also has a smaller model do work of its own in the same conversation, often on another account.
- An account `auth-files` lists carries a `note` where the user wrote one, and otherwise lacks the field, as observed on 2026-12-26 from commit `cdfd9c3c4367912180fe3c4dbf01fcfb2e630ef0`. Prxy's dashboard keeps the name the user gives an account there.
- A binding moves only while the proxy serves a request of the conversation, such as when the account it was on is refused for its limits.

## What differs from T3 Code

- A proxy is a CLIProxyAPI connection of the machine, with a name, an address and a management key, where T3 Code has a usage source of one of two kinds. Lithium has no plain HTTP source.
- A pooled account shows the windows Lithium shows for an account of the machine's own. T3 Code's monthly spend row, plan name and Codex reset credits are left out, and a Codex window is named by its length alone.
- A Claude window that says only when it resets is kept, as Lithium keeps one from Claude Code's own answer. T3 Code drops a window without a utilization.
- A pooled account is told to interfaces by its provider, a number and the name the user gave it at the proxy, if any. The email address it is signed in with stays on the machine until the user asks to see accounts. T3 Code shows the address.
- An account of a provider that is switched off on the machine is not asked about. An account of a provider Lithium does not read is left out without being named as skipped.
- An account that is both pooled and signed in directly on the machine shows once, as in T3 Code, and under the connection. Lithium matches the two by provider, address and, for Codex, workspace, on the machine that holds the connection, and shows the latest reading of each window whichever of the two it came from.
- The models each account serves, `auth-files/models`, are not asked for.
- The daemon's own HTTP proxy settings are not used to reach the proxy, so that the management key goes to the address it was typed for and nowhere else.
- A connection is also what a thread is started on, as the next section says. Nothing of that is taken from T3 Code.

## Running a provider's program through the proxy

Observed on 2026-12-25 against CLIProxyAPI 8.1.37, with Claude Code 2.1.358 and Codex 0.180.0. Nothing is taken from either program's source.

- Claude Code runs through the proxy with `ANTHROPIC_BASE_URL` set to the proxy's address, `ANTHROPIC_AUTH_TOKEN` set to one of the proxy's API keys, and `ANTHROPIC_API_KEY` set and empty, in a folder that has never signed in. `claude auth status` then reports a sign-in by token. With `ENABLE_PROMPT_CACHING_1H=1` its cache writes last an hour, and without it five minutes.
- Codex runs through it with `-c model_provider=<id>`, `-c model_providers.<id>.name=<name>`, `-c model_providers.<id>.base_url=<address>/v1`, `-c model_providers.<id>.wire_api=responses` and `-c model_providers.<id>.env_key=<VARIABLE>`, and one of the proxy's API keys in that variable. `account/read` then answers `account: null, requiresOpenaiAuth: false`, and `account/rateLimits/read` answers an error.
