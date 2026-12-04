# Sources

`schema.json` is part of the JSON Schema that OpenAI's Codex prints of its own app-server protocol. It is OpenAI's work, from `github.com/openai/codex`, and keeps its Apache-2.0 licence, which is in `LICENSE` beside this file, with the project's `NOTICE`.

| What | Where it comes from |
| --- | --- |
| The program that printed it | `codex-cli 0.174.0`, built from the release tag `rust-v0.174.0` of `github.com/openai/codex`, tag object `1aa9d8b4d3737552402b954ea6cd8a83e8307605`, commit `2d42293d1d32079068f1e4ed8aa70fdbf146ec01` |
| `LICENSE` | `LICENSE` at that commit, unchanged |
| `NOTICE` | `NOTICE` at that commit, unchanged |

## How it was made

`bin/codex-schema` makes it. It runs `codex app-server generate-json-schema --experimental --out <folder>`, which includes the fields of the protocol Codex marks experimental, since Lithium opts into them, with a `CODEX_HOME` of its own that is thrown away after, and then `crates/daemon/examples/codex-schema.rs` on the bundle that command writes, `codex_app_server_protocol.schemas.json`. That tool keeps, as Codex printed them:

- the four unions of messages, `ClientRequest`, `ClientNotification`, `ServerRequest`, and `ServerNotification`, each with only the branches for the methods Lithium speaks;
- the answers Lithium reads or writes, which the tool names;
- every definition those refer to, however deeply.

It adds one member of its own, `codex`, naming the version that printed the schema, and writes the result with each object's members in name order. Nothing it keeps is otherwise changed: the descriptions and titles are Codex's.

## What was left out

- Every definition of the bundle's 962 that the messages Lithium speaks do not refer to.
- Every branch of the four unions for a method Lithium does not speak.
- The other files the generator writes beside the bundle: one schema for each message, and the `v1` and `v2` folders of them.

The descriptions are not needed by the test that holds the daemon's types to the schema, and they are kept all the same. They are where the protocol's meaning is written down, such as what `grantRoot` asks for, and when `bin/codex-schema` makes the file again from a newer Codex, a description that changes shows a change of meaning the shapes alone would hide. Leaving them out would not end what is owed to OpenAI either, since the shapes and names are as much their work.
