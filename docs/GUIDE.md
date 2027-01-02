# Using Lithium

[Get started](GETTING-STARTED.md) with a first conversation, [connect another computer](MACHINES.md#pairing-machines), or look up [commands](TECHNICAL.md#command-line) and [keyboard shortcuts](TECHNICAL.md#keyboard-shortcuts).

In both apps, `Leader` means press and release `Ctrl+Space` on Linux or Windows, or `Ctrl+X` on macOS. Then press the letters in order.

## Projects

A project gives your threads a folder to work in. Add a folder you already use or let Lithium create one for you.

### Adding an existing folder

Add any folder as a project with `Leader p n`, or press `Ctrl+K`, type `Add project`, and press `Enter`. You can also choose **Add project** inside the project picker (`Leader p p`). If the path doesn't exist yet, Lithium creates the folder. Existing files stay untouched.

Agents work inside your folder on whichever Git branch you have checked out and read the same project instructions they use outside Lithium, such as `CLAUDE.md` or `AGENTS.md`. You can add a Git worktree you made yourself, and it appears as its own project. Lithium tracks only the threads it starts. To bring in work from an outside CLI session, ask that session for a summary and paste it into a new thread in the same folder.

If your folder contains several repositories, add the folder once. From one **Supervised** thread there, you can ask the agent to list or open pull requests in any of those repositories, including submodules. Their Git worktrees can live elsewhere. Lithium checks which repository owns each worktree, so moving an unrelated worktree into the folder or linking to an outside repository gives the agent no extra access. The usual approvals still apply.

### Working without a project

During setup, press `Esc` in **Add project** or click **Start without a project** on desktop. After setup, press `Leader t w`. The first message creates a folder under `~/.lithium/scratch` where the agent can work.

Press `Leader p t` to turn that folder into a project. Lithium uses the thread's title as the project name. Any other threads under **No project** that share the folder move with it. Wait for all of them to finish working first.

### Working without Git

A project doesn't have to be a Git repository. Conversations, embedded terminals, the file viewer, subagent delegation, Linear issues, scheduled tasks and workflows all work in any folder. You can [copy current files to another machine or link an existing folder](MACHINES.md#adding-a-project-to-another-machine) to share the project’s settings, workflows, Linear teams and selected private files.

These features need a Git repository. Lithium dims them or explains why they can't run.

- **Changes**, including per-turn and whole-thread diffs.
- Branches, worktrees, Git actions, and GitHub pull requests.
- Cloning a project to another machine from its Git remote.

### Moving or renaming a project folder

If you rename or move a project folder outside Lithium, the project shows `folder not found` in the sidebar and won't accept new messages. Select the project and run **Locate project folder** (`Leader p l`), which appears only while the folder is missing.

After you choose the new folder, Lithium updates the project.

- Existing threads resume in the new folder, and each agent picks up its conversation there.
- Git relinks any worktrees belonging to that repository.
- If the project was still named after its old folder, Lithium updates its name to match the new one.
- Background commands left running by an agent stop.

You can't relocate a project while any of its threads are working, and you can't choose a parent folder that previously contained the old project folder.

## Threads

A thread holds one conversation with an agent. Start a new one for an unrelated task. Continue the same thread when you want the agent to use the conversation so far.

### Start or resume a thread

Press `Leader t n` to start a thread in the current project. If two threads will edit the same files, give each a [worktree](#worktrees) before sending the first message.

To resume a conversation, select it under **Threads** or press `Ctrl+P` and type part of its title. To ask a question while the agent works, open a [side chat](#side-chats).

### Organizing threads

The mark beside a thread tells you if the agent is working, has replied, needs an answer or approval, or ran into an error.

Under **Settings > This machine > Interface > Sidebar**, set **Thread grouping** to **By project** (the default) or **By status**. Press `Leader v g` to switch between the two. The terminal and desktop apps share this choice on each machine. If both are open, the other app picks up the change the next time you open Settings.

When you group threads by status, each row names its project. Pinned threads stay at the top. Below them, **Needs you** shows questions, approval requests and terminals waiting for input. **Unread** shows new replies and failures you haven't seen yet. A failed turn keeps its red cross. A reply stays under **Unread** while you read it, until you switch threads or work resumes. **Idle** holds your drafts and quiet conversations.

At the bottom, **Working** counts threads still running or waiting on other work. It starts collapsed, just above **Settled**. Click either shelf or select it and press `Enter` to open or close it. Your current thread stays visible even on a closed shelf. Thread shortcuts skip hidden rows. If a running thread needs an answer or has a new reply, it moves up automatically.

### Pin, settle, or archive

Press `Leader t` to open the thread menu.

- **Pin (`Leader t p`).** Keeps an active thread at the top of the list.
- **Settle (`Leader t s`).** Moves finished work to the **Settled** shelf at the bottom. Sending a new message brings the thread back up.
- **Archive (`Leader t a` / `Leader t e`).** Hides a thread from the sidebar and search and ends its terminals and browser session. `Leader t e` archives every settled thread at once. Restore archived threads under **Settings > Archive**.
- **Delete (`Leader t d`).** Permanently deletes the thread, its side chats, and its local subagent threads. Any transcript stored separately by the provider stays where the provider keeps it.

### Continue a long conversation

When the context fills up, type `/compact` or press `Leader a c` between turns. The agent summarizes earlier turns so you can continue in the same thread. To try another approach from a particular reply, [fork the thread](#forks). To start fresh with a short briefing, [hand off the work](#handoffs).

## Messages

Press `Enter` to send a message, and `Shift+Enter` on desktop or `Ctrl+J` in the terminal app for a new line.

### Mention a file or skill

Type `@` to mention a file in the thread's folder or `$` to choose a [skill](#skills-and-instructions). Type `/` for [commands you can use in the message box](TECHNICAL.md#message-box-prefixes).

### Attach files and images

Drop files onto the conversation. On desktop, you can also press `Leader m a` to choose a file. Paste an image with your usual paste shortcut on desktop or `Ctrl+V` in the terminal app.

Lithium inserts a numbered label such as **Image 1** at the cursor. The thumbnails above the message and the pictures in the sent message use the same numbers. Type `[Image 1]` to refer to the picture again. On desktop, click the label to preview it.

The cursor moves across a label in one step. `Backspace` deletes the label and leaves the image attached. Press `Leader m o` to preview or remove an attachment. Removing an image removes its labels and renumbers the others.

### Steer, queue, or stop

- Press `Enter` to **steer** the active turn with a new instruction.
- Press `Leader m q` to **queue** a message until the current turn finishes. Changing the model, effort, permissions, or Plan mode during a turn also queues the message. Use `Leader m e` to edit a waiting message, or `Leader m s` to send it right away when its settings match the current turn.
- Press `Leader t x` to **stop** the running turn.

### Edit an earlier message

Press `Leader m r` (**Edit from here**) and choose the message that started a turn. If your provider supports rewinding, the text returns to the message box. Add any attachments again before you resend. You can go back as far as the last provider switch or reset.

> [!WARNING]
> In a [worktree](#worktrees) that Lithium created, **Revert files too** undoes file changes since that message, including your own edits and new files. Git-ignored files stay as they are. This option is unavailable in side chats.

## Side chats

Ask a separate question beside a busy thread without interrupting its agent. The two conversations share a folder, so edits in one are visible to the other.

### Ask a question

Press `Leader c n` or type `/side` to open a side chat. You can also type `/btw` followed by your question. Conversation commands act on the chat that has the keyboard. Changes, terminals, the browser, Git actions, pull requests, and issues stay with the main thread.

### Bring an answer back

Press `Leader c a` in the side chat to attach it to your next message in the main thread. Press `Leader c d` to delete the side chat.

## Forks

A fork starts a second thread with the conversation up to a reply you choose. Use it to try another approach without losing the original conversation.

### Fork from a reply

Press `Leader t f` and choose a reply. The new thread shares the original folder. Forking the conversation doesn't roll back the files or create a [Git worktree](#worktrees).

### Return to the original

Choose **Forked from** below the thread title in **Details**. To pass on only a summary of the work, use a [handoff](#handoffs).

## Handoffs

A handoff starts a fresh thread with a briefing you can edit. The new agent gets that briefing instead of the full conversation.

### Prepare the briefing

Between turns, type `/handoff` or press `Leader a h`. The current agent writes a briefing and opens it as a draft in a new thread. Review the draft and send it when you're ready. To switch agents first, press `Leader a m`.

### What carries over

The new thread keeps the machine, folder or worktree, branch, agent, model, effort, permissions, and links to issues and pull requests. In **Details**, choose **Handoff from** to return to the original conversation or **Handoff to** to reopen the new one.

## Terminals

Run a command in the thread's folder while the agent works beside it. The shell keeps running when you switch threads or quit the app.

### Open a shell

Click **Terminal** in **Details** or press `Leader v t`. To open another terminal in the same folder, press `Leader v n`.

### Send keys to the shell

Inside a terminal, press the leader key twice to send it to the shell. Because terminals keep `Ctrl+P` and `Ctrl+K` for the shell, use `Leader f f` for search and `Leader f c` for commands while focused in a terminal.

### Hide or end a terminal

Press `Leader v t` again to hide all terminals or `Leader w h` to hide only the focused one. Their processes keep running. To end the shell and clear its history, press `Leader w x` and confirm.

## Panes

Open a terminal, a file, or a second conversation beside the thread. Each thread remembers its own layout.

### Split a pane

Split panes with `Leader w s` plus an arrow key, or click **New pane** in **Details**, then press `/` in an empty pane (or `Leader w c`) to pick what it shows. Press `Leader w x` to close a side pane. Lithium asks before ending a [terminal](#terminals) or [browser](#browser) session.

### Move and resize panes

- Move focus with `Alt+Arrow`, `Leader w` followed by an arrow, or `Leader w j` and `Leader w k`.
- Move a pane to an edge with `Leader w m` followed by an arrow.
- Resize with `Ctrl+Alt+Arrow` or press `Leader w r` to enter resize mode.
- Zoom with `Leader w z`, equalize sizes with `Leader w e`, and undo a layout change with `Leader w u`.

## Browser

In the desktop app, click **New pane** in **Details**, then press `b` for **Browser**. The machine running your thread needs [Chromium or Google Chrome](TECHNICAL.md#the-thread-browser). If you start a development server in the thread’s terminal, enter its address, for example `localhost:5173`, in the pane. The browser runs next to the server, even on a machine with no display. You can leave the server bound to localhost.

![The Browser pane shows a local dashboard on the thread’s machine. A picture of the selected button and its CSS selector are in the unsent draft.](THREAD-BROWSER.png)

### Navigate

To open a web address from a reply, press `Leader m l`, select the link, and press `b`. Clicking the link or pressing `Enter` still opens your usual browser.

Press `Ctrl+L` for the address, `Ctrl+R` to reload, and `Ctrl+[` or `Ctrl+]` for back and forward. Use `Cmd` in place of `Ctrl` on macOS.

### Point something out

Click the picker beside the address and then an element on the page, or tab to the element and press `Ctrl+Shift+C`. Lithium adds a cropped picture, the page path, a CSS selector, dimensions and styling to your draft. Add a note and check the attachment before sending. Picking gives the agent no control over the tab.

### Share control with the agent

Choose **Allow agent** and confirm. The agent in this thread can read page content and operate the page, including sites you sign in to. Ask it to use the shared browser. Choose **Take control** to stop access. `Ctrl+Shift+A` operates the same button. The agent can also hand control back.

### Hide or end a session

**Hide** (`Leader w h`), switching threads, and disconnecting leave the tab and any agent access in place. Open **Browser** again to rejoin. Take control first if you want the agent to stop.

**Close** (`Leader w x`) asks before ending the browser for everyone viewing the thread. Archiving or deleting the thread and stopping its daemon also end the session. Save your work first. Sign-ins and unsaved page state go away with the tab.

## Files and images

Click a file path in a conversation or press `Leader m l` (**Choose links**) to open a file or image beside the thread.

### Read and search a file

Markdown files open in **Preview**. Press `p` to switch between Preview and Source, and `w` to switch between readable and full width. Press `Leader f t` to find text in the open file. For a file on this computer, press `e` to open it in your editor or system viewer.

### Preview an image

You can open PNG, JPEG, WebP, and GIF images in the same pane. For an image attached to your draft, press `Leader m o` to [preview or remove it](#attach-files-and-images).

## Models and effort

A thread uses one agent and model at a time. You can switch either during the conversation.

### Choose a model

Press `Leader a m` or type `/model`. Type part of a model or provider name to narrow the list. Press `Ctrl+F` to star a favorite without switching to it.

When you switch providers mid-thread, the new agent receives the conversation so far. Each provider keeps its own session, so switching back picks up where that provider left off.

### Change reasoning effort

Press `Leader a e` or type `/effort` to change how much effort the model spends reasoning. If you send a message with different settings while the agent works, Lithium [queues it for the next turn](#steer-queue-or-stop).

## Permissions

Choose what your agent may do without asking. During setup, your choice becomes the default for new threads on this machine.

### Choose a mode

Press `Leader a p` or type `/permissions` in a thread.

- **Supervised.** Asks before running commands or editing files.
- **Auto-accept edits.** Approves file edits and asks before other actions.
- **Auto.** Approves routine actions when the provider supports it, and asks otherwise.
- **Full access.** Runs commands and edits files without asking.

Turn on **Plan** in the same picker to ask for a plan before the agent edits files.

### Review an approval

Press `Tab` or `Leader a r` to review the request. Select a response with the arrow keys and press `Enter`, or click a response twice to select and confirm it. Press `Esc` to return to your draft without answering.

### Answer a question

Questions open automatically. If you're typing when a question arrives, keep writing or press `Tab` to answer. If you leave a question with `Esc`, press `Tab` to reopen it.

Click an answer or use the arrow keys and press `Enter`. A single choice takes you to the next question or to the review screen. If there's only one question and it takes one choice, Lithium sends your answer immediately.

For questions with checkboxes, select as many answers as you like. Click the next tab or press `Tab` to move on.

Choose **Review** to check your answers. Click a question's tab to change an answer. Click **Submit** or press `Enter` on the review screen to send all your answers together. If you missed a question, Lithium takes you back to it.

## Subagents

Ask your agent to give another agent part of a task. For example, try "Have Codex review these changes" or "Run the macOS build on the Mac mini."

### Choose where the work runs

Delegating to another provider needs that provider enabled on the target machine. To delegate work across machines, link them first as shown in [Working across machines](MACHINES.md#working-across-machines).

![Delegating a task to another provider and machine](DELEGATION.png)

### Follow or stop a subagent

The status mark beside the parent thread covers its subagents too. Open **Agents** in **Details** or press `Leader a a`. Press `Leader a o` for finished subagents.

Select a subagent to read its conversation in a pane. Press `Enter` in that pane or `Ctrl+Enter` in **Agents** to open the conversation and steer it yourself. Press `x` in **Agents** to stop it.

## Skills and instructions

Agents read project instructions such as `CLAUDE.md` and `AGENTS.md` from your repository.

### Use a skill

Type `$` in the message box to pick a skill on the machine running the thread. In **Details**, choose a skill under **Skills loaded** to read its file.

### Manage a shared library

If you use several providers or computers, Lithium can keep one folder of global instructions and skills and link it into Claude Code, Codex, and Antigravity. You choose whether to turn this on.

- Manage a single machine's local skills and global instructions under **Settings > This machine > Installed skills**, or under **Remote machines** for another computer.
- Share one library across linked computers under **Settings > Group > Skills library**.

Before changing any files or links, Lithium previews what will change and moves replaced originals aside. For folder layout, symlink targets, and size limits, see [Agent skills and paths](TECHNICAL.md#agent-skills-and-paths).

## Usage and limits

Check **Details** for the current thread's account or proxy pool. Type `/usage`, press `Leader a u`, or click **Usage** at the bottom of the **Threads** sidebar to see limits for every provider on the machine.

### Read the totals

**Usage** shows token counts and estimated costs across the group for the past 24 hours, 7 days, 30 days, and 90 days.

![Token usage, limits, and estimated API cost](USAGE.png)

Cost figures are estimates at API token rates, never what a flat-rate subscription bills you. Lithium counts only runs it starts, including Claude and Codex subagents, and leaves out external CLI sessions and generated titles or commit messages.

### Export usage

Run `lithium usage --json` for a breakdown by hour, provider, and model. See [Tokens and cost](TECHNICAL.md#tokens-and-cost) for the fields and options.

## Accounts

Manage Claude Code and Codex sign-ins on a machine under **Settings > This machine > Accounts**, or under **Remote machines**. If an account expires mid-conversation, press `Leader a s` in the thread to sign in again without losing your draft.

### Add a second login

Open **Settings > This machine > Providers > Launch options** to keep a work account alongside a personal one. Each login gets its own configuration folder. You can also save named command-line options that share the default login, or apply the same model and effort defaults to several accounts.

### Compare logins across machines

Open **Settings > Group > Account overview**. Each machine signs in separately. See [Choosing providers](TECHNICAL.md#choosing-providers) for sign-in commands and account options.

## Proxies

In Lithium, a **proxy** is a local or private server you run, such as CLIProxyAPI or a compatible fork, that pools multiple Claude or Codex subscriptions behind one address. It isn't a corporate HTTP proxy. All accounts of one provider behind that server form a **pool**, and Lithium reads their combined limits while letting threads move between accounts in the pool as limits fill up.

### Choose how to route requests

Configure proxy connections under **Settings > This machine > Proxies**, or under **Remote machines**. Choose a routing mode for the connection.

- **Optional.** Default. Pick the proxy only on threads you choose, listed as `<Name> · Claude` or `<Name> · Codex` in the model chooser.
- **Preferred.** Default for new threads and scheduled tasks unless a thread, task, or project picks a direct account.
- **Required.** Routes every Claude and Codex request on that machine through the proxy, including existing threads, subagents, scheduled tasks, and generated commit or title text.

A proxied thread never falls back to a direct login if the proxy is unreachable or rejects its management key.

![Configuring a subscription-pooling proxy in Settings](PROXIES.png)

### Use a proxy in a thread

Open the model picker with `Leader a m` and choose the provider under the proxy's name.

![Picking a proxied provider in the model chooser](PROXY-CHOICE.png)

For proxy address formats, management key storage, and pausing or removing a connection, see [Proxies](TECHNICAL.md#proxies).

## Reviewing changes

Open **Changes** in **Details** or press `Leader g c` to see a diff beside the conversation. You need a Git repository with at least one commit.

### Compare turns

The first view shows changes since the thread began and can include earlier uncommitted edits. Use `←` and `→` to step through individual turns and return to the whole thread. Press `Tab` or `Shift+Tab` to switch files, `s` to switch between one column and side by side, and `r` to refresh.

### Leave an inline comment

To comment on specific lines, press `c` or click a line to start marking. Move with `↑` and `↓`, hold `Shift` to extend the selection across lines, and press `Enter` to write an inline comment. Press `Enter` again to attach that comment to your next message in the thread. Press `x` on a marked line to remove an unsent comment.

![Reviewing an agent's changes and inline comments in Lithium](CODE-REVIEW.png)

### Checkpoints

Lithium snapshots the workspace before and after each turn as lightweight checkpoints under `refs/lithium/checkpoints`, without touching your branches, index, or working files. Those checkpoints power single-turn diffs in **Changes** and file rollback when you rewind a worktree thread with `Leader m r`.

## Worktrees

Two threads in the same folder can overwrite each other's edits. Before the first message, press `Leader p m` or click **Current folder** to choose where a thread works. **Isolated copy** includes your current files and works even in a project without Git.

### Branches vs. worktrees

| Before your first message | Where the thread runs | When to use it |
| --- | --- | --- |
| **Same folder (branch)** (`Leader g b`) | Checks out the branch in your project folder for every thread using that folder. | Quick tasks or one active edit at a time. |
| **Isolated copy** (`Leader p m`) | Copies the project files already on the chosen machine, including local edits, into a separate folder there. | Working independently on local edits or across several repositories. |
| **New worktree** (`Leader g w`) | Creates a separate checkout on a new branch from your chosen base branch, without uncommitted local edits. | Running two or more coding tasks in the same repo at once. |

### Start a thread in an isolated copy

On Linux and macOS, choose **Isolated copy** before sending your first message. Lithium copies the current project files into a new folder under `~/.lithium/worktrees/`. In a workspace with several Git repositories, each repository with a commit gets its own detached worktree. Your original branches and files stay where they are.

Lithium skips Git-ignored files, common private files such as `.env`, and generated folders such as `node_modules`. Choose the private files the copy needs and a command to install dependencies in [Project setup](#project-setup). Edits stay in the copy, even after archiving or deleting the thread.

### Start a thread in a worktree

1. Press `Leader t n` to start a thread.
2. Before the first message, press `Leader g w` to select **New worktree**. Press `Leader g b` to choose the base branch or keep the repository's default.
3. Send your message. Lithium creates a checkout under `~/.lithium/worktrees` on a new branch named after that message.

When you delete the last thread using the worktree, Lithium offers to remove its folder and keep the branch.

### Remove a worktree on archive

Archiving keeps the worktree by default. To reclaim disk space automatically when archiving a thread or running **Archive settled threads**, open **Settings**, pick the machine that runs the thread, and turn on **Thread defaults > Remove clean worktrees on archive**. Lithium removes only worktrees it created and leaves any worktree with uncommitted changes, untracked files, another unarchived thread, or active work intact, explaining why in the confirmation.

> [!NOTE]
> Your local Git branch and commits stay intact when a worktree is removed on archive, even if you never pushed them. Git-ignored files inside that worktree, such as local `.env` files and installed dependencies, are removed with it. Unarchiving from **Settings > Archive** restores the conversation. To keep working there, restore the worktree at its original path and replace any private files or dependencies you need.

## Project setup

Isolated copies, fresh worktrees and newly cloned checkouts often need dependencies installed and local config files in place before an agent can run tests. Configure both per project under **Settings > Projects**, or press `Leader p s`.

### Share private files

**Private files** include `.env` files and local configuration. In a Git repository each file must be untracked and ignored. In a plain folder, Lithium suggests common environment files and you can name other files yourself. Select a project under **Settings > Projects**, then open **Environment** to pick which private files to share. Lithium syncs chosen files up to 1 MiB between opted-in checkouts and copies them into new worktrees and isolated copies before your setup command runs.

### Run a setup command

Your **setup command** runs in your login shell inside each isolated copy, new worktree and newly added checkout. For the environment variables Lithium passes to setup commands and file size limits, see [Project setup and environment](TECHNICAL.md#project-setup-and-environment).

### Save a secret

When an agent needs an API key or secret for a project, Lithium opens a masked **project secrets** dialog instead of asking for the value in chat. Saving writes the value to a private `.env`, `.env.*`, or `.dev.vars` file without recording it in conversation history or daemon logs. In a repository Git must ignore the file. Commands and agents with file access can still read that file on disk.

## Git actions

Press `Leader g g` in a thread to see the current branch and changed files. Lithium uses Git on the machine that holds your repository, including your existing Git settings, SSH keys, and credential helper.

### Choose files to commit

1. Press `c` to review a commit. All changed files start selected, and the cursor starts in the commit message.
2. Press `Tab` to move to the file list. Use the arrow keys and press `Space` to leave a file out or include it again. Press `a` to clear or restore the whole selection.
3. Press `Tab` again to return to the commit message. Write one or leave it blank for Lithium to generate one.
4. Check the branch name. Press `Enter` to commit on that branch or `Alt+N` to commit on a new branch.

To inspect the diff first, leave the Git dialog with `Esc` and open [Changes](#reviewing-changes).

### Push a branch

If the repository has a remote, open **Git actions** and press `p` to push your commits. Pull any changes from upstream first if your branch is behind. On GitHub you can also [open a pull request](#github-pull-requests).

## GitHub pull requests

Open a pull request from your thread and follow the checks and reviews beside the conversation.

### Git and GitHub

If you host code on GitHub and want to open, review, watch, and merge pull requests inside Lithium, install the [GitHub CLI](https://cli.github.com/) (`gh`) on the machine that holds your repos and sign in.

```sh
gh auth login
```

If you push over HTTPS instead of SSH, run `gh auth setup-git` as well so Git reuses that login when Lithium pushes or clones a repository.

### Open a pull request

[Commit your changes](#git-actions) on a branch of their own. If you're on the default branch, press `Alt+N` instead of `Enter` when you commit to create a new branch.

Press `Leader g g` to open **Git actions**, then `r` to start a pull request.

### Review and merge

Once a thread has a linked pull request, press `Leader g p`, or click the PR in **Details**, to view its summary, diff, review threads, and CI checks in a pane. You can reply to reviewers, rerun failed jobs, or merge without leaving Lithium, and you can ask an agent to watch a pull request for new reviews and check failures. Pull request features need `gh` installed and signed in on the machine where the thread runs.

### View screenshots

The terminal and desktop apps show GitHub screenshots in the description, comments, and review replies. Click any screenshot to enlarge it, or press `i` in the summary to start with the first one. Use the left and right arrows to step through the images and `Esc` to return. Press `r` in the summary to refresh and retry any images that failed to load.

The thread’s machine uses your `gh` sign-in to load GitHub uploads and repository images as they come into view. A link to a specific commit shows the image from that commit. A relative path uses the pull request’s current head. Lithium leaves images on other sites unloaded.

## Linear issues

Link issues to a thread or start a conversation from an issue.

### Connect Linear

Create a [personal API key in Linear](https://linear.app/settings/account/security). Paste it in **Settings > Group > Linear**. Machines with [full access](MACHINES.md#access-and-work-switches) share this connection. Machines with limited access never receive the key.

### Assign teams and link issues

Once Linear is connected, press `Leader p i` to open **Issues** for your current project.

1. Press `t` inside the Issues view to choose which Linear teams belong to the project. Agents file new issues in the first team unless you ask for another.
2. Press `l` to link or unlink the highlighted issue on your open thread; linked issues show up in **Details**.
3. Press `n` to start a new thread prefilled with the highlighted issue.

Agents working in a bound project can also read, file, edit, and comment on Linear issues themselves.

## Scheduled tasks

Schedule a prompt to run once or on a repeating schedule. It runs on the machine where you create the task.

> [!WARNING]
> Every run of a task made in Settings starts a new thread with **Full access** permissions so it can finish unattended. Write prompts and pick projects with that access level in mind. A task you ask an agent to schedule runs with the permissions of the thread you asked in, and no more. If that is not **Full access**, its runs wait for your approval.

### Create a task

In **Settings > Scheduled tasks**, choose **New task**. Write your prompt, pick a project, and choose when to run it. You can select days of the week or set an interval of at least one minute. In a Git project, use a fresh worktree for each run to keep it separate from your local edits.

Select **Run now** to test the task. You can pause it at any time.

### Schedule a workflow

In a project that has [workflows](#workflows), **Runs** chooses between an agent and one of them. A workflow takes the prompt as its task. If you remove the workflow later, the scheduled task stays, and each run fails and says why until you delete it or ask an agent to give it another workflow.

## Workflows

A workflow is a script that runs a job in a fixed order. It says which agents to start and what to tell them, which commands to run between them, and when to ask you. Your agent writes the script and Lithium runs it.

Without one, you give an agent a list of steps and trust it to follow the list. On a long job it can skip the tests, or call its own work reviewed. In a workflow the order belongs to Lithium, and each agent sees only its own piece. Ask for one when you do the same job in stages again and again, or when a step must never be skipped. For a single task, or one where you want to steer as you go, an ordinary thread is simpler.

Lithium controls the order and records the run.

- The steps run in the order the script says.
- A check that the script makes cannot be skipped. If the script runs your tests before the review, the review does not start until they have run.
- The record includes each command and its output, the briefs and replies, and your answers.

An agent can still misunderstand the brief or hand poor work to the next agent. Choose a check that can catch the mistake you care about.

- **A command.** "Run `npm test` after every change." This is the strongest check, because no agent's opinion is involved.
- **A second agent with a fixed set of verdicts.** "Have another agent review it and say ship or revise." Lithium refuses any other verdict, so the script never has to guess what a reply meant. The verdict is still that agent's judgment.
- **A question to you.** "Ask me before you commit."

### Getting a workflow

In a project thread, describe the job to your agent. Include the following details.

- **The order**, and what should be checked between the steps.
- **What happens when a check fails.** Who fixes it, and how many tries before the run gives up.
- **Where you want to be asked.**
- **What you want to be left with.** A summary, a table of findings, a list of the files that changed. When a run ends, its work folds into one line and this stays in view.

Try asking for this workflow.

> Make a workflow that fixes the bug I describe, runs the tests, sends failures back to the same agent up to three times, and asks me before it commits.

See [three longer examples](#workflow-examples), each with its script.

The agent reads Lithium's guide to writing workflows, writes the script, and saves it with the project. Lithium refuses a script it cannot load and tells the agent why. Saving starts nothing. Ask the same way to list, change, or remove workflows.

### Reading it before you trust it

Lithium holds a workflow to its script, and the script may not say what you meant. Open **Settings > Projects**, choose the project, then **Workflows** and the workflow. You see its steps, and **Read script** shows all of it.

You can follow a script without knowing Lua. Look for these words:

| In the script | What happens |
| --- | --- |
| `agent{...}` | An agent gets the text after `brief`. With `thread = ...`, it is one from earlier, which remembers the conversation. |
| `run("npm test")` | Lithium runs that command. |
| `run{"git", "switch", branch}` | Lithium runs that program, here `git`, and gives it the rest one by one, exactly as they are. |
| `read("report.md")` | Lithium reads that file. |
| `{machine = "build-box"}` after a command or a file | It is run, or read, on that machine of your [group](MACHINES.md). |
| `machine = "build-box"` in an `agent{...}` | The agent works on that machine. |
| `ask{...}` | The run waits for your answer. Typing `no` or `No.` is the same as picking **No**. Anything else you type reaches the script as you wrote it. |
| `for _ = 1, 3 do` | What follows repeats, at most three times. |
| `error(...)` | The run ends as failed. |
| `stop(...)` | The run ends early, and not as a failure. |

Then ask three questions. Is each check a `run`, a `read`, or an `answer` from another agent, and not just a line in a brief asking an agent to be careful? What happens after the last failed try? Does the `ask` come before the thing you wanted to approve? If you can't tell, ask an agent to walk you through it. Try the first run on something small.

The [script reference](TECHNICAL.md#workflow-scripts) explains every call.

### Starting, watching, and stopping a run

1. In the terminal app or the desktop app, start a new thread in the project, then type `/workflow` or press `Leader a f`. Each line shows a workflow's name and its steps. Choose one, or type part of its name to narrow the list first. The model picker, `Leader a m`, lists them too, under **Workflow**. In the iPhone app, start a new thread in the project, tap the model in the message box, and choose it there.
2. Type the task and send it. The script gets your message as its task.
3. Follow it like any other thread. **Details** shows its steps under **Tasks**, and each agent it started under **Agents**. On an iPhone, the line above the message box says which step the run is on, and tapping it lists them all. Open an agent's line in the conversation to see its reply, and its verdict if the script asked for one.

When the run asks you something, press `Tab` to answer. You can pick a choice or type your own answer. Typing a choice, such as `no` for **No**, is the same as picking it. What anything else you type does is up to the script.

`Leader t x` stops the run and every agent it has working. Files they already changed stay changed.

A failed run says why at the end of the conversation, and **Tasks** marks the step it failed in. Fix what stopped it, in the folder or in the workflow itself, then type `/resume` in the thread or press `Leader a w`. On an iPhone, tap **Resume** above the message box. See [Resuming a failed run](#resuming-a-failed-run).

Sending a message in the thread instead starts the workflow again from the first step, with that message as its task. The new run starts new agents, and finds the files as the last one left them.

You can also start a workflow outside its own thread.

- **On a schedule.** Make a [scheduled task](#scheduled-tasks) and choose the workflow under **Runs**, or ask an agent to schedule it. A question waits until you answer it, and so does a request for permission. A workflow that runs while you are away should ask no questions and needs **Full access**, which a task made in Settings always has.
- **From another workflow.** Ask for something like "Make a release workflow that runs Check first and stops if it finds anything." The first workflow gets only what the second one returns, not the messages it shows along the way. So say what the second should return, such as "return the problems found, or nothing if there are none." Beside that text, the two can hand each other named values, such as a pull request's number on the way in and whether it merged on the way back, so that neither script has to find them in a sentence. Say which ones matter, as in "give Check the branch, and have it return how many problems it found." Only the scripts see values. It works in the same folder with the same permissions, and shows as a subagent of the first. Stopping the first stops both. If the second fails, so does the first, unless its script says otherwise. A workflow cannot run itself, directly or through another.
- **From an agent.** Ask the agent in a thread to run the workflow. When the run ends, the agent hears what it returned, or that it stopped and why, and carries on. If it returned nothing, the agent gets the last message the run showed.

#### Resuming a failed run

A resumed run goes on from where it failed. Every agent, command, and answer that had finished is kept, and the last thing the run did before it failed is done again. So a test command that failed runs again, and an agent that failed gets its brief again in the same conversation. Where several worked at once, only those that failed do so. If a workflow that this one runs failed, it is resumed in the same way. If it ended without failing, but what it gave made this run fail, it runs again from the top.

The run uses the workflow as the project has it now. If the script itself was at fault and you had it corrected, the run goes on past the mistake and does nothing twice. If the new script no longer does what the run had already done, Lithium says so and leaves the run as it was. Send a message to start from the top.

You can resume a thread's last run only, and only if it failed. One you stopped, or one that ended itself with `stop`, starts again from the top with a message. If a resumed run fails, fix the cause and resume it again.

#### If the daemon restarts

The run goes on by itself. Lithium keeps the result of every agent, command, and answer, so nothing that had finished is done twice. Work that was cut off starts again: an agent gets its brief again in the same conversation, unless it had already handed in the verdict it was asked for, and a command runs again from its beginning. A command or an agent on [another machine](#working-on-another-machine) was not cut off, and is waited for. If a command would do harm run twice, such as one that sends an email, tell the agent that writes the workflow. A question you had not answered is asked again.

#### Limits

Up to four agents work at once unless you ask for another number, such as "two at a time". **Tasks** names the ones waiting for a place. If one of several fails, the others finish first, and then the run fails unless the script says otherwise.

A run fails after 500 calls to Lithium. Every call the script makes counts: each agent, command, file read, question, message, and step. That catches a script that loops by mistake. If a workflow needs more, have its limit raised, then resume the run.

### What a workflow may do

Agents in a workflow get the permissions you gave its thread. Unless that is **Full access**, you are also asked before each command the script runs. **Allow for session** covers that same command for the rest of the run, and denying one fails the run unless the script says otherwise. A scheduled run has the permissions of its [task](#scheduled-tasks).

A script can read files in the thread's folder without asking, and none outside it. If you are asked too often, have the agent use `read` in place of commands that only look at a file.

### Working on another machine

In a [group](MACHINES.md), a workflow can start an agent, run a command, or read a file on another machine. Ask for it by the machine's name: "then run the tests on build-box too," or "have an agent on build-box fix what fails there." The machine must take work from agents on other machines: one with limited access always does, and one with full access does while that [work switch](MACHINES.md#access-and-work-switches) is on. It also needs the project: [add the project to it](MACHINES.md#adding-a-project-to-another-machine) first.

The command runs, and the agent works, in that machine's own copy of the project, in the project's folder as it is there. Lithium sends the command and brings back what it printed, gives the agent its brief and brings back its reply, and copies no files between the two. So a change made on one machine reaches the other only if the workflow moves it, usually with Git: commit and push on the first, fetch on the second. Installed packages and other files Git ignores belong to each machine.

You are asked before each command unless the run has **Full access**, and the request names the machine. **Allow for session** covers that command on that machine.

An agent on another machine gets the permissions you gave the run's thread, as the run's other agents do. It runs on the agent and model a new thread of the project would start on there, unless the workflow names others. **Agents** in **Details** lists it with its machine's name. A workflow can ask it for a fixed verdict, as it can an agent on its own machine.

If the link between the machines drops, the command or the agent keeps working and the run picks up its result when the link is back. An agent that finishes meanwhile may be unable to hand in a verdict it was asked for, and the run then asks it once more when the link is back. The same is true if Lithium restarts on the machine running the workflow. If it restarts on the other machine, a command starts again from its beginning. An agent there was cut off, so the run fails unless the script says otherwise: [resume it](#resuming-a-failed-run), and the agent gets its brief again in the same conversation.

### Sharing workflows

You can share a workflow with another project or another person.

1. Open it under **Settings > Projects > Workflows**, choose **Export**, and say where to save it. The file holds the script and nothing else.
2. In the other project, choose **Import a workflow** and enter the file's path. You see its name and steps, and can read its script, before it is added. Importing starts nothing. Once added it can start agents and run commands, so read a script you did not write.

If the project already has a workflow of that name, you choose whether to replace it. To keep both, change the name in the file first. Files are read and saved on the machine you are looking at, even when the project is on another one.

**Remove** takes a workflow out of the project. Like a change to the script, it leaves runs already started alone.

In a [group](MACHINES.md), a project's workflows are on every machine with full access, and each keeps its own copy. You can run or change one while the other machines are out of reach, and the change reaches them when they reconnect. Workflows follow the project even when it has no Git remote. A workflow never starts by arriving.

- **Changed on two machines while apart.** Both versions stay. The later one keeps its place and the other is listed beside it with a number after its name, as in "Fix and review 2". Ask an agent to combine them, or remove one in **Settings > Projects > Workflows**, where the earlier one says what it is an earlier version of.
- **Removed on one machine and changed on another while apart.** The changed workflow stays.
- **Project removed from one machine.** Its workflows stay with the project on the others, and come back if you add it again.

## Workflow examples

Each prompt below appears with the unedited script an agent wrote for it using Lithium's workflow instructions. Your agent will tailor the script to your project. To try an example, save its script in a file and [import it](#sharing-workflows).

### Build, test, review, and approve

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

### Run several agents at once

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

### Save work in numbered stages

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

## Settings

Press `Leader s s` or click **Settings** at the bottom of the **Threads** sidebar. Start typing on the first page to search for a setting.

![Lithium Settings showing machine and group sections](SETTINGS.png)

### Change the theme

Choose **Settings > This machine > Interface > Theme**. Pick [Light mode](PALETTE-LIGHT.png), [Dark mode](PALETTE-DARK.png), System to follow your OS or terminal, or Omarchy to follow its live theme. Both apps on this machine share the choice.

### Share preferences

Set group-wide rules for tool calls in chat, loaded skills in Details, thread width, and project list visibility under **Settings > Group > Interface defaults**. Each machine can override those values or follow a named preset under **Settings > This machine > Interface**. See [Shared preferences](TECHNICAL.md#shared-preferences) for the keys and command-line options.

### Keep a machine awake

On Linux and macOS, **Keep awake while agents work** is on by default under **Settings > This machine > Thread defaults**, or per computer under **Remote machines**. It postpones idle sleep while agents are working, even on battery, while letting you lock your screen and turn off your display.

### Check for updates

Both apps check on launch for **This machine** or **All machines**, and install nothing until you confirm under **Settings > Updates** (`Leader s u`). Remote updates need the group hub online. See [Upgrading](TECHNICAL.md#upgrading) for update channels and commands.
