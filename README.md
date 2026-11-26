# Null Code

Null Code runs coding agents across one person's machines and shows them in a terminal interface. A daemon on each machine owns that machine's agents, state, worktrees, and terminals, and the interface is a client of it.

Null Code is a working name. Today the interface starts a thread on an agent the daemon knows by name, working in a folder, or opens a thread the daemon already has, and holds a conversation with it. The daemon knows two agents: `claude`, which is Claude Code reached through Anthropic's Agent SDK, and `test`, a built-in test agent that replies to every message with the same text, streamed in pieces.

## Layout

The repository is one Cargo workspace with three crates, and one adapter.

- `crates/protocol` (`nullcode-protocol`) holds the messages the daemon and its clients exchange and how they are framed: one JSON message per line, each side opening with a hello that names its protocol version. It opens no sockets, so another transport can carry the same lines. The crate's documentation describes the conversation in full.
- `crates/daemon` (`nullcoded`) serves threads over a local Unix socket. Each agent sits behind one `Agent` interface and reports a turn as items that start, receive appended text and attachments, and complete or fail; a turn that fails, or whose agent panics, ends with the reason in the conversation, and the thread takes the next message as usual. The daemon finds each agent by name in a table it is given at start. It applies every change to its record of the thread, appends it to the thread's file, and hands the same change to each connected client, so a client holds a snapshot plus the changes since, never a full copy per update.
- `crates/tui` (`nullcode`) is the terminal interface, built on OpenTUI. It depends on the protocol crate and on nothing else of the daemon's.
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

`nullcode [--agent <name>] [<folder>]` starts a thread working in `<folder>`, the current directory unless given, on the agent the daemon knows as `<name>`, or on the daemon's first agent, `claude`, when no name is given. `nullcode --thread <id>` opens a thread the daemon already has, by the id the interface's top bar shows. Claude works there as `claude` would, with its own system prompt and the user's, project's, and local settings, in the default permission mode, so it asks before whatever its settings do not already allow. Claude is not given its tool for asking the user questions, which Null Code cannot yet put to the user, so it asks them in its reply instead. The daemon finds `node` and `claude` on its own `PATH`.

They meet at `nullcode/nullcoded.sock` in `$XDG_RUNTIME_DIR`, or at `nullcode-<uid>/nullcoded.sock` in the temporary directory where that is unset. Set `NULLCODE_SOCKET` to use another path. Each side asks the kernel who is at the other end of the connection, and refuses anyone but the user's own account. Neither program writes conversation content to its log, which is stderr: a line it cannot read is reported by where it is and how it fails, never by what it holds, and a panic by where it happened.

The daemon keeps its threads in `nullcode` in `$XDG_STATE_HOME`, or in `~/.local/state/nullcode` where that is unset, on macOS as on Linux. Set `NULLCODE_STATE_DIR` to use another directory. The directory is made private to the user, and one daemon at a time may use it. Each thread is one file, `threads/<id>.jsonl`: a header line naming the file's format version, the thread, the name its agent is registered under, and its folder, then the changes that made the thread, one JSON object per line, only ever appended. Among the changes is what the agent keeps for itself, which no client sees and the agent is handed when the daemon next loads the thread; Claude keeps its session's identifier there, so a thread resumes its session after the daemon restarts. An image or an output an agent attaches is kept once in `content/`, in a file named by the content's SHA-256, and the conversation refers to it by that hash, its size, and its media type, keeping the opening of a long text as a preview; text of up to 8 KiB stays in the conversation whole. A daemon that is stopped or killed comes back with every thread as it was; a turn it was in the middle of fails there, saying the daemon stopped during it, and keeps what had been written of it, which is everything but about the last second of a reply. A message sent while a turn runs is part of the thread from the moment it is sent, waiting for the turns before it, so the messages still waiting when the daemon stopped are answered, in order, once it comes back. A thread's file is synced to disk when the daemon stops, not after each turn: a sync costs the filesystem a fixed amount however little it syncs, so syncing each turn would write many times what a short turn keeps. A power cut can therefore lose the changes the system had not yet written back, about the last half minute; a content file is synced before anything refers to it, so a conversation never refers to content the disk lacks. While a thread's file cannot be written, as when the disk is full, the thread takes no new message: each is answered by a failed turn that says why, and once the file can be written again it catches up on everything since, and messages are answered again. A thread file this daemon cannot read, or whose agent is not registered with this daemon, is reported and left as it is, and the other threads load.

