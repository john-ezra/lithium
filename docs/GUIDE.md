# User Guide

This guide covers everyday workflows in Lithium once you have it running. If you're setting Lithium up for the first time, start with [Getting Started](GETTING-STARTED.md). To link several computers or pair an iPhone, see [Machines and Phone](MACHINES.md). For CLI flags, file paths, and the full keymap, see the [technical manual](TECHNICAL.md).

The terminal and desktop apps share most shortcuts and workflows. Throughout this guide, `Leader` means `Ctrl+Space` on Linux and Windows, or `Ctrl+X` on macOS. Press and release it, then press the next letters.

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

Toggle **Plan** mode in the permissions picker (`Leader a p` or `/permissions`) if you want the agent to propose a plan before editing files. Questions open automatically. If you’re typing a message, the draft keeps the keyboard until you press `Tab` or click a choice. Press `Esc` to return to your draft without answering. Press `Tab` to reopen the question or review an approval request. Each provider's CLI must be installed and signed in on the machine running the thread; press `Leader a s` in a thread to reconnect Claude Code or Codex without losing your draft.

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

### Using the browser

In the desktop app, click **New pane** in **Details**, then press `b` for **Browser**. The machine running your thread needs [Chromium or Google Chrome](TECHNICAL.md#the-thread-browser). If you start a development server in the thread’s terminal, enter its address, for example `localhost:5173`, in the pane. The browser runs next to the server, even on a machine with no display. You can leave the server bound to localhost.

![The Browser pane shows a local dashboard on the thread’s machine. A picture of the selected button and its CSS selector are in the unsent draft.](THREAD-BROWSER.png)

To open a web address from a reply, press `Leader m l`, select the link, and press `b`. Clicking the link or pressing `Enter` still opens your usual browser.

- **Navigate.** Press `Ctrl+L` for the address, `Ctrl+R` to reload, and `Ctrl+[` or `Ctrl+]` for back and forward. Use `Cmd` in place of `Ctrl` on macOS.
- **Point something out.** Click the picker beside the address and then an element on the page, or tab to the element and press `Ctrl+Shift+C`. Lithium adds a cropped picture, the page path, a CSS selector, dimensions and styling to your draft. Add a note and check the attachment before sending. Picking gives the agent no control over the tab.
- **Work in the same tab.** Choose **Allow agent** and confirm. The agent in this thread can read page content and operate the page, including sites you sign in to. Ask it to use the shared browser. Choose **Take control** to stop access. `Ctrl+Shift+A` operates the same button. The agent can also hand control back.
- **Step away.** **Hide** (`Leader w h`), switching threads, and disconnecting leave the tab and any agent access in place. Open **Browser** again to rejoin. Take control first if you want the agent to stop.
- **End the session.** **Close** (`Leader w x`) asks before ending the browser for everyone viewing the thread. Archiving or deleting the thread and stopping its daemon also end the session. Save your work first. Sign-ins and unsaved page state go away with the tab.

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
> Every run of a task made here starts a new thread with **Full access** permissions so it can finish unattended. Write prompts and pick projects with that access level in mind. A task you ask an agent to schedule runs with the permissions of the thread you asked in, and no more. If that is not **Full access**, its runs wait for your approval.

## Workflows

A workflow is a script that runs a job in a fixed order. It says which agents to start and what to tell them, which commands to run between them, and when to ask you. Your agent writes the script and Lithium runs it.

Without one, you give an agent a list of steps and trust it to follow the list. On a long job it can skip the tests, or call its own work reviewed. In a workflow the order belongs to Lithium, and each agent sees only its own piece. Ask for one when you do the same job in stages again and again, or when a step must never be skipped. For a single task, or one where you want to steer as you go, an ordinary thread is simpler.

Lithium guarantees three things:

- The steps run in the order the script says.
- A check that the script makes cannot be skipped. If the script runs your tests before the review, the review does not start until they have run.
- The run's record is what Lithium did and saw: the commands and what they printed, the briefs and the replies, your answers.

It does not guarantee that an agent followed its brief, or that one step handed good work to the next. Those are for the workflow to check, so ask for the checks you want:

- **A command.** "Run `npm test` after every change." This is the strongest check, because no agent's opinion is involved.
- **A second agent with a fixed set of verdicts.** "Have another agent review it and say ship or revise." Lithium refuses any other verdict, so the script never has to guess what a reply meant. The verdict is still that agent's judgment.
- **A question to you.** "Ask me before you commit."

### Getting a workflow

Open a thread in the project and tell the agent what you want, in your own words. Three things are worth saying:

- **The order**, and what should be checked between the steps.
- **What happens when a check fails.** Who fixes it, and how many tries before the run gives up.
- **Where you want to be asked.**

For example: "Make a workflow that fixes the bug I describe, runs the tests, sends failures back to the same agent up to three times, and asks me before it commits." There are [three longer examples](#example-build-test-review-and-approve) below, each with its script.

The agent reads Lithium's guide to writing workflows, writes the script, and saves it with the project. Lithium refuses a script it cannot load and tells the agent why. Saving starts nothing. Ask the same way to list, change, or remove workflows.

### Reading it before you trust it

Lithium holds a workflow to its script, and the script may not say what you meant. Open **Settings > Projects**, choose the project, then **Workflows** and the workflow. You see its steps, and **Read script** shows all of it.

You can follow a script without knowing Lua. Look for these words:

| In the script | What happens |
| --- | --- |
| `agent{...}` | An agent gets the text after `brief`. With `thread = ...`, it is one from earlier, which remembers the conversation. |
| `run("npm test")` | Lithium runs that command. |
| `read("report.md")` | Lithium reads that file. |
| `ask{...}` | The run waits for your answer. |
| `for _ = 1, 3 do` | What follows repeats, at most three times. |
| `error(...)` | The run ends as failed. |
| `stop(...)` | The run ends early, and not as a failure. |

Then ask three questions. Is each check a `run`, a `read`, or an `answer` from another agent, and not just a line in a brief asking an agent to be careful? What happens after the last failed try? Does the `ask` come before the thing you wanted to approve? If you can't tell, ask an agent to walk you through it. Try the first run on something small.

The [script reference](TECHNICAL.md#workflow-scripts) explains every call.

### Starting, watching, and stopping a run

1. In the terminal app or the desktop app, start a new thread in the project, press `Leader a m`, and choose the workflow under **Workflow**. In the iPhone app, start a new thread in the project, tap the model in the message box, and choose it there.
2. Type the task and send it. The script gets your message as its task.
3. Follow it like any other thread. **Details** shows its steps under **Tasks**, and each agent it started under **Agents**. On an iPhone, the line above the message box says which step the run is on, and tapping it lists them all. Open an agent's line in the conversation to see its reply, and its verdict if the script asked for one.

When the run asks you something, press `Tab` to answer. You can pick a choice or type your own answer. What a typed answer does is up to the script.

`Leader t x` stops the run and every agent it has working. Files they already changed stay changed.

A failed run says why at the end of the conversation, and **Tasks** marks the step it failed in. Fix what stopped it, in the folder or in the workflow itself, then type `/resume` in the thread or press `Leader a w`. On an iPhone, tap **Resume** above the message box. See [Resuming a failed run](#resuming-a-failed-run).

Sending a message in the thread instead starts the workflow again from the first step, with that message as its task. The new run starts new agents, and finds the files as the last one left them.

There are three more ways to start a workflow:

- **On a schedule.** Make a [scheduled task](#scheduled-tasks) and choose the workflow under **Runs**, or ask an agent to schedule it. A question waits until you answer it, and so does a request for permission. A workflow that runs while you are away should ask no questions and needs **Full access**, which a task made in Settings always has.
- **From another workflow.** Ask for something like "Make a release workflow that runs Check first and stops if it finds anything." The first workflow gets only what the second one returns, not the messages it shows along the way. So say what the second should return, such as "return the problems found, or nothing if there are none." It works in the same folder with the same permissions, and shows as a subagent of the first. Stopping the first stops both. If the second fails, so does the first, unless its script says otherwise. A workflow cannot run itself, directly or through another.
- **From an agent.** Ask the agent in a thread to run the workflow. When the run ends, the agent hears what it returned, or that it stopped and why, and carries on. If it returned nothing, the agent gets the last message the run showed.

#### Resuming a failed run

A resumed run goes on from where it failed. Every agent, command, and answer that had finished is kept, and the last thing the run did before it failed is done again. So a test command that failed runs again, and an agent that failed gets its brief again in the same conversation. Where several worked at once, only those that failed do so. If a workflow that this one runs failed, it is resumed in the same way. If it ended without failing, but what it gave made this run fail, it runs again from the top.

The run uses the workflow as the project has it now. If the script itself was at fault and you had it corrected, the run goes on past the mistake and does nothing twice. If the new script no longer does what the run had already done, Lithium says so and leaves the run as it was. Send a message to start from the top.

You can resume a thread's last run only, and only if it failed. One you stopped, or one that ended itself with `stop`, starts again from the top with a message. If a resumed run fails, fix the cause and resume it again.

#### If the daemon restarts

The run goes on by itself. Lithium keeps the result of every agent, command, and answer, so nothing that had finished is done twice. Work that was cut off starts again: an agent gets its brief again in the same conversation, unless it had already handed in the verdict it was asked for, and a command runs again from its beginning. If a command would do harm run twice, such as one that sends an email, tell the agent that writes the workflow. A question you had not answered is asked again.

#### Limits

Up to four agents work at once unless you ask for another number, such as "two at a time". **Tasks** names the ones waiting for a place. If one of several fails, the others finish first, and then the run fails unless the script says otherwise.

A run fails after 500 calls to Lithium. Every call the script makes counts: each agent, command, file read, question, message, and step. That catches a script that loops by mistake. If a workflow needs more, have its limit raised, then resume the run.

### What a workflow may do

Agents in a workflow get the permissions you gave its thread. Unless that is **Full access**, you are also asked before each command the script runs. **Allow for session** covers that same command for the rest of the run, and denying one fails the run unless the script says otherwise. A scheduled run has the permissions of its [task](#scheduled-tasks).

A script can read files in the thread's folder without asking, and none outside it. If you are asked too often, have the agent use `read` in place of commands that only look at a file.

### Sharing workflows

To use a workflow in another project, or give it to someone:

1. Open it under **Settings > Projects > Workflows**, choose **Export**, and say where to save it. The file holds the script and nothing else.
2. In the other project, choose **Import a workflow** and enter the file's path. You see its name and steps, and can read its script, before it is added. Importing starts nothing. Once added it can start agents and run commands, so read a script you did not write.

If the project already has a workflow of that name, you choose whether to replace it. To keep both, change the name in the file first. Files are read and saved on the machine you are looking at, even when the project is on another one.

**Remove** takes a workflow out of the project. Like a change to the script, it leaves runs already started alone.

In a [group](MACHINES.md), a project's workflows are on every Controller and Both machine, and each keeps its own copy. You can run or change one while the other machines are out of reach, and the change reaches them when they reconnect. Lithium matches projects by their Git remote, so the workflows of a folder without one stay on that machine. A workflow never starts by arriving.

- **Changed on two machines while apart.** Both versions stay. The later one keeps its place and the other is listed beside it with a number after its name, as in "Fix and review 2". Ask an agent to combine them, or remove one in **Settings > Projects > Workflows**, where the earlier one says what it is an earlier version of.
- **Removed on one machine and changed on another while apart.** The changed workflow stays.
- **Project removed from one machine.** Its workflows stay with the project on the others, and come back if you add it again.

### Example: build, test, review, and approve

An agent given each of these three prompts, and Lithium's guide to writing workflows, wrote the script below it. Nobody edited the scripts. Yours will differ, because an agent writes it for your project. To use one of these, save it in a file and [import it](#sharing-workflows).

> Make a workflow for making changes to this project. I'll describe the change when I start it. One agent makes the change, then run `npm test`. If the tests fail, send the failures back to the same agent to fix, three tries at most. When they pass, have a different agent review the change and decide whether it's good to ship or needs more work. If it needs more work, send its notes back to the first agent, then test and review again, up to three times. When the reviewer is happy, ask me before you commit it.

The tests and the reviewer both send work back to the first agent, and both give up after three rounds. Only `run("npm test")` decides whether the tests passed. After you say yes, an agent makes the commit, and the script checks with Git that there is a new one.

```lua
workflow("Change, test and review", {steps = {"Change", "Test", "Review", "Commit"}}, function(task)
  local max_fixes, max_revisions = 3, 3

  step("Change")
  local author = agent{
    title = "Author",
    brief = "Make this change to the project in the current folder. Do not commit anything. When you are done, say what you changed and why.\n\n" .. task,
  }

  local function test_until_passing()
    step("Test")
    local tests = run("npm test")
    for _ = 1, max_fixes do
      if tests.ok then return end
      agent{
        thread = author.thread,
        brief = "`npm test` fails with the output below. Fix the cause, without weakening or skipping tests to make them pass. Do not commit anything.\n\n" .. tests.output,
      }
      tests = run("npm test")
    end
    if not tests.ok then
      error("The tests still fail after " .. max_fixes .. " attempts to fix them. The changes are not committed.\n\n" .. tests.output)
    end
  end

  local shape = {verdict = {"ship", "revise"}, findings = {"string"}, summary = "string"}
  local guide = [[


Do not change any files or commit anything. Answer with:
- verdict: "ship" if the change is good to commit, or "revise" if it needs more work first. Say "revise" only for something that must be fixed: the change does not do what was asked, it has a bug, or it would make the project harder to maintain.
- findings: for "revise", at least one finding, each saying which file, what is wrong and why it matters. For "ship", an empty list.
- summary: a few plain sentences on what the whole change does, for the user who decides whether to commit it.]]

  test_until_passing()
  step("Review")
  local review = agent{
    title = "Reviewer",
    brief = "Review the uncommitted changes in the current folder, new files included. `npm test` passes. Read the code around the changes too, and judge whether they do this, and do it well:\n\n" .. task .. guide,
    answer = shape,
  }

  for _ = 1, max_revisions do
    if review.answer.verdict == "ship" then break end
    step("Change")
    local notes = "- " .. table.concat(review.answer.findings, "\n- ")
    local revision = agent{
      thread = author.thread,
      brief = "A reviewer asks for more work on your change. Address each of these notes. If you think one is wrong, leave it and say why. Do not commit anything.\n\n" .. notes,
    }
    test_until_passing()
    step("Review")
    review = agent{
      thread = review.thread,
      brief = "The author worked on your notes, and `npm test` passes. Review all of the uncommitted changes again. The author says:\n\n" .. revision.reply .. guide,
      answer = shape,
    }
  end
  if review.answer.verdict ~= "ship" then
    error("The reviewer still asks for more work after " .. max_revisions .. " rounds. The changes are not committed.\n\n- " .. table.concat(review.answer.findings, "\n- "))
  end

  step("Commit")
  say("The tests pass and the reviewer is happy with the change.\n\n" .. review.answer.summary)
  local decision = ask{title = "Commit this change?", choices = {"Yes", "No"}}
  if decision.choice ~= "Yes" then
    local reason = "The change is not committed. It is still in the folder."
    if not decision.choice then reason = reason .. " You wrote: " .. decision.text end
    stop(reason)
  end

  local before = run("git rev-parse HEAD").output
  local commit = agent{
    thread = author.thread,
    brief = "The user approved the change. Commit it now, on the current branch, with a message in the style of the project's recent commits. Include every file you changed or added for this task, and leave out any other uncommitted work. Do not push. If the commit fails, say why and do not change the code to get past it.",
  }
  local after = run("git rev-parse HEAD")
  if not after.ok or after.output == before then
    error("The change was not committed. The agent says:\n\n" .. commit.reply)
  end
  return "Committed as " .. after.output:sub(1, 10) .. ".\n\n" .. review.answer.summary
end)
```

### Example: several agents at once

> Make a workflow that writes a help page for each part of our app: accounts, billing, search and notifications. Use one agent for each part, all working at the same time, and save the pages as docs/help/accounts.md and so on. When they're done, check that every page is really there, then have one more agent read them all, fix anything that disagrees, and write an index page.

Each agent writes its own file, so they don't get in each other's way. The script then reads every page itself, and sends an agent back if its page is missing.

```lua
local parts = {"accounts", "billing", "search", "notifications"}
local index = "docs/help/index.md"

local function page(part) return "docs/help/" .. part .. ".md" end
local function missing(file) return not (read(file) or ""):find("%S") end

workflow("Write help pages", {steps = {"Write", "Check", "Combine"}, agents_at_once = #parts}, function(task)
  local request = "\n\nThe user started this work with the message:\n\n" .. task

  step("Write")
  local branches = {}
  for i, part in ipairs(parts) do
    branches[i] = function()
      return agent{
        title = "Write " .. part,
        brief = "Write the help page for the " .. part .. " part of the app in this project. It is for people who use the app, not for its developers."
          .. " Read the code first, and describe only what the app really does, in plain language: what this part is for, how to do the common tasks, and what to do when something goes wrong."
          .. " Save the page as " .. page(part) .. ", in Markdown. If the page already exists, bring it up to date."
          .. " Other agents are writing the pages for the other parts at the same time, so change no other file."
          .. request,
      }.thread
    end
  end
  local writers = parallel(branches)

  step("Check")
  local retries = {}
  for i, part in ipairs(parts) do
    if missing(page(part)) then
      retries[#retries + 1] = function()
        agent{thread = writers[i], brief = page(part) .. " is missing or empty. Write the page and save it there."}
      end
    end
  end
  if #retries > 0 then parallel(retries) end

  local files = {}
  for i, part in ipairs(parts) do
    files[i] = page(part)
    if missing(files[i]) then error(files[i] .. " is still missing or empty after a second try.") end
  end

  step("Combine")
  local list = "- " .. table.concat(files, "\n- ")
  local editor = agent{
    title = "Combine the pages",
    brief = "These help pages for the app in this project were each written by a different author:\n\n" .. list
      .. "\n\nRead all of them. Where they disagree, in facts, in the names they use for things, or in the steps they give, find out from the code which is right and correct the pages."
      .. " Leave alone what already agrees. Then write " .. index .. ", an index page that says in a sentence or two what each page covers and links to it with a relative link."
      .. " If the index already exists, bring it up to date. Change no files but these pages and the index."
      .. " Reply with what disagreed and how you settled it, or that nothing did."
      .. request,
  }
  if missing(index) then
    editor = agent{
      thread = editor.thread,
      brief = index .. " is missing or empty. Write it. Then reply again with what disagreed between the pages and how you settled it.",
    }
  end

  files[#files + 1] = index
  for _, file in ipairs(files) do
    if missing(file) then error(file .. " is missing or empty after the pages were combined.") end
  end

  return "The help pages are written:\n\n- " .. table.concat(files, "\n- ") .. "\n\n" .. editor.reply
end)
```

### Example: work kept in numbered stages

This suits work already laid out in folders, one per stage, with a file in each that says what the stage needs and what it must produce. The ICM method works this way. The folders stay as they are, and the workflow adds an order that is enforced and a record of each run. Lithium has no rules of its own about such folders. The script names them and reads the contracts, so if you add a stage, ask an agent to update the workflow.

> I keep my work in numbered folders: stages/01-research, stages/02-draft and stages/03-edit. Each one has a CONTRACT.md that says what the stage reads, what it has to do and what it must leave in its output folder. Make a workflow that runs the stages in order, with a new agent for each stage that works from that stage's contract. After each stage, check that it left something in its output folder, then ask me whether to go on to the next one. If I write back with changes, send them to the same agent and ask me again. Don't change the folders or the contracts.

The run fails if a contract is missing, or if an agent changes one. Its `find` command looks for a file made during this run, so output left from last time does not count. That check shows there is something in the folder. Whether it is any good is what the question is for. Outside **Full access**, you are also asked before each command the script runs: `mktemp` at the start, each `find`, and `rm` at the end.

```lua
local stages = {
  {name = "Research", folder = "stages/01-research"},
  {name = "Draft", folder = "stages/02-draft"},
  {name = "Edit", folder = "stages/03-edit"},
}

local steps = {}
for i, stage in ipairs(stages) do
  stage.contract = stage.folder .. "/CONTRACT.md"
  steps[i] = stage.name
end

local function quoted(text) return "'" .. text:gsub("'", "'\\''") .. "'" end

workflow("Run the stages", {steps = steps}, function(task)
  local contracts = {}
  for _, stage in ipairs(stages) do
    local text = read(stage.contract) or ""
    if text == "" then error(stage.contract .. " is missing or empty.") end
    contracts[stage.contract] = text
  end

  -- Output can be there from an earlier run. Only files newer than this marker count.
  local marker = run("mktemp")
  if not marker.ok then error("Could not make a temporary file:\n\n" .. marker.output) end

  -- Gives a stage's agent a brief, and returns its reply once its output folder holds something new.
  local function work(stage, brief, thread)
    local asked = {output_folder = "string"}
    local shape = "\n\nIn output_folder, give the path of the output folder that " .. stage.contract
      .. " names, written from the project's top folder, such as " .. stage.folder .. "/output."

    for attempt = 1, 3 do
      local done
      if thread then
        done = agent{thread = thread, brief = brief .. shape, answer = asked}
      else
        done = agent{title = stage.name, brief = brief .. shape, answer = asked}
      end
      thread = done.thread

      for path, text in pairs(contracts) do
        if read(path) ~= text then error(path .. " was changed during the stage " .. stage.name .. ".") end
      end

      local folder = done.answer.output_folder
      local found = run("find -H " .. quoted(folder) .. " -type f -size +0 ! -name CONTRACT.md -newer " .. quoted(marker.output))
      if found.ok and found.output ~= "" then
        return {reply = done.reply, thread = thread, files = found.output}
      end
      brief = "A check found no new file with anything in it in the output folder you named, \"" .. folder
        .. "\". Read " .. stage.contract .. " again and leave there what it asks for. If you named the wrong folder, name the right one."
    end
    error("The stage " .. stage.name .. " left nothing in its output folder after three attempts.")
  end

  for i, stage in ipairs(stages) do
    step(stage.name)
    local following = stages[i + 1]
    local result = work(stage, "Do the work of one stage of a project, the one in the folder " .. stage.folder .. ".\n\n"
      .. "Start by reading " .. stage.contract .. ". It says what to read, what to do and what to leave in the stage's output folder. Follow it exactly, and do only this stage.\n\n"
      .. "Do the work now even if the output folder already holds files, which may be from an earlier run. "
      .. "Do not change any CONTRACT.md, do not rename, move or delete any folder, and do not change files in the folders of other stages.\n\n"
      .. "When you are done, say briefly what you did and what the user should look at.\n\n"
      .. "The user started the work with this message:\n\n" .. task)

    while true do
      say("**" .. stage.name .. "**\n\n" .. result.reply .. "\n\nIn its output folder:\n\n```\n" .. result.files .. "\n```")

      local onward = following and "Go on" or "Finish"
      local question = following
        and stage.name .. " is done. Go on to " .. following.name .. "? To change something, write what."
        or stage.name .. " is done, and it is the last stage. Finish? To change something, write what."
      local reply = ask{title = question, choices = {onward, "Stop"}}

      if reply.choice == onward then break end
      if reply.choice == "Stop" then stop("You chose to stop after " .. stage.name .. ".") end

      result = work(stage, "The user looked at your work and wrote this:\n\n" .. reply.text
        .. "\n\nMake the changes they ask for in the stage's output folder. " .. stage.contract
        .. " still holds, and so do the limits on what you may change. Then say briefly what you changed.", result.thread)
    end
  end

  run("rm -f " .. quoted(marker.output))
  return "All three stages are done: Research, Draft and Edit."
end)
```

## Settings, themes, and updates

Press `Leader s s` or click **Settings** at the bottom of Projects to configure this machine, remote machines, shared group defaults, and workspace options. Start typing anywhere in Settings to search every page and option.

![Lithium Settings showing machine and group sections](SETTINGS.png)

- **Themes.** Pick your appearance under **Settings > This machine > Interface > Theme**: Light mode with the [light palette](PALETTE-LIGHT.png), Dark mode with the [dark palette](PALETTE-DARK.png), System to match your OS or terminal, or live Omarchy theme sync. Both apps on the same machine share this choice.
- **Shared preferences.** Set group-wide rules for tool calls in chat, loaded skills in Details, thread width, and project list visibility under **Settings > Group > Interface defaults**. Each machine can override those values or follow a named preset under **Settings > This machine > Interface**.
- **Keeping a machine awake.** On Linux and macOS, **Keep awake while agents work** is on by default under **Settings > This machine > Thread defaults**, or per computer under **Remote machines**. It postpones idle sleep while agents are working, even on battery, while letting you lock your screen and turn off your display.
- **Updates.** Both apps check on launch for **This machine** or **All machines**, and install nothing until you confirm under **Settings > Updates** (`Leader s u`). Remote updates need the group hub online.

For installation options, update channels, and where Lithium stores its files and logs on disk, see [Installing](TECHNICAL.md#installing) and [Running and files](TECHNICAL.md#running-and-files).
