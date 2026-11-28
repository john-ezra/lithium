# Sources

`schema.json` is part of the JSON Schema that OpenAI's Codex prints of its own app-server protocol. It is OpenAI's work, from `github.com/openai/codex`, and keeps its Apache-2.0 licence, which is in `LICENSE` beside this file, with the project's `NOTICE`.

| What | Where it comes from |
| --- | --- |
| The program that printed it | `codex-cli 0.172.0`, built from the release tag `rust-v0.172.0` of `github.com/openai/codex`, tag object `fc3036dba44468096953f0e832f3fecd3adc0228`, commit `3d86e43b075adeba2193ec5c22ac92f55afd82e6` |
| `LICENSE` | `LICENSE` at that commit, unchanged |
| `NOTICE` | `NOTICE` at that commit, unchanged |

## How it was made

`bin/codex-schema` makes it. It runs `codex app-server generate-json-schema --experimental --out <folder>`, which includes the fields of the protocol Codex marks experimental, since Null Code opts into them, with a `CODEX_HOME` of its own that is thrown away after, and then `crates/daemon/examples/codex-schema.rs` on the bundle that command writes, `codex_app_server_protocol.schemas.json`. That tool keeps, as Codex printed them:

- the four unions of messages, `ClientRequest`, `ClientNotification`, `ServerRequest`, and `ServerNotification`, each with only the branches for the methods Null Code speaks;
- the answers Null Code reads or writes, which the tool names;
- every definition those refer to, however deeply.

It adds one member of its own, `codex`, naming the version that printed the schema, and writes the result with each object's members in name order. Nothing it keeps is otherwise changed: the descriptions and titles are Codex's.

## Added by hand

The `turn/steer` branch of `ClientRequest` and the definition `v2/TurnSteerParams` it refers to were added by hand, in the shape and words of the neighbouring branches and of T3 Code's generated copy of Codex's schema (`packages/effect-codex-app-server/src/_generated/schema.gen.ts`), because the work that first sent `turn/steer` could not run `codex`. The next run of `bin/codex-schema`, which now keeps `turn/steer`, replaces them with what Codex prints, and `bin/codex-schema --check` says whether that differs.

The `thread/revert` branch of `ClientRequest` and the definition `v2/ThreadRevertParams` it refers to were added by hand in the same way, from the same file, because the work that first sent `thread/revert` could not run `codex` either. The next run of `bin/codex-schema`, which now keeps `thread/revert`, replaces them in the same way.

## What was left out

- Every definition of the bundle's 788 that the messages Null Code speaks do not refer to.
- Every branch of the four unions for a method Null Code does not speak.
- The other files the generator writes beside the bundle: one schema for each message, and the `v1` and `v2` folders of them.

The descriptions are not needed by the test that holds the daemon's types to the schema, and they are kept all the same. They are where the protocol's meaning is written down, such as what `grantRoot` asks for, and when `bin/codex-schema` makes the file again from a newer Codex, a description that changes shows a change of meaning the shapes alone would hide. Leaving them out would not end what is owed to OpenAI either, since the shapes and names are as much their work.