In the interface, Enter sends a message, Shift+Enter or Alt+Enter starts a new line, and Ctrl+C quits. A message sent while a turn runs shows under the conversation as waiting, and joins the conversation when its turn starts. While a turn runs, Esc interrupts it: the agent is asked to stop, and the turn ends there, keeping what it had done, with a line that says you interrupted it; whatever it left unfinished, such as a tool call, shows as cut off. The messages waiting behind it are then answered in order. When the agent asks permission to use a tool, its tool call shows as asking, marked with a question mark, and the request is pinned in a panel directly above the message box for as long as it asks, wherever the conversation is scrolled to: its line, a glance at the input it would run with, and the keys that answer it. Ctrl+Y allows it and Ctrl+N denies it, and the agent carries on either way. Neither key is ever text, so a request changes nothing about typing and sending, and the message box keeps the keyboard throughout. The keys act, and the panel names them, only once the request has asked for half a second, unchanged, with no answer key pressed, so that a key meant for something else, or held down since the last request was answered, answers nothing. A request the agent says a stray keystroke must not allow takes Ctrl+Y and then Enter, as the panel says once Ctrl+Y is pressed; Enter then allows it and sends nothing, and any other key cancels and does what it always does, while Ctrl+N still denies it at once. When more than one request is open, the oldest asks, in the panel, and the others show in the conversation as waiting their turn; the keys answer only the one asking. On a short terminal the glance at the input gives way first, then the conversation; the request's line and its keys stay, and on a narrow terminal they wrap. The keys under the message box name the others that work now, and on a narrow terminal drop from the least important end: Esc, Enter, Ctrl+C, and Shift+Enter. Once the daemon cannot be reached, they and the panel offer nothing that needs it. Once answered, the call shows as any call does, run or failed; a request about a call the interface does not show, such as one of a subagent's, asks by itself and then says how it was answered. A request is part of the thread, so every interface following the thread shows it and any of them can answer it; one still open when its turn ends, by an interrupt, a failure, or the daemon stopping, ends unanswered, and an answer that comes after that changes nothing. If the agent has not stopped five seconds after being asked, the daemon ends the turn without it, says so, and stops the agent; for Claude that ends its adapter, and the next message goes to a new one that resumes the session. An adapter runs in a process group of its own. Whenever the daemon ends an adapter, one exits, or the daemon stops, every process in that group, `claude` among them, is asked to end, once, given two seconds to, and then killed until none is left. Until then its output is still read and its input kept open, so that what an ending process writes cannot stop it ending. Asking first lets `claude` end the commands it runs in process groups of their own, which no signal to the adapter's group reaches; a command it leaves running, or any process that has moved itself to a group or session of its own, outlives the adapter. A thread has one adapter at a time: the next starts only once the last one's group has ended. Once the daemon is stopping no adapter starts, and the daemon keeps its state directory, so that no other daemon can start an adapter for the same session, until its adapters' groups have ended, waiting at most ten seconds in all.

## Measuring

```sh
bin/measure
```

It runs the daemon's storage through two loads, the built-in agent's short replies and a working agent's long replies, outputs, and repeated screenshots, then reports the bytes the process wrote to disk, as the kernel counts them, against the bytes kept on disk, and the bytes kept against the conversation's text. The loads stream at a real agent's pace on a paused clock, so many minutes of use take a second or two. The state goes in `target/`, which must be on a disk rather than in memory, and is removed afterwards.

## Checking

```sh
bin/check
```

It fetches the native library if it is missing, then checks formatting, runs Clippy with warnings denied, runs every test, and runs the Claude adapter against a stand-in for the Agent SDK, which needs neither the SDK installed nor a network nor a login.
