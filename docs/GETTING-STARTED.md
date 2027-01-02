# Getting Started

## Quick start

Ask an agent about a folder on your computer. You can use the desktop app or the terminal app, and you don't need a Git repository.

If Lithium is already running, [go straight to your first message](#ask-your-first-question).

### Before you start

[Install Lithium](../README.md#installing) on Linux or macOS. If you already use Claude Code, Codex, or Antigravity in a terminal, Lithium can use that login. Otherwise, install one of these tools and run its command in a terminal to sign in.

| Agent | Command |
| --- | --- |
| [Claude Code](https://code.claude.com/docs/en/setup) | `claude` |
| [Codex](https://developers.openai.com/codex/cli/) | `codex` |
| [Antigravity](https://antigravity.google/download) | `agy` |

Sign in on the computer that will run the agent. If you only want to control another computer from here, [connect your machines](MACHINES.md#pairing-machines) instead.

### Start a conversation

1. Open Lithium or run `lithium` in a terminal. Choose **Start working on this machine**.
2. Select your installed agent and press `Enter`.
3. In **Add project**, paste a folder path and press `Alt+Enter`. To try Lithium without a project, press `Esc` here during setup.
4. Choose **Supervised** so you can review requests to run commands or edit files.

### Ask your first question

Type a message and press `Enter`. Each conversation is a **thread**. Try asking about the folder you just opened.

> What's in this folder? If it's a project, how do I run it locally? Don't change any files.

If the folder is empty, try asking for a short project outline instead. When the agent asks for approval, press `Tab` to review the request. Choose **Allow once** or **Deny** and press `Enter`.

You can keep asking questions in the same thread. Next, [try a small edit and check the result](#make-a-small-change).

## Your first project

In this example, you'll ask an agent how to run Atlas, a hiking map, then have it add the missing instructions to the README. Use a folder of your own. If you've already added it, [send your first message](#send-your-first-message).

### Choose an agent

Open the desktop app, or run `lithium` from your project folder in a terminal. On the welcome screen, choose **Start working on this machine**.

![Welcome to Lithium with Start working on this machine selected](FIRST-LAUNCH.png)

Select your agent with the arrow keys or mouse and press `Enter`. **Installed · Enable** means Lithium found the CLI on your system. You can leave the others marked **Missing**.

![Choose an agent with Claude installed and Codex and Antigravity missing](FIRST-AGENT.png)

> [!NOTE]
> If an agent you installed still shows as **Missing**, choose **Skip for now**. Open **Settings > This machine > Providers**, choose **Refresh providers**, and enable your agent there.

### Add your folder

After you choose an agent, **Add project** opens. It starts in the folder you ran `lithium` from in the terminal, or in your home folder (`~/`).

Paste a path and press `Alt+Enter` to add it. Lithium creates the folder if it doesn't exist yet.

To browse, use the arrow keys and `Enter` to open a folder or move up with `..`. You can also click folders in the desktop app. When no row is highlighted, `Tab` completes the name and `Enter` adds the folder in the box.

During setup you can also press `Esc` or click **Start without a project** on desktop. Lithium gives the thread [a folder of its own](GUIDE.md#working-without-a-project) when you send your first message.

![Add project with the path ending in Atlas, its docs, src and tests folders below it, and no subfolder selected](FIRST-PROJECT.png)

Adding an existing folder leaves your files untouched. The agent works right inside that folder, on its current Git branch if you use Git, and reads the same instructions (`CLAUDE.md`, `AGENTS.md`, and similar files) that it uses outside Lithium.

> [!TIP]
> Skipped setup or want to add another folder later? Press `Ctrl+K` to open the command palette, type `Add project`, and press `Enter`.

### Choose permissions

The last setup screen asks you to choose a default permission mode for new threads on this machine. Choose **Supervised** so the agent asks before running commands or editing files.

![Permissions with Supervised selected for new conversations on this machine](FIRST-PERMISSIONS.png)

If you skipped setup, choose an agent and permissions when prompted. Press `Enter` again to send your draft.

### Send your first message

Ask about the project in the message box and press `Enter`.

> What does this project do, and how do I run it locally? Link to the files you used. Don't change anything.

If **Approval waiting** appears in the conversation, press `Tab` to inspect the request. Pick **Allow once** or **Deny** with the arrow keys or mouse, then press `Enter`.

![In the Atlas thread, the agent links to README.md and the Makefile and explains how to start the map with make serve](FIRST-REPLY.png)

Click a file link in the reply to open it in a pane beside the conversation. In Atlas, the `Makefile` explains how to start the app, while `README.md` leaves that step out. Press `Esc` to close the preview pane and return to the thread.

### Make a small change

In the same thread, ask the agent to write down what it found. If you're working in an empty folder, ask for a new README with a short description of what you plan to build.

> Add a short "Run locally" section to README.md with those steps. Change only that file.

When the agent asks to edit `README.md`, press `Tab` to review the path and proposed changes. Use `Ctrl+PageDown` and `Ctrl+PageUp` for longer changes.

Choose **Allow once** to apply the edit or **Deny** to reject it. If the agent offers **Deny with feedback**, you can explain what to change.

![Approval card proposing the Run locally edit to Atlas/README.md with Allow once, Deny, and Deny with feedback](FIRST-APPROVAL.png)

### Check the result

Click the `README.md` link in the reply or check it in your editor to verify the new section. If something looks off, ask for a revision in the same thread.

In a Git repository with at least one commit, open the diff by clicking **Changes** under **Panes** in the right panel, or by pressing `Ctrl+K`, typing `Show changes`, and pressing `Enter`. The first view compares your files with the commit where the thread started, so it can include earlier edits. Press `←` to see just the latest turn, and press `Esc` to close the pane.

![The desktop workspace with the Changes pane open beside the Atlas thread, showing five lines added to README.md](FIRST-CHANGES.png)

### Pick up where you left off

Close the app whenever you want, even while an agent is mid-turn. Because `lithiumd` keeps running in the background, your agents and terminals stay alive.

> [!NOTE]
> Quitting the app discards unsent drafts in the message box, so copy anything you haven't sent yet before closing it.

When you reopen Lithium, select the conversation in the **Threads** sidebar, or press `Ctrl+P`, type part of its title, and press `Enter`.

![Search for Atlas with Run Atlas locally selected under Threads](FIRST-THREAD.png)

To start a second task in the same project, click **+** next to **Threads** in the desktop sidebar, or press `Ctrl+K`, type `New thread`, and press `Enter`. You get a fresh conversation in the project. If you want two threads to edit files at the same time without colliding, use a [Git worktree](GUIDE.md#worktrees).

## Finding your way

The desktop and terminal apps share the same projects, conversations, and most shortcuts. You can start a task in one app and pick it up in the other.

### The workspace at a glance

![The Lithium desktop workspace showing the Threads sidebar, the Atlas thread conversation, and the Details panel](WORKSPACE.png)

- **Threads** on the left groups conversations by project or [by status](GUIDE.md#organizing-threads). **Settings**, **Usage**, and **Help** are at the bottom.
- **Workspace** in the center holds your active conversation and any companion panes you open beside it, such as diffs, files, or terminals.
- **Details** on the right shows the thread's permissions, context size, live provider limits, tasks, running commands, subagents, linked pull requests and issues, and loaded skills. Quick buttons at the bottom under **Panes** open **New pane**, **Changes**, and **Terminal**.

### Find a command

- **Click in the interface.** Buttons, file links, tabs, and dialogs work with the mouse in both apps.
- **Press the `Leader` key.** Press and release `Ctrl+Space` on Linux and Windows, or `Ctrl+X` on macOS, to open the guided shortcut menu.
- **Press `Ctrl+K`.** Opens the command palette so you can type any action name, such as `Add project` or `Show changes`.
- **Press `Ctrl+P`.** Jumps across projects, threads, commands, settings pages, and messages on the machine running your open thread.

### Shortcuts and search

After the leader, press a category letter and then an action letter. For example, `Leader t n` starts a new thread. Pause after either key to read what comes next, or type straight through once a sequence sticks. Unavailable actions are dimmed, and `Esc` steps back.

![The Shortcuts menu in the desktop app, listing ten categories by letter, then Keyboard shortcuts](SHORTCUTS-DESKTOP.png)

![The Thread category inside the Shortcuts menu showing actions such as New thread, Pin thread, and Fork from a reply](SHORTCUTS-DESKTOP-THREAD.png)

The terminal app uses the same categories in the [terminal shortcut menu](SHORTCUTS-TERMINAL.png). Press `Leader k` at any time to open [Keyboard shortcuts](KEYBOARD-SHORTCUTS.png), which puts the shortcuts for your current view at the top.

Click **Help** at the bottom of the **Threads** sidebar, or press `Leader s h`. Typing in **Help** searches every topic and shortcut using your own keybindings.

![Help in the desktop app on Getting started, showing the search box and list of feature topics](HELP.png)

Inside an embedded terminal, `Ctrl+P` and `Ctrl+K` go to the shell, so use `Leader f f` and `Leader f c` instead. See [Keyboard shortcuts](TECHNICAL.md#keyboard-shortcuts) for the complete list of commands and custom keybinding options.

### Day-one essentials

- [Pick a model](GUIDE.md#models-and-effort) with `/model` and [choose what needs approval](GUIDE.md#permissions) with `/permissions`.
- [Steer a running agent](GUIDE.md#messages) with `Enter`, queue the message with `Leader m q`, or stop the turn with `Leader t x`.
- [Review changes](GUIDE.md#reviewing-changes) with `Leader g c` in a Git repository.
- [Open a terminal](GUIDE.md#terminals) with `Leader v t`. Press the same keys again to hide it and leave the shell running.
- [Organize threads](GUIDE.md#organizing-threads) with `Leader t`. Settle a thread to put it aside, or pin it to keep it in view.

### How Lithium fits together

A **project** tells Lithium which folder to work in. A thread can also start [without a project](GUIDE.md#working-without-a-project). The **workspace** holds the conversation and the panes you open beside it.

The app connects to a background program called `lithiumd` on your computer. It keeps your thread history and runs your agents and terminals, even after you close the app. The agents use their own accounts, settings, and skills. Lithium has no account of its own, relay server, or analytics.

![How Lithium connects apps, the local daemon, agents, and linked machines](ARCHITECTURE.svg)

### Where to go next

In the desktop app, choose **New pane** and press `b` to [test a local site beside the conversation](GUIDE.md#browser). The thread’s machine needs Chromium or Google Chrome.

To work in parallel, [give each thread its own Git worktree](GUIDE.md#worktrees) or [delegate part of a task](GUIDE.md#subagents). You can also [link a Linear issue](GUIDE.md#linear-issues), [open a pull request](GUIDE.md#github-pull-requests), or [pair your iPhone](MACHINES.md#pairing-a-phone).
