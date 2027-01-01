# Getting Started

Lithium puts Claude Code, Codex, and Antigravity in one workspace across your computers, with the same threads and shortcuts in both the desktop and terminal apps. This guide walks you through adding your first project, reviewing an agent edit, and learning the essentials you'll use on day one.

## How Lithium fits together

Three pieces work together on each machine:

- **Your agent CLIs.** `claude`, `codex`, and `agy` do all the AI work under your own accounts, settings, and skills. There is no Lithium account, no relay server, and no analytics.
- **The background daemon (`lithiumd`).** One local daemon owns your agents, terminals, and thread history, so active work keeps going after you close the app.
- **The app.** Both the desktop app and the terminal app connect to `lithiumd`, so you can start a task in one and pick it up in the other.

You'll see three core terms throughout the interface:

- **Project.** A folder on disk that you work in.
- **Thread.** One conversation with an agent inside a project.
- **Workspace.** The center area showing your active thread alongside any open diffs, files, or terminals.

![How Lithium connects apps, the local daemon, agents, and linked machines](ARCHITECTURE.svg)

## Before you start

Install and sign in to at least one provider CLI on the computer that holds your code. If you already use it in a terminal, Lithium reuses that login, config, and set of skills. Otherwise install one and run its command in a terminal to sign in:

