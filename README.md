# Null Code

Null Code runs coding agents across one person's machines and shows them in a terminal interface. A daemon on each machine owns that machine's agents, state, worktrees, and terminals, and the interface is a client of it.

Null Code is a working name. Today the interface starts a thread on an agent the daemon knows by name, working in a folder, or opens a thread the daemon already has, and holds a conversation with it. The daemon knows two agents: `claude`, which is Claude Code reached through Anthropic's Agent SDK, and `test`, a built-in test agent that replies to every message with the same text, streamed in pieces.

## Layout

The repository is one Cargo workspace with four crates, and one adapter.

- `crates/protocol` (`nullcode-protocol`) holds the messages the daemon and its clients exchange and how they are framed: one JSON message per line, each side opening with a hello that names its protocol version. It opens no sockets, so another transport can carry the same lines. The crate's documentation describes the conversation in full.
- `crates/daemon` (`nullcoded`) serves threads over a local Unix socket. Each agent sits behind one `Agent` interface and reports a turn as items that start, receive appended text and attachments, and complete or fail; a turn that fails, or whose agent panics, ends with the reason in the conversation, and the thread takes the next message as usual. The daemon finds each agent by name in a table it is given at start. It applies every change to its record of the thread, appends it to the thread's file, and hands the same change to each connected client, so a client holds a snapshot plus the changes since, never a full copy per update.
- `crates/tui` (`nullcode`) is the terminal interface, built on OpenTUI. It depends on the protocol crate and on nothing else of the daemon's.
- `crates/reach` (`nullcode-reach`) is a tool for checking the two programs, which neither of them links. On Linux it runs each program under `ptrace`, the kernel's interface for debuggers, and sees every system call it makes, in all its threads and in every process it starts. A call no rule in `crates/reach/src/calls.rs` lists is refused, so a call the kernel adds later is refused until a rule says what it does. Every path a call names, whether it opens, looks at, links, renames, or removes it, and every address a socket reaches, is followed as the kernel follows it, links and `..` included, and judged as written, by where it really leads, and by each link read on the way, against the rules in `crates/reach/src/allowed.rs`. A directory on the way to an allowed place may only be looked at, by the `stat` family, `access`, and `readlink`. Whatever the observer cannot learn counts against the programs. The first call the rules refuse, or that the observer cannot see, ends every program at once, before the kernel runs it: past it nothing could be trusted to be seen, and the check has failed already, so only that first one is reported. The conversation passes only if it really happened: the daemon must answer with this build's hello, the thread's file must hold the message sent and the test agent's whole reply, the interface opening the thread again must draw that reply, and the observer must have seen the daemon bind its socket and open its thread and the interface connect. Its tests run it over `reach-probe`, a program that reaches for one thing on purpose, so the check is seen to fail on each planted reach, from a connection or a read in the home directory to a link through it, a new namespace, or a call it cannot read. The check shows what Null Code and its dependencies do when they are not trying to hide; it is no proof against code written to deceive a tracer, which can change any argument the kernel reads from the program's memory (a path, an address, a message header, the open or clone parameters) and any link on disk between the observer's look and the kernel's. Where it follows a path it judges at least what the kernel reaches, and sometimes more: it follows a last link even for a call that acts on the link itself, it ignores a trailing slash, and it stops at the first part that is missing, where the kernel would fail. A path into `/proc/thread-self` is written, and judged, as one into `/proc/self`, though the kernel resolves it by thread. It does not see a program's own start, which the check chooses, nor what is done through a descriptor the program holds, which reaches only what the descriptor refers to: one it opened, judged as it was opened, or one it was started with, its standard streams and its working directory, which the check chooses. The calls that can reach past a descriptor are judged: `ioctl` is allowed only a terminal's requests, and only of a terminal, `fcntl` only the commands listed, and a path left empty to name the working directory is judged as that directory. The check has been run only on x86-64, and only on a system with the unified control-group hierarchy, version 2; on one without it, it fails, naming the files Rust reads there to learn how many processors it may use, `/proc/self/mountinfo` and the version 1 files. macOS offers no observer without root or an install, so there it says it observed nothing, ending with status 2, and `bin/check` skips the step and says so in its last line.
- `adapters/claude` is a small Node program that hosts Anthropic's Agent SDK and holds no logic. The daemon starts one for each Claude thread, sends it the SDK's options and each user message as lines of JSON, and reads back every message the SDK yields, one per line. The daemon decides the options and translates each message into the conversation; recorded sessions replay through that translation in the daemon's tests, under `crates/daemon/tests/fixtures/claude`. The adapter's stderr never reaches the daemon's log: the daemon keeps the end of it to show in a turn the adapter fails, and logs only that the adapter wrote there. The adapter is Null Code's own part, so it runs with only the `PATH` of the daemon's environment, and no switch of Node's or the SDK's that would have it write a debug log, a trace, or a profile can reach it. `claude` runs in the daemon's whole environment, which the daemon hands the SDK in the options.

## Building

