# Getting Started

Lithium puts Claude Code, Codex, and Antigravity in one workspace across your machines, in the terminal or the experimental Linux desktop app. This guide covers everyday use. If you have not installed Lithium yet, start with the [README](../README.md#installing).

## First launch and the screen

Run `lithium` in a terminal or open the desktop app. The background server starts on its own, and closing the app leaves agents and terminals running.

On a new machine, choose **Start working on this machine**, **Form a group with another machine**, or **Join an existing group**. Local setup detects installed agent CLIs, enables one to begin, and asks for a project folder. Press `Esc` there to start in a scratch folder without a project, and turn on more providers later in **Settings > This machine > Providers**. Before your first message sends, Lithium asks for a default permission mode: **Supervised**, **Auto-accept edits**, **Auto**, or **Full access**.

To sign in to Claude Code or Codex, choose **This machine** or a machine under **Remote machines** in Settings, then open **Accounts**. Use **Add or edit accounts** for another login. If a conversation needs you to sign in again, press `Leader a s` there. Your draft stays in place.

Both apps share three columns. **Projects** on the left lists each project's threads by title and status, newest activity first. **Settings**, **Usage**, and **Help** sit at the foot. The center **workspace** holds your conversation and any panes beside it, and remembers each thread's layout. **Details** on the right shows the selected thread's model, permissions, context size and live limits. Below those are its tasks, agents, running commands, linked PRs and issues, and loaded skills, with buttons for panes at the foot. Everything works from the keyboard, and clicks, drags, and right-clicks work everywhere too.

In the desktop app, click outside a dialog to close it. If a confirmation is open, the click cancels just that confirmation.

## Help

Click **Help** at the foot of Projects. On **Getting started**, choose **Explore shortcuts** to browse actions, **Search everything** to find a project, thread, message, or command, or **Run a command** if you already know the action you want. Each row shows your shortcut and opens over the view you came from.

Browse the topics or type to search their contents. Try [searching for `worktree`](HELP-TERMINAL.png) to learn how to keep one thread’s edits separate from another’s. Press `Enter` to open the matching passage. On small screens the list and the page take turns. Press `Esc` to return to the list, clear a search, or go back to work.

![Help in the desktop app, with the three main shortcuts alongside the list of topics](HELP.png)

## The leader key and shortcuts

Press and release **`Ctrl+Space`** on Linux and Windows or **`Ctrl+X`** on macOS. Pause to see the [shortcut menu](SHORTCUTS-TERMINAL.png). This first key is the *leader*. Press `Leader s h` to open Help from the keyboard. You can also right-click a pane header and choose **Show shortcuts** to open the shortcut menu.

Choose **Keyboard shortcuts** with `k` to search by key or action. The [keys for the current view](KEYBOARD-SHORTCUTS.png) come first. For example, open the guide from Changes to find out how to comment on a line. Press `Esc` to return to your work, including an edit in an open dialog.

To run a command, press the leader, a letter for the thing to act on, then a letter for the action. On Linux, starting a new thread is `Ctrl+Space`, then `t`, then `n`, written here as `Leader t n`. `Leader t r` renames a thread, `Leader g c` opens changes, and `Leader s q` quits. Directional pane actions end with an arrow, such as `Leader w s →` to split right.

Press one of the ten category letters and its actions appear under the project, thread, or pane they act on. Typing `Leader t` quickly and pausing there opens the Thread list straight away.

![The desktop Shortcuts menu with ten categories and Keyboard shortcuts](SHORTCUTS-DESKTOP.png)

![The Thread action list after pressing the leader and t, with unavailable actions dimmed](SHORTCUTS-DESKTOP-THREAD.png)

Unavailable actions are dimmed, and pressing one says why. No timer runs while a list is open. Press `Esc` to step back or cancel, `Tab` for more pages, or click any active row in either app. Once a sequence sticks, type it straight through and it runs without showing a list.

| Key | Thing | Holds |
| --- | --- | --- |
| `p` | Project | Switch, add, settings, machines, issues |
| `t` | Thread | Start, rename, pin, settle, archive, delete, fork, stop |
| `c` | Side chat | Start, attach to the thread, delete |
| `m` | Message | Queue, steer, rewind, images, links, turns |
| `a` | Agent | Model, effort, permissions, review, subagents, usage, goal, compact, handoff |
| `v` | View | Columns, terminals, back and forward |
| `w` | Pane | Split, move, resize, swap, zoom, focus, hide terminals, close |
| `g` | Git | Git actions, changes, pull request, branches, worktrees |
| `f` | Find | Universal search, commands, find in thread or file |
| `s` | Settings | Settings, Help, key guide, updates, pairing, quit |

Shared actions reuse the same letters: `n` new, `r` rename, `d` delete, `j` next, and `k` previous. No step after the leader uses Shift or symbols. Commands act on the open thread, its project, or the focused pane. Focus the Projects column with `Leader v l` or `Alt+Left` to act on the highlighted row instead.

### Direct keys, terminals, and search

Hold `Alt` and press `K` to move up the thread list or `J` to move down, even across projects. You can also use `PageUp` and `PageDown` in place of `K` and `J`. Hold `Ctrl` as well to switch projects and pick up where you left off. These shortcuts work inside an embedded terminal too.

If your terminal uses Option to type characters, you can still switch threads with `Leader t k` and `Leader t j` and projects with `Leader p k` and `Leader p j`.

Outside a terminal, `Ctrl+P` searches commands, projects, threads, and messages, and `Ctrl+K` opens the command palette. Inside a terminal, use `Leader f f` and `Leader f c` instead. The shell keeps `Ctrl+P`, `Ctrl+K`, and `Ctrl+C`.

Use `Alt+Arrow` to focus a pane or column and `Ctrl+Alt+Arrow` to resize a pane. Press `Shift+PageUp` or `Shift+PageDown` to scroll terminal history, `Leader v t` to hide terminals while leaving their shells running, or `Leader s q` to quit. Press the leader twice to send it to the shell.

In the conversation, `Tab` reviews a waiting request and `Ctrl+V` attaches a clipboard image. In an empty pane, `/` lets you choose what to show.

Both `Leader k` and `Leader s k` open **Keyboard shortcuts**. If a Linux input method such as fcitx5 claims `Ctrl+Space`, free it there or change the leader in [custom keybindings](TECHNICAL.md#custom-keybindings), where you can also bind direct shortcuts of your own.

## Working with threads and agents

Add a project with `Leader p n`, switch with `Leader p p`, and start a thread with `Leader t n`. Start a scratch thread without a project under `Leader t`, and turn its folder into a project later under `Leader p`.

Press `Leader a m` to pick any model across enabled providers. Type to search the list, and press `Ctrl+F` to star favorites across your machines. Switch providers mid-thread and Lithium passes the new agent your recorded conversation history while keeping each provider's session if you switch back. Reasoning effort and permissions also live under `Leader a`, including **Plan** mode to review a plan before edits.

If you use a [proxy](TECHNICAL.md#choosing-providers), choose the machine that runs your agents in Settings, open **Proxies** and select **Routing** under your connection. **Optional** lets you pick the proxy per thread. **Preferred** uses it for new threads unless you or your project choose an account. **Required** sends every Claude and Codex model request on that machine through the proxy, including existing threads, scheduled work and generated titles. Keep the providers enabled.

Press `Enter` to send, and `Shift+Enter` for a newline, or `Ctrl+J` in the terminal. While an agent runs, `Enter` steers the current turn. If you change the agent, permissions, Plan, model or model options, the button says **Queue** and `Enter` saves the message for a turn with those settings. The current turn keeps its permissions. Use `Leader t x` to stop it or `Leader m q` to queue a message even when the settings match. `Leader m s` sends a waiting message on: a queued one into the current turn when its settings match, and one the agent has not read yet is read now, the agent breaking off what it was doing. Claude moves a command it is running to the background instead of ending it.

When an agent pauses for approval or asks a question, your draft stays put. Press `Tab` to review and answer, or `Esc` from the review to return to your draft.

In the message box, `/` opens commands such as `/model`, `/compact`, `/handoff`, `/side`, and `/usage`, `$` inserts a skill, and `@` attaches a file. Start a side chat with `Leader c n` or `/side` beside a running thread, then press `Leader c a` from it to attach that side chat to the main thread. Under `Leader t`, `Leader m`, and `Leader a`, you can fork from a reply, rewind and edit an earlier message, compact an idle thread, or request a handoff briefing for a fresh thread. Use `Leader t` to pin threads, settle finished ones into the **Settled** shelf, or archive them.

Open **Settings > Archive** to browse archived threads by project. Scroll or use the arrow keys, then open **Actions** on a thread and choose **Unarchive thread** to restore it. Press `Esc` from Archive to return to the Settings sidebar or your search results.

## Panes, changes, terminals, and pull requests

- **Changes and comments.** Press `Leader g c` for one turn's diff or the whole thread, unified or side by side. Mark lines in the diff to attach a comment to your next message.
- **Files and images.** Click a file path in chat or press `Leader m l` to pick links in the thread. Files open read-only beside the chat with Markdown preview and image viewing, or open in your external editor.
- **Built-in terminals.** Press `Leader v t` for a terminal in the thread's checkout, and `Leader v n` inside one to open another. Terminals save history on disk and keep running when hidden with `Leader w h` or when Lithium closes. Closing one with `Leader w x` asks before ending the shell.
- **GitHub pull requests.** Press `Leader g p` to inspect a linked pull request's diff, CI checks, and reviews, reply, rerun failed jobs, or merge.

On a new thread, pick a branch or start in a Git worktree under `Leader g` to isolate parallel work. Press `Leader g g` to commit, push, or open a pull request. Use `Leader w` to split, move, resize, swap, zoom within the workspace, or undo pane layouts.

## Delegation, machines, and settings

Agents can delegate tasks across providers. Tell Codex to fix a bug and ask Claude Code to review it before opening a pull request. Press `Leader a a` to follow delegated agents side by side. One mark on the parent thread tracks ongoing work or an unread reply.

Link your own computers into a group from **Settings > Group > Members & roles** or `Leader s p`, over Tailscale or a five-minute local network link. For a pairing link, choose the access it grants before sharing it.

When joining a group over Tailscale, leave the request open. On any **Controller** or machine set to **Both** in the group, open **Settings > Group > Members & roles**, match the request number and approve the device and role. Pairing finishes automatically. If you are connecting two standalone machines or inviting a new machine from the group, approve on the other machine.

New members default to **Worker**. Choose a hub that usually stays online. It decides who is in the group and what kind each machine is, and introduces machines when they first need to work together. If the hub goes offline, you can still use an existing connection, even to follow up on a finished task. After either machine restarts, you need the hub to reconnect. Your conversations, files, and terminals stay on their owning machine. Set each machine's **kind** to **Both** to run threads, send work, and take delegated tasks, **Controller** for a laptop driving remote projects without local agents, or **Worker** for delegated tasks only. Only **Both** and **Controller** can open work on other machines. See [group permissions and upgrades](TECHNICAL.md#group-permissions-and-upgrades). Under `Leader p`, pick a new thread's machine or add any project to another machine with its setup command and private files.

Press `Leader s s` to open Settings. Type to search, including for an option inside a closed menu. Open a menu to see the saved value marked with a check. Press `Enter` to apply a choice or `Esc` to cancel.

- **This machine** holds the interface and keyboard shortcuts, plus the settings for the computer in front of you.
- **Remote machines** lets you choose a computer, then manage its providers, accounts, proxies, thread defaults, installed skills and connections. Use the machine name at the top or press `M` to switch machines without leaving the topic.
- **Group** holds membership and roles, shared interface defaults, the skills library, account status and Linear.
- **Updates** shows installed versions and release channels. Choose **Check for updates**, then **Update all** for every ready machine or **Update** beside just the one you want.
- **Workspace** holds Projects, Scheduled tasks and Archive.

Lithium checks for updates in the background when you open either app. Choose **Review** (`Leader s u`) to see what’s available or **Dismiss** (`Leader s d`) to hide the notice until you close the app. You can still [review updates in Settings](TECHNICAL.md#upgrading) at any time. Nothing installs until you confirm.

Press `Leader a u` or `/usage` for live provider limits plus group token and estimated API cost totals.

For CLI commands, `keybindings.json`, login services, and pairing options, see the [technical manual](TECHNICAL.md). For what Lithium stores and sends, see the [privacy policy](../PRIVACY.md).
