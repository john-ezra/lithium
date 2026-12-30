# Getting Started

Lithium puts Claude Code, Codex, and Antigravity in one workspace across your machines, in the terminal or the experimental desktop apps for Linux and macOS. Need to install it first? Start with the [README](../README.md#installing).

## First launch and layout

Run `lithium` in a terminal or open the desktop app. The local daemon starts on its own, and closing the app leaves agents and terminals running.

On Linux and macOS, Lithium asks the machine doing the work to stay awake, even on battery. You can still lock the screen and let the display turn off. To opt out, open **Settings**, choose **This machine** or a computer under **Remote machines**, then turn off **Keep awake while agents work** under **Thread defaults**. See [when the machine can sleep](TECHNICAL.md#keeping-a-machine-awake).

On a new machine, pick **Start working on this machine**, **Form a group with another machine**, or **Join an existing group**. Local setup detects installed agent CLIs, turns one on, and asks for a project folder. Press `Esc` there to start in a scratch folder without a project. Before your first message sends, Lithium asks for a default permission mode: **Supervised**, **Auto-accept edits**, **Auto**, or **Full access**.

Both apps share three columns. **Projects** on the left lists threads by project, newest activity first, with **Settings**, **Usage**, and **Help** at the foot. The center **workspace** holds your conversation and any panes beside it, remembering each thread's layout. **Details** on the right shows the thread's model, permissions, context size, live limits, tasks, agents, running commands, linked PRs and issues, and loaded skills.

Keyboard and mouse work everywhere. In the desktop app, click outside a dialog to close it, or to cancel a confirmation prompt.

## Help and the leader key

Click **Help** at the foot of Projects or press `Leader s h` to search feature guides inside the app. Press `Leader k` for [Keyboard shortcuts](KEYBOARD-SHORTCUTS.png), which puts keys for your current view first.

![Help in the desktop app, with the three main shortcuts alongside the list of topics](HELP.png)

Most shortcuts start with the *leader* key. Press and release **`Ctrl+Space`** on Linux and Windows, or **`Ctrl+X`** on macOS, then press a category letter and an action letter. For example, `Leader t n` starts a new thread, `Leader g c` opens changes, and `Leader s q` quits. Pause after either step to see the [menu](SHORTCUTS-TERMINAL.png), or type straight through once you know it. Unavailable actions are dimmed, and `Esc` steps back.

![The desktop Shortcuts menu with ten categories and Keyboard shortcuts](SHORTCUTS-DESKTOP.png)

| Key | Category | Actions |
| --- | --- | --- |
| `p` | Project | Switch, add, settings, machines, issues |
| `t` | Thread | Start, rename, pin, settle, archive, delete, fork, stop |
| `c` | Side chat | Start, attach to the thread, delete |
| `m` | Message | Queue, steer, rewind, images, links, turns |
| `a` | Agent | Model, effort, permissions, review, agents, usage, goal, compact, handoff |
| `v` | View | Columns, terminals, back and forward |
| `w` | Pane | Split, move, resize, swap, zoom, focus, hide terminals, close |
| `g` | Git | Git actions, changes, pull request, branches, worktrees |
| `f` | Find | Universal search, commands, find in thread or file |
| `s` | Settings | Settings, Help, shortcuts, updates, pairing, quit |

Shared actions reuse the same letters: `n` new, `r` rename, `d` delete, `j` next, and `k` previous. Commands act on the open thread, its project, or the focused pane. Focus the Projects column with `Leader v l` or `Alt+Left` to act on the highlighted row instead.

### Direct shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+P` | Search commands, projects, threads, and messages. Inside a terminal, use `Leader f f`. |
| `Ctrl+K` | Open the command palette. Inside a terminal, use `Leader f c`. |
| `Alt+K`, `Alt+J` | Previous or next thread across projects. `Alt+PageUp` and `Alt+PageDown` work too. Add `Ctrl` to switch projects, or use `Leader t k`/`j` and `Leader p k`/`j`. |
| `Alt+Arrow` | Move focus between panes and columns. |
| `Ctrl+Alt+Arrow` | Resize the focused pane. |
| `Shift+PageUp`, `Shift+PageDown` | Scroll embedded terminal history. |
| `Tab` | Review a waiting approval or question without losing your draft. |
| `Ctrl+V` | Attach an image from the clipboard. |
| `/` | Choose what to show in an empty pane. |
| Leader twice | Send the leader key to an embedded shell, which keeps `Ctrl+P`, `Ctrl+K`, and `Ctrl+C`. |

If a Linux input method like fcitx5 claims `Ctrl+Space`, free it there or pick another leader in [custom keybindings](TECHNICAL.md#custom-keybindings).

## Conversations and agents

Add a project with `Leader p n`, switch projects with `Leader p p`, and start a thread with `Leader t n`. You can start without a project under `Leader t` and turn its folder into a project later under `Leader p`. Pin, settle, or archive finished threads under `Leader t`, and restore archived threads in **Settings > Archive**.

Press `Leader a m` to pick any model across enabled providers, and `Ctrl+F` to star favorites across machines. Switching providers mid-thread passes your history to the new agent and keeps each provider's session if you switch back. Reasoning effort, permissions, and **Plan** mode also live under `Leader a`. Manage Claude Code and Codex logins in **Accounts** under that machine in Settings, or press `Leader a s` from a thread to reconnect without losing your draft.

Press `Enter` to send, and `Shift+Enter`, or `Ctrl+J` in the terminal, for a newline. While an agent works, `Enter` steers the running turn. Changing the agent, model, effort, permissions, or Plan switches the button to **Queue** so the message runs on the next turn. You can also press `Leader m q` to queue, `Leader m s` to send a queued message now, or `Leader t x` to stop the turn.

In the message box, type `/` for commands like `/model`, `/side`, `/compact`, `/handoff`, and `/usage`, `$` for skills, and `@` for files. Start a side chat beside a busy thread with `Leader c n` or `/side`, then attach it to the main thread with `Leader c a`. Under `Leader t`, `Leader m`, and `Leader a`, you can fork from a reply, rewind and edit an earlier message, compact an idle thread, or hand off to a fresh thread.

## Code, terminals, and Git

- Press `Leader g c` to diff one turn or the whole thread, then mark lines to attach a comment to your next message.
- Click a file path in chat, or press `Leader m l`, to read code, preview Markdown, or view images beside the thread, or open the file in your editor.
- Press `Leader v t` for a persistent terminal in the thread's checkout, and `Leader v n` for another. Hide a terminal with `Leader w h` to leave it running; closing one with `Leader w x` confirms before ending the shell.
- Before your first message, pick a branch or new Git worktree under `Leader g`. Press `Leader g g` to commit, push, or open a PR, and `Leader g p` to review diffs, reply, check CI, or merge. Arrange panes with `Leader w`.

## Delegation, machines, and settings

Ask one agent to delegate work to another, even on a different provider or machine, and follow them side by side with `Leader a a`. One mark on the parent thread tracks active work or an unread reply.

Link your own computers in **Settings > Group > Members & roles** with `Leader s p`. Once linked, use `Leader p` to pick which machine runs a new thread or to add a project to another machine with its setup command and private files. See [machine roles](TECHNICAL.md#what-a-machine-is-for) for how the hub, Both, Controller, and Worker roles work.

Press `Leader s s` for Settings and type to search any page, machine, or menu option. Inside **Remote machines**, press `M` to switch computers without leaving the current topic.

Both apps check for updates on launch without installing anything until you confirm in **Settings > Updates**, or with `Leader s u`. Press `Leader a u` or type `/usage` for live provider limits and group token and estimated API cost totals.

For CLI commands, `keybindings.json`, proxies, login services, and pairing details, see the [technical manual](TECHNICAL.md). For what Lithium stores and sends, see the [privacy policy](../PRIVACY.md).
