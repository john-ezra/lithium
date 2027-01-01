# Getting Started

Lithium brings Claude Code, Codex, and Antigravity together across your computers. The terminal and desktop apps share the same conversations and keyboard shortcuts. You can start work in one and pick it up in the other.

[Install Lithium](../README.md#installing) on Linux or macOS. You sign in with your agent provider. There is no Lithium account, no relay, and no analytics.

## Your first project

Pick a folder you already work in. You'll ask an agent how to run the project, check the answer against your files, then add the instructions to the project's README. The screenshots show Atlas, an example app that maps hiking trails. You can follow along in your own folder without Git.

### Choose an agent

You need one agent on the computer that holds your files. If you already use it in a terminal, Lithium uses the same login, settings, and skills. Otherwise, install one of the following and run its command in a terminal to sign in.

| Agent | Command |
| --- | --- |
| [Claude Code](https://code.claude.com/docs/en/setup) | `claude` |
| [Codex](https://developers.openai.com/codex/cli/) | `codex` |
| [Antigravity](https://antigravity.google/download) | `agy` |

Open the desktop app or run `lithium` from your project folder in a terminal. On the welcome screen, choose **Start working on this machine**. If your files live on another computer, see [Several machines](#several-machines).

![Welcome to Lithium with Start working on this machine selected](FIRST-LAUNCH.png)

Choose your agent with the arrow keys and press `Enter`. **Installed · Enable** means Lithium found the program. You can leave the others marked **Missing**.

![Choose an agent with Claude installed and Codex and Antigravity missing](FIRST-AGENT.png)

If your agent still shows as **Missing** after you install it, choose **Skip for now**. Open **Settings > This machine > Providers**, choose **Refresh providers**, then enable your agent there.

### Add your folder

In Lithium, a *project* starts with a folder. During setup, **Add project** opens after you choose an agent. It suggests the folder you ran `lithium` from.

If you finished or skipped setup, press `Ctrl+K`, type `Add project`, and press `Enter`. The browser starts in your home folder (`~/`).

Check the path at the top. To change it, paste the full path or use the arrow keys and `Enter` to browse. Once the path shows the folder you want, press `Enter` to add it. Lithium creates the folder if it doesn't exist.

![Add project with the path ending in Atlas, its docs, src and tests folders below it, and no subfolder selected](FIRST-PROJECT.png)

Adding an existing folder leaves your files unchanged. The agent works directly in that folder, on the current branch if you use Git. It reads the same instructions, such as `CLAUDE.md` or `AGENTS.md`, that it uses outside Lithium.

### Ask about the project

During setup, **Permissions** opens next. Choose **Supervised** to review commands and file changes. Your [permission mode](#permissions) becomes the default for new conversations on this machine.

![Permissions with Supervised selected for new conversations on this machine](FIRST-PERMISSIONS.png)

You're ready to start a *thread*, a conversation with an agent in this project. Type a question in the message box and press `Enter`.

> What does this project do, and how do I run it locally? Link to the files you used. Don't change anything.

If you skipped setup, **Permissions** opens the first time you try to send. Choose a mode, then press `Enter` again to send your draft.

If **Approval waiting** appears, press `Tab` to read the request. Use the left and right arrows to choose **Allow once** or **Deny**, then press `Enter`.

![In the Atlas thread, the agent links to README.md and the Makefile and explains how to start the map with make serve](FIRST-REPLY.png)

Click a file link in the reply to read it. In Atlas, the Makefile tells us how to start the app, but the README leaves that step out. Press `Esc` to close the file and return to the conversation.

### Make a small change

Pick a small edit you can check. In Atlas, we can add the missing instructions by sending a follow-up in the same thread. The agent can refer back to the steps it just found.

> Add a short "Run locally" section to README.md with those steps. Change only that file.

When the agent asks to edit the file, press `Tab` and check the path and the proposed change. Use `Ctrl+PageDown` to read any further pages. Choose **Allow once** if the edit looks right.

![The second page of the proposed edit to Atlas/README.md with Allow once selected](FIRST-APPROVAL.png)

### Check the result

Open `README.md` in your editor or click its link in the reply. Check that the instructions match the project. You can ask for a revision in the same thread, such as "Add a step explaining how to stop the server."

If your folder is a Git repository with at least one commit, press `Ctrl+K`, type `Show changes`, and press `Enter`. The first view compares your files with the commit where the thread started, so it can include earlier edits. Press `←` to see just the latest turn, the work since your last message. Press `Esc` to close the pane.

![Changes in the latest turn shows five lines added to README.md and no other files changed](FIRST-CHANGES.png)

### Pick up where you left off

You can close either app while an agent works. Lithium starts a background program, `lithiumd`, that keeps agents and terminals running. Quitting discards unsent drafts, so copy any you want to keep first.

When you reopen Lithium, select the conversation under **Projects** or press `Ctrl+P` and choose it under **Recent Threads**. You can also type part of its title and press `Enter` on the matching thread.

![Run Atlas locally selected under Recent Threads in search](FIRST-THREAD.png)

For a different task in the same project, press `Ctrl+K`, type `New thread`, and press `Enter`. You get a fresh conversation in the same folder. If you want to keep two sets of edits apart, start the new thread in a [Git worktree](#git-worktrees-and-pull-requests).

## Finding your way

Both apps share three columns. **Projects** on the left lists threads by project, newest activity first, with **Settings**, **Usage**, and **Help** at the foot. The center **workspace** holds your conversation and any panes beside it. **Details** on the right shows the thread's model, permissions, context size, live limits, tasks, agents, running commands, linked pull requests and issues, and loaded skills.

Keyboard and mouse work everywhere. In the desktop app, click outside a dialog to close it. Three keys reach everything else:

- The *leader* key opens the [shortcut menu](SHORTCUTS-TERMINAL.png). Press and release `Ctrl+Space` on Linux and Windows, or `Ctrl+X` on macOS, then press a category letter and an action letter. `Leader t n` starts a new thread. Pause after either step to see what comes next, or type straight through once you know it. Unavailable actions are dimmed, and `Esc` steps back.
- `Ctrl+P` searches. It finds commands, settings pages, projects, and threads, and the messages on the machine that runs the thread you have open.
- `Ctrl+K` opens the command palette. Type an action such as "rename".

![The Shortcuts menu in the desktop app, listing ten categories by letter, then Keyboard shortcuts](SHORTCUTS-DESKTOP.png)

An embedded terminal keeps `Ctrl+P` and `Ctrl+K` for its shell, so use `Leader f f` and `Leader f c` there. If a Linux input method like fcitx5 claims `Ctrl+Space`, free it there or pick another leader in [custom keybindings](TECHNICAL.md#custom-keybindings).

Help lives in the app. Click **Help** at the foot of Projects or press `Leader s h` for a guide to each feature, shown with your own keys. `Leader k` opens [Keyboard shortcuts](KEYBOARD-SHORTCUTS.png), which lists every shortcut with those for your current view first. The manual has the [full table of commands and keys](TECHNICAL.md#keys).

![Help in the desktop app on Getting started, which offers this guide, the shortcut menu, search and the command palette, beside the list of topics](HELP.png)

## What you can do

Each section says what a feature is for and how to begin. Where a feature needs something, such as Git or a second machine, the section says so.

### Projects and threads

Add a folder as a project with `Leader p n`. Lithium opens a blank conversation for a new project. Use `Leader t n` to start another thread in it.

To try an idea without choosing a folder, press `Esc` in **Add project** during first setup, or choose **Start without a project** in the desktop app. After setup, `Leader t w` starts a thread without a project. Each gets a scratch folder under `~/.lithium/scratch`. `Leader p t` turns that folder into a project later.

The mark beside a thread says where it stands: working, finished with a reply you have not read, waiting for your approval or an answer, or failed.

To see what is waiting for you across every project, press `Leader v g`. The threads are then listed by that standing instead of by project: **Needs you** first, then **Working**, then **Idle**, each thread naming its project. Pinned threads stay at the top and the Settled shelf at the bottom. The same keys list them by project again.

When a thread is done, put it away under `Leader t`:

- **Pin** keeps a thread at the top of the list.
- **Settle** moves it to the Settled shelf at the bottom. A new message brings it back.
- **Archive** hides it from Projects and search and ends its terminals. Restore it from **Settings > Archive**.
- **Delete** removes it from Lithium's disk for good. Any transcript the provider keeps stays.

#### A folder you already work in

You can [add an existing folder](#add-your-folder) at any point, including a Git worktree you made yourself. Each worktree you add this way appears as its own project.

Lithium lists only the threads it started. To pick up work from a conversation you started outside Lithium, ask the agent in that session to summarize where the work stands. Paste the summary into a new thread in the same folder.

#### Without Git

A project does not have to be a Git repository. Conversations, terminals, the file viewer, delegation, Linear issues, and scheduled tasks work in any folder. These need Git:

- **Changes**, the diff of a turn or a thread.
- Branches, worktrees, Git actions, and pull requests.
- Sharing private files between checkouts.
- Adding a project to another machine, which clones it from its Git remote.

In a folder without Git, these are dimmed or say why they cannot run.

### Agents and models

A thread runs on one agent and one model at a time, and you can change both. `Leader a m` lists every model across the providers you have turned on, and `Ctrl+F` there stars a favorite. Reasoning effort, permissions, and **Plan** are under `Leader a` too. With Plan on, the agent proposes a plan before it changes anything.

You can switch provider in the middle of a thread, for instance when one provider's limit runs out or you want a second model's view. The new agent receives the conversation so far. Each provider keeps its own session, so switching back picks up where that one left off.

When the agent needs your approval or asks a question, press `Tab` to review it. Your draft stays as it was.

**What it needs.** Each provider's program must be installed and signed in on the machine that runs the thread. Turn providers on under **Providers** in that machine's settings. Manage Claude Code and Codex logins under **Accounts** there, or press `Leader a s` in a thread to sign in again without losing your draft.

#### Permissions

Press `Leader a p` to change how much the agent can do without asking you in this thread.

- **Supervised** asks before commands and file changes. Lithium offers it first.
- **Auto-accept edits** approves file edits and asks before other actions.
- **Auto** approves routine actions where the provider supports that, and asks otherwise.
- **Full access** allows commands and edits without asking.

### Messages

Press `Enter` to send, and `Shift+Enter`, or `Ctrl+J` in the terminal app, for a new line. In the message box, `/` lists commands, `$` lists skills, and `@` mentions a file in the thread's folder. To attach files from your computer, drop them on the conversation, or on the terminal's window in the terminal app. In the desktop app, `Leader m a` opens your system's file chooser instead. `Ctrl+V` attaches an image from the clipboard.

While the agent works you have three choices. `Enter` steers the running turn with your new message. `Leader m q` queues the message until the turn ends. `Leader t x` stops the turn. A message you send with a different model, effort, permission mode, or Plan setting is queued too.

To take back a wrong turn, press `Leader m r` and choose an earlier message to edit from, where the provider supports it. In a worktree Lithium made, **Revert files too** also puts the files back as they were then, your own edits included. Files that Git ignores stay as they are.

### Side chats, forks, and handoffs

Four tools keep a long piece of work manageable.

- A **side chat** is a second conversation beside a busy thread, for a question you do not want to interrupt the agent with. Type `/side` and your question, or press `Leader c n`. `Leader c a` attaches the chat to your next message in the main thread.
- A **fork** starts a new thread from an earlier reply, to try another approach. Press `Leader t f`. Both threads work on the same files.
- **Compact** asks the agent to summarize the earlier work when its context fills up, then continues in the same thread. Type `/compact` between turns.
- A **handoff** starts a fresh thread from a briefing that the agent writes and you can edit. Type `/handoff`. The new thread keeps the folder, branch, model, and permissions, and none of the old conversation.

### Checking the agent's work

Press `Leader g c` to open **Changes**. The whole thread's diff can include edits you made before the thread began. Press `←` and `→` to move between turns and the whole thread. Mark lines in the diff to attach a comment to your next message.

The whole thread's diff needs a Git repository with at least one commit. Lithium saves a checkpoint before and after each turn as a Git ref under `refs/lithium/checkpoints`, and leaves your files, index, and branches alone.

Click a file path in the conversation, or press `Leader m l`, to read the file in a pane beside the thread. Markdown opens as a preview and pictures open as pictures. When the file is on the computer in front of you, you can also open it in your own editor.

![A conversation beside a diff that spaces out webhook retries, with a question on line 13 and test results below.](CODE-REVIEW.svg)

### Terminals and panes

`Leader v t` opens a terminal in the thread's folder, and pressed again it hides the terminal. With a terminal focused, `Leader v n` opens another. A terminal keeps running when you hide it with `Leader w h` and when you quit the app. Closing one with `Leader w x` ends its shell, and Lithium asks first.

Panes sit beside the conversation. Split, move, resize, and zoom them under `Leader w`, and press `/` in an empty pane to choose what it shows. Each thread remembers its own layout.

Inside a terminal, press the leader twice to send that key to the shell.

### Git, worktrees, and pull requests

These need `git` on the machine that holds the checkout. Pull requests also need a signed-in `gh` there.

Before a thread's first message, you choose where it works:

- `Leader g b` picks or creates a branch in the project's folder. That checks the branch out for every thread using the folder.
- `Leader g w` starts the thread in a new Git worktree, a second checkout of the same repository in a folder of its own. Use one when you want several threads on one repository at once without them editing the same files.

Lithium makes the worktree under `~/.lithium/worktrees`, on a new branch named after your first message. The worktree starts from the branch you pick, or else the repository's default branch, so uncommitted changes in your own checkout do not come along. Lithium copies in the private files you chose for the project and runs the project's setup command. You set both under **Settings > Projects**. Deleting the thread offers to remove its worktree too, and the branch stays.

Archiving keeps the worktree by default. To free up space, open **Settings**, choose the machine that runs the thread, and turn on **Thread defaults > Remove clean worktrees on archive**. This also applies to **Archive settled threads**. Lithium removes only worktrees it created for those threads. It keeps the worktree if Git finds uncommitted changes or untracked files, another unarchived thread uses it, or Lithium cannot confirm that removal is safe. The confirmation tells you why.

The local branch and its commits stay, even if you never pushed them. **Ignored files disappear with the worktree**, including local `.env` files and installed dependencies. Unarchiving in **Settings > Archive** restores the conversation. To resume work, check out the branch in a worktree at its original path and restore any private files and dependencies you need.

`Leader g g` commits, pushes, or opens a pull request. Leave the commit message blank and Lithium writes one. Once a thread has a pull request, `Leader g p` shows its diff, reviews, and checks. You can reply, rerun failed jobs, or merge from the same pane.

### Delegation

An agent can hand part of its work to another agent, on another provider or another machine. Ask for it in plain words, such as "have Codex review these changes". One model checking another's work is the usual reason. `Leader a a` shows the subagents beside your conversation, and one mark on the parent thread covers them all.

![Side by side in Lithium, Codex fixes an installer on Linux and Claude Code tests it on a Mac mini.](DELEGATION.svg)

Delegating to another provider needs that provider turned on. Delegating to another machine needs the two linked, which the next section covers.

### Several machines

Link your own computers into a group and you can work across them. A desktop can do the work while you watch from a laptop that has no agents and no Git. A thread can run on a Mac because the tests need macOS.

Press `Leader s p` to form or join a group. Its members and their roles are under **Settings > Group > Members & roles**. The machines reach each other over Tailscale or your local network, directly and encrypted, with no relay. Pair only your own machines. A full member can run agents under the accounts signed in on the others.

Each machine has a role. A **Worker**, the default, only takes delegated tasks. A **Controller** drives projects on other machines and runs no agents itself. **Both** runs agents and drives other machines. One full member that stays on is the **hub**, which manages membership.

Once machines are linked, `Leader p m` picks the machine a new thread runs on. `Leader p a` adds a project to another machine, which clones it there from its Git remote. Conversations, files, and terminals stay on the machine that runs them.

See [connecting your machines](../README.md#connect-your-machines) and [machine roles](TECHNICAL.md#what-a-machine-is-for).

### Skills and instructions

A skill is a set of instructions for a particular job. Type `$` in the message box to choose one. Lithium offers the skills the provider finds on the machine that runs the thread, so the ones you already have appear with no setup. **Details** lists the skills a thread has loaded.

If you use several providers or machines, Lithium can keep one library of skills and instructions and link it into each provider's own folders. It is off until you turn it on, under **Installed skills** in a machine's settings or, for a whole group, under **Settings > Group > Skills library**. Lithium shows what will change before it changes anything. The manual covers [agent configuration](TECHNICAL.md#agent-configuration).

### Usage and limits

Each provider limits how much you can use. **Details** shows the limits for the open thread. `/usage`, or `Leader a u`, shows them for every provider on the thread's machine, with token totals and an estimated cost across your group. The cost is an estimate at API prices, never what a subscription charges.

You can add separate Claude Code and Codex logins under **Accounts**, or route requests through a [proxy](TECHNICAL.md#proxies) you run.

### Linear issues

If you track work in Linear, connect it once for the group under **Settings > Group > Linear** with a personal API key. Then press `Leader p i` and `t` to choose teams for a project.

The Issues page lists the open issues of the teams you have chosen. Link one to the open thread and it shows in **Details**, or start a new thread from an issue. Agents working in that project can read, file, edit, and comment on issues themselves.

### Scheduled tasks

A scheduled task sends a prompt on a timetable, for work you want done without asking each time. Create one under **Settings > Scheduled tasks** with a prompt, a project, and a schedule. Each run starts a new thread with Full access, so write the prompt with that in mind. In a Git project, a run can work in a new worktree, which keeps each run's changes apart.

### Settings and updates

`Leader s s` opens Settings. Type to search every page and option. Both apps check for updates when they start and install nothing until you confirm, under **Settings > Updates** or with `Leader s u`.

On Linux and macOS, Lithium asks the machine doing the work to stay awake, even on battery. You can still lock the screen and let the display turn off. To opt out, open **Settings**, choose **This machine** or a computer under **Remote machines**, then turn off **Keep awake while agents work** under **Thread defaults**. See [when the machine can sleep](TECHNICAL.md#keeping-a-machine-awake).

## Where to go next

- **Help** in the app, `Leader s h`, explains each feature with your own keys.
- The [technical manual](TECHNICAL.md) is the reference for commands, settings, files, and keys.
- The [privacy policy](../PRIVACY.md) says what Lithium stores and sends.
