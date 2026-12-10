# Sources

These are Lithium's own recordings of `codex-cli 0.172.0`, and of 0.174.0 for `questions_answered.ndjson` and `plan_updated.ndjson`, each a throwaway conversation through the real daemon and terminal interface in a scratch folder, recorded by `crates/daemon/examples/codex-record.rs` standing between the daemon and `codex app-server`. They are in T3 Code's transcript format, which `../t3code/SOURCES.md` describes. `images_returned_and_viewed.ndjson` is of 0.175.0 and was recorded another way, since only a client that names a tool server of its own can have Codex call one that returns an image: a throwaway client stood in the daemon's place, sent `codex app-server` what the daemon sends in the order it sends it, with no guidance and no tools of Lithium's, and named a throwaway tool server whose one tool returns a line of text and a PNG.

| File | What it holds |
| --- | --- |
| `allowed_refused_resumed.ndjson` | Three turns with someone signed in: a command the user allowed; a request to delete that file, which Codex turned down by itself, without asking the user, saying its read-only permissions did not allow it; and a turn on an app-server started again that resumed the conversation |
| `questions_answered.ndjson` | One turn in Plan, signed in: Codex asked two questions at once through its `request_user_input` tool, each with two choices; the user chose the second choice of the first and answered the second in words of their own, and Codex replied naming both |
| `no_sign_in.ndjson` | A Codex with nobody signed in, under a `CODEX_HOME` made empty for it: the daemon asks who is signed in, is told nobody, and sends nothing more |
| `unauthorized.ndjson` | The same, recorded before Lithium asked who is signed in: Codex took the message, OpenAI refused it for want of a sign-in, and the turn failed. The replay has Codex answer the question as for an API key, standing in for a sign-in OpenAI refuses |
| `plan_updated.ndjson` | One turn, with someone signed in, that asked Codex to keep a plan of three steps with its `update_plan` tool, which Codex offers only when the thread's settings turn it on, and to mark each step done in turn: four `turn/plan/updated` notifications, each with the whole plan. The recorder wrote every Codex process the daemon started into the one file, so the lines of the two that were not the thread's app-server, which listed the models and named the thread, were left out |
| `images_returned_and_viewed.ndjson` | One turn, with someone signed in, in a folder holding `shape.png`, a red square 32 pixels a side with a blue quarter: Codex called the tool server's `snapshot` tool, which said it only reads and so was not asked about, and returned a line of text and that PNG as the Model Context Protocol's image block; then Codex viewed `shape.png` with its `view_image` tool, of which it told only the path. The replay puts an image of its own at that path |

## What was replaced

Every line was read before it was kept, and what was the account's, the machine's, or the moment's was replaced by stand-ins that keep the shape Codex writes. Nothing else was changed.

In every file, wherever it appears:

| What | Replaced by |
| --- | --- |
| The scratch folder the conversation ran in, as `cwd` and in paths | `/tmp/codex-replay/work` |
| The machine's name, `serverName` | `replay-host` |
| The installation's id, `installationId` | `00000000-0000-0000-0000-000000000000` |
| The platform and terminal the user agent names after Codex's version, in `userAgent` | `(replay-platform) replay-terminal`; the version, which the daemon reads, is kept |
| Every exact moment: `emittedAtMs`, `startedAtMs`, and `completedAtMs` in milliseconds, and `createdAt`, `updatedAt`, `recencyAt`, `startedAt`, and `completedAt` in seconds | The same moments moved, by one shift for the whole file, so that the earliest falls on 2026-01-01 00:00:00 UTC; the time between them, and each `durationMs`, is kept |
| Every id that embeds the moment it was made, the time-ordered (version 7) UUIDs of conversations, turns, and items, wherever they appear, in cursors and paths too | `00000000-0000-7000-8000-000000000001` and on, numbered in the order each first appears in the file |
| The date and local time in a conversation's rollout path, `sessions/<date>/rollout-<date>T<time>-<id>.jsonl` | `sessions/2026/01/01/rollout-2026-01-01T00-00-00-<id>.jsonl` |

In `allowed_refused_resumed.ndjson` and `plan_updated.ndjson`, which ran with the user's own sign-in:

