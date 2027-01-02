# Lithium

**One workspace for Claude Code, Codex, and Antigravity across all your machines.**

Your own agent CLIs (`claude`, `codex`, and `agy`) do all the AI work under your existing logins, with no Lithium account, no relay server, and no analytics. A local background daemon (`lithiumd`) owns your sessions, Git worktrees, and terminals, so they keep running after you close the window. Both the desktop app and the terminal app connect to that daemon on Linux and macOS, and an iPhone app is in development.

[Install](#installing) · [Getting Started](docs/GETTING-STARTED.md) · [Using Lithium](docs/GUIDE.md) · [Computers and iPhone](docs/MACHINES.md) · [Command and Settings Reference](docs/TECHNICAL.md) · [Discord](https://discord.gg/qnjBDr5WDX) · [Report a bug](https://github.com/john-ezra/lithium/issues/new?template=bug_report.yml) · [Request a feature](https://github.com/john-ezra/lithium/issues/new?template=feature_request.yml) · [Privacy](PRIVACY.md)

## Run all your agents in one workspace

Even on a single laptop, Lithium puts your agents, diffs, files, and terminals side by side in one interface.

[![A conversation beside a diff that spaces out webhook retries, with a question on line 13 and test results below.](docs/CODE-REVIEW.png)](docs/CODE-REVIEW.png?raw=true)

- Run Claude Code, Codex, and Antigravity in the same app, or switch providers mid-thread and pass the conversation history to the new agent.
- Inspect diffs for one turn or the whole thread, mark lines to attach inline comments to your next message, and review linked GitHub pull requests, CI checks, and comments in the same pane.
- Open persistent terminals beside the chat in the same folder your agent uses, and open linked files at the exact line, Markdown previews, or images in companion panes.
- Keep parallel coding tasks out of each other's way with Git worktrees, project setup commands, synced Git-ignored files, and masked project secrets.
- Open a [browser beside the conversation](docs/GUIDE.md#browser) in the desktop app. Test a site on the thread’s machine, attach a picture of an element to a message, or let the agent use the same tab.
- Track live provider limits, loaded skills, token totals, and estimated API cost with `/usage`. Add extra Claude or Codex logins, or route requests through a subscription-pooling proxy you run yourself.
- Close the app without stopping running agents or terminals. Fork from any reply, open a side chat while a turn runs, link Linear issues, schedule recurring prompts, and run workflows that start agents and commands in a fixed order.

## Put your machines to work together

Link your computers together over direct, encrypted connections with no relay server. You can drive a Linux desktop or a Mac from a laptop that has no Git and no local agent CLIs installed, and agents can delegate tasks across providers and machines.

[![Side by side in Lithium, Codex fixes an installer on Linux and Claude Code tests it on a Mac mini.](docs/DELEGATION.png)](docs/DELEGATION.png?raw=true)

Say a macOS installer breaks and you keep checkouts on a Linux desktop and a Mac mini:

- **Linux desktop.** Codex pushes a fix to a branch and asks Claude Code to verify it on the Mac.
- **Mac mini.** Claude Code checks out the branch, runs the installer, and reports back to Codex.
- **Laptop.** You watch both agents side by side, comment on the diff, and merge the pull request.

By default, Lithium asks Linux and macOS to stay awake while an agent works on that machine, while a laptop used only to watch can sleep. You can also share one library of skills and instructions across linked machines and update them remotely.

## Installing

Lithium supports Linux x86-64, Linux ARM64, and Apple silicon Macs. You don't need a compiler or Node.js.

**1. Sign in to at least one agent CLI.** Skip this step on a machine that will only drive agents on your other computers. Install a provider CLI and run its command in a terminal to sign in:

| Tool | Needed for | Install |
| --- | --- | --- |
| `claude` | Claude Code | [Claude Code native installer](https://code.claude.com/docs/en/setup) |
| `codex` | OpenAI Codex | [Codex CLI](https://developers.openai.com/codex/cli/) |
| `agy` | Antigravity | [Antigravity CLI](https://antigravity.google/download) |
| `git` | Diffs, branches, worktrees, and cloning | Optional, on machines with Git checkouts |
| `gh` | GitHub pull requests and CI checks | Optional, signed in where the thread runs |

**2. Install Lithium.** Choose the desktop app, the terminal app, or both.

### Desktop app

- **macOS on Apple silicon.** Download [Lithium for Mac](https://github.com/john-ezra/lithium/releases/latest/download/lithium-desktop-macos-arm64.dmg), drag **Lithium** to **Applications**, and open it. The Mac app bundles `lithiumd` and the `lithium` terminal command together, so skip the terminal install below.
- **Linux x64 and ARM64.** Download [Linux x64](https://github.com/john-ezra/lithium/releases/latest/download/lithium-desktop-linux-x64.tar.gz) or [Linux ARM64](https://github.com/john-ezra/lithium/releases/latest/download/lithium-desktop-linux-arm64.tar.gz), extract the archive, and run **Install Lithium**. On Linux, the desktop and terminal apps share one `lithiumd` daemon, so you can install both without splitting your history.

### Terminal on Linux and macOS

Install the Stable release of `lithiumd` and `lithium`:

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
```

For a server that runs only `lithiumd`, pass `--headless`:

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh -s -- --headless
```

Pass `--dev` for Dev builds, such as `sh -s -- --dev`. See [Installation options](docs/TECHNICAL.md#installing) for Dev desktop downloads, `mise` installs, and unattended flags. See [Updates and removal](docs/TECHNICAL.md#updates-and-removal) for `lithium doctor` and `lithium uninstall`.

### Windows

Windows x86-64 support is experimental and has no published release binaries yet. Build from source on Windows until releases include a Windows archive. See [Windows](docs/TECHNICAL.md#windows) for current limitations and [Building from source on Windows](docs/DEVELOPMENT.md#building-from-source-on-windows) for build instructions.

## Getting started

Open the desktop app, or run `lithium` from a project folder in your terminal. Choose **Start working on this machine**, enable a signed-in agent, and add your folder. Lithium starts `lithiumd` for you.

Every action works with the mouse, from the command palette (`Ctrl+K`), or through the two-step **Leader** shortcut menu (`Ctrl+Space` on Linux and Windows, `Ctrl+X` on macOS).

- [Getting Started](docs/GETTING-STARTED.md): your first project and day-one essentials.
- [Using Lithium](docs/GUIDE.md): everyday workflows, diffs, Git worktrees, skills, multiple accounts, subscription-pooling proxies, and Linear.
- [Computers and iPhone](docs/MACHINES.md): linking multiple computers and pairing an iPhone.
- [Command and Settings Reference](docs/TECHNICAL.md): install options, CLI commands, settings, files, login services, and keyboard shortcuts.
- [Privacy Policy](PRIVACY.md): what Lithium stores locally and what leaves your machine.

## Connect your machines

Press `Leader s p` to form or join a machine group, and manage its members under **Settings > Group > Members & access**.

Each computer in a group has limited or full access:

- **Limited access.** The default. Does the work agents on your other machines hand it and sees nothing else of the group.
- **Full access.** Opens conversations, files, and terminals on your other computers, sends its agents' work to them, and manages the group.

A machine with full access has two **work switches**, each set on its own. **Run threads on this machine** lets it host projects and start your threads. **Take work from agents on other machines** lets their agents delegate tasks to it. With both off, a laptop drives your other computers and runs no agent itself. Pick one always-on machine with full access as your **hub** to manage group membership and introduce machines when they reconnect.

Tailscale is the simplest way to connect across networks. Lithium finds devices signed in to your own Tailscale account, so you request access once and approve the device on any machine with full access. On a local network, generate a five-minute one-time pairing link instead.

> [!WARNING]
> Pair only your own machines. A machine with full access can run agents under the accounts signed in on your other computers, and [Anthropic's consumer terms](https://www.anthropic.com/legal/consumer-terms) prohibit sharing your login with anyone else.

See [Computers and iPhone](docs/MACHINES.md) for setup steps and [Access and work switches](docs/MACHINES.md#access-and-work-switches) for details on access and hubs.

## License and contributions

Lithium is source-available under [FSL-1.1-MIT](LICENSE.md). You can use it for free at home and at work, and read, modify, and share the code under the license. Offering Lithium or a derivative as a competing commercial product or service requires separate permission. Each version converts to MIT two years after release, and third-party material keeps its own license.

Lithium is an independent product, not endorsed by Anthropic, OpenAI, or Google. Your use of each agent stays under your agreement with its provider.

Before opening a pull request, read [CONTRIBUTING.md](CONTRIBUTING.md). You keep your copyright and let Null.ltd release your contribution under MIT sooner. See [Developing Lithium](docs/DEVELOPMENT.md) to build and test from source.
