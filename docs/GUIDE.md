# User Guide

This guide covers everyday workflows in Lithium once you have it running. If you're setting Lithium up for the first time, start with [Getting Started](GETTING-STARTED.md). To link several computers or pair an iPhone, see [Machines and Phone](MACHINES.md). For CLI flags, file paths, and the full keymap, see the [technical manual](TECHNICAL.md).

The terminal app and the desktop app share the same shortcuts and workflows. Throughout this guide, `Leader` means `Ctrl+Space` on Linux and Windows, or `Ctrl+X` on macOS. Press and release it, then press the next letters.

## Projects and folders

Lithium works directly in the folders you already have on disk instead of creating separate workspaces.

### Adding an existing folder

Add any folder as a project with `Leader p n`, or press `Ctrl+K`, type `Add project`, and press `Enter`. You can also choose **Add project** inside the project picker (`Leader p p`). If the path doesn't exist yet, Lithium creates the folder. Existing files stay untouched.

Agents work inside your folder on whichever Git branch you have checked out and read the same project instructions they use outside Lithium, such as `CLAUDE.md` or `AGENTS.md`. You can add a Git worktree you made yourself, and it appears as its own project. Lithium tracks only the threads it starts. To bring in work from an outside CLI session, ask that session for a summary and paste it into a new thread in the same folder.

You can also start a thread without picking a folder in either app. During first setup, click **Start without a project** in the desktop app or press `Esc` in **Add project** in the terminal app. After setup, press `Leader t w` to start a scratch thread. Each scratch thread gets a folder under `~/.lithium/scratch`, and `Leader p t` turns that folder into a project later.

### Working without Git

A project doesn't have to be a Git repository. Conversations, embedded terminals, the file viewer, subagent delegation, Linear issues, and scheduled tasks all work in any folder.

Features that need Git stay dimmed or explain why they can't run until the folder is a Git repository:

- **Changes**, including per-turn and whole-thread diffs.
- Branches, worktrees, Git actions, and GitHub pull requests.
- Syncing private files between checkouts.
- Cloning a project to another machine from its Git remote.

### Moving or renaming a project folder

If you rename or move a project folder outside Lithium, the project shows `folder not found` in the sidebar and won't accept new messages. Select the project and run **Locate project folder** (`Leader p l`), which appears only while the folder is missing.

Once you pick the new path, Lithium updates the project:

- Existing threads resume in the new folder, and each agent picks up its conversation there.
- Git relinks any worktrees belonging to that repository.
- If the project was still named after its old folder, Lithium updates its name to match the new one.
- Background commands left running by an agent stop.

You can't relocate a project while any of its threads are working, and you can't choose a parent folder that previously contained the old project folder.

## Threads and conversations

Every task lives in a thread, and you can steer, branch, or reset the conversation whenever the work shifts.

### Agents, models, and permissions

A thread runs on one agent and one model at a time, and you can switch either mid-conversation. Press `Leader a m` or type `/model` to pick any model across your enabled providers, and press `Ctrl+F` in that picker to star favorites. When you switch providers mid-thread, say because one provider hits a limit or you want a second opinion, the new agent gets the conversation so far. Each provider keeps its own session, so switching back picks up where that provider left off.

Use `Leader a e` (`/effort`) to change reasoning effort, and `Leader a p` (`/permissions`) to control what an agent can do in the current thread without asking:

- **Supervised.** Asks before running commands or editing files.
- **Auto-accept edits.** Approves file edits and asks before other actions.
- **Auto.** Approves routine actions when the provider supports it, and asks otherwise.
- **Full access.** Runs commands and edits files without asking.

Toggle **Plan** mode in the permissions picker (`Leader a p` or `/permissions`) if you want the agent to propose a plan before editing files. Whenever an agent asks for approval or asks a question, press `Tab` to review it without losing your unsent draft. Each provider's CLI must be installed and signed in on the machine running the thread; press `Leader a s` in a thread to reconnect Claude Code or Codex without losing your draft.

