# Lithium

Lithium runs coding agents on your own machines and shows them in a terminal interface. It works with Claude Code, Codex, and Antigravity, through the programs you already have installed and signed in to.

Lithium has no account of its own and sends no analytics or usage data to anyone.

## What it does

- Keeps every conversation with an agent as a thread, grouped by project. Threads run side by side, and they keep running after you close the interface.
- Shows how long the agent has been working and the latest reasoning summary its provider shares.
- Hands work to a fresh thread in the same folder with a briefing you can edit before sending.
- Keeps unfinished messages with their threads, including new threads in the project list, until you close the interface.
- Gives a thread a Git worktree of its own when you ask, so two agents can work in one repository without touching each other's files.
- Runs a project's setup command in each new worktree, such as installing its dependencies, before the agent starts if you ask it to wait.
- Shows what belongs to a thread in panes beside the conversation: its changes, terminals in its folder, its pull request, and the agents working under it.
- Lets you comment on lines of a thread's changes, and sends the comments to the agent with your next message, each with its file, its lines, and the code it is about.
- Lets you act on a thread's pull request from its pane: merge it, comment, reply to and resolve review threads, mark it ready or draft, close or reopen it, re-run failed checks, and have the agent watch it. Each goes through your own `gh`, as the agent's tools do.
- Shows as pictures the images you attach to a message, in the message box as you write it and in the conversation once it is sent, the images an agent looks at as it works, and the images it puts in its reply. Any of them opens large, by keyboard or with a click, with the others of its message a key away.
- Opens the files and web addresses an agent names, by keyboard or with a click on an address: a file in a pane beside the conversation, at the line it names, or in your editor, a pull request in its pane, and any other address in your browser.
- Lets you star models with F in the model picker and shares favorites across linked machines.
- Lets an agent hand work to another agent, one from a different provider included. Having one model review another's work is the main use.
- Pairs your machines into one group. Connect through one member to see threads on the machines that accept work.
- Lists the skills an agent has loaded in a thread and opens their instructions when the tool call gives a file path.
- Keeps the usage limits of the thread's provider in view.
- Connects Linear once across paired machines. Choose teams per project so agents can file and edit issues, set priorities and manage Linear projects and initiatives from any checkout.
- Starts agents on a schedule.

## Installing

Lithium runs on Linux (x86-64 or ARM64) and macOS (Apple silicon). It uses these from your `PATH` without installing any of them:

- `node`, `git`, and `gh`.
- The agents you mean to use, each signed in: `claude`, `codex`, and `agy`.

Install it:

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
```

The script puts `lithium` and `lithiumd` in `~/.local/bin` and tells you if you need to add it to your `PATH`. On first install, press Enter to start Lithium now and automatically at login. Then run `lithium` to open the interface. On Linux this also enables user lingering, so your user services can keep running after logout.

Choose **No** to start `lithiumd` yourself and run `lithium` in another terminal. You can change **Start at login** under **Settings > Environments** for this machine or a reachable group member. Your current work keeps running.

A fresh service runs locally until you set it up for a group or give it a listening address. Setup uses Tailscale by default where installed, so your other devices signed in as you can pair without a code. Any member can manage any reachable member. Machine roles determine where work runs and projects live. See [Pairing machines](docs/TECHNICAL.md#pairing-machines).

To join an existing group, press `Alt+,` on the new machine to open Settings. Choose **Environments** and **Join a group**, then pair with one member set to **Worker** or **Both**. The rest of the group appears automatically. **Online** means the machine has a live Lithium connection to at least one group member. Open its details to see which members it connects to.

Open **Settings > Updates** and choose **Check for updates** to update one machine or the whole group, or run `lithium update`. New installations follow **Stable**. To try development builds, choose **Dev** under Settings > Updates for that machine. Switching back to Stable waits until a stable release includes your Dev build. Nothing upgrades Lithium unasked.

Lithium also installs through [mise](https://mise.jdx.dev). Add it to mise's own settings, `~/.config/mise/config.toml`, and run `mise install` in place of the script:

```toml
[settings]
versions_host_exclude = ["john-ezra/lithium"]

[tools]
"github:john-ezra/lithium" = { version = "latest", minimum_release_age = "0s" }
```

With mise, run `lithiumd service install` for automatic startup or `lithiumd` to start manually. See [Installing](docs/TECHNICAL.md#installing) for unattended installs and mise settings.

## Using it

Run `lithium` to open a new thread in your last project. Press Alt+L to choose a project or thread. To add a project, press A in that list and choose a folder.

Type a message and press Enter to start the agent. Run `lithium --help` for command-line options.

| Key | What it does |
| --- | --- |
| Enter | Send the message |
| Shift+Enter | Start a new line |
| Ctrl+Alt+X | Stop the agent |
| Alt+L | Show your projects and their threads |
| Alt+M | Choose the agent and its model |
| Alt+Y | Choose what the agent may do without asking |
| Alt+C | Show the thread's changes |
| Alt+T | Show or hide the thread's terminals |
| Alt and an arrow | Move to the pane or the column on that side |
| Alt+K | Show the commands that work where you are |
| Alt+/ or F1 | Show every key |
| Ctrl+C | Quit |

Those last three are the ones to remember. Alt+K and Alt+/ show everything else Lithium can do, and Ctrl+C closes the interface only, so the agents carry on and the next `lithium` finds them where they are.

Some keys need a terminal that speaks the kitty keyboard protocol, as Ghostty, kitty, WezTerm, Alacritty, and foot do. [Keys](docs/TECHNICAL.md#keys) says what changes without it, as under tmux.

## Going further

The [technical documentation](docs/TECHNICAL.md) holds the rest:

- [The command line](docs/TECHNICAL.md#running), [where Lithium keeps its files](docs/TECHNICAL.md#where-things-are), and [its settings](docs/TECHNICAL.md#settings).
- [Every key, and how to change one](docs/TECHNICAL.md#keys).
- [Running the daemon as a service](docs/TECHNICAL.md#running-as-a-service).
- [Pairing machines](docs/TECHNICAL.md#pairing-machines), by code or over Tailscale.
- [Building, checking, and releasing Lithium](docs/TECHNICAL.md#working-on-lithium).