OpenTUI's Rust crate links a prebuilt native library rather than building it. Fetch it once:

```sh
bin/fetch-opentui
```

The script downloads the archive for this machine (Linux x86-64 or macOS on Apple silicon), checks it against the SHA-256 pinned in the script, and unpacks it into `.native/opentui`, which `.cargo/config.toml` points the build at. Nothing is installed outside the repository.

The Claude adapter needs Node and the Agent SDK, at the version its lockfile pins. Install it once, inside the repository:

```sh
(cd adapters/claude && npm ci)
```

Its `.npmrc` leaves out the SDK's peer dependencies, which the SDK's main entry carries inside it, and the SDK's own copy of `claude`, since the daemon points the SDK at the `claude` on `PATH`. That program's login is the one Claude threads use, and Null Code stores no credential of its own.

## Running

Start the daemon, then the interface in another terminal:

```sh
cargo run --bin nullcoded
cargo run --bin nullcode
```

`nullcode [--agent <name>] [<folder>]` starts a thread working in `<folder>`, the current directory unless given, on the agent the daemon knows as `<name>`, or on the daemon's first agent, `claude`, when no name is given. `nullcode --thread <id>` opens a thread the daemon already has, by the id the interface's top bar shows. Claude works there as `claude` would, with its own system prompt and the user's, project's, and local settings, in the default permission mode; until the interface can answer permission requests, Claude Code refuses whatever would ask for one. The daemon finds `node` and `claude` on its own `PATH`.

They meet at `nullcode/nullcoded.sock` in `$XDG_RUNTIME_DIR`, or at `nullcode-<uid>/nullcoded.sock` in the temporary directory where that is unset. Set `NULLCODE_SOCKET` to use another path. Each side asks the kernel who is at the other end of the connection, and refuses anyone but the user's own account. Neither program writes conversation content to its log, which is stderr: a line it cannot read is reported by where it is and how it fails, never by what it holds, and a panic by where it happened.

The daemon keeps its threads in `nullcode` in `$XDG_STATE_HOME`, or in `~/.local/state/nullcode` where that is unset, on macOS as on Linux. Set `NULLCODE_STATE_DIR` to use another directory. The directory is made private to the user, and one daemon at a time may use it. Each thread is one file, `threads/<id>.jsonl`: a header line naming the file's format version, the thread, the name its agent is registered under, and its folder, then the changes that made the thread, one JSON object per line, only ever appended. Among the changes is what the agent keeps for itself, which no client sees and the agent is handed when the daemon next loads the thread; Claude keeps its session's identifier there, so a thread resumes its session after the daemon restarts. An image or an output an agent attaches is kept once in `content/`, in a file named by the content's SHA-256, and the conversation refers to it by that hash, its size, and its media type, keeping the opening of a long text as a preview; text of up to 8 KiB stays in the conversation whole. A daemon that is stopped or killed comes back with every thread as it was; a turn it was in the middle of fails there, saying the daemon stopped during it, and keeps what had been written of it, which is everything but about the last second of a reply. A thread's file is synced to disk when the daemon stops, not after each turn: a sync costs the filesystem a fixed amount however little it syncs, so syncing each turn would write many times what a short turn keeps. A power cut can therefore lose the changes the system had not yet written back, about the last half minute; a content file is synced before anything refers to it, so a conversation never refers to content the disk lacks. While a thread's file cannot be written, as when the disk is full, the thread takes no new message: each is answered by a failed turn that says why, and once the file can be written again it catches up on everything since, and messages are answered again. A thread file this daemon cannot read, or whose agent is not registered with this daemon, is reported and left as it is, and the other threads load.

In the interface, Enter sends a message, Shift+Enter or Alt+Enter starts a new line, and Ctrl+C quits.

## Measuring

```sh
bin/measure
```

It runs the daemon's storage through two loads, the built-in agent's short replies and a working agent's long replies, outputs, and repeated screenshots, then reports the bytes the process wrote to disk, as the kernel counts them, against the bytes kept on disk, and the bytes kept against the conversation's text. The loads stream at a real agent's pace on a paused clock, so many minutes of use take a second or two. The state goes in `target/`, which must be on a disk rather than in memory, and is removed afterwards.

## Checking

```sh
bin/check
```

It fetches the native library if it is missing, then checks formatting, runs Clippy with warnings denied, and runs every test. It then holds a conversation with the built-in test agent through both programs, in a directory of its own: it starts a thread, sends a message, waits for the streamed reply, stops both, starts the daemon again, and opens the thread. It lists everything each program reached, and fails if either made a call, named a path, or reached an address the rules do not allow. That takes about three seconds, most of it the test agent's paced reply. Last, it runs the Claude adapter against a stand-in for the Agent SDK, which needs neither the SDK installed nor a network nor a login. It ends with a line saying it passed and that everything the programs reached was observed and allowed. On macOS, where nothing is observed, that step is skipped and everything else still runs; the check passes, and its last line says what the programs reach was not observed.
