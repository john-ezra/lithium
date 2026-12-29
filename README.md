# Lithium

**One home for all your coding agents, across all your machines.**

Work with Claude Code, Codex, and Antigravity in one terminal interface or the experimental Linux desktop app. Whichever agent you choose, you use the same tools to [review changes](#check-your-agents-work), run commands, and manage pull requests.

[![Side by side in Lithium, Codex fixes an installer on Linux and Claude Code tests it on a Mac mini.](docs/DELEGATION.svg)](docs/DELEGATION.svg?raw=true)

Agents can delegate work across providers, even on a single machine. Tell Codex, "Ask Claude Code to review your changes before you open a pull request." Claude Code reports back to Codex, and you can follow both conversations side by side.

Switch computers in the middle of a task. Open the same conversation on another connected machine and pick up where you left off. The agent keeps working, with the same files and terminals, right where it started.

The Linux and macOS desktop apps are experimental. A mobile app is planned.

[Install Lithium](#installing) · [Getting started](docs/GETTING-STARTED.md) · [Connect your machines](#connect-your-machines) · [Manual](docs/TECHNICAL.md) · [Report a bug](https://github.com/john-ezra/lithium/issues/new?template=bug_report.yml) · [Request a feature](https://github.com/john-ezra/lithium/issues/new?template=feature_request.yml) · [Privacy policy](PRIVACY.md)

## Put your machines to work together

Your installer fails on macOS. You have a copy of the repository on your Linux desktop and another on your Mac mini.

- **Linux desktop.** Codex pushes a fix to a branch and asks Claude Code to test it on the Mac.
- **Mac mini.** Claude Code checks out the branch, runs the installer, and reports back to Codex.
- **Laptop.** Follow both agents, comment on the diff, and merge the pull request. Your laptop needs neither Git nor local agents.

## Check your agent's work

[![A conversation beside a diff that spaces out webhook retries, with a question on line 13 and test results below.](docs/CODE-REVIEW.svg)](docs/CODE-REVIEW.svg?raw=true)

- **Diff view.** Press `Leader g c` to see changes for one turn or the whole thread, side by side or in one column.
- **Line comments.** Mark lines in the diff and attach a question to your next message.
- **GitHub pull requests.** Press `Leader g p` to inspect a linked PR's diff and CI checks, reply to reviewers, rerun failed jobs, or merge.
- **Files and images.** Open files at the line an agent mentions, preview Markdown, or enlarge screenshots in the thread.
- **Built-in terminals.** Run tests beside the diff in the same checkout your agent uses, even on another machine.

## On one machine or several

- **Provider accounts.** Add separate Claude and Codex logins and reconnect them on any linked machine from [Accounts in the machine’s settings](docs/TECHNICAL.md#choosing-providers).
- **Proxy routing.** [Connect a proxy](docs/TECHNICAL.md#choosing-providers) on each machine. Choose it per thread, prefer it for new threads or require it for all Claude and Codex model requests.
- **Skills & Instructions.** Share one [agent library](docs/TECHNICAL.md#agent-configuration) across machines and link it into each enabled provider's native paths.
- **Work in parallel.** Give each conversation its own Git worktree with an optional setup command.
- **Follow running work.** Track commands an agent is waiting on and background processes across connected machines.
- **Watch pull requests.** Have an agent watch for failed checks and new reviews while you work on something else.

Agents and terminals keep running when you close Lithium. Machines connect peer to peer without a relay, a Lithium account, or analytics. Your agents talk directly to their providers unless you route them through a proxy.

## Installing

Lithium runs on Linux x86-64, Linux ARM64, and macOS Apple silicon. Windows x86-64 is experimental and has [known gaps](docs/TECHNICAL.md#windows). You need neither a compiler nor Node.js.

Install Lithium first and [add agents later](docs/TECHNICAL.md#what-each-machine-needs) on the machines that run them. Skip this table on a controller-only laptop.

| To use | You need |
| --- | --- |
| Codex | Signed-in `codex` |
| Claude Code | Signed-in `claude` via the [native installer](https://code.claude.com/docs/en/setup) |
| Antigravity | Signed-in `agy` |
| Git repositories | `git` on each machine with a checkout |
| GitHub pull requests and checks | `gh` signed in where the thread runs |

Both installers share one background server, `lithiumd`, so you can add the other interface later without interrupting running work or changing settings.

### Mac desktop app (experimental)

Download [Lithium for Mac](https://github.com/john-ezra/lithium/releases/latest/download/lithium-desktop-macos-arm64.dmg) on Apple silicon, open it, and drag **Lithium** onto **Applications**. Open it from there. It needs no setup, and carries the terminal interface and the background server, so skip the terminal install below. See [the desktop download](docs/TECHNICAL.md#the-desktop-download) for Dev builds and existing installs.

### Linux desktop app (experimental)

Download Lithium for [Linux x64](https://github.com/john-ezra/lithium/releases/latest/download/lithium-desktop-linux-x64.tar.gz) or [Linux ARM64](https://github.com/john-ezra/lithium/releases/latest/download/lithium-desktop-linux-arm64.tar.gz).

Extract the archive, open **Install Lithium**, and choose **Install and open**. Launch Lithium from your app launcher afterwards. See [the desktop download](docs/TECHNICAL.md#the-desktop-download) for Dev builds and existing installs.

### Terminal on Linux and macOS

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
```

The installer lets you toggle login startup and `PATH` setup before installing the Stable terminal interface and daemon. For a daemon-only server, pass `--headless`:

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh -s -- --headless
```

See [the install script](docs/TECHNICAL.md#the-install-script) for Dev builds, `mise`, unattended flags, and [migrating from the older combined package](docs/TECHNICAL.md#from-the-older-combined-package).

### Windows (experimental)

No release publishes a Windows archive yet; [build the archive](docs/TECHNICAL.md#building) on Windows until one does. Once published, install from PowerShell:

```powershell
irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1 | iex
```

### Checking an installation

Run [`lithium doctor`](docs/TECHNICAL.md#checking-an-installation) to check the installation and get repair advice. If the terminal app won't start, run `lithiumd doctor`.

### Removing Lithium

Run `lithium uninstall`. It previews what it removes, asks first, and keeps local data by default. See [uninstalling](docs/TECHNICAL.md#uninstalling) for cleanup, single-interface removal, and desktop-only installs.

## Getting started

![Lithium offers local work, forming a group with another machine and joining an existing group](docs/FIRST-LAUNCH.png)

Run `lithium` or open the desktop app. The local daemon starts automatically. Press `Esc` at the project step if you want to start without a project.

Open **Help** at the foot of Projects or press `Leader s h` to [browse and search the feature guides](docs/GETTING-STARTED.md#help). The first page shows your keys for browsing shortcuts, searching, and running commands.

Press and release **`Ctrl+Space`** (`Ctrl+X` on macOS) to explore shortcuts. This first key is the *leader*. Press a letter for a category, then another for an action. For example, `Leader t r` renames a thread. Pause after either step to see your choices. Inside an embedded terminal, the shell keeps `Ctrl+P` and `Ctrl+K`. Use the leader there for search and commands. You can [change the leader and add shortcuts of your own](docs/TECHNICAL.md#custom-keybindings).

- `Ctrl+P` or `Leader f f` searches commands, projects, threads, and messages.
- `Ctrl+K` or `Leader f c` opens the command palette.
- `Leader p p` chooses a project. It carries an unstarted draft with you or resumes work in the chosen project. `Leader p n` adds a folder.
- `Leader t n` starts a new thread. `Leader v l` opens projects.
- `Alt+K` and `Alt+J` switch to the previous and next thread. `Alt+PageUp` and `Alt+PageDown` do the same. Add `Ctrl` to either pair to switch projects. The leader equivalents are `Leader t k` and `Leader t j` for threads, `Leader p k` and `Leader p j` for projects.
- `Leader a m` chooses the agent and model. `Leader a p` changes permissions.
- `Leader v t` toggles terminals, from inside one too. `Alt+Arrow` moves between panes.
- `Leader s s` opens Settings, `Leader k` opens **Keyboard shortcuts**, and `Leader s q` quits.

In the message box, type `/` for conversation commands (`/model`, `/side`, `/compact`, `/handoff`, `/usage`), `$` for skills, and `@` for files. Use `Shift+Enter` for a newline, or `Ctrl+J` in the terminal, and `Tab` to review an agent's approval or question. Read the [getting started guide](docs/GETTING-STARTED.md) for a tour of the leader key, panes, and workflows, or see [keys](docs/TECHNICAL.md#keys) for the full table and `keybindings.json`.

## Connect your machines

Open **Settings > Group > Members & roles**, or search with `Leader f f`, to form a group with another computer or join an existing group.

Connect only your own machines: full members can run agents with the accounts signed in on other machines, and [Anthropic's terms](https://www.anthropic.com/legal/consumer-terms) forbid letting anyone else use yours.

- **Hub.** Pick a machine that usually stays online. It manages group settings, passes along update requests and introduces machines for direct work. Open connections stay usable if the hub goes offline.
- **Tailscale.** Recommended. Finds Lithium on devices signed in to your own Tailscale account. To join a group, request access once. Approve the device and its role in **Settings > Group > Members & roles** on any Controller or machine set to Both. Pairing finishes automatically.
- **Local network.** Shares a one-time pairing link valid for five minutes via **Create pairing link** in search.
- **Machine kinds.** New members default to **Worker**. Set a laptop to **Controller** to send work without local agents, a build box to **Worker** for delegated tasks, or **Both** to host projects and start threads. See [machine kinds](docs/TECHNICAL.md#what-a-machine-is-for).

## More you can do

- Start a thread without a project and turn its folder into a project later.
- Fork from a reply, open a side chat, or switch providers mid-thread with conversation handoff.
- Track usage limits, loaded skills, and [tokens and estimated API cost](docs/TECHNICAL.md#tokens-and-cost) across machines with `/usage`.
- Split, resize, move, and zoom panes per thread under `Leader w`, and run multiple persistent terminals per thread.
- Connect Linear once for the group in **Settings > Group > Linear** to link and manage issues.
- Add a project to another machine with its private files and setup command, from the machine picker of a new thread.
- Sync selected Git-ignored project files across checkouts and store missing secrets through a masked dialog in **Settings > Projects**.
- Schedule recurring agent prompts in **Settings > Scheduled tasks**.
- Share favorite models and [display preferences](docs/TECHNICAL.md#shared-preferences) across machines.
- Manage [updates](docs/TECHNICAL.md#upgrading) across the group and toggle [login startup](docs/TECHNICAL.md#running-as-a-service) remotely.

See the [getting started guide](docs/GETTING-STARTED.md) for a quick tour of everyday features, and the [technical manual](docs/TECHNICAL.md) for CLI commands, files, environment variables, keybindings, and building from source.

## License and contributions

Lithium is source-available under [FSL-1.1-MIT](LICENSE.md). You can use it for free at home and at work, including to build commercial software, and read, modify, and share the code under the license. Offering Lithium or a derivative as a competing commercial product or service requires separate permission.

Each version also becomes available under MIT two years after it is first made available. Third-party material keeps its own license.

Lithium is an independent product. Anthropic, OpenAI, and Google have not endorsed it. Your use of each agent is under your own agreement with its provider.

Before submitting a pull request, read [CONTRIBUTING.md](CONTRIBUTING.md). You keep your copyright and allow Null.ltd to release your contribution as part of Lithium under MIT sooner.
