# Sources

These sessions were recorded by Null Code with `agy acp` 1.5.18, through `crates/daemon/examples/record_antigravity.rs`, in a scratch folder, about nothing real.

| File | What it holds |
| --- | --- |
| `resume_after_restart.jsonl` | A one-word reply; then `agy` ended and a new one resumed the session with `session/resume`, and answered knowing the first reply. |
| `permission_allowed_then_denied.jsonl` | Two turns that each ask permission to run a shell command, allowed once and then rejected once. |
| `cancel_mid_reply.jsonl` | A long reply cancelled with `session/cancel` once it had begun. |
| `scheduled_reply.jsonl` | A one-time `/schedule`, 30 seconds out, whose reply came within the turn that asked for it. |

Each file's first line names the program and its version. Then `{"process": "start"}` begins each `agy` process, `{"sent": ...}` is a line the recorder wrote to it, and `{"received": ...}` is a line it wrote, exactly as written. The recorder numbers its calls from 0 in each process, as the daemon does, and offers no client capabilities.

Before they were checked in, each line was read, and these were replaced:

- The scratch folder's path, which named the user's home, is `/tmp/nullcode-recording`; the tests replay it as the thread's folder.
- `availableCommands` keeps only `compact` and `schedule`, Antigravity's own; the rest were the user's own skills.
- The models and model options keep only the model in use; the full lists reflect the account's entitlements.
- `_meta.antigravity.tier`, which named the account's subscription, is `{"name": "Recorded tier", "id": "recorded-tier"}`.
- The times in the shell tool's output, which gave the recording's time zone, are `2026-01-01T00:00:00+00:00`.

Session and tool call identifiers are random, and are as recorded.
