# Lithium

**One home for all your coding agents, across all your machines.**

Run Claude Code, Codex, and Antigravity in the terminal or desktop app on Linux and macOS. Switch computers mid-task, delegate work across providers, and keep agents and terminals running after you close the app. An iPhone app is in development.

[![Side by side in Lithium, Codex fixes an installer on Linux and Claude Code tests it on a Mac mini.](docs/DELEGATION.svg)](docs/DELEGATION.svg?raw=true)

[Install](#installing) · [Getting started](docs/GETTING-STARTED.md) · [Connect your machines](#connect-your-machines) · [Manual](docs/TECHNICAL.md) · [Discord](https://discord.gg/qnjBDr5WDX) · [Report a bug](https://github.com/john-ezra/lithium/issues/new?template=bug_report.yml) · [Request a feature](https://github.com/john-ezra/lithium/issues/new?template=feature_request.yml) · [Privacy](PRIVACY.md)

## Put your machines to work together

Say your installer breaks on macOS, and you keep checkouts on a Linux desktop and a Mac mini.

- **Linux desktop.** Codex pushes a fix to a branch and asks Claude Code to test it on the Mac.
- **Mac mini.** Claude Code checks out the branch, runs the installer, and reports back to Codex.
- **Laptop.** Watch both agents side by side, comment on the diff, and merge the pull request. Your laptop needs neither Git nor local agents.

By default, Lithium [asks Linux and macOS to stay awake](docs/TECHNICAL.md#keeping-a-machine-awake) on the machines doing the work. A laptop used only to watch can sleep.

## Check your agent's work

[![A conversation beside a diff that spaces out webhook retries, with a question on line 13 and test results below.](docs/CODE-REVIEW.svg)](docs/CODE-REVIEW.svg?raw=true)

- Inspect diffs for one turn or the whole thread, mark lines, and attach a question to your next message.
- Open a linked GitHub pull request to read the diff, check CI, reply to reviewers, rerun failed jobs, or merge. Agents can also watch a PR for new reviews and failures.
- Open file paths from chat at the exact line, preview Markdown, or enlarge screenshots.
- Run persistent terminals beside the diff in the same checkout your agent uses, even on another machine.

## On one machine or several

- Add separate Claude and Codex logins, or [route through a proxy](docs/TECHNICAL.md#proxies) per thread, by default, or for every request on a machine.
- Fork from a reply, open a side chat, switch providers mid-thread, or start in a scratch folder and turn it into a project later.
- Isolate parallel threads in Git worktrees with a setup command, sync chosen Git-ignored files, and save project secrets in a masked dialog.
- Keep one [agent library](docs/TECHNICAL.md#agent-configuration) across machines, symlinked into each provider's native folders.
- Track live limits, loaded skills, and group [tokens and estimated API cost](docs/TECHNICAL.md#tokens-and-cost) with `/usage`.
- Link Linear issues, schedule recurring prompts, save pane layouts per thread, and update machines remotely.

Machines connect directly over encrypted links with no relay, no Lithium account, and no analytics. Agents talk straight to their providers unless you route them through a proxy.

## Installing

Lithium runs on Linux x86-64, Linux ARM64, and Apple silicon Macs. [Windows x86-64](docs/TECHNICAL.md#windows) is experimental. You need neither a compiler nor Node.js.

On Linux, the desktop and terminal installs share one `lithiumd` daemon, so you can add the other interface later without losing work. On macOS, the desktop app bundles the daemon and terminal app together.

Install Lithium first, then enable agents on the machines that run them. Skip this table on a controller-only laptop.

| To use | You need |
| --- | --- |
| Codex | Signed-in `codex` |
| Claude Code | Signed-in `claude` via the [native installer](https://code.claude.com/docs/en/setup) |
| Antigravity | Signed-in `agy` |
| Git repositories | `git` on each machine with a checkout |
| GitHub pull requests | Signed-in `gh` where the thread runs |

### Desktop app

- **macOS on Apple silicon.** Download [Lithium for Mac](https://github.com/john-ezra/lithium/releases/latest/download/lithium-desktop-macos-arm64.dmg), drag **Lithium** to **Applications**, and open it. Skip the terminal install below.
- **Linux.** Download [Linux x64](https://github.com/john-ezra/lithium/releases/latest/download/lithium-desktop-linux-x64.tar.gz) or [Linux ARM64](https://github.com/john-ezra/lithium/releases/latest/download/lithium-desktop-linux-arm64.tar.gz), extract the archive, and run **Install Lithium**.

See [the desktop download](docs/TECHNICAL.md#the-desktop-download) for Dev builds and existing installs.

### Terminal on Linux and macOS

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
```

For a daemon-only server, pass `--headless`:

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh -s -- --headless
```

See [the install script](docs/TECHNICAL.md#the-install-script) for Dev builds, `mise`, unattended flags, and [migrating from the older combined package](docs/TECHNICAL.md#from-the-older-combined-package).

### Windows

Windows builds are experimental and not published to releases yet. [Build from source](docs/TECHNICAL.md#building) on Windows until one is. Once published, install from PowerShell:

```powershell
irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1 | iex
```

Run `lithium doctor`, or `lithiumd doctor` without the terminal app, to check your install. Run `lithium uninstall` to remove Lithium; it previews changes and keeps local data by default. See [checking an installation](docs/TECHNICAL.md#checking-an-installation) and [uninstalling](docs/TECHNICAL.md#uninstalling).

## Getting started

Open the desktop app or run `lithium` in your project folder. Choose **Start working on this machine**, enable a signed-in agent, and add your folder. The local daemon starts on its own.

![Lithium offers local work, forming a group with another machine, and joining an existing group](docs/FIRST-LAUNCH.png)

Follow [Your first project](docs/GETTING-STARTED.md#your-first-project) to ask how your project runs, check the answer against your files, and review a small change. You can follow along without Git.

Press and release **`Ctrl+Space`**, or **`Ctrl+X`** on macOS, to open the shortcut menu. This first key is the *leader*. Follow it with a category letter and an action letter, like `Leader t n` for a new thread or `Leader s h` for in-app **Help**. Use `Ctrl+P` to search everything, `Ctrl+K` for commands, and `Leader k` for **Keyboard shortcuts**.

See the [technical manual](docs/TECHNICAL.md) for CLI commands, configuration, keybindings, and building from source.

## Connect your machines

Press `Leader s p` to form or join a group. Its members and their roles are under **Settings > Group > Members & roles**. Pair only your own machines. Full members can run agents under the accounts signed in on other machines, and [Anthropic's terms](https://www.anthropic.com/legal/consumer-terms) prohibit sharing yours.

Tailscale is the easiest way to connect. It finds Lithium on devices signed in to your own Tailscale account; request access once and approve the device on any full member. On a local network, generate a five-minute one-time pairing link instead.

Pick one always-on full member as your **hub** to manage membership and introduce machines. Each machine gets a role, defaulting to **Worker** for delegated tasks only. Set a machine to **Both** for local agents and full access, or **Controller** to drive remote projects without local agents. See [machine roles](docs/TECHNICAL.md#what-a-machine-is-for).

## License and contributions

Lithium is source-available under [FSL-1.1-MIT](LICENSE.md). You can use it for free at home and at work, and read, modify, and share the code under the license. Offering Lithium or a derivative as a competing commercial product or service needs separate permission. Each version converts to MIT two years after release. Third-party material keeps its own license.

Lithium is an independent product, not endorsed by Anthropic, OpenAI, or Google. Your use of each agent stays under your agreement with its provider.

Before opening a pull request, read [CONTRIBUTING.md](CONTRIBUTING.md). You keep your copyright and let Null.ltd release your contribution under MIT sooner.
