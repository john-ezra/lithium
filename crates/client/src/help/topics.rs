use super::{Page, Row, getting_started_at};
use crate::keys::Command;

pub(super) const TOPICS: &[Page] = &[
    Page {
        title: "Getting started",
        rows: &[
            Row::opens(
                "Read the guide",
                concat!(
                    "New to Lithium? Start with the guide at ",
                    getting_started_at!(),
                    ". It opens in your browser."
                ),
                Command::GettingStarted,
            ),
            Row::opens(
                "Explore shortcuts",
                "Press and release the leader key. Choose a category, then an action. Pause at any step to see what you can do next.",
                Command::Leader,
            ),
            Row::opens(
                "Search everything",
                "Find a project, thread, message or command. Try a phrase you remember from a conversation.",
                Command::Palette,
            ),
            Row::opens(
                "Run a command",
                "Type an action like “rename” in the command palette. Check which thread or project it will affect before you run it.",
                Command::Commands,
            ),
        ],
    },
    Page {
        title: "Keyboard shortcuts",
        rows: &[
            Row::opens(
                "Find a shortcut",
                "Search by key or action. Shortcuts for the view you came from appear first.",
                Command::Keys,
            ),
            Row::new(
                "Learn a sequence",
                "Press the leader, then choose Thread and New thread. Once you know the sequence, type it straight through. Esc steps back one menu.",
                Some(Command::NewThread),
            ),
            Row::new(
                "Work in a terminal",
                "The shell keeps the direct keys for search and commands. Press the leader and choose Find to reach both.",
                None,
            ),
            Row::new(
                "Open Help",
                "Choose Help at the bottom of the Threads sidebar or find it in the command palette. Type a word or shortcut to search all the topics.",
                Some(Command::Help),
            ),
            Row::new(
                "Change a shortcut",
                "Edit userdata/keybindings.json in your Lithium folder. Both apps on this machine read the same shortcuts.",
                None,
            ),
        ],
    },
    Page {
        title: "Projects and threads",
        rows: &[
            Row::new(
                "Add a project",
                "Choose a folder for your new project. A thread without a project gets a scratch folder of its own.",
                Some(Command::AddProject),
            ),
            Row::new(
                "Start a new thread",
                "Select a project and start a conversation. You can archive finished threads and restore them later from Settings > Archive.",
                Some(Command::NewThread),
            ),
            Row::new(
                "See what needs you",
                "In Settings > This machine > Interface > Sidebar, choose By status to separate requests for input from unread replies. Open Working above Settled to see what’s still running.",
                Some(Command::GroupByStatus),
            ),
            Row::new(
                "Link a Linear issue",
                "Connect Linear in Settings > Group, then choose teams for the project. Open Issues to link work to the thread.",
                Some(Command::Issues),
            ),
            Row::new(
                "Fork from a reply",
                "Choose an earlier reply to explore another approach in a new thread. Both threads still work on the same files.",
                Some(Command::Fork),
            ),
            Row::new(
                "Start a side chat",
                "Type /side followed by a question. The chat opens beside the conversation so you can ask without interrupting the main agent.",
                Some(Command::SideChat),
            ),
            Row::new(
                "Share a side chat",
                "From the side chat, attach it to the next message in your main thread. Tell the agent which findings to use and send the message.",
                Some(Command::AddToChat),
            ),
        ],
    },
    Page {
        title: "Working with agents",
        rows: &[
            Row::new(
                "Choose or star a model",
                "Search by model or provider. Press Ctrl+F to star a favorite. If you switch providers, the new agent gets the conversation so far.",
                Some(Command::Model),
            ),
            Row::new(
                "Set permissions",
                "Choose Supervised to review commands and file changes. Turn on Plan to see a proposal before the agent makes changes.",
                Some(Command::Mode),
            ),
            Row::new(
                "Answer a request",
                "Open Review when the agent needs approval or has a question. You can return to your draft without answering.",
                Some(Command::Review),
            ),
            Row::new(
                "Follow delegated work",
                "Ask your agent to have a second agent review its changes. Open Agents to follow the subagent beside your conversation.",
                Some(Command::Agents),
            ),
            Row::new(
                "Check usage and limits",
                "Open Usage to see provider limits on the thread’s machine and token totals across your group. Costs are estimates at API prices.",
                Some(Command::Usage),
            ),
            Row::new(
                "Compact the context",
                "When context fills up, use /compact between turns to ask the agent to summarize earlier work and continue in the same thread.",
                Some(Command::Compact),
            ),
            Row::new(
                "Hand off a long thread",
                "Edit the agent’s briefing before sending it. The new thread starts in the same folder with the briefing and no chat history.",
                Some(Command::Handoff),
            ),
        ],
    },
    Page {
        title: "Messages and queues",
        rows: &[
            Row::new(
                "Send a message",
                "Type @ to mention a file or / to see commands. Enter sends the message, while Shift+Enter on desktop or Ctrl+J in the terminal adds a line.",
                None,
            ),
            Row::new(
                "Attach files",
                "Drop files on the conversation to attach them to your message. On desktop, this command opens your system's file chooser. Ctrl+V attaches an image from the clipboard.",
                Some(Command::Attach),
            ),
            Row::new(
                "Steer the current turn",
                "When the button says Steer, press Enter to guide the agent while it works. The message stays marked until the agent reads it.",
                None,
            ),
            Row::new(
                "Queue a follow-up",
                "Queue a message to let the agent finish first. Changing the agent, model, effort, permissions or Plan during a turn also selects Queue.",
                Some(Command::Queue),
            ),
            Row::new(
                "Send now",
                "Send the oldest waiting message straight to the agent if its settings match the current turn. This can interrupt a running command.",
                Some(Command::SendNow),
            ),
            Row::new(
                "Rewind the conversation",
                "Choose Edit from here to revise an earlier message. In a worktree, “Revert files too” also undoes your own edits.",
                Some(Command::Rewind),
            ),
        ],
    },
    Page {
        title: "Panes and terminals",
        rows: &[
            Row::new(
                "Split a pane",
                "Split to the right to work side by side, then choose what to show in the empty pane. Each thread remembers its layout.",
                Some(Command::SplitRight),
            ),
            Row::new(
                "Read a file",
                "Open a file link from the conversation to read it in a pane. For Markdown, switch between Preview and Source.",
                Some(Command::Links),
            ),
            Row::new(
                "Zoom in",
                "Zoom the focused pane to fill the workspace. Zoom again to restore the other panes.",
                Some(Command::ZoomPane),
            ),
            Row::new(
                "Open a terminal",
                "The shell starts in the thread’s folder. Use the leader to reach Lithium commands, or press it twice to send the key to the shell.",
                Some(Command::Terminal),
            ),
            Row::new(
                "Keep a command running",
                "Hide the terminal to leave the shell running, even after you quit Lithium. Closing the terminal ends the shell and clears its history.",
                Some(Command::HidePane),
            ),
        ],
    },
    Page {
        title: "Git and pull requests",
        rows: &[
            Row::new(
                "Choose a branch",
                "Before the first message, search for a branch or type a new name to create one. Switching branches affects every thread using that checkout.",
                Some(Command::Branch),
            ),
            Row::new(
                "Start in an isolated copy",
                "Before the first message, choose Isolated copy to include your local edits in a separate folder. This also works outside a Git repository.",
                Some(Command::Host),
            ),
            Row::new(
                "Start in a worktree",
                "Start a new thread in its own Git worktree to keep its edits separate. Choose the branch to start from before sending your first message.",
                Some(Command::Worktree),
            ),
            Row::new(
                "Archive a worktree thread",
                "Turn on Remove clean worktrees on archive in the machine’s Thread defaults to free up space. The branch stays. Ignored files go with the worktree.",
                Some(Command::Archive),
            ),
            Row::new(
                "Review changes",
                "Compare one turn or the whole thread. Select lines in the diff and leave a comment to send with your next message.",
                Some(Command::Changes),
            ),
            Row::new(
                "Commit and push",
                "Use Git actions to commit, push or open a pull request. Review which files to include and leave the message blank to generate one.",
                Some(Command::Git),
            ),
            Row::new(
                "Follow a pull request",
                "Open a linked GitHub pull request to read the diff and reply to reviews. Check CI, rerun failed jobs or merge from the same pane.",
                Some(Command::PullRequest),
            ),
        ],
    },
    Page {
        title: "Machines and groups",
        rows: &[
            Row::new(
                "Pair your machines",
                "Link your own machines over Tailscale or your local network. Review access in Settings > Group > Members & access.",
                Some(Command::Pair),
            ),
            Row::new(
                "Choose access",
                "Limited access does the work it is handed and sees nothing else. Full access opens the whole group, and its two work switches say whether the machine runs your threads and takes work from agents on other machines.",
                None,
            ),
            Row::new(
                "Choose a hub",
                "Pick a machine that usually stays online. The hub manages membership and helps machines reconnect after a restart.",
                None,
            ),
            Row::new(
                "Add a project to another machine",
                "Choose where to clone the repository, which private files to share and whether to run the project’s setup command.",
                Some(Command::AddToMachine),
            ),
            Row::new(
                "Run a thread remotely",
                "Choose the machine before sending your first message. The conversation, files and terminals stay on that machine.",
                Some(Command::Host),
            ),
        ],
    },
    Page {
        title: "Skills and configuration",
        rows: &[
            Row::new(
                "Use a skill",
                "A skill gives the agent instructions for a particular job. Type $ in the message box to choose one, then describe what you want done.",
                None,
            ),
            Row::new(
                "See what the agent used",
                "In Details, choose a skill under Skills loaded to read its instructions when available. Skills loaded silently may be missing.",
                None,
            ),
            Row::new(
                "Set up a provider",
                "In Settings, choose a machine and open Providers to enable an agent. Sign in to Claude or Codex under Accounts.",
                Some(Command::Settings),
            ),
            Row::new(
                "Manage installed skills",
                "Open Installed skills in the machine’s settings. Choose an existing library folder or import personal skills.",
                None,
            ),
            Row::new(
                "Share a library",
                "In Settings > Group > Skills library, choose a source folder. Review which machines and providers will receive your skills and instructions.",
                None,
            ),
        ],
    },
    Page {
        title: "Scheduled tasks",
        rows: &[
            Row::new(
                "Schedule a prompt",
                "In Settings > Scheduled tasks, choose New task, write a prompt and pick a project. Each run starts a new thread with Full access.",
                Some(Command::Settings),
            ),
            Row::new(
                "Choose a workspace",
                "In a Git project, use a new worktree to keep each run’s changes separate. Use the project checkout when the task needs your local edits.",
                None,
            ),
            Row::new(
                "Set the schedule",
                "Run once, at intervals or on selected days in the time zone shown. If you leave every day unselected, the task runs daily.",
                None,
            ),
            Row::new(
                "Check a task",
                "Select a task to see the last result and next run. Choose Run now to try it or Pause to skip runs until you resume.",
                None,
            ),
        ],
    },
];
