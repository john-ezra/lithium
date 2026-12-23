# Lithium

**One home for all your coding agents, across all your machines.**

Work with Claude Code, Codex, and Antigravity in one terminal interface. Whichever agent you choose, you use the same tools to [review changes](#check-your-agents-work), run commands, and manage pull requests.

[![Side by side in Lithium, Codex fixes an installer on Linux and Claude Code tests it on a Mac mini.](docs/DELEGATION.svg)](docs/DELEGATION.svg?raw=true)

Agents can delegate work across providers, even on a single machine. Tell Codex, "Ask Claude Code to review your changes before you open a pull request." Claude Code reports back to Codex, and you can follow both conversations side by side.

Switch computers in the middle of a task. Open the same conversation on another connected machine and pick up where you left off. The agent keeps working, with the same files and terminals, right where it started.

The Linux desktop app is experimental. A macOS desktop app and a mobile app are planned.

[Install Lithium](#installing) · [Connect your machines](#connect-your-machines) · [Manual](docs/TECHNICAL.md) · [Report a bug](https://github.com/john-ezra/lithium/issues/new?template=bug_report.yml) · [Request a feature](https://github.com/john-ezra/lithium/issues/new?template=feature_request.yml) · [Privacy policy](PRIVACY.md)

## Put your machines to work together

Your installer fails on macOS. You have a copy of the repository on your Linux desktop and another on your Mac mini.

- **Linux desktop.** Codex pushes a fix to a branch and asks Claude Code to test it on the Mac.
- **Mac mini.** Claude Code checks out the branch, runs the installer, and reports back to Codex.
- **Laptop.** You can follow both agents, comment on the diff, and merge the pull request. Your laptop doesn't even need Git.

## Check your agent's work

[![A conversation and terminal showing lap times beside a diff with a comment on line 16.](docs/CODE-REVIEW.svg)](docs/CODE-REVIEW.svg?raw=true)

- **Diff view.** Press `Ctrl+X`, then `c`, to see what changed in a single turn or across the whole thread. Compare the old and new code side by side or in one column.
- **Line comments.** Mark lines in the diff and ask, "What if two samples have the same distance?" Your next message to the agent includes both the question and the code.
- **GitHub pull request viewer.** Press `Ctrl+X`, then `p`, to see a linked pull request's diff and CI results. Reply to reviewers, rerun failed checks, or merge without leaving the thread.
- **Files and images.** Open a file at the line your agent mentions, [preview Markdown](docs/TECHNICAL.md#markdown-files), or enlarge a screenshot in the conversation.
- **Built-in terminals.** Run tests beside the diff in the same checkout your agent uses, even on another machine.

## On one machine or several

- **Skills & Instructions.** [Choose a library](docs/TECHNICAL.md#agent-configuration) in Settings and turn skills on for the machines that need them. Lithium sends new skills and updates to those machines, adds missing links for enabled providers and shows what each provider can use. The same links work in standalone sessions.
- **Work in parallel.** Give each conversation its own Git worktree so two agents can edit the same repository independently. Lithium can run your setup command in each new worktree.
- **Follow running work.** See which commands an agent is waiting for and which keep running in the background, including on other machines.
- **Watch pull requests.** Ask your agent to watch for failed checks and new reviews while you work on something else.

Each machine keeps working when you close Lithium. Your machines connect directly. Lithium has no account of its own, runs no relay, and sends no analytics. Your agents use their existing logins and talk to their providers.

## Installing

Lithium runs on Linux (x86-64 or ARM64) and macOS (Apple silicon). The experimental Windows build (x86-64) is tested on Windows 11 and has [known gaps](docs/TECHNICAL.md#windows). You can install and run Lithium without a compiler, Node.js, npm or the Claude Agent SDK.

You can install Lithium first and [add agents later](docs/TECHNICAL.md#what-each-machine-needs). Install only the tools you use on each machine. If you only control other machines from here, skip this table.

| To use | You'll need |
| --- | --- |
| Codex | Signed-in `codex` |
| Claude Code | Signed-in `claude` ([native installer](https://code.claude.com/docs/en/setup)) |
| Antigravity | Signed-in `agy` |
| Git repositories | `git` on each machine with a checkout |
| GitHub pull requests and checks | Signed-in `gh` where the thread runs |

On Linux and macOS, run the installer on each machine.

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
```

An installation from before Lithium came as separate packages needs a one-time move, which the same command makes after asking. See [from the older combined package](docs/TECHNICAL.md#from-the-older-combined-package).

Use the arrow keys to move and Space to select. Press Enter to review your choices and Enter again to install. Escape goes back. Q cancels.

- **Stable** is selected by default. Choose **Dev** to try changes earlier.
- Every installation includes the daemon. Keep the **Terminal interface** selected, add the **Desktop app (experimental)** on Linux, or choose both. For a machine you use only through another computer, you can leave both off.
- **Start the Lithium background server at login (recommended)** starts the daemon now and whenever you log in. Neither interface opens. You can turn this off during installation or later in Settings. Connecting machines is a separate step.
- **Add ~/.local/bin to your PATH (recommended)** appears when that folder, which holds the commands, is missing from your `PATH`. It adds one line to your shell's startup file so that a new terminal finds `lithium`. Turn it off and the installer ends with the command that adds the line, for you to run yourself.

Run `lithium` to open the terminal interface or open Lithium from the desktop launcher. If the installer said your `PATH` changed, open a new terminal first.

Where [mise](https://mise.jdx.dev) is installed, the menu also offers **Install with mise**, and `--mise` chooses it without the menu. mise then holds the programs as tools of its own, declared in your mise configuration so that it can set up another machine, and Lithium has mise install their updates. See [packages held by mise](docs/TECHNICAL.md#packages-held-by-mise).

To move an installation from the installer's folders to mise or back, run the command again with `--mise` or `--no-mise`, or change **Install with mise** in the menu. The installer shows what the move ends and asks first. Your conversations and settings stay, and a login service keeps its settings. See [moving between owners](docs/TECHNICAL.md#moving-between-owners).

To add the desktop app later, run the same command again. The installer marks the terminal interface as **already installed**. Select the desktop app to add it without restarting the server or changing your startup preference.

To remove Lithium, run `lithium uninstall`. You can also run `lithiumd uninstall`, even on a machine without the terminal interface. Both list what they will remove and ask first. A full uninstall also takes the machine out of its group. Keep your data to reopen the same threads after reinstalling, or choose to clean up local data. You can export your agent configuration and skills to `~/Lithium-Config/` and decide which scratch projects and worktrees to keep. For scripts, `--yes` keeps all local data and `--purge --yes` deletes private data while keeping the agent library and work. Add `--tui` or `--desktop` to remove just that interface and leave the daemon running. The commands work the same where mise holds the programs. See [uninstalling](docs/TECHNICAL.md#uninstalling).

For a daemon-only machine on your Tailscale account, run `lithiumd service install --kind both` before starting work to allow your own devices to connect. On the other computer, [form a group](#connect-your-machines) and choose the daemon-only machine as hub if it stays online. For a one-time pairing link, install the terminal interface here too.

No release carries a Windows archive yet. Until one does, [build the archive](docs/TECHNICAL.md#building) on Windows and unpack it where you want Lithium. Once one does, install from PowerShell instead. The script needs `tar`, which Windows 10 and later include, and adds Lithium to your `PATH` for each terminal opened after it.

```powershell
irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1 | iex
```

See [installation options](docs/TECHNICAL.md#the-install-script) for unattended installs and custom paths.

## First launch

![Lithium offers local work, forming a group with another machine and joining an existing group](docs/FIRST-LAUNCH.png)

Run `lithium` in a terminal or open the desktop app. Lithium starts the daemon automatically. The terminal shortcuts work in macOS Terminal without changing how Option types symbols.

1. Choose **Start working on this machine**, [**Form a group with another machine**](#connect-your-machines) or [**Join an existing group**](#connect-your-machines). A controller needs no local agent.
2. If you need an agent, enable one where the work will run. Use the agent’s own CLI there to sign in.
3. Open an existing project or conversation in the group. On an empty machine, add a project folder or press `Esc` to start without one.
4. Choose permissions before sending your first message in a new conversation. **Supervised** asks before commands and file changes. The choice sets the default for new conversations on the computer shown.

If you quit during setup, Lithium resumes where you left off. Choose **Skip for now** to look around. In a new thread, press `Ctrl+X` then `m` to [choose an agent later](docs/TECHNICAL.md#choosing-providers).

Agents and terminals keep running when you close the app, lock the screen or let the display turn off. Change **Start server at login** in [Settings > Environments](docs/TECHNICAL.md#running-as-a-service) to choose whether the background server starts when you sign in. After a reboot, you may need to sign in before another machine can connect.

After switching accounts in a provider’s CLI, choose **Refresh providers** under its machine in **Settings > Providers** to update models and usage limits.

## Your first project

In the terminal interface, press `Ctrl+X` and release both keys. Pause to see the shortcuts available here, or press the next key right away. The guide stays open until you choose a key or press `Esc`. For example, `Ctrl+X m` opens the model picker. In the desktop app, press `F1` to see its shortcuts.

1. If you skipped adding a project, press `Ctrl+L` to open the projects list, then `a` to add a folder.
2. Use `Ctrl+X m` to change the agent or model and `Ctrl+X y` to change permissions.
3. Ask “How do I run the tests for this project?” and press `Enter`.
4. Press `Ctrl+T` to try the command in a terminal beside the answer. Inside that terminal, press `Ctrl+X t` to return to the conversation. The shell keeps `Ctrl+T`.

Use `Ctrl+J` for a new line and `Ctrl+X Shift+X` to stop the agent.

Use `Ctrl+X [` and `Ctrl+X ]` to step through threads, or `Ctrl+X {` and `Ctrl+X }` to switch projects. Outside the embedded terminal, `Ctrl+X -` goes back and `Ctrl+X =` goes forward. Selecting a project returns to the last thread you visited there. Press `Ctrl+N` in a thread or `n` in the projects list to start a new one.

Press `Ctrl+P` to find an action, project or thread. Type `>` to search just actions. You can see the shortcut, the slash command and where the action will run. Press `Ctrl+X ,` or click **Settings** at the foot of the projects column, then type to find a setting. `F1` or `Ctrl+X /` shows [the keys for the current view](docs/TECHNICAL.md#keys).

If your terminal sends Alt shortcuts, they still work. See the [full list and how to change shortcuts](docs/TECHNICAL.md#keys).

In the message box, type `/` to direct the conversation, `$` to use an agent skill or `@` to find a file. Try `/model` to open the same picker as `Ctrl+X m`. Use `/side How does this work?` to ask a question in a side chat. To start an empty side chat and leave your draft in place, press `Ctrl+X Shift+A` or choose **Start a side chat** in search.

When an agent asks a question or needs approval, keep typing. Press `Tab` to review the request. Use the arrows to pick an answer and Enter to send it. Esc returns to your draft. Each request opens with nothing selected.

For a private project request, press `Tab` to check the files and machines involved. Use the arrows to select **Approve** and press Enter, or paste a requested key into the masked field and press Enter. Esc declines. The key stays out of the conversation. Commands with access to its file can read it.

`Ctrl+C` quits Lithium. In a live terminal it interrupts the foreground program. If you have unsent work in any thread, Lithium asks before discarding it. Use the arrows to select a choice, `Enter` to act or `Esc` to go back. Your agents keep working. Run `lithium` again and press `Ctrl+L` to return to a conversation.

## Connect your machines

On the new computer, choose the path that matches the computers you already use. You can return to these choices with `Ctrl+P` or in **Settings > Environments**.

- **Form a group with another machine** if you’ve been using Lithium on one computer. Pick either computer as the **hub**. It manages membership, settings and projects, so choose one that usually stays online.
- **Join an existing group** if your computers already work together. Check the hub and member names. You can join through any member that can reach the hub.

Both paths offer two ways to connect.

- **Tailscale (recommended)** finds Lithium on devices signed in to your Tailscale account. If asked, open **Settings > Environments** on the other machine and choose **Allow my Tailscale devices**, then **Check again** on the new one. You can also use a link if you require a code.
- **Local network** uses a private link. On the other computer dismiss Welcome if needed, press `Ctrl+P`, choose **Create pairing link**, allow local network access if asked and choose **Copy pairing link**. Paste it on the new computer and press Enter. The link works once for five minutes. Lithium never scans the local network.

Keep the link private. Only connect computers you trust with your files, conversations and terminals. To stop listening on local networks, go to **Settings > Environments**, select this machine and turn off **Local network**.

Choose **Controller** on a laptop you’ll use only to send work to other machines. Choose **Worker** to take delegated tasks, or **Both** to host projects and start conversations here too. Review the group and any changes to network access before you confirm. You can [change the kind later](docs/TECHNICAL.md#what-a-machine-is-for).

For the example above, form a group with the desktop and Mac mini, then join it from the laptop as a controller.

Enable Codex on the desktop and Claude on the Mac mini. You can select a linked machine in **Environments** and press `E` to enable its providers. Add the repository folder on the desktop first.

Ask an agent with full access outside plan mode, “Set up this project on the Mac mini.” It can find an existing [checkout](docs/TECHNICAL.md#where-a-project-lives) or clone the repository using the Mac’s Git sign-in. To add an existing clone yourself, press `Ctrl+L`, then `A`, choose the Mac and select the folder.

On the laptop, press `Ctrl+L` and open the project. Its threads stay on the machines that run them. If you have checkouts on several machines set to **Both**, you can [choose where to start a new thread](docs/TECHNICAL.md#where-a-project-lives).

## More you can do

- Start without a project and turn the conversation's folder into one later.
- Fork from a reply or open a side chat while your agent works.
- Change model or provider partway through a thread. The new agent is given the conversation so far.
- Choose how much tool activity to see. Follow elapsed time, available reasoning summaries, loaded skills, usage limits, and each thread’s estimated API cost. Use `/usage` to see [tokens and estimated cost](docs/TECHNICAL.md#tokens-and-cost) across all your machines.
- Arrange a [workspace for each thread](docs/TECHNICAL.md#thread-workspaces). Press `Ctrl+X r` to split, resize or move panes.
- Run multiple terminals per thread. See what a shell or program reports even while its pane is hidden.
- Switch threads with drafts intact while the interface is open, or start fresh with an editable handoff.
- Connect [Linear](docs/TECHNICAL.md#linear) once for the group to manage issues and projects.
- Ask an agent to set up a project on another machine. Review the [private files to share](docs/TECHNICAL.md#project-environments) and enter missing keys in a masked dialog. Adjust the choices under **Settings > Projects**.
- Schedule agents to run recurring tasks.
- Share favorite models and [display preferences](docs/TECHNICAL.md#shared-preferences) across machines.
- [Check for Lithium updates on startup](docs/TECHNICAL.md#upgrading) across the group. Update one machine or all that are ready.
- Choose which reachable machines start the background server at login from any member of the group.

See the [technical manual](docs/TECHNICAL.md) for configuration, command-line options, and building Lithium from source.

## License and contributions

Lithium is source-available under [FSL-1.1-MIT](LICENSE.md). You can use it for free at home and at work, including to build commercial software. You can read, modify and share the code under the license. You need separate permission to offer Lithium or a derivative as a competing commercial product or service.

Each version also becomes available under MIT two years after we first make that version available. Third-party material keeps its own license.

Before submitting a change, read the [contributor agreement](CONTRIBUTING.md). You keep your copyright and allow us to release your contribution as part of Lithium under MIT sooner.