### Sending, steering, queueing, and rewinding

Press `Enter` to send a message, and `Shift+Enter` on desktop or `Ctrl+J` in the terminal app for a new line. Inside the message box, `/` lists commands, `$` inserts a skill, and `@` mentions a file from the thread's folder. Drop files onto the conversation to attach them, use `Leader m a` on desktop to open the system file chooser, or paste an image from your clipboard with your normal paste shortcut on desktop or `Ctrl+V` in the terminal app.

Each image you attach also appears in your text at the cursor, so you can point to a specific image right where you write about it. On desktop it is a numbered chip, such as **Image 1**, and in the terminal app it is a highlighted `[Image 1]` label. The thumbnails above the text carry the same numbers, and so do the pictures of the message once it is sent. Type `[Image 1]` to mention that image again, or on desktop click a chip to preview its image. The cursor steps over a chip or label as one piece, and one `Backspace` deletes it. Deleting it leaves the image attached. Removing an image removes its chips or labels and renumbers the rest.

While an agent is mid-turn, you have three choices:

- Press `Enter` to **steer** the active turn with a new instruction.
- Press `Leader m q` to **queue** a message until the current turn finishes. Changing the model, effort, permissions, or Plan mode during a turn also queues the message. Use `Leader m e` to edit a waiting message, or `Leader m s` to send it right away when its settings match the current turn.
- Press `Leader t x` to **stop** the running turn.

To back out of a wrong turn, press `Leader m r` (**Edit from here**) and pick an earlier message to rewind to, when the provider supports it. Your original prompt returns to the message box so you can edit and resend it. In a Git worktree created by Lithium, choosing **Revert files too** restores the workspace files to how they looked before that message, including your own edits. Git-ignored files stay as they are.

### Side chats, forks, compacting, and handoffs

Long threads slow down or drift once context fills up. Four tools keep a task focused without losing progress.

| Tool | What it does | Shares folder/files? | Keeps old history? | Shortcut |
| --- | --- | --- | --- | --- |
| **Side chat** | Opens a quick parallel chat beside a busy thread | Yes | No, separate chat | `Leader c n` or `/side` |
| **Fork** | Starts a new thread branched from an earlier reply | Yes | Yes, up to that reply | `Leader t f` |
| **Compact** | Summarizes earlier turns in place when context fills up | Yes | Summarized | `/compact` or `Leader a c` |
| **Handoff** | Drafts an editable briefing for a fresh thread | Yes | No, briefing only | `/handoff` or `Leader a h` |

Use a **side chat** when you have a quick question and don't want to interrupt a running turn or clutter the main thread. You can also type `/btw` followed by your question. If the answer turns out to matter, press `Leader c a` from the side chat to attach it to your next message in the main thread, or `Leader c d` to delete the side chat.

Use a **fork** to test a second approach from an earlier point in the conversation. Both threads still share the same folder unless you start a separate worktree.

Use **Compact** between turns when you want to keep going in the same thread without starting over. Use **Handoff** when a thread has grown long or noisy and you want a fresh start. The agent writes a briefing and opens it as a draft in a new thread with the same folder, branch, model, and permissions. Edit the briefing before sending, and press `Leader a m` first if you want to hand the work off to a different provider or model.

To return to the original conversation, choose **Forked from** or **Handoff from** below the thread title in **Details**. In the original thread, **Handoff to** opens the new conversation.

### Organizing threads

The sidebar shows a status mark beside each thread so you can scan active work at a glance: working, unread finished reply, waiting for your approval or answer, or failed.

Under **Settings > This machine > Interface > Sidebar**, set **Thread grouping** to **By project** (the default) or **By status**. Press `Leader v g` to switch between the two. The terminal and desktop apps share this choice on each machine. If both are open, the other app picks up the change the next time you open Settings.

