# Technical Documentation

Reference for installing, running, configuring, pairing, building, and releasing Lithium. See the [README](../README.md) for an overview, the [getting started guide](GETTING-STARTED.md) for everyday use, and the [privacy policy](../PRIVACY.md) for what Lithium stores and sends.

Lithium runs as a local daemon, `lithiumd`, a terminal app, `lithium`, and a desktop app for Linux and macOS, `lithium-gui`. An iPhone app is in development. Each machine runs one `lithiumd` that owns its agents, state, worktrees, and terminals. Interfaces talk to that local daemon, which connects to peer machines over encrypted links.

## Contents

- [Installing](#installing)
- [Running](#running)
- [Keys](#keys)
- [Running as a service](#running-as-a-service)
- [Pairing machines](#pairing-machines)
- [Working on Lithium](#working-on-lithium)

## Installing

Lithium supports Linux x86-64, Linux ARM64, and Apple silicon Macs. [Windows x86-64](#windows) is experimental. You need no compiler, Node.js, npm, or provider SDK.

`lithiumd`, `lithium`, and `lithium-gui` are separate packages with independent versions. On Linux, the terminal script and desktop download share one installation and daemon. On macOS, `Lithium.app` bundles all three packages together. Opening an interface starts `lithiumd` if needed, and closing it leaves agents and terminals running.

### What each machine needs

A controller needs only Lithium. Machines that run agents or hold checkouts need these tools on the daemon's `PATH`:

| Tool | Required for |
| --- | --- |
| `claude` | Claude Code via the [native installer](https://code.claude.com/docs/en/setup), no Node.js needed |
| `codex` | OpenAI Codex via `codex app-server` |
| `agy` | Antigravity via `agy acp` |
| `git` | Checkouts, diffs, and worktrees; run `xcode-select --install` on macOS |
| `gh` | GitHub pull requests and CI checks, signed in where the thread runs |

A built-in `test` agent is always available for local checks without an account. On Linux and macOS, `lithiumd` reads `PATH` from your login shell at startup and adds `~/.local/bin`.

### Choosing providers

Providers start off on a new machine. Open Settings, pick **This machine** or a computer under **Remote machines**, and turn providers on under **Providers**. Use **Refresh providers** to recheck `PATH`, models, and limits.

- **Accounts and sign-in.** Open **Accounts** on a machine to connect Claude Code via `claude auth login` or Codex via `codex login --device-auth`. Press `Ctrl+O` to open the sign-in link in your local browser; the terminal stays private to your interface. From a thread, press `Leader a s` to reconnect without losing your draft.
- **Checking active logins.** **Settings > Group > Account overview** compares logins across machines by provider and label. Use **Show addresses** inside a machine's **Accounts** page, or **Show accounts** inside **Providers** to check enabled providers, launch presets, and pooled proxy accounts on demand without saving addresses.
- **Text generation model.** Defaults to **Same as conversation**, using a lightweight model from the thread's provider for titles, branch names, commits, and PR text. Override it per machine under **Providers**. Lithium never falls back to another provider.
- **Separate accounts.** Add extra Claude or Codex logins under **Providers > Launch options**. Each gets its own folder, such as `~/.claude-work` or `~/.codex-work`, recorded in `userdata/accounts.json` and usable directly via `CLAUDE_CONFIG_DIR` or `CODEX_HOME`. Removing an account leaves its folder and threads readable; pick another agent with `/model` to continue.
- **Shared defaults and launch presets.** Under the first account in **Launch options**, **Shared defaults** pushes model, effort, theme, and attribution to added accounts. Override any field per account, or press `r` to inherit again. Press `a` on a provider to save named CLI arguments sharing its default login. Linked machines see these arguments, so keep secrets out.
- **Fast mode for subagents.** Off by default under **Thread defaults**, so delegated threads run at standard speed unless enabled on that machine.

#### Proxies

Connect a proxy that pools Claude and Codex subscriptions, such as CLIProxyAPI or a compatible fork, under **Proxies** for that machine in Settings. The address takes `http` or `https`, defaults to `http://127.0.0.1:8317`, and accepts URLs ending in `/management.html`. Lithium stores the management key in a user-readable file under `userdata/secrets/` and sends it only to that address.

| Routing | Effect on the machine running agents |
| --- | --- |
| Optional | Default. Pick the proxy per thread as `<Name> · Claude` or `<Name> · Codex`. |
| Preferred | Default for new threads and scheduled tasks unless a thread, task, or project chooses an account. |
| Required | Routes every Claude and Codex request through the proxy, including existing threads, delegation, scheduled tasks, and generated text. |

Only one connection per machine can be **Preferred** or **Required**. Return it to **Optional** before pausing, deleting, or switching connections.

- A thread routed through a proxy never falls back to a direct login. If the proxy is off, unreachable, rejects the management key, or lists no `api-keys` entry, Lithium stops and says why.
- Let active Claude and Codex turns finish before enabling **Required** or changing a required proxy's address. Moving a Codex thread between a direct login and a proxy continues its history in a new Codex session inside the same Lithium thread.
- Thread **Details** shows the pool average and soonest reset, plus the active pooled account when the proxy reports session affinity. `/usage` lists every pool and account, merging any subscription also signed in directly on that machine into one meter. Name pooled accounts using their single-line `note` field at the proxy, up to 64 characters.
- Press `Enter` on an Optional connection to pause it without breaking its threads, or `d` to delete it and its key. Threads from a removed connection stay readable; pick another agent with `/model` to continue.

### The desktop download

- **macOS on Apple silicon.** Download `lithium-desktop-macos-arm64.dmg` from the [latest Stable release](https://github.com/john-ezra/lithium/releases/latest) or a [dated Dev release](https://github.com/john-ezra/lithium/releases), drag **Lithium** to **Applications**, and open it there. When it opens, it starts its bundled daemon, registers login startup if unset, and links `lithium` into `~/.local/bin`. If a script or `mise` install already exists, it offers to take over and asks first if running turns or terminals would stop.
- **Linux x64 and ARM64.** Requires glibc 2.35 or newer. Download `lithium-desktop-linux-x64.tar.gz` or `lithium-desktop-linux-arm64.tar.gz`, extract the full archive with `.install/` beside **Install Lithium**, and open **Install Lithium**. Existing installs keep their running daemon, channel, startup setting, and `mise` owner.

### The install script

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
```

The script requires `sh`, `awk`, `curl`, `tar`, `gzip`, and `sha256sum` or `shasum`, plus `stty` and `dd` for interactive prompts. It installs verified packages under `~/.lithium/versions/` and symlinks commands into `~/.local/bin/`.

Pass flags with `| sh -s -- <options>`, such as `| sh -s -- --dev --headless --no-service`:

| Option | Effect |
| --- | --- |
| `--stable`, `--dev` | Select release channel. Defaults to Stable on a new machine. |
| `--headless` | Install only `lithiumd`. |
| `--tui` | Install `lithium` beside `lithiumd`. Default for a new install. |
| `--service`, `--no-service` | Enable or skip starting `lithiumd` now and at login. Default is on. |
| `--path`, `--no-path` | Append or skip adding the command directory to shell `PATH`. Default is off when unattended. |
| `--mise`, `--no-mise` | Have [mise](#packages-held-by-mise) or the install script own packages. Naming the other moves an existing install, or moves it out of the Mac app. |
| `--migrate` | Approve an owner move or [older combined package](#from-the-older-combined-package) migration without a prompt. |

Environment overrides on the `sh` side of the pipe:

| Variable | Effect |
| --- | --- |
| `LITHIUM_HOME` | Override `~/.lithium`. |
| `LITHIUM_INSTALL_BIN_DIR` | Override `~/.local/bin`. |
| `LITHIUM_RELEASE_TAG` | Install an exact tag such as `stable-2026-12-21.1`. |
| `LITHIUM_RELEASE_BASE_URL` | Custom base URL or directory holding `<tag>/components` and archives. Pair with `LITHIUM_RELEASE_TAG`. |

### The command directory and `PATH`

When `LITHIUM_INSTALL_BIN_DIR` is not on `PATH`, the interactive installer or `--path` appends one line under `# Added by the Lithium installer`:

| Shell | File | Line appended |
| --- | --- | --- |
| zsh | `~/.zshrc`, or `$ZDOTDIR/.zshrc` | `export PATH="$PATH:$HOME/.local/bin"` |
| bash on Linux | `~/.bashrc` | `export PATH="$PATH:$HOME/.local/bin"` |
| fish | `~/.config/fish/config.fish`, or under `$XDG_CONFIG_HOME` | `fish_add_path --append --path $HOME/.local/bin` |

On macOS bash or other shells, add `~/.local/bin` to `PATH` yourself. Uninstalling leaves this line in place.

### Packages held by mise

Pass `--mise` to the install script, such as `| sh -s -- --mise --dev`, with [mise](https://mise.jdx.dev) on `PATH`. For daemon plus desktop app only, run `--mise --headless` and then open the [desktop download](#the-desktop-download).

The installer writes the chosen packages to `~/.config/mise/config.toml`:

```toml
[tool_alias]
lithiumd = "github:john-ezra/lithium"
lithium = "github:john-ezra/lithium"
lithium-gui = "github:john-ezra/lithium"

[settings]
versions_host_exclude = ["john-ezra/lithium"]

[tools.lithiumd]
version = "latest"
version_prefix = "dev-"
prerelease = true
minimum_release_age = "0s"
matching_regex = "^lithiumd-"

[tools.lithium]
version = "latest"
version_prefix = "dev-"
prerelease = true
minimum_release_age = "0s"
matching_regex = '^lithium-\d'

[tools.lithium-gui]
version = "latest"
version_prefix = "dev-"
prerelease = true
minimum_release_age = "0s"
matching_regex = "^lithium-gui-"
os = ["linux"]
```

Stable uses `version_prefix = "stable-"` and `prerelease = false`. To set up another machine from the same config, run `mise install`, `lithium service install`, and `lithium-gui launcher install` if you use the desktop app.

Switch between the install script and mise by rerunning the install script with `--mise` or `--no-mise`, plus `--migrate` when unattended. Where the Mac app holds Lithium, `--no-mise` or `--mise` moves Lithium out only to a release with an equal or newer daemon. Move `Lithium.app` to the Trash so reopening it does not reclaim the install.

#### From the older combined package

Finish active turns and terminals, close interfaces, and run the install command from your channel's [dated release](https://github.com/john-ezra/lithium/releases). Pass `--migrate` when unattended.

- **Old script install.** Installs the split packages and keeps your service. Run `lithium service restart` when idle, or rerun with `--mise` to switch owners.
- **Old mise tool, staying on mise.** Installs the split tools, runs `mise unuse github:john-ezra/lithium`, and updates the service with `lithium service install --keep-settings`. Once no old daemon runs, clean up with `mise uninstall --all github:john-ezra/lithium`.
- **Old mise tool to install script.** Run with `--no-mise`, check `~/.local/bin/lithium --version`, run `~/.local/bin/lithium service install --keep-settings`, remove `github:john-ezra/lithium` from mise config, and confirm `command -v lithium` in a new shell.

### Windows

Windows x86-64 is experimental and tested on Windows 11. Until releases publish a Windows archive, [build from source](#building) on Windows. Once published, install with PowerShell 5.1+ and Windows `tar`:

```powershell
irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1 | iex
# Unattended:
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1))) --service
```

`install.ps1` unpacks into `~\.lithium\versions\<version>\`, maintains a `current` junction, and adds `current\bin` to your user `PATH`. It reads `LITHIUM_HOME`, `LITHIUM_RELEASE_BASE_URL`, `LITHIUM_VERSION`, and `LITHIUM_SERVICE`. Lithium refuses a `LITHIUM_HOME` outside your user profile on Windows.

Known gaps:

- Stopping, restarting, or updating kills the daemon process tree rather than shutting down cleanly.
- Turning login startup on in Settings needs `lithium service install` first.
- ConPTY terminals block on writes and poll output, and Windows drive paths do not map to Linux interfaces.
- Local [agent libraries](#agent-configuration), private file sync, and project secrets are unsupported. A Windows hub can still distribute shared skills to Linux and macOS members.
- `lithium uninstall` is unsupported. Run `lithium service uninstall`, or `schtasks /Delete /TN lithiumd` if installed as admin, then delete `~\.lithium\versions`.
- Signed-in providers and pairing are untried, and the service ignores PowerShell profile `PATH` edits.

### Checking an installation

Run `lithium doctor`, or `lithiumd doctor` [without the terminal app](#without-the-terminal-app). It checks packages, protocol versions, data directory, login service, daemon socket, and command links in `LITHIUM_INSTALL_BIN_DIR` without changing files or contacting providers or peers. It exits `0` on success, or `1` with repair advice.

### Upgrading

Open **Settings > Updates** with `Leader s u` to set channels per machine or group and apply updates, or update this machine from a shell:

```sh
lithium update [--yes]
```

- Both apps check on launch, configurable to **This machine** or **All machines**, and install nothing until you confirm.
- Remote updates need the hub online. Each machine downloads its own packages, with the hub and your local machine restarting last.
- Interface updates leave running turns and terminals alone and carry drafts across via `userdata/left-<pid>.json`, recoverable with `--resume <file>`. Daemon updates ask first because restarting ends active work.
- On macOS, updates download a full `Lithium.app`, check its SHA-256, signature, and notarization, and swap it in place. The old copy stays in `~/.lithium/replaced/` until idle and is removed on the next start.

### Uninstalling

```sh
lithium uninstall [--tui | --desktop | --keep-service | --purge] [--dry-run | --yes]
```

Use `lithiumd uninstall` [without the terminal app](#without-the-terminal-app).

| Option | Effect |
| --- | --- |
| `--tui` | Remove only `lithium`; leave daemon and desktop app running. |
| `--desktop` | Remove only `lithium-gui` and its launcher entry. |
| `--dry-run` | Preview what would be removed and what active work would stop. |
| `--purge` | Delete `userdata/` and the macOS service log during a full uninstall. Keeps agent libraries, scratch folders, and worktrees. |
| `--yes` | Skip prompts. Required without a terminal. Keeps local data unless paired with `--purge`. |
| `--keep-service` | Stop the login service but keep its unit or plist file for `--keep-settings`. |

Run a full uninstall from your own shell, not a thread terminal or agent, and transfer the hub first on a hub machine. It removes the service, links, launcher entry, and binaries or `mise` tools, then asks the hub to drop the machine. Local data stays unless you pass `--purge` or remove it in the interactive cleanup prompt, which can also export an agent library to `~/Lithium-Config/`.

On macOS, quit the desktop app and drag `Lithium.app` to the Trash. Within seconds its daemon, terminals, login service, and `lithium` link stop and clear, while `~/.lithium` and group membership stay intact. Run `lithium uninstall` beforehand if you also want data cleanup. `--tui` and `--desktop` do nothing on the bundled Mac app.

## Running

From a source checkout, run the daemon and interface in separate terminals:

```sh
cargo run --bin lithiumd
cargo run --bin lithium
```

Command-line synopsis:

```
lithium [--on <machine>] [--agent <name>]
lithium [--on <machine>] --thread <id>
lithium --resume <file>
lithium thread send [--on <machine>] <id> <message> [--wait] [--json]
lithium thread show [--on <machine>] <id> [--messages <n>] [--json]
lithium usage [--since <seconds>] [--json]
lithium pair ...
lithium preferences ...
lithium doctor
lithium serve
lithium service ...
lithium update ...
lithium uninstall ...

lithium-gui [--on <machine>] [--agent <name>]
lithium-gui [--on <machine>] --thread <id>
lithium-gui --resume <file>
lithium-gui launcher (install | uninstall)

lithiumd [--login]
```

- Every binary takes `-h`, `--help`, `-V`, `--version`, and `--package-info` for package name, version, thread protocol, and machines protocol. Pass `--help` after any subcommand for full flags.
- Neither `lithium` nor `lithium-gui` takes a folder argument; add projects inside the app with `Leader p n`.
- `lithium thread send` reads stdin when `<message>` is `-`. With `--wait`, it prints the reply and exits `0` when done, `1` if incomplete, or `2` if the thread needs input.
- `lithium serve` runs the daemon in the foreground with logs on stderr until `Ctrl+C`.

### Without the terminal app

On `--headless` or desktop-only installs, `lithiumd` takes `doctor`, `serve`, `service`, and `uninstall` directly with the same options, such as `~/.local/bin/lithiumd service restart`. `lithiumd pair` covers the headless pairing actions; run `lithiumd pair --help` for the full list.

### Where things are

The local Unix socket lives at `$XDG_RUNTIME_DIR/lithium/lithiumd.sock`, or `<tmp>/lithium-<uid>/lithiumd.sock` when unset. If that path exceeds the OS socket limit of 103 bytes on macOS or 107 on Linux, Lithium uses `<LITHIUM_HOME>/lithiumd.sock`. Both sides check OS peer credentials.

Only one daemon may use a home directory, `~/.lithium` by default:

```
~/.lithium/
  AGENTS.md                     default global instructions, if the library lives here
  skills/                       personal skills, if the library lives here
  userdata/                     private daemon and interface state; see PRIVACY.md
    keybindings.json            custom keyboard shortcuts
    left-<pid>.json             draft handoff during an interface update
  worktrees/                    Git worktrees created by the daemon
  versions/                     packages installed by install.sh
  replaced/                     old Mac apps kept until idle after an update
  scratch/                      folders for threads without a project
```

Logs go to stderr or the [service log](#running-as-a-service) and never record conversation text or terminal input.

### Settings

A login service reads `LITHIUM_*` from its service definition, not your shell.

| Variable | Effect |
| --- | --- |
| `LITHIUM_HOME` | Override `~/.lithium`. |
| `LITHIUM_SOCKET` | Override the local Unix socket path. |
| `LITHIUM_LISTEN` | Explicit listening addresses for linked machines. |
| `LITHIUM_SERVICE` | Override login service name `lithiumd` for an isolated trial install. |
| `VISUAL`, `EDITOR` | External editor. TUI runs `<editor> +<line> <path>`, defaulting to `vi`. Desktop honors `VISUAL` or `EDITOR` only when it names Cursor, Trae, Kiro, VS Code, VS Code Insiders, VSCodium, Zed, Antigravity, JetBrains IDEs, or Devin; otherwise it searches `PATH` and standard install folders for those editors and falls back to `xdg-open`, `open`, or Explorer. |

### Theme

Set under **Settings > This machine > Interface > Theme**, shared by both apps on this machine:

| Theme | Colors |
| --- | --- |
| Light mode | Lithium's [light palette](PALETTE-LIGHT.png) |
| Dark mode | Lithium's [dark palette](PALETTE-DARK.png) |
| System | Default. Follows OS appearance on desktop, or Omarchy and terminal background in TUI, falling back to dark. |
| Omarchy | Follows the live Omarchy theme where available |

### Shared preferences

Preferences resolve from most to least specific: machine override, named preset, then group default. Edit them in **Settings > This machine > Interface** and **Settings > Group > Interface defaults**, or via CLI:

![The Interface section shows each preference and whether it comes from the group, a preset, or a machine override](SETTINGS.svg)

| Setting | Key | Values |
| --- | --- | --- |
| Tool calls in chat | `tool-calls` | `show-all`, `hide-successful`, `hide-all`, `zen` |
| Skills in thread details | `loaded-skills` | `show`, `hide` |
| Thread width | `thread-width` | `readable`, `full` |
| Projects in the list | `projects` | `active`, `all` |

```
lithium preferences [show [<machine>]]
lithium preferences group <key> <value>
lithium preferences preset <name> <key> <value|inherit>
lithium preferences follow <name> [<machine>]
lithium preferences detach [<machine>]
lithium preferences remove <name>
lithium preferences override <key> <value>
lithium preferences reset <key>
```

`override` and `reset` work locally without the hub. Every other subcommand needs the hub.

### Project setup, environments, and integrations

- **Add project to another machine.** From a new thread's machine picker or **Settings > Projects**, the target machine clones the Git remote with submodules, joins private file sync, and runs the setup command. If an SSH remote fails, it tries HTTPS, and for GitHub it also falls back from HTTPS to SSH. Existing checkouts and differing local files stay untouched.
- **Moved project folder.** When a project's folder is renamed or moved outside Lithium, the project shows `folder not found` and its threads take no messages. **Locate project folder** (`Leader p l`), offered only then, asks where the folder went. The project and its threads work there from then on, each agent takes up its conversation there, and Git links the repository's worktrees again. A project still named after its old folder takes the new folder's name. What an agent left running in the background ends. It is refused while one of the project's threads is working, and for a folder that held the old one.
- **Remove clean worktrees on archive.** Off by default under **Thread defaults** on each machine. Applies to **Archive thread** and **Archive settled threads**. Removes only the worktree Lithium created for the thread, including ignored files. Keeps the branch. Skips worktrees with uncommitted changes, untracked files, another checkout inside, no checked-out branch, another unarchived thread, work still running, or files Git cannot check. Unarchiving does not recreate the worktree or rerun setup.
- **Setup command.** Configured under **Settings > Projects**, the daemon runs this command in your login shell for new worktrees and newly added checkouts. It sets `LITHIUM_PROJECT_ROOT`, `LITHIUM_WORKTREE_PATH`, `NO_COLOR=1`, and `FORCE_COLOR=0`, with stdin closed.
- **Private file sharing.** Under **Settings > Projects > Environment**, Lithium syncs chosen untracked, Git-ignored regular files up to 1 MiB directly between opted-in checkouts and copies them into new worktrees before setup runs.
- **Project secrets.** The masked dialog writes values to a Git-ignored `.env`, `.env.*`, or `.dev.vars` file without putting them in chat history or logs. Commands and agents with file access can still read that file.
- **Scheduled tasks.** Minimum interval under **Settings > Scheduled tasks** is 1 minute, or `60000` ms.
- **Linear.** Connect one personal API key for full members under **Settings > Group > Linear**, then press `Leader p i` and `t` to pick teams per project. Checkouts match across machines by primary Git remote.

### Agent configuration

Skill management starts off. Open **Installed skills** on a machine to manage its local library, or **Settings > Group > Skills library** to share a library through the hub. The hub keeps a copy and pushes updates while members keep working from local copies offline.

A library defaults to `~/.lithium` or any chosen folder. It holds one global Markdown file named `GLOBAL-AGENTS.md`, `AGENTS.md`, `CLAUDE.md`, or `GEMINI.md`, optional files in `docs/`, and one folder per skill under `skills/<name>/` with `SKILL.md` and supporting files. Each shared document or skill is capped at 16 MiB and 4,096 entries.

Managed native symlink paths:

| Harness | Global file | Skill symlinks |
| --- | --- | --- |
| Codex | `~/.codex/AGENTS.md` | `~/.codex/skills/` |
| Claude | `~/.claude/CLAUDE.md` | `~/.claude/skills/` |
| Antigravity | `~/.gemini/GEMINI.md` | `~/.gemini/config/skills/` |

The daemon honors absolute `CODEX_HOME` and `CLAUDE_CONFIG_DIR` overrides and imports personal skills from `~/.agents/skills`, `~/.gemini/antigravity-cli/skills`, `~/.gemini/skills`, and `~/.gemini/config/skills.json`. It moves replaced originals to `.lithium-originals/` and keeps deleted shared skills for 30-day recovery.

### Tokens and cost

Press `Leader a u`, type `/usage`, or click **Usage** for live provider and proxy pool limits plus 24-hour, 7-day, 30-day, or 90-day group token and cost totals.

![The Cost view of /usage over 30 days, with sample figures](USAGE.svg)

Lithium counts only work it runs, including Claude and Codex subagents, and leaves out external CLI transcripts and generated titles or commits. Reasoning tokens count inside output. Claude shows Claude Code's reported cost, while Codex and Antigravity use local API rates from `prices.json`. Unpriced models show `no price` and mark totals with `+`. Estimates reflect API prices, not subscription billing.

`lithium usage [--since <seconds>] [--json]` prints the same counts from this machine's daemon for the past 30 days, or since a Unix timestamp rounded up to a UTC hour. It never starts a daemon and exits non-zero on error. `--json` outputs one stable JSON line for external tools:

```json
{"since":1798516800,"used":[{"hour":1798516800,"provider":"antigravity","model":"gemini-4-neon","tokens":{"input":10038,"cache_read":0,"cache_write":0,"output":24,"thinking":22},"cost":{"input":30114000,"cache_read":0,"cache_write":0,"output":360000,"unsplit":0,"saved":0}}],"cached":[{"machine":"desk","confirmed":1798519952}],"missing":[]}
```

| Field | Meaning |
| --- | --- |
| `since` | First covered UTC hour start, Unix seconds. |
| `used` | Rows per UTC hour, provider, and model summed across counted machines. |
| `used[].hour` | UTC hour start, Unix seconds. |
| `used[].provider` | `antigravity`, `claude`, or `codex`. |
| `used[].model` | Model identifier as Lithium counts it. |
| `used[].tokens` | Non-overlapping `input`, `cache_read`, `cache_write`, `output`, plus optional `thinking` inside `output`. |
| `used[].cost` | Estimated billionths of a USD: `input`, `cache_read`, `cache_write`, `output`, `unsplit` for provider-reported cost that no per-token price splits, and non-cost cache `saved`. Omitted when unpriced. |
| `cached` | Other group machines included, with `machine` name and `confirmed` Unix timestamp of last report. |
| `missing` | Other group machines with no cached figures on this daemon, including all peers on a Worker. |

## Keys

Both apps share one keymap, starting from the leader key `Ctrl+Space` on Linux and Windows or `Ctrl+X` on macOS. See [finding your way](GETTING-STARTED.md#finding-your-way) for how menus and embedded terminals work.

- In the message box, press `Shift+Enter`, or `Ctrl+J` in the terminal, for a newline, and `Ctrl+G` to cancel a waiting-message edit or question.
- `Leader w r` enters arrow-key resize mode. `Shift` moves 5 steps, `Enter` keeps the size, and `Esc` restores it.
- In a side chat, conversation commands act on the side chat, while diffs, PRs, terminals, Git actions, and issues stay on the main thread.
- In the desktop app, files dropped on a conversation attach to its message, and a side chat takes the files dropped on its own pane. The terminal app receives a drop as the file paths your terminal pastes and attaches them to the message box in use, so pasting nothing but file paths attaches them too.

Message box prefixes:

| Input | Action |
| --- | --- |
| `/model`, `/effort`, `/permissions` | Open model, effort, or permissions picker |
| `/goal <text>` | Set agent goal; edit or clear via **Manage agent goal** in search |
| `/compact` | Compact an idle conversation |
| `/handoff` | Draft an editable briefing for a fresh thread |
| `/side <text>`, `/btw <text>` | Open a side chat with the question and current attachments |
| `/rename <title>` | Rename the current thread |
| `/usage` | Open usage and limits |
| `$` | Insert a skill |
| `@` | Mention a file in the thread's folder |

All commands, their `keybindings.json` names, and default bindings:

| Command | Name | Leader | Direct shortcut | Scope |
| --- | --- | --- | --- | --- |
| Choose project | `composer.project` | `Leader p p` | | Conversation or new thread |
| Add project | `project.add` | `Leader p n` | | Workspace |
| Rename project | `project.rename` | `Leader p r` | | Active or highlighted project in TUI |
| Remove project | `project.remove` | `Leader p d` | | Active or highlighted project in TUI |
| Locate project folder | `project.locate` | `Leader p l` | | Active or highlighted project whose folder is not found |
| Project settings | `project.settings` | `Leader p s` | | Active or highlighted project |
| Choose machine | `composer.host` | `Leader p m` | | New thread |
| Add project to another machine | `project.addToMachine` | `Leader p a` | | Active or highlighted project |
| Open issues | `issues.open` | `Leader p i` | | Page, side chat, list |
| Turn into project | `thread.turnIntoProject` | `Leader p t` | | Scratch thread |
| Next / previous project | `navigation.nextProject`, `navigation.previousProject` | `Leader p j`, `Leader p k` | `Ctrl+Alt+J` / `Ctrl+Alt+PageDown`, `Ctrl+Alt+K` / `Ctrl+Alt+PageUp` | Page, panes, list |
| New thread | `chat.new` | `Leader t n` | | Active or highlighted project |
| New thread without a project | `chat.newWithoutProject` | `Leader t w` | | Outside terminal |
| Rename thread | `thread.rename` | `Leader t r` | | Open or highlighted thread, side chat |
| Regenerate title | `thread.regenerateTitle` | `Leader t g` | | Active or highlighted thread |
| Pin or unpin thread | `thread.pin` | `Leader t p` | | Active or highlighted thread |
| Mark thread read or unread | `thread.toggleRead` | `Leader t u` | | Open or highlighted thread |
| Settle or un-settle thread | `thread.settle` | `Leader t s` | | Open or highlighted thread, side chat |
| Archive or unarchive thread | `thread.archive` | `Leader t a` | | Active, highlighted, or archived thread |
| Archive settled threads | `thread.archiveSettled` | `Leader t e` | | All projects |
| Delete thread or draft | `thread.delete` | `Leader t d` | | Active or highlighted thread or draft |
| Fork from a reply | `thread.fork` | `Leader t f` | | Page, side chat, list |
| Stop thread | `thread.stop` | `Leader t x` | | Running thread or side chat |
| Copy thread reference or PR link | `thread.copyReference` | `Leader t c` | | Page, agent or side pane, list |
| Next / previous thread | `navigation.nextThread`, `navigation.previousThread` | `Leader t j`, `Leader t k` | `Alt+J` / `Alt+PageDown`, `Alt+K` / `Alt+PageUp` | Page, panes, list |
| Jump to thread 1 to 9 | `thread.jump.1` to `thread.jump.9` | `Leader t 1` to `Leader t 9` | | Outside terminal |
| Start a side chat | `thread.sideChat` | `Leader c n` | | Thread page |
| Add side chat to main message | `sideChat.addToChat` | `Leader c a` | | Side chat pane |
| Delete side chat | `sideChat.delete` | `Leader c d` | | Side chat pane |
| Queue message for next turn | `composer.sendAlternate` | `Leader m q` | | Page, side chat |
| Send waiting message now | `thread.steerQueuedMessage` | `Leader m s` | | Page, side chat |
| Edit waiting message | `thread.editQueuedMessage` | `Leader m e` | | Page, side chat, list |
| Start in background | `composer.sendBackground` | `Leader m b` | | New thread |
| Send and start new thread | `composer.sendAndNewThread` | `Leader m n` | | Thread page, side chat |
| Edit from here | `thread.rewind` | `Leader m r` | | Page, side chat, list |
| Attach files | `composer.attachFiles` | `Leader m a` | | Page, side chat on desktop |
| Attach image from clipboard | `composer.pasteImage` | `Leader m i` | `Ctrl+V`, `Ctrl+Shift+V` in TUI; paste on desktop | Page, side chat |
| Preview or remove attached image | `composer.openImage` | `Leader m o` | | Page, side chat |
| Choose messages, steps, images | `thread.calls` | `Leader m m` | | Page, agent or side pane, list |
| Choose links | `thread.links` | `Leader m l` | | Page, agent or side pane, list |
| Next / previous turn | `thread.nextTurn`, `thread.previousTurn` | `Leader m j`, `Leader m k` | | Page, agent or side pane, list |
| Sign in to agent account | `agent.signIn` | `Leader a s` | | Claude or Codex thread, side chat |
| Choose model | `modelPicker.toggle` | `Leader a m` | | Page, side chat, list |
| Choose reasoning effort | `composer.effort` | `Leader a e` | | Page, side chat, list |
| Choose permissions | `composer.mode` | `Leader a p` | | Page, side chat, list |
| Review approval or question | `thread.review` | `Leader a r` | `Tab` | Waiting request |
| Show agents | `thread.agents` | `Leader a a` | | Outside terminal |
| Show previous agents | `thread.previousAgents` | `Leader a o` | | Thread page, list |
| Show usage and limits | `usage.show` | `Leader a u` | | Outside terminal |
| Manage agent goal | `thread.goal` | `Leader a g` | | Page, side chat |
| Compact context | `thread.compact` | `Leader a c` | | Idle started thread |
| Request handoff | `thread.handoff` | `Leader a h` | | Idle conversation |
| Focus projects column | `sidebar.toggle` | `Leader v l` | | Outside terminal |
| Hide or show projects column | `sidebar.collapse` | `Leader v h` | | Outside terminal |
| Hide or show details column | `threadPanel.toggle` | `Leader v d` | | Outside terminal |
| Group threads by status or by project | `sidebar.groupByStatus` | `Leader v g` | | Outside terminal |
| Toggle terminal | `terminal.toggle` | `Leader v t` | | Page, panes, list |
| New terminal | `terminal.new` | `Leader v n` | | Open thread |
| Go back / forward | `navigation.back`, `navigation.forward` | `Leader v b`, `Leader v f` | | Outside terminal |
| Split left / up / right / down | `pane.splitLeft`, `pane.splitUp`, `pane.splitRight`, `pane.splitDown` | `Leader w s ←/↑/→/↓` | | Workspace |
| Move pane to edge | `pane.moveLeft`, `pane.moveRight`, `pane.moveUp`, `pane.moveDown` | `Leader w m Arrow` | | Side pane |
| Resize pane with arrows | `pane.resize` | `Leader w r` | | Side pane |
| Swap pane | `pane.swap` | `Leader w w` | | Side pane |
| Rotate split | `pane.rotate` | `Leader w t` | | Side pane |
| Equalize panes | `pane.equalize` | `Leader w e` | | Side pane |
| Zoom pane | `rightPanel.toggleMaximized` | `Leader w z` | | Page, panes, list |
| Undo pane arrangement | `pane.undo` | `Leader w u` | | After pane change |
| Change pane contents | `pane.choose` | `Leader w c` | `/` in empty pane | Side pane |
| Open in a pane | `pane.openIn` | `Leader w o` | | Workspace |
| Close pane or terminal | `rightPanel.close` | `Leader w x` | | Side pane; confirms for terminals |
| Hide terminal | `pane.hide` | `Leader w h` | | Terminal |
| Focus next / previous pane | `workspace.focusNext`, `workspace.focusPrevious` | `Leader w j`, `Leader w k` | | Page, panes, list |
| Focus pane or column | `workspace.focusLeft`, `workspace.focusRight`, `workspace.focusUp`, `workspace.focusDown` | `Leader w Arrow` | `Alt+Arrow` | Page, panes, list, details |
| Git actions | `git.actions` | `Leader g g` | | Thread, side chat, list |
| Show changes | `diff.toggle` | `Leader g c` | | Outside terminal |
| Show pull request | `pullRequest.toggle` | `Leader g p` | | Thread with PR |
| Choose branch | `composer.branch` | `Leader g b` | | New thread |
| Start in new worktree | `composer.workspace` | `Leader g w` | | New thread |
| Universal search | `commandPalette.toggle` | `Leader f f` | `Ctrl+P` outside terminal | Anywhere |
| Search commands | `commandPalette.commands` | `Leader f c` | `Ctrl+K` outside terminal | Anywhere |
| Find in thread or file | `chat.find` | `Leader f t` | | Conversation, side or agent pane, file viewer, list |
| Open settings | `settings.open` | `Leader s s` | | Workspace |
| Open help | `help.open` | `Leader s h` | | Workspace |
| Read the getting started guide | `help.gettingStarted` | `Leader s g` | | Anywhere |
| Keyboard shortcuts | `keybindings.toggle` | `Leader k` or `Leader s k` | | Anywhere |
| Check for updates | `settings.updates` | `Leader s u` | | Workspace |
| Dismiss update notice | `settings.dismissUpdate` | `Leader s d` | | While notice visible |
| Pair a machine | `machines.pair` | `Leader s p` | | Page, list |
| Form a group | `machines.formGroup` | `Leader s f` | | Page, list |
| Join an existing group | `machines.joinGroup` | `Leader s j` | | Page, list |
| Create pairing link | `machines.createPairingLink` | `Leader s l` | | Page, list |
| Quit Lithium | `app.quit` | `Leader s q` | | Anywhere |
| Show shortcuts | `terminal.leader` | Leader itself | `Ctrl+Space`, or `Ctrl+X` on macOS | Anywhere |
| Move pane edge | `pane.resizeLeft`, `pane.resizeRight`, `pane.resizeUp`, `pane.resizeDown` | | `Ctrl+Alt+Arrow` | Page, panes, list |
| Scroll terminal a page | `terminal.scrollPageUp`, `terminal.scrollPageDown` | | `Shift+PageUp`, `Shift+PageDown` | Terminal |
| Scroll terminal start / end | `terminal.scrollToTop`, `terminal.scrollToBottom` | | `Ctrl+Shift+Home`, `Ctrl+Shift+End` | Terminal |

### Custom keybindings

Put a JSON array in `~/.lithium/userdata/keybindings.json`. Both apps read it; the TUI reloads within a second and the desktop app reloads on focus. Lithium skips invalid rules without warning, so check **Keyboard shortcuts** at `Leader k`.

```json
[
  { "key": "ctrl+x", "command": "terminal.leader" },
  { "key": "alt+d", "command": "thread.delete" },
  { "key": "leader p o", "command": "composer.project" },
  { "key": "f3", "command": "commandPalette.toggle", "when": "!terminalFocus" },
  { "key": "ctrl+c", "command": "app.quit" }
]
```

- **`key`.** Join modifiers and a key name with `+`. Modifiers are `ctrl` or `control`, `alt` or `option`, `shift`, `cmd` or `meta`, and `mod` for `ctrl`; key names include `enter`, `esc`, `tab`, `space`, `up`, and `f5`. Separate leader steps with spaces, as in `leader p o`, `leader w s left`, or `leader t shift+s`.
- **Direct and leader rules.** Direct rules replace a command's default direct shortcuts without moving its leader sequence; repeat the default key in a second rule to keep both. Leader rules move the command under the leader without changing direct shortcuts. Binding `app.quit` to `ctrl+c` leaves `Ctrl+C` free inside embedded shells, though it replaces copy on desktop.
- **Leader override.** Bind `terminal.leader` to a modified or function key with no `when` clause to replace the leader in both apps.
- **`command`.** Must match a name from the table above.
- **`when`.** Optional boolean expression over `composerFocus`, `editableFocus`, `composerEmpty`, `terminalFocus`, `terminalOpen`, `turnRunning`, `draftThreadRoute`, `true`, and `false` using `!`, `&&`, `||`, and parentheses. Put `"when": "false"` on a direct key rule to unbind the direct shortcut, or on a `leader` rule to remove the command from the leader menu.

## Running as a service

Toggle **Start server at login** under **Connection & startup** in Settings, or use the CLI:

```sh
lithium service install [--kind (controller | worker | both)]
lithium service install --keep-settings [--keep-work]
lithium service restart
lithium service uninstall
```

| Platform | Service file | Log |
| --- | --- | --- |
| Linux | `~/.config/systemd/user/lithiumd.service`, or under `$XDG_CONFIG_HOME` | `journalctl --user -u lithiumd.service` |
| macOS | `~/Library/LaunchAgents/lithiumd.plist` | `~/Library/Logs/lithiumd.log` |

- The service starts `lithiumd --login` to inherit your login shell's `PATH`, and restarts 5 seconds after an unexpected exit.
- `install` captures `LITHIUM_LISTEN`, `LITHIUM_HOME`, `LITHIUM_SOCKET`, and `LITHIUM_SERVICE` from your current shell and drops any that are unset. Pass `--keep-settings` to preserve existing values and login state, and add `--keep-work` to abort if turns or terminals are running.
- `install --kind <kind>` enables Tailscale pairing requests on a fresh machine with Tailscale installed.
- `restart` ends running turns and thread terminals. On macOS, run `lithium service install` from your own terminal, not through an agent.

### Keeping a machine awake

**Keep awake while agents work** is on by default under **Thread defaults** on each Linux or macOS machine. It applies on battery and external power, even with both apps closed. Turning it off releases the request immediately.

The daemon asks the system to postpone sleep during a turn, while following an active delegate, while waiting for a command or project setup, and while watching a pull request for pending checks. This includes up to 15 minutes for the first checks to appear. Viewing work, waiting for a person, leaving a terminal or server running, and scheduling future work do not count. One request covers overlapping work and ends one minute after the last activity stops.

| System | What to expect |
| --- | --- |
| Linux | `systemd-inhibit` requests a sleep block from logind. Some desktops may ask you to override it for manual Sleep. You can also turn off the switch first. |
| macOS | `caffeinate -i` postpones idle system sleep. Apple-menu Sleep, closing the lid and low battery can still put the Mac to sleep. |

The system can refuse the request. If the helper is unavailable, work continues without protection. Lithium leaves screen locking, display sleep and lid settings alone. It cannot wake a sleeping machine or keep work running through logout or shutdown.

## Pairing machines

Pair only your own machines. Full members, **Controller** or **Both**, can open conversations, files, and terminals on other machines and run agents under their logins.

One full member is the **hub**. It manages group membership, roles, shared preferences, and metadata, and introduces peers for direct encrypted links. Conversations, files, worktrees, and terminals stay on their owning machine. Open links survive a hub outage, while new connections and reconnections need the hub.

Manage machines in **Settings > Group > Members & roles** or via CLI:

```
lithium pair --allow <name> [--as <kind>]
lithiumd pair --requests
lithiumd pair --approve <id> [--as <kind>]
lithium pair <name> <ip:port> <code> [--kind <kind>]
lithium pair <name> <pairing-link> [--kind <kind>]
lithium pair --tailscale [<device> [<name>] [--port <port>] [--kind <kind>]]
lithium pair --list
lithium pair --hub
lithium pair --create-group
lithium pair --move-hub <name>
lithium pair --recover-hub --confirm
lithium pair --join-replacement <name> <pairing-link>
lithium pair --kind
lithium pair --kind (controller | worker | both) [--of <name>]
lithium pair --reachable-by (code | tailscale)
lithium pair --lan (on | off)
lithium pair --revoke <number>
lithium pair (--switch-off | --switch-on) <name>
lithium pair --forget <name>
lithium pair --phone [<name>]
lithium pair --phones
lithium pair --forget-phone <name>
```

### What a machine is for

| Kind | Hosts projects and threads | Accepts delegated tasks | Sends work to other machines |
| --- | --- | --- | --- |
| `both` | Yes | Yes | Yes |
| `controller` | No, opens remote projects | No | Yes |
| `worker` | No, delegated tasks only | Yes | No |

New members default to `worker`. Change a machine's role from any full member in Settings or with `lithium pair --kind <kind> [--of <name>]`. Transfer the hub before making it a `worker`. Workers cannot manage the group, read other members' thread lists, or receive the group Linear key.

### How a machine can be reached

Set pairing proof with `lithium pair --reachable-by (code | tailscale)`. `code` requires a five-minute one-time link or code; `tailscale` also accepts approval requests from your own non-tagged, non-shared Tailscale devices.

Listening addresses:

- **Tailscale.** Recommended. Lithium queries `tailscale status` and `tailscale whois` and listens on TCP port `7300`.
- **Local network.** Off by default. Enable with `lithium pair --lan on` or when creating a LAN link. Lithium never scans or broadcasts on the LAN.
- **Override.** Set `LITHIUM_LISTEN` to a space- or comma-separated list of `<ip>:<port>`, `tailscale[:<port>]`, or `lan[:<port>]`, defaulting to port `7300`. An empty value disables Tailscale discovery.

If pairing fails, check that `lithiumd` runs on both machines, TCP port `7300` or your chosen port is open, the hub is reachable, and both machines run compatible versions on the same channel.

### Approving requests and role changes

- `--allow <name> [--as <kind>]` prints a five-minute one-use link. Paste links in the app to keep codes out of shell history. Passing `--kind <kind>` when joining rejects any other assigned role.
- On a headless full member, run `lithiumd pair --requests`, match the device and ID, and approve with `lithiumd pair --approve <id> [--as <kind>]`.
- Demoting a member drops its active work links once the hub notifies peers; revoke and replace any shared Linear key afterward. Restoring a hub backup reverts group membership and flags newer peers in **Members & roles** and `lithiumd pair --hub` until inspected.

### Pairing a phone

Choose **Pair a phone** on the machine's **Connection & startup** page in Settings, in either app, or run `lithium pair --phone [<name>]` on the machine, for a five-minute one-use link and its QR code. The page is under **This machine** on the machine itself, and under **Remote machines** on any other Controller or Both machine of its group, which shows the code on the screen in front of you. Cancel the link early on that page or with `lithium pair --revoke <number>` on the machine. Scan the QR code with the iPhone Camera or paste the link into the Lithium app. The phone must reach one of the machine's listening addresses.

A phone runs no daemon and is not a group member. It connects to one paired machine to reach the group and can work with threads, projects, files, and terminals. It cannot pair devices, change roles or settings, manage accounts or updates, or stop the daemon. What an agent asks can be answered on it, except a request for a secret or a project's setup, which is answered at a machine. **Connection & startup** lists the machine's paired phones, as `lithium pair --phones` does on the machine. Disconnect one immediately by choosing it there, with `lithium pair --forget-phone <name>` on the machine, or with **Forget this machine** in the app. Already-started work keeps running. Pair only your own phone.

### Moving or replacing the hub

- **Planned move.** Choose **Transfer hub** in Settings or run `lithiumd pair --move-hub <name>` on the current hub with both machines online. Repeat if interrupted.
- **Permanent loss.** On a surviving full member that accepts connections, run `lithium pair --recover-hub --confirm`. For each returning machine, including a former hub, run `lithium pair --allow <name>` on the new hub and `lithium pair --join-replacement <hub-name> <pairing-link>` on the returning machine. On headless machines, use `lithiumd pair`.

## Working on Lithium

### Layout

Nine crates share the root Cargo workspace. `apps/gui` and `apps/ios` are separate workspaces to isolate Rust `1.100+` and UniFFI.

| Path | Package | Role |
| --- | --- | --- |
| `crates/daemon` | `lithiumd` | Daemon binary: `claude`, `codex`, `antigravity`, MCP tools, storage, terminals, Git, Linear, pairing, services |
| `crates/protocol` | `lithium-protocol` | Line-delimited JSON protocol types with no I/O |
| `crates/local` | `lithium-local` | Local socket resolution, connection setup, OS peer credentials |
| `crates/remote` | `lithium-remote` | Encrypted peer and phone transport, handshakes, streams |
| `crates/client` | `lithium-client` | Shared client logic: state, commands, key routing, layout, search, settings, Panel tones |
| `crates/update` | `lithium-update` | Ownership detection across script, mise, and Mac app, update planning, cleanup |
| `crates/reach` | `lithium-reach` | Linux runtime filesystem and network sandbox checker in `crates/reach/src/allowed.rs` |
| `crates/testing` | `lithium-testing` | Test helpers, excluded from shipping binaries |
| `apps/tui` | `lithium` | Terminal interface on OpenTUI |
| `apps/gui` | `lithium-gui` | Desktop app on GPUI, separate workspace |
| `apps/ios` | `lithium-bridge` | iPhone app in SwiftUI and UniFFI bridge, separate workspace |

### Building

Fetch OpenTUI's prebuilt native library once into `.native/opentui/`, checked against a pinned SHA-256. Running `bin/*` scripts requires Node.js on `PATH`. CI uses Node 26, and npm is not required.

```sh
bin/fetch-opentui
bin/package                        # local dev build of lithiumd and lithium
bin/package lithiumd 0.31.0        # single package archive in target/dist/
bin/package lithium 0.30.0
```

Targets are `linux-x64`, `linux-arm64`, `macos-arm64`, and a combined `windows-x64` archive. Both interfaces dynamically link OpenTUI's shared library rather than its static archive so users can replace its LGPL FFmpeg component.

- **Crate notices.** `bin/crate-notices` reads Cargo JSON artifacts on stdin and collects third-party notices offline, including MPL source links. For crates missing a top-level license file, add `licenses/<crate>-<version>` with the upstream URL on line 1.
- **macOS signing and notarization.** `bin/package` wraps `lithiumd` in `lib/Lithium.app` for macOS permissions and Login Items. `bin/archive` signs libraries, binaries, and nested apps. Set `LITHIUM_MAC_SIGN_IDENTITY` for Developer ID signing and `LITHIUM_MAC_NOTARY_PROFILE` for notarization, stapling, and DMG signing.

### Checking

```sh
bin/check
```

`bin/check` fetches OpenTUI if missing, checks formatting, runs Clippy with warnings denied, and executes workspace tests, doctests, `bin/crate-notices`, and an advisory Codex schema check. On Linux it also checks file and network access with `lithium-reach` against the `test` agent and a fake `claude` binary. CI runs `bin/check` in `.github/workflows/check.yml`, while `.github/workflows/windows.yml` is advisory.

### The desktop app

`apps/gui` requires Rust `1.100+`, set as `rust-version` in `apps/gui/Cargo.toml`. Linux needs dev headers for `xkbcommon`, `xcb`, Wayland, `fontconfig`, and FreeType. macOS needs Xcode and its Metal Toolchain from `xcodebuild -downloadComponent MetalToolchain`.

Put that toolchain's `cargo` first on `PATH`:

```sh
cd apps/gui && cargo run -- --agent test   # run locally
bin/check-gui                              # fmt, clippy, build, tests, notices, Linux Wayland reach check
bin/package-gui 0.30.0                     # build lithium-gui-<version>-<platform>.tar.gz
bin/mac-app <gui-dir> <daemon-dir> <tui-dir> [<components>]  # assemble macOS Lithium.app and DMG
bin/mac-icon && bin/ios-icon               # rebuild icons after editing apps/gui/macos/Lithium.svg
bin/mac-disk-image                         # rebuild DMG layout after editing apps/gui/macos/DiskImage.svg
```

- **UI structure.** Shell, view, and pane contracts live in [`apps/gui/src/feature.rs`](../apps/gui/src/feature.rs) and [`apps/gui/src/panes.rs`](../apps/gui/src/panes.rs). Shared styling and widgets live in [`crates/client/src/panel.rs`](../crates/client/src/panel.rs), [`apps/gui/src/look.rs`](../apps/gui/src/look.rs), [`apps/gui/src/parts.rs`](../apps/gui/src/parts.rs), and [`apps/gui/src/dialog.rs`](../apps/gui/src/dialog.rs).
- **Bundled assets.** Public desktop and iPhone builds use the five included [Inter](../apps/gui/fonts/inter/SOURCES.md) files and need no private access. For official builds set `LITHIUM_FONTS_DIR` to the absolute path of the private directory containing the five Söhne files in [soehne.txt](../apps/gui/fonts/soehne.txt), named for their PostScript names. A missing directory or missing or empty file stops the build. With the variable unset, both apps also accept the ignored directory `apps/gui/fonts/soehne/`. Monospace uses the system font. Selected Lucide icons come from `gpui-kit-assets` via `apps/gui/src/parts/icons.rs`.
- **Replacing OpenTUI on macOS.** Swap `Lithium.app/Contents/Frameworks/libopentui.dylib` and re-sign with `codesign --force --sign - --entitlements bin/package.entitlements Lithium.app`.
- **Linux launcher.** `lithium-gui launcher install` writes `applications/lithium-gui.desktop` and icons under `$XDG_DATA_HOME`, defaulting to `~/.local/share`. `uninstall` removes them.

### The iPhone app

`apps/ios` requires macOS, Xcode, and rustup iOS targets via `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`.

| Path | Role |
| --- | --- |
| `apps/ios/Lithium.xcodeproj` | Xcode project for `null.lithium.ios`, iPhone only, iOS 26.0+ |
| `apps/ios/Lithium/` | SwiftUI app, `Look.swift`, Keychain pairing under `null.lithium.ios` |
| `apps/ios/Checks/` and `apps/ios/fixture/` | End-to-end UI check `LithiumChecks` and `lithium-ios-fixture` daemon seeder |
| `apps/ios/bridge/` and `apps/ios/bindgen/` | `lithium-bridge` crate and UniFFI Swift generator |
| `apps/ios/target/bridge/` | Generated `LithiumBridge.xcframework`, Swift bindings, icons, fonts, `Info.plist`, and `Notices/` |

```sh
bin/ios-bridge                     # build bridge, generate Swift bindings, collect icons and notices
bin/ios-install                    # build, sign for development, and install on an iPhone paired with this Mac
bin/check-ios                      # format, lint, build, test, and run end-to-end check on simulator
bin/ios-simulator                  # print UDID of the simulator reserved for bin/check-ios
```

Run `bin/ios-bridge` before building in Xcode and after changing Rust crates, the font set or `apps/ios/Info.plist`. With the built-in `test` agent, messages starting with `Pretend to work` emit sample steps and Markdown, `Pretend to keep working` holds a running command until steered or stopped, `Pretend to ask leave` asks to run a command, and `Pretend to ask a question` or `Pretend to ask questions` asks one question or two. Nothing is run.

`LITHIUM_IOS_TEAM=<team identifier> bin/ios-install [<iPhone>]` needs an Apple Account of that team in Xcode under **Settings > Accounts**, and Developer Mode on the phone. The phone is reached over the network it shares with the Mac, or a cable; the first install needs the cable, to pair the two. Signing acts on that account: it registers the phone with Apple and makes the development certificate and profile where there are none. The app works only through a machine whose daemon speaks the same protocol, the first number after the version in `lithiumd --package-info`.

`bin/check-ios` runs one at a time on a Mac: a second run says that it waits, and starts when the first ends. The simulator named "Lithium iPhone" is the check's alone. To run the app by hand, make a simulator of your own and delete it afterwards. Run headlessly, and always pass the device ID, never `booted`:

```sh
device=$(xcrun simctl create "Lithium by hand" "iPhone 17")    # on the newest installed iOS
xcrun simctl boot "$device"
xcrun simctl install "$device" apps/ios/target/xcode/Build/Products/Debug-iphonesimulator/Lithium.app
xcrun simctl ui "$device" appearance dark          # or light
xcrun simctl launch "$device" null.lithium.ios
xcrun simctl io "$device" screenshot lithium.png
xcrun simctl shutdown "$device"
xcrun simctl delete "$device"
```

### Measuring, Codex schema, and prices

| Command | Purpose |
| --- | --- |
| `bin/measure` | Benchmark daemon write amplification, disk overhead, and 5,000-line diff rendering, using temporary files under `target/`. |
| `bin/codex-schema` | Regenerate `crates/daemon/src/codex/schema/schema.json` from `codex` on `PATH`; pass `--check` to detect drift. Update `SCHEMA_OF` in `crates/daemon/src/codex/protocol.rs` and record scrubbed fixtures via `cargo run -p lithiumd --example codex-record`. |
| `bin/prices` | Refresh `crates/daemon/src/usage/prices.json` from LiteLLM's price list using `curl` and `jq`. Inspect the diff before committing. |

### Releasing

Open ordinary PRs against `dev`. Promote `dev` into `main` with a merge commit only for a commit already in a Dev release, so the Dev channel stays ahead of Stable. Merge `fix/hotfix-*` fixes back into `dev` with a merge commit.

- **Tags.** Releases tag `dev-YYYY-MM-DD.N` or `stable-YYYY-MM-DD.N` using the Pacific date and run number, carrying unchanged archives forward byte for byte.
- **Versioning.** Source builds report `0.0.0`. Advance a package's minor line in `workspace.metadata.release-lines` in [Cargo.toml](../Cargo.toml) once for the first feature or breaking change since Stable; `bin/next-version` computes the next patch or `-build.N` version.
- **Schedule.** [Release](../.github/workflows/release.yml) builds `dev` at 6 AM and 6 PM Pacific or on demand, and publishes Stable on passing `main` pushes when `AUTOMATIC_RELEASES` is `true`.
- **Mac desktop app.** `publishMacDesktop` in [bin/next-version](../bin/next-version) controls whether releases include `lithium-gui` for `macos-arm64` plus `lithium-desktop-macos-arm64.tar.gz` and `.dmg`.

#### Setting up automatic releases

Restrict the GitHub `release` environment to `main`, export the Developer ID Application `.p12`, and set:

```sh
base64 < identity.p12 | gh secret set DEVELOPER_ID_P12 --env release
gh secret set DEVELOPER_ID_PASSWORD --env release
gh secret set NOTARY_APPLE_ID --env release
gh secret set NOTARY_PASSWORD --env release
gh secret set LITHIUM_FONTS_KEY --env release < font-repository-read-key
gh variable set AUTOMATIC_RELEASES --body true
```

Only the official Lithium workflow needs `LITHIUM_FONTS_KEY`, a read-only deploy key for the private font repository. Changing [the pinned commit](../apps/gui/fonts/the-future.rev) rebuilds the desktop package. For a manual official desktop or iPhone build, check out that commit separately and set `LITHIUM_FONTS_DIR` to the absolute path of its `soehne` subdirectory before building. Pull requests and forks use Inter without the key.

#### Manual releases

Set `AUTOMATIC_RELEASES` to `false` before merging into `main`, wait for Check to pass, then from a clean checkout of the merge commit:

1. Fetch tags and download the latest Stable inventory: `git fetch origin --tags`, `stable=$(gh release view --json tagName --jq .tagName)`, and `gh release download "$stable" --pattern components --dir "$stable"`.
2. With Rust `1.100+` on `PATH`, run `export PLAN=$(bin/next-version stable HEAD "$stable")`. Export the same `PLAN` on each build machine, set `tag=$(jq -r .tag <<< "$PLAN")`, and create `files/$tag`.
3. Build on `linux-x64`, `linux-arm64`, and `macos-arm64`, using Ubuntu 24.04 for both Linux builds so binaries target glibc 2.35. For each package in `.packages`, copy the unchanged `.tar.gz` and `.sha256` where `rows` is present; otherwise run `bin/package <name> <version>` or `bin/package-gui <version>`, placing outputs in `files/$tag`.
4. Run `bin/release-files check files <platform>` on each machine, then gather all three into one checkout as `files/linux-x64`, `files/linux-arm64`, and `files/macos-arm64`.
5. On macOS, sign the inner packages first, then rebuild and sign the Mac desktop app if the plan includes it:
   - Unpack each newly built inner archive into an empty staging dir, set `LITHIUM_MAC_SIGN_IDENTITY` and `LITHIUM_MAC_NOTARY_PROFILE`, run `bin/archive <unpacked-dir> files/signed`, and check signatures with `codesign --verify`.
   - Copy `files/signed` beside the three platform folders so `record` reads the signed inner digests.
   - Unpack `files/macos-arm64/lithium-desktop-macos-arm64.tar.gz`, rewrite its record with `bin/release-files record files macos-arm64 > <unpacked-dir>/Lithium.app/Contents/Resources/components`, and run `bin/archive <unpacked-dir> files/signed` to also build and sign the DMG.
   - Check the app with `spctl -a -vv <unpacked-dir>/Lithium.app` and the DMG with `spctl -a -vv -t open --context context:primary-signature files/signed/lithium-desktop-macos-arm64.dmg`. Keep `files/signed` beside the platform folders for step 6.
6. Run `bin/release-files assemble files > files/notes`, inspect `files/notes` and `files/$tag`, and confirm `$stable` is still latest.
7. Create, verify, and publish the draft release:

```sh
gh release create "$tag" --draft --target "$(git rev-parse HEAD)" --title "Lithium $tag" --notes-file files/notes "files/$tag/"*
id=$(gh api 'repos/{owner}/{repo}/releases' | jq -er --arg tag "$tag" '.[] | select(.draft and .tag_name == $tag) | .id')
gh api "repos/{owner}/{repo}/releases/$id" | bin/release-files verify-draft files
gh release edit "$tag" --draft=false --latest
```
