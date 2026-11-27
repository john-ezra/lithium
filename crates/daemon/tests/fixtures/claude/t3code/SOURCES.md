# Sources

These recorded Claude sessions are copied unmodified from T3 Code, `github.com/pingdotgg/t3code`, at commit `dc5ae5ce632b47ece3faee01b46bd226911bd2e6`, and keep its MIT notice, which is in `LICENSE` beside this file.

| File here | Source path in T3 Code |
| --- | --- |
| `simple/claude_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/simple/claude_transcript.ndjson` |
| `multi_turn/claude_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/multi_turn/claude_transcript.ndjson` |
| `multi_turn_restart/claude_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/multi_turn_restart/claude_transcript.ndjson` |
| `tool_call_read_only/claude_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/tool_call_read_only/claude_transcript.ndjson` |
| `command_output_streaming/claude_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/command_output_streaming/claude_transcript.ndjson` |
| `claude_result_is_error/claude_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/claude_result_is_error/claude_transcript.ndjson` |
| `turn_interrupt_mid_tool/claude_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/turn_interrupt_mid_tool/claude_transcript.ndjson` |
| `tool_call_read_only_on_request/claude_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/tool_call_read_only_on_request/claude_transcript.ndjson` |
| `tool_call_denied_write/claude_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/tool_call_denied_write/claude_transcript.ndjson` |
| `LICENSE` | `LICENSE` |

Each transcript is lines of JSON. The first names the provider, the protocol, and the version; the rest are `emit_inbound` lines, the SDK's messages, and `expect_outbound` lines, what T3 Code's client sent. Null Code replays the inbound messages and checks the user messages, interrupts, and answers to permission requests it sends against T3 Code's, leaving out the `uuid` some of T3 Code's carry, an identifier its client chose. Each of these turns answers the message T3 Code had just sent, and the Claude Code that Null Code drives names that message in the turn's result, which is how the daemon knows the turn has ended; Null Code follows only a Claude Code of a version that does, 2.1.246 or later, which the `init` that begins each turn gives. The recordings made with 2.1.268 and 2.1.282 replay their `init` as recorded. The rest were recorded with versions older than that, so their `init` replays giving the version Null Code's own recording was made with, and, as that version does, naming the message the daemon sent, which is how the daemon knows Claude has taken the message up. A result that names no message, as where T3 Code sent its message without an identifier for Claude Code to echo, replays naming the one the daemon sent. A `permission.request` line is what T3 Code's adapter passed on from the SDK's permission callback; it replays as the line Null Code's adapter writes for the same request. Of T3 Code's answer, Null Code is checked to send the same `behavior` and, when it allows, the same `updatedInput`; a denial carries Null Code's own message, and neither the `toolUseID`, which the SDK fills in itself, nor T3 Code's `decisionClassification`. The options T3 Code sent are its own and are not compared.