When grouped by status, threads appear under **Needs you**, **Working**, and **Idle**, with each thread naming its project. A thread whose reply you read stays under **Needs you**, with its unread mark, while you have it open. It moves once you open another thread or it goes back to work. Pinned threads stay at the top and the Settled shelf stays at the bottom either way.

Four actions under `Leader t` keep your sidebar tidy:

- **Pin (`Leader t p`).** Keeps an active thread at the top of the list.
- **Settle (`Leader t s`).** Moves finished work to the **Settled** shelf at the bottom. Sending a new message brings the thread back up.
- **Archive (`Leader t a` / `Leader t e`).** Hides a thread from Projects and search and ends its terminals. `Leader t e` archives every settled thread at once. Restore archived threads under **Settings > Archive**.
- **Delete (`Leader t d`).** Permanently deletes the thread from disk. Any transcript stored separately by the provider stays where the provider keeps it.

## Reviewing the agent's work

You can inspect diffs, leave line-specific comments, and read files or screenshots beside the conversation.

### Diffs, inline comments, and checkpoints

Press `Leader g c`, or click **Changes** in the **Details** column, to open the diff pane beside your conversation. It opens on all changes since the thread began, which can include uncommitted edits you already had in the folder. Press `←` and `→` to step through individual turns and back to the whole thread. Press `Tab` or `Shift+Tab` to move between files, `s` to switch between one-column and side-by-side view, and `r` to refresh.

To comment on specific lines, press `c` or click a line to start marking. Move with `↑` and `↓`, hold `Shift` to extend the selection across lines, and press `Enter` to write an inline comment. Press `Enter` again to attach that comment to your next message in the thread. Press `x` on a marked line to remove an unsent comment.