| What | Replaced by |
| --- | --- |
| Codex's home folder, `codexHome` and in paths | `/home/replay-user/.codex` |
| The account's plan, `planType` | `plus` |
| The account's credit balance, `balance` | `1000.0000000000` |
| How much of the account's limit was used, `usedPercent` | `0` |
| When the account's limit resets, `resetsAt` | 2026-01-01 00:00:00 UTC plus the limit's window, `windowDurationMins` |
| The ids OpenAI gave messages and reasoning, `msg_` and `rs_` followed by 50 hexadecimal digits | The same prefix followed by a number in the order each first appears, padded with zeros to the same length |
| The process id of the command the user allowed, `processId` | `1000` |
| The account's email address, `email` | `replay-user@example.com` |
| The account's user id, `userId` | `user-` followed by zeros, to the same length |
| The account's id, `chatgptAccountId` | `00000000-0000-0000-0000-000000000000` |
| The path of the daemon that serves Lithium's tools, `command` in `mcp_servers.lithium` and `mcp_servers.lithium-direct` | `/usr/local/bin/lithiumd` |
| The daemon's socket, `LITHIUM_SOCKET` | `/tmp/codex-replay/lithium.sock` |
| The token that lets Codex's tool servers reach the daemon, `LITHIUM_TOOLS` | The same number of zeros |

In `images_returned_and_viewed.ndjson`, which ran with the user's own sign-in and asked who was signed in:

| What | Replaced by |
| --- | --- |
| Codex's home folder, `codexHome` and in paths | `/home/replay-user/.codex` |
| The account's email, `email` | `replay-user@example.com` |
| The account's plan, `planType`, wherever it appears | `plus` |
| The account's user id, `userId` | `user-` followed by zeros, to the same length |
| The account's id, `chatgptAccountId` | `00000000-0000-0000-0000-000000000000` |
| The account's credit balance, `balance` | `1000.0000000000` |
| How much of the account's limit was used, `usedPercent` | `0` |
| When the account's limit resets, `resetsAt` | 2026-01-01 00:00:00 UTC plus the limit's window, `windowDurationMins` |
| The ids OpenAI gave messages, `msg_` followed by 50 hexadecimal digits | The same prefix followed by a number in the order each first appears, padded with zeros to the same length |
| The path of the throwaway tool server's program, in `mcp_servers.probe` | `/tmp/codex-replay/tool-server.py` |

In `questions_answered.ndjson`, which ran with the user's own sign-in and asked who was signed in:

| What | Replaced by |
| --- | --- |
| Codex's home folder, `codexHome` and in paths | `/home/replay-user/.codex` |
| The account's email, `email` | `user@example.com` |
| The account's plan, `planType`, wherever it appears | `plus` |
| The account's user id, `userId` | `user-replay` |
| The account's id, `chatgptAccountId` | `00000000-0000-0000-0000-000000000000` |
| The account's credit balance, `balance` | `1000.0000000000` |
| When the account's limit resets, `resetsAt` | 2026-01-01 00:00:00 UTC plus the limit's window, `windowDurationMins` |
| The ids OpenAI gave messages, `msg_` followed by 50 hexadecimal digits | The same prefix followed by a number in the order each first appears, padded with zeros to the same length |
| What the daemon sent, beyond what the replay reads of it: in `initialize` all but `clientInfo`, in `thread/start` all but `cwd`, in `turn/start` all but `threadId` and `input` | Left out; the replay checks what the daemon sends against its own expected lines, and it held the path of the daemon's program and the token its tools are reached by |
| Codex's own instructions for Plan, `developer_instructions` in `thread/settings/updated` | `null` |
| The lines of the separate `codex` process the daemon ran to name the thread, which the recorder wrote to the same file | Left out |

In `no_sign_in.ndjson` and `unauthorized.ndjson`, which ran with an empty `CODEX_HOME`:

| What | Replaced by |
| --- | --- |
| Codex's home folder, `codexHome` and in paths | `/tmp/codex-replay/codex-home` |
| The id of Cloudflare's server that answered, `cf-ray: <16 hexadecimal digits>-<3 letters>` | `cf-ray: 0000000000000000-XXX` |
| OpenAI's id for each refused request, `req_` followed by 32 hexadecimal digits | `req_` followed by 32 zeros |

## What was kept

- `platformFamily` and `platformOs`, `unix` and `linux`, which say no more of the machine than which kind of system it is.
- The ids Codex gives a command it runs, such as `exec-488427d2-b985-4827-afb3-837996ca6ea2`, and the `revision` of a conversation's read state, which are random (version 4) UUIDs and embed nothing.
- What Lithium wrote with each turn, its own guidance to the agent.
- The moderation results Codex passes on, which flag only categories of content.
- Token counts, the model's name, and the length of the account's limit's window, which say nothing of whose account it was or when it ran.
