# Sources

These recorded Codex sessions are copied unmodified from T3 Code, `github.com/pingdotgg/t3code`, at the commit each row names, and keep its MIT notice, which is in `LICENSE` beside this file and is the same at both commits.

| File here | Source path in T3 Code | Commit |
| --- | --- | --- |
| `simple/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/simple/codex_transcript.ndjson` | `dc5ae5ce632b47ece3faee01b46bd226911bd2e6` |
| `multi_turn/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/multi_turn/codex_transcript.ndjson` | `dc5ae5ce632b47ece3faee01b46bd226911bd2e6` |
| `provider_thread_resume/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/provider_thread_resume/codex_transcript.ndjson` | `dc5ae5ce632b47ece3faee01b46bd226911bd2e6` |
| `command_output_streaming/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/command_output_streaming/codex_transcript.ndjson` | `dc5ae5ce632b47ece3faee01b46bd226911bd2e6` |
| `turn_interrupt/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/turn_interrupt/codex_transcript.ndjson` | `dc5ae5ce632b47ece3faee01b46bd226911bd2e6` |
| `turn_interrupt_mid_tool/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/turn_interrupt_mid_tool/codex_transcript.ndjson` | `dc5ae5ce632b47ece3faee01b46bd226911bd2e6` |
| `tool_call_read_only_on_request/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/tool_call_read_only_on_request/codex_transcript.ndjson` | `dc5ae5ce632b47ece3faee01b46bd226911bd2e6` |
| `tool_call_restricted_granular/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/tool_call_restricted_granular/codex_transcript.ndjson` | `dc5ae5ce632b47ece3faee01b46bd226911bd2e6` |
| `subagent/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/subagent/codex_transcript.ndjson` | `a2ba869f2aa54e397011dc5d4b87bd303a11fcfb` |
| `subagent_continue/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/subagent_continue/codex_transcript.ndjson` | `a2ba869f2aa54e397011dc5d4b87bd303a11fcfb` |
| `subagent_v2_nested/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/subagent_v2_nested/codex_transcript.ndjson` | `a2ba869f2aa54e397011dc5d4b87bd303a11fcfb` |
| `subagent_v2_nested_approval/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/subagent_v2_nested_approval/codex_transcript.ndjson` | `a2ba869f2aa54e397011dc5d4b87bd303a11fcfb` |
| `thread_fork_native_prior_turn/codex_transcript.ndjson` | `apps/server/src/orchestration-v2/testkit/fixtures/thread_fork_native_prior_turn/codex_transcript.ndjson` | `a2ba869f2aa54e397011dc5d4b87bd303a11fcfb` |
| `LICENSE` | `LICENSE` | `dc5ae5ce632b47ece3faee01b46bd226911bd2e6` |

Each transcript is lines of JSON in the `codex app-server` protocol, one message to a line. The first names the provider, the protocol, and the version; the rest are `expect_outbound` lines, what T3 Code's client sent, `emit_inbound` lines, what the app-server wrote, and a `runtime_exit` where an app-server process ended. Lithium replays each app-server's lines, from one `initialize` to the next, answering its requests by the ids the daemon sent in place of T3 Code's, and checks what the daemon sends against its own expected lines rather than T3 Code's, whose requests carry settings Lithium does not send. T3 Code's client also reads Codex's settings, names its threads, and ends the terminals a turn left running; those requests, and Codex's answers to them, are passed over. It does not ask who is signed in to Codex, which Lithium asks of each new app-server before anything else, so the replay answers that as Codex 0.172.0 was seen to answer for an API key. T3 Code forks a conversation in the app-server of the thread forked from, where Lithium starts one for the fork, so the test that replays `thread_fork_native_prior_turn` moves what follows `thread/fork` to an app-server of its own, greeted as the first was.