![Reviewing an agent's changes and inline comments in Lithium](CODE-REVIEW.png)

In any Git repository with at least one commit, Lithium snapshots the workspace before and after each turn as lightweight checkpoints under `refs/lithium/checkpoints`, without touching your branches, index, or working files. Those checkpoints power single-turn diffs in **Changes** and file rollback when you rewind a worktree thread with `Leader m r`.

### Reviewing files and images

Click any file path in a conversation, or press `Leader m l` (**Choose links**), to open a file or image in a pane beside the thread. Markdown files open in rendered **Preview** mode; press `p` to switch between Preview and Source, and `w` to switch between readable and full width. PNG, JPEG, WebP, and GIF images render inside the pane, and `Leader m o` previews or removes images attached to your current draft. Use `Leader f t` to find text inside an open file, and `Ctrl+P` to search projects, threads, messages, commands, and settings.

When a file sits on the computer in front of you, press `e` in the file viewer to open it in your own editor or system viewer.

## Terminals and panes

You can run shells, test watchers, and side-by-side views inside a thread's workspace.

- Press `Leader v t` or click **Terminal** in **Details** to open a shell in the thread's folder. Press `Leader v t` again, or `Leader w h` while focused in the terminal, to hide it without stopping what is running.
- Press `Leader v n` inside an open thread to launch an additional terminal in the same folder.
- Split panes with `Leader w s` plus an arrow key, or click **New pane** in **Details**, then press `/` in an empty pane (or `Leader w c`) to pick what it shows. Each thread remembers its own layout.
- Move focus with `Leader w` plus an arrow, `Alt+Arrow`, or `Leader w j` and `Leader w k`. Move a pane to an edge with `Leader w m` plus an arrow, resize with `Leader w r` or `Ctrl+Alt+Arrow`, zoom with `Leader w z`, equalize with `Leader w e`, and undo layout changes with `Leader w u`.
- Press `Leader w x` to close a side pane. Closing a terminal ends its shell and clears its scrollback, so Lithium asks before closing one.
- Inside a terminal, press the leader key twice to send it to the shell. Because terminals keep `Ctrl+P` and `Ctrl+K` for the shell, use `Leader f f` for search and `Leader f c` for commands while focused in a terminal.

> [!TIP]
> Because `lithiumd` owns every terminal session, your shells and dev servers keep running when you hide a terminal or quit the app.

## Git, worktrees, and pull requests

Lithium integrates with `git` and the GitHub CLI (`gh`) on whichever machine holds the repository so you can isolate parallel tasks and finish pull requests without leaving the thread.

### Branches vs. worktrees

Before sending the first message in a new thread, decide whether it should share your project folder or work in an isolated checkout.

| Option | Folder | Isolation | Uncommitted changes | Cleanup |
| --- | --- | --- | --- | --- |
| **Switch branch (`Leader g b`)** | Your project folder | Shared with every thread in that folder | Stay in your working tree | Switch branches normally |
| **New worktree (`Leader g w`)** | Fresh folder under `~/.lithium/worktrees` | Isolated from all other threads | Don't carry over into the new worktree | Deleting the thread offers to delete the worktree; branch stays |

To work in a fresh worktree, start a new thread with `Leader t n` and press `Leader g w` before your first message. Lithium creates a second checkout under `~/.lithium/worktrees` on a new branch named after your first message. Because the worktree branches off the branch you choose, or the repository's default branch, uncommitted edits in your main checkout stay untouched and out of the new worktree. When you delete the thread later, Lithium offers to remove the worktree directory while leaving the Git branch intact.

Archiving keeps the worktree by default. To reclaim disk space automatically when archiving a thread or running **Archive settled threads**, open **Settings**, pick the machine that runs the thread, and turn on **Thread defaults > Remove clean worktrees on archive**. Lithium removes only worktrees it created and leaves any worktree with uncommitted changes, untracked files, another unarchived thread, or active work intact, explaining why in the confirmation.

> [!NOTE]
> Your local Git branch and commits stay intact when a worktree is removed on archive, even if you never pushed them. Git-ignored files inside that worktree, such as local `.env` files and installed dependencies, are removed with it. Unarchiving from **Settings > Archive** restores the conversation; to keep working in code, check out the branch again and restore any private files or dependencies you need.

### Setup commands and private files

Fresh worktrees and newly cloned checkouts often need dependencies installed and local config files in place before an agent can run tests. Configure both per project under **Settings > Projects**, or press `Leader p s`.

**Private files** are Git-ignored, untracked files that shouldn't be committed to your repository, such as `.env` files or local configs. Select a project under **Settings > Projects**, then open **Environment** to pick which private files to share. Lithium syncs chosen files up to 1 MiB between opted-in checkouts and copies them into every new worktree before your setup command runs.

Your **setup command** runs in your login shell inside each new worktree and newly added checkout. For the environment variables Lithium passes to setup commands and file size limits, see [Project setup and environment](TECHNICAL.md#project-setup-and-environment).

When an agent needs an API key or secret for a project, Lithium opens a masked **project secrets** dialog instead of asking for the value in chat. Saving writes the value to a Git-ignored `.env`, `.env.*`, or `.dev.vars` file without recording it in conversation history or daemon logs. Commands and agents with file access can still read that file on disk.

### GitHub pull requests

Press `Leader g g` to open **Git actions** to stage files, commit, push, or open a pull request. Leave the commit message blank and Lithium generates one for you.

Once a thread has a linked pull request, press `Leader g p`, or click the PR in **Details**, to view its summary, diff, review threads, and CI checks in a pane. You can reply to reviewers, rerun failed jobs, or merge without leaving Lithium, and you can ask an agent to watch a pull request for new reviews and check failures. Pull request features need `gh` installed and signed in on the machine where the thread runs.

The terminal and desktop apps show GitHub screenshots in the description, comments, and review replies. Click any screenshot to enlarge it, or press `i` in the summary to start with the first one. Use the left and right arrows to step through the images and `Esc` to return. Press `r` in the summary to refresh and retry any images that failed to load.

The thread’s machine uses your `gh` sign-in to load GitHub uploads and repository images as they come into view. A link to a specific commit shows the image from that commit. A relative path uses the pull request’s current head. Lithium leaves images on other sites unloaded.

## Subagents and delegation

Delegation lets one agent hand a piece of work to another agent, on a different provider or on another computer in your group. Ask for it in plain English, such as "have Codex review these changes" or "run the macOS build on the Mac mini." Having a second model review changes, or sending OS-specific tests to the right computer, are the most common uses.

![Delegating a task to another provider and machine](DELEGATION.png)

In the sidebar, a single status mark on the parent thread covers both the parent and any running subagents. To inspect subagents, check **Agents** in the **Details** column or press `Leader a a` (`Leader a o` shows finished subagents). Pick a subagent to open its live conversation in a side pane beside the parent thread. From that pane, press `Enter`, or `Ctrl+Enter` in the **Agents** view, to open the subagent as the main conversation if you want to steer it yourself, or press `x` in **Agents** to stop it.

Delegating to another provider needs that provider enabled on the target machine. To delegate work across machines, link them first as shown in [Working across machines](MACHINES.md#working-across-machines).

## Skills and instructions

Agents read project instructions like `CLAUDE.md` and `AGENTS.md` from your repository with no extra setup. For repeatable workflows, type `$` in the message box to pick a **skill**. Lithium offers every skill the provider finds on the machine running the thread, and **Details** lists loaded skills under **Skills loaded**, where you can click a skill to read its file.

If you use several providers or computers, Lithium can keep one folder of global instructions and skills and symlink it into Claude Code, Codex, and Antigravity. This stays off until you turn it on:

- Manage a single machine's local skills and global instructions under **Settings > This machine > Installed skills**, or under **Remote machines** for another computer.
- Share one library across linked computers under **Settings > Group > Skills library**.

Before changing any files or links, Lithium previews what will change and moves replaced originals aside. For folder layout, symlink targets, and size limits, see [Agent skills and paths](TECHNICAL.md#agent-skills-and-paths).

## Usage, limits, and accounts

Track how close your providers are to their rate limits and estimate token spend across your machines. **Details** shows live limits for the open thread's account or proxy pool. Type `/usage`, press `Leader a u`, or click **Usage** at the bottom of Projects to view live limits for every provider on that machine along with 24-hour, 7-day, 30-day, and 90-day group token and cost totals.

![Token usage, limits, and estimated API cost](USAGE.png)

Cost figures are estimates at API token rates, never what a flat-rate subscription bills you. Lithium counts only runs it starts, including Claude and Codex subagents, and leaves out external CLI sessions and generated titles or commit messages.

### Separate accounts and launch options

Manage Claude Code and Codex sign-ins on a machine under **Settings > This machine > Accounts**, or under **Remote machines**. If an account expires mid-conversation, press `Leader a s` in the thread to sign in again without losing your draft.

To run separate logins side by side, such as a work account alongside a personal account, open **Settings > This machine > Providers > Launch options**. Each added login gets its own config folder so credentials stay separate. Under **Launch options**, you can also save named CLI flag presets that share a provider's default login, and push shared model or effort defaults to added accounts. To compare which accounts are signed in across every computer in your group, open **Settings > Group > Account overview**.

### Proxies

In Lithium, a **proxy** is a local or private server you run, such as CLIProxyAPI or a compatible fork, that pools multiple Claude or Codex subscriptions behind one address. It isn't a corporate HTTP proxy. All accounts of one provider behind that server form a **pool**, and Lithium reads their combined limits while letting threads move between accounts in the pool as limits fill up.

Configure proxy connections under **Settings > This machine > Proxies**, or under **Remote machines**. Each connection uses one of three routing modes:

- **Optional.** Default. Pick the proxy only on threads you choose, listed as `<Name> · Claude` or `<Name> · Codex` in the model chooser.
- **Preferred.** Default for new threads and scheduled tasks unless a thread, task, or project picks a direct account.
- **Required.** Routes every Claude and Codex request on that machine through the proxy, including existing threads, subagents, scheduled tasks, and generated commit or title text.

A proxied thread never falls back to a direct login if the proxy is unreachable or rejects its management key.

![Configuring a subscription-pooling proxy in Settings](PROXIES.png)

![Picking a proxied provider in the model chooser](PROXY-CHOICE.png)

For proxy address formats, management key storage, and pausing or removing a connection, see [Proxies](TECHNICAL.md#proxies).

## Linear issues and scheduled tasks

Bring issue tracking and unattended recurring prompts into your projects.

### Linear issues

Connect Linear once for your group under **Settings > Group > Linear** with a personal API key. Full members share the connection; Worker machines never receive the key.

Once Linear is connected, press `Leader p i` to open **Issues** for your current project:

1. Press `t` inside the Issues view to choose which Linear teams belong to the project. Agents file new issues in the first team unless you ask for another.
2. Press `l` to link or unlink the highlighted issue on your open thread; linked issues show up in **Details**.
3. Press `n` to start a new thread prefilled with the highlighted issue.

Agents working in a bound project can also read, file, edit, and comment on Linear issues themselves.

### Scheduled tasks

Create recurring prompts under **Settings > Scheduled tasks**. Choose **New task**, write your prompt, pick a project, and set the task to run once, at an interval of 1 minute or more, or on selected days of the week. In a Git project, you can run each execution in a fresh worktree so scheduled runs don't collide with your local edits. You can test a task at any time with **Run now** or pause it.

In a project that has [workflows](#workflows), **Runs** chooses between an agent and one of them. A workflow takes the prompt as its task. If you remove the workflow later, the scheduled task stays, and each run fails and says why until you delete it or ask an agent to give it another workflow. A scheduled task runs only on the machine it was made on.

> [!WARNING]
> Every scheduled task run starts a new thread with **Full access** permissions so it can finish unattended. Write prompts and pick projects with that access level in mind.

## Workflows

A workflow runs a job whose order is fixed: which agents start and with what brief, which files it reads and commands it runs between them, and where you are asked. Lithium follows the order itself, so no agent has to remember it. You can start one from the terminal app, the desktop app, or the iPhone app.

1. Ask an agent in the project to write one, such as "Make a workflow that fixes the bug I describe, runs the tests, sends failures back to the same agent up to three times, and asks me before it commits." The agent saves it with the project. Ask the same way to list, change, or remove workflows.
2. Start a new thread in the project, press `Leader a m`, and choose the workflow under **Workflow**. On an iPhone, tap the model in the message box instead. Your message is its task.
3. Follow it like any other thread. **Details** shows its steps under **Tasks** and each agent it started as a subagent. On an iPhone, the line over the message box says which step it is on, and a tap lists them all.

There are three more ways to start one:

- **On a schedule.** Make a [scheduled task](#scheduled-tasks) and choose the workflow under **Runs**, or ask an agent to schedule it. A question the run asks waits until you answer it, so one that runs while you are away is best without any.
- **From another workflow.** Ask for a workflow that runs another by name and uses what it returns, such as "Make a release workflow that runs Check first and stops if it finds anything." The first is given only what the second returns, not the messages it shows on the way, so when you ask for a workflow that others will run, say what it should return, such as "return the problems found, or nothing if there are none." The second one is listed under the first as a subagent. It works in the same folder with the same permissions, and stopping the first stops it. If it fails, so does the first, unless that one says what to do about it. A workflow cannot run itself, directly or through another.
- **From an agent.** Ask the agent in a thread to run the workflow. When the run ends, it is told what the workflow returned, or that it stopped and why, and goes on from there. A workflow that returns nothing leaves it with the last message the run showed.

A workflow can also act on what an agent concludes. Name the conclusions you want it to tell apart, such as "have a reviewer say ship or revise, send its findings back to the builder on revise, at most three times, and ask me before you ship." The agent then has to hand in one of those, and Lithium refuses anything else, so the workflow never guesses from the wording of a reply. To see the answer, open the agent's line in the run's conversation. It is still the agent's own judgment: have the workflow run your tests as well. An agent that hands in nothing usable is asked twice more, and then the run fails unless the workflow says what to do about it.

A workflow can split a job between several agents that work at once. Say how many may, such as "one agent for each module, two at a time"; it is four if you don't. **Tasks** shows which agents are waiting for a place. If one fails, the others finish first, and then the run fails unless the workflow says what to do about it. Stopping the run stops them all.

If the daemon restarts in the middle, the run goes on without being asked. What had finished is not done again; an agent or a command that was at work is started again, except an agent that had handed in its answer. A run ends as failed after 500 calls to Lithium, in case its script loops by mistake, and a workflow that needs more can raise that. To run the workflow once more, send another message in the thread.

In a [group](MACHINES.md), a project's workflows are on every Controller and Both machine, and each keeps its own copy. You can run or change one while the other machines are out of reach. The change reaches them when the machines reconnect. Lithium matches projects by their Git remote, so the workflows of a folder without one stay on that machine. A workflow never starts by arriving: it runs when you, a scheduled task, another workflow, or an agent you are working with starts it.

- **Changed on two machines while apart.** Both versions stay. The later one keeps its place and the other is listed beside it with a number after its name, as in "Fix and review 2". Ask an agent to combine them, or remove one in **Settings > Projects > Workflows**, where the earlier one says what it is an earlier version of.
- **Removed on one machine and changed on another while apart.** The changed workflow stays.
- **Changed during a run.** The run finishes with the script it started with.
- **Project removed from one machine.** Its workflows stay with the project on the others, and come back if you add it again.

To see a project's workflows, open **Settings > Projects > Workflows**. Each one shows its steps, and **Read script** shows exactly what it does. **Remove** takes it out of the project and leaves runs already started alone.

To use a workflow in another project, or give it to someone:

1. Choose **Export** and say where to save it. The file holds the workflow's script and nothing else.
2. In the other project, choose **Import a workflow** and enter the file's path. You see its name and steps, and can read its script, before it is added. Importing starts nothing, but once added it can start agents and run commands, so read a script you did not write.

If the project already has a workflow of that name, you choose whether to replace it. To keep both, change the name in the file first. Files are read and saved on the machine you are looking at, even when the project is on another one.

Agents in a workflow get the permissions you gave its thread. Unless that is **Full access**, you are asked before each command. A workflow reads files in the thread's folder without asking, and none outside it, so ask for one that uses `read` rather than a command to look at a file.

## Settings, themes, and updates

Press `Leader s s` or click **Settings** at the bottom of Projects to configure this machine, remote machines, shared group defaults, and workspace options. Start typing anywhere in Settings to search every page and option.

![Lithium Settings showing machine and group sections](SETTINGS.png)

- **Themes.** Pick your appearance under **Settings > This machine > Interface > Theme**: Light mode with the [light palette](PALETTE-LIGHT.png), Dark mode with the [dark palette](PALETTE-DARK.png), System to match your OS or terminal, or live Omarchy theme sync. Both apps on the same machine share this choice.
- **Shared preferences.** Set group-wide rules for tool calls in chat, loaded skills in Details, thread width, and project list visibility under **Settings > Group > Interface defaults**. Each machine can override those values or follow a named preset under **Settings > This machine > Interface**.
- **Keeping a machine awake.** On Linux and macOS, **Keep awake while agents work** is on by default under **Settings > This machine > Thread defaults**, or per computer under **Remote machines**. It postpones idle sleep while agents are working, even on battery, while letting you lock your screen and turn off your display.
- **Updates.** Both apps check on launch for **This machine** or **All machines**, and install nothing until you confirm under **Settings > Updates** (`Leader s u`). Remote updates need the group hub online.

For installation options, update channels, and where Lithium stores its files and logs on disk, see [Installing](TECHNICAL.md#installing) and [Running and files](TECHNICAL.md#running-and-files).