| Agent | Command | Install |
| --- | --- | --- |
| Claude Code | `claude` | [Native installer](https://code.claude.com/docs/en/setup) |
| Codex | `codex` | [Codex CLI](https://developers.openai.com/codex/cli/) |
| Antigravity | `agy` | [Antigravity CLI](https://antigravity.google/download) |

Next, [install Lithium](../README.md#installing) on Linux or macOS. If this machine will only control agents running on your other computers, skip the local agent CLIs and go straight to [Machines and Phone](MACHINES.md) after installing Lithium.

## Your first project

This short walkthrough uses a real folder of yours to finish first-launch setup, send a read-only question to an agent, review a small edit, and inspect the diff. The screenshots use Atlas, an example hiking-trail map, and you can follow along in any folder even without Git.

### Choose an agent

Open the desktop app, or run `lithium` from your project folder in a terminal. On the welcome screen, choose **Start working on this machine**.

![Welcome to Lithium with Start working on this machine selected](FIRST-LAUNCH.png)

Select your agent with the arrow keys or mouse and press `Enter`. **Installed · Enable** means Lithium found the CLI on your system. You can leave the others marked **Missing**.

![Choose an agent with Claude installed and Codex and Antigravity missing](FIRST-AGENT.png)

> [!NOTE]
> If an agent you installed still shows as **Missing**, choose **Skip for now**. Open **Settings > This machine > Providers**, choose **Refresh providers**, and enable your agent there.

### Add your folder

After you choose an agent, **Add project** opens. It starts in the folder you ran `lithium` from in the terminal, or in your home folder (`~/`).

Type or paste a path in the box at the top, and press `Tab` to complete a partial folder name when no subfolder is highlighted. To browse the list below, use the arrow keys and press `Enter` to open a highlighted subfolder or move up with `..`. In the desktop app, you can click folders directly. Once the top box shows the folder you want and no subfolder is highlighted, press `Enter` to add it. You can also press `Alt+Enter` at any time to add the path in the box. Lithium creates the folder if it doesn't exist yet.

Want to try a quick question without picking a folder? Choose **Start without a project** to open a thread in a temporary scratch folder. On desktop, click the button; in the terminal app, press `Esc`.

![Add project with the path ending in Atlas, its docs, src and tests folders below it, and no subfolder selected](FIRST-PROJECT.png)

Adding an existing folder leaves your files untouched. The agent works right inside that folder, on its current Git branch if you use Git, and reads the same instructions (`CLAUDE.md`, `AGENTS.md`, and similar files) that it uses outside Lithium.

> [!TIP]
> Skipped setup or want to add another folder later? Press `Ctrl+K` to open the command palette, type `Add project`, and press `Enter`, or press `Leader p n`.

### Choose permissions

The last setup screen asks you to choose a default permission mode for new threads on this machine. Choose **Supervised** so the agent asks before running commands or editing files.

![Permissions with Supervised selected for new conversations on this machine](FIRST-PERMISSIONS.png)

If you skipped setup, **Permissions** opens the first time you try to send a message. Choose a mode, then press `Enter` again to send your draft.

### The workspace at a glance

![The Lithium desktop workspace showing the Projects sidebar, the Atlas thread conversation, and the Details panel](WORKSPACE.png)

Here is how the main window is laid out in both apps:

- **Projects** on the left lists your projects and threads, newest activity first, with **Settings**, **Usage**, and **Help** at the bottom.
- **Workspace** in the center holds your active conversation and any companion panes you open beside it, such as diffs, files, or terminals.
- **Details** on the right shows the thread's permissions, context size, live provider limits, tasks, running commands, subagents, linked pull requests and issues, and loaded skills. Quick buttons at the bottom under **Panes** open **New pane**, **Changes**, and **Terminal**.

You can trigger actions in four ways:

- **Click in the interface.** Buttons, file links, tabs, and dialogs work with the mouse in both apps.
- **Press the `Leader` key.** Press and release `Ctrl+Space` on Linux and Windows, or `Ctrl+X` on macOS, to open the guided shortcut menu (covered in [Finding your way](#finding-your-way)).
- **Press `Ctrl+K`.** Opens the command palette so you can type any action name, such as `Add project` or `Show changes`.
- **Press `Ctrl+P`.** Jumps across projects, threads, commands, settings pages, and messages on the machine running your open thread.

### Send your first message

Now try a read-only question in the message box and press `Enter`:

> What does this project do, and how do I run it locally? Link to the files you used. Don't change anything.

If **Approval waiting** appears in the conversation, press `Tab` to inspect the request. Pick **Allow once** or **Deny** with the arrow keys or mouse, then press `Enter`.

![In the Atlas thread, the agent links to README.md and the Makefile and explains how to start the map with make serve](FIRST-REPLY.png)

Click a file link in the reply to open it in a pane beside the conversation. In Atlas, the `Makefile` explains how to start the app, while `README.md` leaves that step out. Press `Esc` to close the preview pane and return to the thread.

### Make a small change

Send a follow-up in the same thread so the agent can use what it just read:

> Add a short "Run locally" section to README.md with those steps. Change only that file.

When the agent asks to edit `README.md`, press `Tab` to open the approval card and check the path and proposed diff. Longer diffs split into pages, marked with labels like `Page 2 of 2` at the bottom of the preview. Press `Ctrl+PageDown` and `Ctrl+PageUp` to move between pages. Choose **Allow once** to apply the edit, **Deny** to reject it, or **Deny with feedback** to tell the agent what to change.

![Approval card proposing the Run locally edit to Atlas/README.md with Allow once, Deny, and Deny with feedback](FIRST-APPROVAL.png)

### Check the result

Click the `README.md` link in the reply or check it in your editor to verify the new section. If something looks off, ask for a revision in the same thread.

In a Git repository with at least one commit, open the diff by clicking **Changes** under **Panes** in the right panel, or by pressing `Ctrl+K`, typing `Show changes`, and pressing `Enter`. The first view compares your files with the commit where the thread started, so it can include earlier edits. Press `←` to see just the latest turn, and press `Esc` to close the pane.

![The desktop workspace with the Changes pane open beside the Atlas thread, showing five lines added to README.md](FIRST-CHANGES.png)

### Pick up where you left off

Close the app whenever you want, even while an agent is mid-turn. Because `lithiumd` keeps running in the background, your agents and terminals stay alive.

> [!NOTE]
> Quitting the app discards unsent drafts in the message box, so copy anything you haven't sent yet before closing it.

When you reopen Lithium, select the thread in the **Projects** sidebar, or press `Ctrl+P` to pick it under **Recent Threads**. You can also type part of its title and press `Enter`.

![Search for Atlas with Run Atlas locally selected under Threads](FIRST-THREAD.png)

To start a second task in the same project, click **+** next to **Projects** in the desktop sidebar, or press `Ctrl+K`, type `New thread`, and press `Enter`. You get a fresh conversation in the same folder. If you want two threads to edit files at the same time without colliding, use a [Git worktree](#parallel-work-with-git-worktrees).

## Finding your way

You don't need to memorize keyboard chords to get around. Press and release the **Leader** key (`Ctrl+Space` on Linux and Windows, `Ctrl+X` on macOS) to open the shortcut menu. Press a category letter and then an action letter, such as `Leader t n` for a new thread. Pause after either key to read what comes next, or type straight through once a sequence sticks. Unavailable actions are dimmed, and `Esc` steps back.

![The Shortcuts menu in the desktop app, listing ten categories by letter, then Keyboard shortcuts](SHORTCUTS-DESKTOP.png)

![The Thread category inside the Shortcuts menu showing actions such as New thread, Pin thread, and Fork from a reply](SHORTCUTS-DESKTOP-THREAD.png)

The terminal app uses the same categories in the [terminal shortcut menu](SHORTCUTS-TERMINAL.png). Press `Leader k` at any time to open [Keyboard shortcuts](KEYBOARD-SHORTCUTS.png), which puts the shortcuts for your current view at the top.

In-app **Help** lives at the bottom of **Projects**, or press `Leader s h`. Typing in **Help** searches every topic and shortcut using your own keybindings.

![Help in the desktop app on Getting started, showing the search box and list of feature topics](HELP.png)

Inside an embedded terminal, `Ctrl+P` and `Ctrl+K` go to the shell, so use `Leader f f` and `Leader f c` instead. See [Keyboard shortcuts](TECHNICAL.md#keys) in the manual for the complete list of commands and custom keybinding options.

## Day-one essentials

### Agents, models, and permissions

A thread uses one agent and model at a time, and you can switch mid-thread without losing your place. Click the model or permissions pill at the bottom of the message box, type `/model` or `/permissions`, or press `Leader a m` for models and `Leader a p` for permissions. Press `Ctrl+F` in the model picker to star favorites. When you switch to another provider mid-thread, the new agent receives the conversation so far.

| Mode | What the agent can do |
| --- | --- |
| **Supervised** | Asks before running commands or editing files. Good default for everyday work. |
| **Full access** | Runs commands and edits files without asking. Best for trusted tasks or isolated worktrees. |
| **Plan** | Toggle in the permissions picker that asks the agent to propose a plan before changing anything. |

**Auto-accept edits** and **Auto** are also in the permissions picker when you want file edits or routine actions approved without prompts while still reviewing commands.

To add extra Claude Code or Codex logins on a machine, open **Settings > This machine > Providers > Launch options**. See [Usage, limits, and accounts](GUIDE.md#usage-limits-and-accounts) for managing multiple logins and provider limits.

### Writing, steering, and rewinding messages

- **Send and add lines.** Press `Enter` to send, and `Shift+Enter` on desktop or `Ctrl+J` in the terminal app for a new line.
- **Inline menus.** Type `/` for Lithium commands, `$` to pick a skill, and `@` to mention a file in the thread's folder.
- **Attachments.** Drop files onto the conversation, press `Leader m a` on desktop to open your file chooser, or paste an image from your clipboard with your normal paste shortcut on desktop or `Ctrl+V` in the terminal app.
- **While the agent works.** Press `Enter` to steer the running turn with a new note. To wait until the turn finishes, press `Leader m q` or click **Queue**. To stop the turn right away, press `Leader t x` or click **Stop**. Messages that change the model, effort, permissions, or **Plan** setting join the queue instead of steering.
- **Rewind a wrong turn.** Press `Leader m r` to edit and rerun from an earlier message when the provider supports it. In a worktree Lithium created, **Revert files too** also restores tracked files to that point, including your own edits.

### Changes and terminals

- **Diffs and inline comments.** In a Git repository, click **Changes** under **Panes** in the right panel or press `Leader g c`. Press `←` and `→` to move between individual turns and the whole thread. Press `c` in the diff to mark lines and leave a comment that attaches to your next message.
- **Browser.** In the desktop app, choose **New pane** and press `b` to [test a local site beside the conversation](GUIDE.md#using-the-browser). The thread’s machine needs Chromium or Google Chrome.
- **Persistent terminals.** Click **Terminal** in the right panel or press `Leader v t` to open a shell in the thread's folder. Press `Leader v t` again or `Leader w h` to hide it while keeping your processes running, even after you quit Lithium. Press `Leader w x` to close a pane; closing a terminal asks before ending its shell.

### Organizing threads

The icon beside each thread shows its status: working, unread reply, waiting for your approval or answer, or failed.

To see what needs your attention across projects, open **Settings > This machine > Interface > Sidebar** and set **Thread grouping** to **By status**. You'll see **Needs you**, **Working**, then **Idle**. Press `Leader v g` to switch between status and project grouping.

To tidy up finished threads, open thread actions under `Leader t` or right-click a thread on desktop:

- **Pin** keeps a thread at the top of the list.
- **Settle** moves it to the **Settled** shelf at the bottom until a new message brings it back.
- **Archive** hides it from **Projects** and search and ends its terminals. Restore archived threads anytime from **Settings > Archive**.

## Optional setup

Lithium works in any folder without version control or an issue tracker. If you want diffs, isolated branches, GitHub pull requests, or Linear issues inside your threads, configure Git, GitHub, or Linear on the machine that holds your code.

### Git and GitHub

Lithium runs your system `git` binary with your existing Git config, SSH keys, or credential helper. You don't need to configure Git inside Lithium. Once a project folder is a Git repository with at least one commit, you get single-turn and whole-thread diffs under **Changes**, isolated branches through worktrees, and **Git actions** (`Leader g g`) for staging, committing, and pushing.

If you host code on GitHub and want to open, review, watch, and merge pull requests inside Lithium, install the [GitHub CLI](https://cli.github.com/) (`gh`) on the machine that holds your repos and sign in:

```sh
gh auth login
```

If you push over HTTPS instead of SSH, run `gh auth setup-git` as well so Git reuses that login when Lithium pushes or clones a repository.

### Parallel work with Git worktrees

Two threads in the same folder edit the same working tree and can overwrite each other's changes. Starting a thread in a Git worktree gives it a separate checkout on its own branch under `~/.lithium/worktrees`, so parallel work stays isolated.

| Before your first message | Where the thread runs | When to use it |
| --- | --- | --- |
| **Same folder (branch)** (`Leader g b`) | Checks out the branch in your project folder for every thread using that folder. | Quick tasks or one active edit at a time. |
| **New worktree** (`Leader g w`) | Creates a separate checkout on a new branch from your chosen base branch, without uncommitted local edits. | Running two or more coding tasks in the same repo at once. |

See [Git, worktrees, and pull requests](GUIDE.md#git-worktrees-and-pull-requests) for cleaning up worktrees on archive, project setup commands, syncing Git-ignored files, committing, and reviewing pull requests.

### Linear

Connect Linear if you want to link issues to threads or let agents read, file, edit, and comment on them.

1. Create a personal API key in Linear at [linear.app/settings/account/security](https://linear.app/settings/account/security).
2. In Lithium, open **Settings > Group > Linear** (`Leader s s`) and paste the key. If you link more computers later, full members share this connection while Worker machines never receive the key.
3. Open **Issues** in a project with `Leader p i` and press `t` to choose which Linear teams belong to that project.

Once a project has teams assigned, press `l` in **Issues** to link an issue to your current thread, or press `n` to start a new thread from an issue. See [Linear issues](GUIDE.md#linear-issues) for more.

## Where to go next

- [User Guide](GUIDE.md): side chats, forks, handoffs, checkpoints, subagents and delegation, skills libraries, multiple accounts, subscription-pooling proxies, Linear issues, and scheduled tasks.
- [Machines and Phone](MACHINES.md): link your computers over Tailscale or a local network, assign machine roles, and pair an iPhone.
- [Manual](TECHNICAL.md): install options, CLI flags, settings, file paths, login services, and the full keyboard shortcut table.
