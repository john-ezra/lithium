# Sources

These sessions were recorded by Lithium with `agy acp` 1.5.18, `subagents_in_parallel.jsonl` with 1.5.21, and `questions_answered.jsonl`, `todos_kept_as_it_works.jsonl`, and `fork_handoff.jsonl` with 1.5.24, through `crates/daemon/examples/record_antigravity.rs`, in a scratch folder, about nothing real.

| File | What it holds |
| --- | --- |
| `resume_after_restart.jsonl` | A one-word reply; then `agy` ended and a new one resumed the session with `session/resume`, and answered knowing the first reply. |
| `permission_allowed_then_denied.jsonl` | Two turns that each ask permission to run a shell command, allowed once and then rejected once. |
| `cancel_mid_reply.jsonl` | A long reply cancelled with `session/cancel` once it had begun. |
| `scheduled_reply.jsonl` | A one-time `/schedule`, 30 seconds out, whose reply came within the turn that asked for it. |
| `questions_answered.jsonl` | Two questions `ask_question` put together as one form, the first a choice of one and the second of several, answered with a choice and with words of the user's own in the field `agy` keeps for them; `agy` replied naming both answers. |
| `subagents_in_parallel.jsonl` | Two subagents started in parallel by `invoke_subagent`, each reading a file, whose calls completed as they started; the turn ended once both had reported. |
| `todos_kept_as_it_works.jsonl` | A turn asked to keep a list of three steps as it worked, which Antigravity told only as `update_steps` tool calls, each with the whole list, and never as ACP `plan` updates. |
| `daemon_tools_and_commands.jsonl` | A turn in a session offered the daemon's own tools, in full access: a shell command that exited with 0 and one that exited with 3, both of which `agy` called completed, then `environment_links`, which returned, and `thread_read` of a thread that does not exist, which failed. Each call ended with what it returned, as `rawOutput` and as `content`. |
| `fork_handoff.jsonl` | A new session whose one prompt is the first message the daemon gives a fork of a thread holding `resume_after_restart.jsonl`'s first turn: the conversation through that turn from Lithium's own record, then the user's question, which Antigravity answered knowing the earlier reply. |

Each file's first line names the program and its version. Then `{"process": "start"}` begins each `agy` process, `{"sent": ...}` is a line the recorder wrote to it, and `{"received": ...}` is a line it wrote, exactly as written. The recorder numbers its calls from 0 in each process, as the daemon does. It offers forms, as the daemon does, for `questions_answered.jsonl`, and no client capabilities for the others, which were recorded before either offered them.

`daemon_tools_and_commands.jsonl` was recorded with 1.5.24 another way, since only a running daemon can offer its tools: a daemon with a home and a socket of its own ran the turn, with a program named `agy` first on its `PATH` that ran the real one and wrote each line that passed either way. So its `sent` lines are the daemon's own, its guidance included.

Before they were checked in, each line was read, and these were replaced:

- The scratch folder's path, which named the user's home, is `/tmp/lithium-recording`; the tests replay it as the thread's folder.
- `availableCommands` keeps only `compact` and `schedule`, Antigravity's own; the rest were the user's own skills.
- The models and model options keep only the model in use; the full lists reflect the account's entitlements.
- `_meta.antigravity.tier`, which named the account's subscription, is `{"name": "Recorded tier", "id": "recorded-tier"}`.
- The times in the shell tool's output, which gave the recording's time zone, are `2026-01-01T00:00:00+00:00`.
- In `daemon_tools_and_commands.jsonl`, the tool server's command, which was a path under the user's home, is `lithiumd`, its socket is `/tmp/lithium-recording.sock`, and its token is `recorded-token`.

Session and tool call identifiers are random, and are as recorded.
