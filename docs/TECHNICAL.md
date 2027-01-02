# Command and Settings Reference

Look up [keyboard shortcuts](#keyboard-shortcuts), [command-line options](#command-line), and [configuration files](#files-and-environment). For a walkthrough, see [Getting Started](GETTING-STARTED.md), [Using Lithium](GUIDE.md), or [Computers and iPhone](MACHINES.md). The [README](../README.md) gives an overview and the [Privacy Policy](../PRIVACY.md) explains what Lithium stores and sends.

## Installing

Lithium supports Linux x86-64, Linux ARM64, and Apple silicon Macs. [Windows x86-64](#windows) is experimental. You don't need a compiler, Node.js, npm, or any provider SDK.

`lithiumd`, `lithium`, and `lithium-gui` ship as separate packages with independent versions. On Linux, the terminal script and the desktop download share one installation and one daemon. On macOS, `Lithium.app` bundles all three packages together. Opening either app starts `lithiumd` automatically, and closing it leaves agents, terminals, and browser sessions running.

| Situation | Recommended path | Section |
| --- | --- | --- |
| macOS on Apple silicon (desktop, CLI, and daemon) | Install `Lithium.app` from the disk image | [The desktop download](#the-desktop-download) |
| Linux desktop (x64 or ARM64) | Extract the desktop archive and run **Install Lithium** | [The desktop download](#the-desktop-download) |
| Linux or macOS terminal app and daemon | Run `install.sh` | [The install script](#the-install-script) |
| Headless server (daemon only) | Run `install.sh` with `--headless` | [The install script](#the-install-script) |
| Packages managed by `mise` | Run `install.sh` with `--mise` | [Packages managed by mise](#packages-managed-by-mise) |
| Windows x86-64 (experimental) | Build from source, or run `install.ps1` once published | [Windows](#windows) |

### What each machine needs

A machine with both [work switches](MACHINES.md#access-and-work-switches) off needs nothing beyond Lithium. Machines that run agents or hold checkouts need the tools you plan to use on the daemon's `PATH`:

| Tool | Required for |
| --- | --- |
| `claude` | [Claude Code](https://code.claude.com/docs/en/setup) via the native installer; no Node.js needed |
| `codex` | [OpenAI Codex](https://developers.openai.com/codex/cli/) via `codex app-server` |
| `agy` | [Antigravity](https://antigravity.google/download) via `agy acp` |
| `git` | Checkouts, diffs, and worktrees; run `xcode-select --install` on macOS |
| `gh` | GitHub pull requests and CI checks, signed in on the machine that runs the thread |
| Chromium or Google Chrome | The optional [thread browser](#the-thread-browser) in the desktop app |

A built-in `test` agent is always available for local checks without an account. On Linux and macOS, `lithiumd` reads `PATH` from your login shell at startup and appends `~/.local/bin`.

### The desktop download

- **macOS on Apple silicon.** Download `lithium-desktop-macos-arm64.dmg` from the [latest Stable release](https://github.com/john-ezra/lithium/releases/latest) or a [dated Dev release](https://github.com/john-ezra/lithium/releases), drag **Lithium** into **Applications**, and open it from there. On launch, it starts its bundled daemon, registers login startup if you haven't set one yet, and symlinks `lithium` into `~/.local/bin`. If a script or `mise` install already exists, the app offers to take over and asks first if switching would stop active turns, terminals, or browsers.
- **Linux x64 and ARM64.** Requires glibc 2.35 or newer. Download `lithium-desktop-linux-x64.tar.gz` or `lithium-desktop-linux-arm64.tar.gz`, extract the full archive so `.install/` stays next to **Install Lithium**, and open **Install Lithium**. Existing installations keep their running daemon, release channel, login-startup setting, and `mise` owner.

### The install script

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
```

The script requires `sh`, `awk`, `curl`, `tar`, `gzip`, and `sha256sum` or `shasum`, plus `stty` and `dd` for interactive prompts. It installs verified packages under `~/.lithium/versions/` and symlinks commands into `~/.local/bin/`.

Pass flags through `| sh -s -- <options>`. For a headless Dev daemon without a login service:

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh -s -- --dev --headless --no-service
```

| Option | Effect |
| --- | --- |
| `--stable`, `--dev` | Choose the release channel. Defaults to Stable on a new machine. |
| `--headless` | Install only `lithiumd`. |
| `--tui` | Install `lithium` alongside `lithiumd`. Default for a new install. |
| `--service`, `--no-service` | Enable or skip starting `lithiumd` now and at login. Default is on. |
| `--path`, `--no-path` | Append or skip adding the command directory to your shell `PATH`. Default is off when unattended. |
| `--mise`, `--no-mise` | Have [mise](#packages-managed-by-mise) or the install script own packages. Naming the other moves an existing install, or moves it out of the Mac app. |
| `--migrate` | Approve an owner move or [older combined package](#from-the-older-combined-package) migration without prompting. |

Set environment overrides on the `sh` side of the pipe:

| Variable | Effect |
| --- | --- |
| `LITHIUM_HOME` | Override `~/.lithium`. |
| `LITHIUM_INSTALL_BIN_DIR` | Override `~/.local/bin`. |
| `LITHIUM_RELEASE_TAG` | Install an exact tag such as `stable-2026-12-21.1`. |
| `LITHIUM_RELEASE_BASE_URL` | Custom base URL or directory holding `<tag>/components` and archives. Pair with `LITHIUM_RELEASE_TAG`. |

### The command directory and `PATH`

When `LITHIUM_INSTALL_BIN_DIR` isn't on `PATH`, the interactive installer or `--path` appends one line under `# Added by the Lithium installer`:

| Shell | File | Line appended |
| --- | --- | --- |
| zsh | `~/.zshrc`, or `$ZDOTDIR/.zshrc` | `export PATH="$PATH:$HOME/.local/bin"` |
| bash on Linux | `~/.bashrc` | `export PATH="$PATH:$HOME/.local/bin"` |
| fish | `~/.config/fish/config.fish`, or under `$XDG_CONFIG_HOME` | `fish_add_path --append --path $HOME/.local/bin` |

On macOS bash or other shells, add `~/.local/bin` to `PATH` yourself. Uninstalling leaves this line untouched.

### Packages managed by mise

With [mise](https://mise.jdx.dev) on `PATH`, pass `--mise` to the install script, such as `| sh -s -- --mise --dev`. To install only the daemon and desktop app under `mise`, run `--mise --headless` and then open the [desktop download](#the-desktop-download).

Switch between the install script and `mise` at any time by rerunning `install.sh` with `--mise` or `--no-mise`. Add `--migrate` when running unattended.

> [!WARNING]
> On macOS, moving Lithium out of `Lithium.app` with `--mise` or `--no-mise` requires a release whose daemon is at least as new as the bundled one. Drag `Lithium.app` to the Trash right after migrating so opening it later doesn't reclaim the install.

The installer writes your chosen packages to `~/.config/mise/config.toml`:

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

Stable uses `version_prefix = "stable-"` and `prerelease = false`. To replicate the setup on another machine from the same config, run `mise install`, then `lithium service install`, and `lithium-gui launcher install` if you use the Linux desktop app.

### From the older combined package

Finish active turns and close terminals, browser sessions, and all Lithium apps. Run the install command from your channel's [dated release](https://github.com/john-ezra/lithium/releases). Pass `--migrate` when unattended.

- **Old script install.** Installs the split packages and keeps your login service. Run `lithium service restart` once idle, or rerun with `--mise` to switch owners.
- **Old mise tool, staying on mise.** Installs the split tools, runs `mise unuse github:john-ezra/lithium`, and updates the service with `lithium service install --keep-settings`. Once no old daemon is running, clean up with `mise uninstall --all github:john-ezra/lithium`.
- **Old mise tool to install script.** Run with `--no-mise`, verify `~/.local/bin/lithium --version`, run `~/.local/bin/lithium service install --keep-settings`, remove `github:john-ezra/lithium` from your `mise` config, and confirm `command -v lithium` in a fresh shell.

### Windows

Windows x86-64 is experimental and tested on Windows 11. Until releases publish a Windows archive, [build from source on Windows](DEVELOPMENT.md#building-from-source-on-windows). Once published, installing requires PowerShell 5.1+ and Windows `tar`.

Interactive install:

```powershell
irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1 | iex
```

Unattended install with the background service enabled:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1))) --service
```

`install.ps1` unpacks into `~\.lithium\versions\<version>\`, maintains a `current` junction, and adds `current\bin` to your user `PATH`. It reads `LITHIUM_HOME`, `LITHIUM_RELEASE_BASE_URL`, `LITHIUM_VERSION`, and `LITHIUM_SERVICE`. Lithium refuses a `LITHIUM_HOME` outside your user profile on Windows.

Known gaps on Windows:

- Stopping, restarting, or updating kills the daemon process tree rather than shutting down cleanly.
- Turning login startup on in Settings requires `lithium service install` first.
- ConPTY terminals block on writes and poll output, and Windows drive paths don't map to Linux interfaces.
- Local [agent skills and paths](#agent-skills-and-paths), private file sync, and project secrets aren't supported. A Windows hub can still distribute shared skills to Linux and macOS members.
- `lithium uninstall` isn't supported. Run `lithium service uninstall`, or `schtasks /Delete /TN lithiumd` if installed as administrator, then delete `~\.lithium\versions`.
- Signed-in providers and pairing haven't been verified, and the service ignores PowerShell profile `PATH` edits.

## Updates and removal

Check your installation before updating or removing it. If you only want to stop the background service, see [Running as a service](#running-as-a-service).

### Checking an installation

Run `lithium doctor`, or `lithiumd doctor` [without the terminal app](#without-the-terminal-app). It checks installed packages, protocol versions, the data directory, the login service, the daemon socket, and command symlinks in `LITHIUM_INSTALL_BIN_DIR` without modifying files or contacting providers or peers. It exits `0` on success, or `1` with repair advice.

### Upgrading

Open **Settings > Updates** (`Leader s u`) to set release channels per machine or group and apply updates, or upgrade the local machine from a shell:

```sh
lithium update [--yes]
```

- Both apps check for updates on launch. Choose **This machine** or **All machines**. The apps ask before installing. On the command line, `--yes` skips confirmation even if a restart will end active turns, terminals, and browser sessions.
- Remote updates require the hub online. Each machine downloads its own packages, with the hub and your local machine restarting last.
- Interface updates leave running turns, terminals, and browser sessions alone and carry drafts across via `userdata/left-<pid>.json`, recoverable with `--resume <file>`. Restarting the daemon ends active turns, terminals, and browser sessions.
- On macOS, updates download a full `Lithium.app`, verify its SHA-256 checksum, signature, and notarization, and swap it in place. The previous copy stays in `~/.lithium/replaced/` until idle and is deleted on the next launch.

### Uninstalling

> [!WARNING]
> Run a full uninstall from your own shell, never from a thread terminal or agent, because stopping the daemon ends running turns, thread terminals, and browser sessions. On a hub machine, transfer the hub to another machine with full access first.

```sh
lithium uninstall [--tui | --desktop] [--dry-run | --yes]
lithium uninstall [--keep-service | --purge] [--dry-run | --yes]
```

Run `lithiumd uninstall` with the same options [without the terminal app](#without-the-terminal-app).

| Option | Effect |
| --- | --- |
| `--tui` | Remove only `lithium`; leave the daemon and desktop app running. |
| `--desktop` | Remove only `lithium-gui` and its Linux launcher entry. |
| `--dry-run` | Preview what would be removed and which active work would stop. |
| `--purge` | Delete `userdata/` and the macOS service log during a full uninstall. Keeps agent libraries, scratch folders, and worktrees. |
| `--yes` | Skip confirmation prompts. Required without a terminal. Keeps local data unless paired with `--purge`. |
| `--keep-service` | Stop the login service but keep its unit or plist file for `--keep-settings`. |

A full uninstall removes the login service, command symlinks, desktop launcher entry, and installed binaries or `mise` tools, then asks the hub to drop the machine. Local data stays intact unless you pass `--purge` or delete it in the interactive cleanup prompt, which can also export your agent library to `~/Lithium-Config/`.

On macOS, quit the desktop app and drag `Lithium.app` to the Trash. Within seconds its daemon, terminals, browser sessions, login service, and `lithium` symlink stop and clear, while `~/.lithium` and group membership stay intact. Run `lithium uninstall` beforehand if you also want data cleanup. `--tui` and `--desktop` do nothing on the bundled Mac app.

## Provider settings

Choose providers, logins, and [proxy connections](GUIDE.md#proxies) for the machine that runs the agent.

### Choosing providers

All providers start off on a new machine. Open Settings (`Leader s s`), pick **This machine** or a computer under **Remote machines**, and enable the providers you want under **Providers**. Choose **Refresh providers** to recheck `PATH`, available models, and usage limits.

| Task | Where to go | Details |
| --- | --- | --- |
| Sign in to a provider | **Accounts** on that machine | Connects Claude Code via `claude auth login` or Codex via `codex login --device-auth`. Press `Ctrl+O` to open the login link in your local browser; the terminal stays private to your interface. From any thread, press `Leader a s` to reconnect without losing your draft. |
| Compare and inspect logins | **Settings > Group > Account overview**, **Accounts**, or **Providers** | **Account overview** compares logins across machines by provider and label. Use **Show addresses** on a machine's **Accounts** page, or **Show accounts** inside **Providers**, to inspect enabled providers, launch presets, and pooled proxy accounts on demand without saving addresses. |
| Add separate accounts | **Providers > Launch options** | Adds extra Claude or Codex logins, each in its own folder such as `~/.claude-work` or `~/.codex-work`. Entries are saved in `userdata/accounts.json` and work directly with `CLAUDE_CONFIG_DIR` or `CODEX_HOME`. Removing an account leaves its folder and threads readable; pick another agent with `/model` to continue. |
| Share defaults across accounts | **Providers > Launch options** (first account) | **Shared defaults** pushes model, reasoning effort, theme, and attribution to added accounts. Override any field per account, or press `r` to inherit again. |
| Save named CLI flag presets | **Providers > Launch options** | Press `a` on a provider to save named CLI argument presets that share its default login. |
| Set text generation model | **Providers** | Defaults to **Same as conversation**, using a lightweight model from the thread's provider for titles, branch names, commits, and PR descriptions. Override per machine; Lithium never falls back to another provider. |

> [!WARNING]
> Linked machines can read saved CLI launch preset flags. Keep API keys, tokens, and other secrets out of launch presets.

### Proxies

A proxy, such as CLIProxyAPI or a compatible fork, sits between Lithium and your providers and routes requests across a **pool** of shared Claude or Codex subscriptions behind one endpoint.

![Proxy connection settings](PROXIES.png)

![Picking a proxied provider in the model list](PROXY-CHOICE.png)

Add a connection under **Proxies** for the target machine in Settings. The address accepts `http` or `https`, defaults to `http://127.0.0.1:8317`, and accepts URLs ending in `/management.html`. Lithium stores the management key in a user-readable file under `userdata/secrets/` and sends it only to that address.

| Routing mode | Effect on the machine running agents |
| --- | --- |
| **Optional** | Default. Pick the proxy per thread as `<Name> · Claude` or `<Name> · Codex`. |
| **Preferred** | Default for new threads and scheduled tasks unless a thread, task, or project selects a specific account. |
| **Required** | Routes every Claude and Codex request through the proxy, including existing threads, delegated tasks, scheduled tasks, and generated text. |

Only one proxy connection per machine can be **Preferred** or **Required** at a time. Switch it back to **Optional** before pausing, deleting, or switching to another connection.

Operational behavior:

- **No silent fallback.** A thread routed through a proxy never falls back to a direct login. If the proxy is off, unreachable, rejects the management key, or has no `api-keys` entry, Lithium stops and reports the exact error.
- **Switching into Required mode.** Wait for active Claude and Codex turns to finish before enabling **Required** or changing a required proxy's address.
- **Codex history migration.** Moving a Codex thread between a direct login and a proxy carries its history into a new Codex session inside the same Lithium thread.
- **Pausing and deleting.** Press `Enter` on an **Optional** connection to pause it without breaking its threads, or `d` to delete the connection and its stored key. Threads from a removed connection stay readable; pick another agent with `/model` to continue.
- **Pool meters and account naming.** Thread **Details** shows the pool average and soonest reset, plus the active pooled account when the proxy reports session affinity. `/usage` lists every pool and account, merging any subscription also signed in directly on that machine into one meter. Name pooled accounts using their single-line `note` field at the proxy, up to 64 characters.

## Command line

Run `lithium` to open the terminal app or `lithium-gui` for the desktop app. Both connect to `lithiumd`, the local background service that runs agents and terminals and stores thread history.

### Running Lithium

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
lithium update [--yes]
lithium uninstall ...

lithium-gui [--on <machine>] [--agent <name>]
lithium-gui [--on <machine>] --thread <id>
lithium-gui --resume <file>
lithium-gui launcher (install | uninstall)

lithiumd [--login]
```

- `lithium` and `lithium-gui` don't take a folder path argument. First setup suggests your current working directory, and you add projects inside the app with `Leader p n`.
- Every binary accepts `-h`, `--help`, `-V`, `--version`, and `--package-info`. Passing `--package-info` prints the package name, version, thread protocol, and machines protocol. Pass `--help` after any subcommand for its full options.
- `lithium thread send` reads stdin when `<message>` is `-`. With `--wait`, it prints the reply and exits `0` when finished, `1` if incomplete, or `2` if the thread needs input. `lithium thread show` displays the last 10 messages by default.
- `lithium serve` runs the daemon in the foreground with logs on stderr until `Ctrl+C`.
- `lithium-gui launcher install` writes `applications/lithium-gui.desktop` and icons under `$XDG_DATA_HOME`, defaulting to `~/.local/share`, on Linux. `lithium-gui launcher uninstall` removes them.

### Without the terminal app

On `--headless` or desktop-only installations, `lithiumd` runs `doctor`, `serve`, `service`, `pair`, and `uninstall` directly with the same options, such as `~/.local/bin/lithiumd service restart`. Run `lithiumd pair --help` or see [Pairing CLI](#pairing-cli) for the exact pairing actions available on headless machines.

## Files and environment

Lithium stores its data under `~/.lithium` by default. Set `LITHIUM_HOME` to change that location.

### Where things are

The local Unix socket lives at `$XDG_RUNTIME_DIR/lithium/lithiumd.sock`, or `<tmp>/lithium-<uid>/lithiumd.sock` when `XDG_RUNTIME_DIR` isn't set. If that path exceeds the OS socket limit of 103 bytes on macOS or 107 bytes on Linux, Lithium uses `<LITHIUM_HOME>/lithiumd.sock`. Both sides verify OS peer credentials.

Only one daemon can own a home directory, `~/.lithium` by default:

| Path | Purpose |
| --- | --- |
| `~/.lithium/AGENTS.md` | Default global agent instructions, if the library lives here |
| `~/.lithium/skills/` | Personal skills, if the library lives here |
| `~/.lithium/userdata/` | Private daemon and interface state; see [Privacy Policy](../PRIVACY.md) |
| `~/.lithium/userdata/accounts.json` | Separate Claude and Codex account records from **Launch options** |
| `~/.lithium/userdata/keybindings.json` | Custom keyboard shortcuts |
| `~/.lithium/userdata/left-<pid>.json` | Draft handoff file saved across an interface update |
| `~/.lithium/userdata/secrets/` | User-readable proxy management keys |
| `~/.lithium/worktrees/` | Git worktrees and isolated copies created by the daemon |
| `~/.lithium/versions/` | Packages installed by `install.sh` |
| `~/.lithium/replaced/` | Previous macOS `Lithium.app` copies kept until idle after an update |
| `~/.lithium/scratch/` | Scratch folders for threads created without a project |

Daemon logs go to stderr or the [service log](#running-as-a-service) and never record conversation text or terminal input.

### Environment variables and settings

A login service reads `LITHIUM_*` variables from its service definition, not from your interactive shell.

| Variable | Effect |
| --- | --- |
| `LITHIUM_HOME` | Override `~/.lithium`. |
| `LITHIUM_SOCKET` | Override the local Unix socket path. |
| `LITHIUM_LISTEN` | Explicit listening addresses for linked machines. |
| `LITHIUM_SERVICE` | Override the default `lithiumd` login service name for an isolated trial install. |
| `VISUAL`, `EDITOR` | External editor. The TUI runs `<editor> +<line> <path>` and defaults to `vi`. The desktop app honors `VISUAL` or `EDITOR` only when it names Cursor, Trae, Kiro, VS Code, VS Code Insiders, VSCodium, Zed, Antigravity, JetBrains IDEs, or Devin; otherwise it searches `PATH` and standard install folders for those editors and falls back to `xdg-open`, `open`, or Explorer. |

Per-machine behavior settings live under **Settings > This machine > Thread defaults**, or under **Remote machines**:

- **Permissions.** Default permission mode for new threads started on that machine.
- **Fast mode for subagents.** Off by default, so delegated threads run at standard speed unless you enable it on that machine.
- **Keep awake while agents work.** On by default on Linux and macOS; see [Keeping a machine awake](#keeping-a-machine-awake).

## Interface preferences

Choose how the apps look on one computer and which preferences to share across your group.

### Theme

Choose a theme under **Settings > This machine > Interface > Theme**. Both apps on that machine share the selection.

| Theme | Colors |
| --- | --- |
| Light mode | Lithium's [light palette](PALETTE-LIGHT.png) |
| Dark mode | Lithium's [dark palette](PALETTE-DARK.png) |
| System | Default. Follows OS appearance on desktop, or Omarchy and terminal background in TUI, falling back to dark. |
| Omarchy | Follows the live Omarchy theme when available. |

### Sidebar

Under **Settings > This machine > Interface > Sidebar**, **Thread grouping** offers **By project** (the default) and **By status**. Both apps on this machine share the choice. `Leader v g` changes the same setting. **Projects in the list** applies only when grouping by project.

### Shared preferences

Shared preferences keep conversation and sidebar settings consistent across every machine in a group, while named presets group overrides for machines you use alike.

Preferences resolve from most specific to least specific: machine override, named preset, then group default. Edit them in **Settings > This machine > Interface** and **Settings > Group > Interface defaults**, or from the CLI.

![Thread grouping is local to this machine. Shared preferences show their source below the setting name.](SETTINGS.png)

| Setting | Key | Values |
| --- | --- | --- |
| Tool calls in chat | `tool-calls` | `show-all`, `hide-successful`, `hide-all`, `zen` |
| Show skills in thread details | `loaded-skills` | `show`, `hide` |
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

In an existing group, `show` reads the local copy. You can also use `override` and `reset` while the hub is offline. Changes to shared settings need the hub.

## Project setup and environment

Open **Settings > Projects** and choose your project. These settings apply to its checkouts and worktrees.

### Adding a project to another machine

From a new thread's machine picker or **Settings > Projects**, choose another machine. [Add the project](MACHINES.md#adding-a-project-to-another-machine) by copying current files over the link, using an existing folder or cloning the project’s Git remote with submodules. For a clone, Lithium retries failed SSH connections over HTTPS. On GitHub it also tries SSH when HTTPS fails.

**Copy current files** takes a one-time copy of the project folder on the source machine. The file selection and limits match [isolated copies](#isolated-copies). With Git on the destination, each complete repository gets a detached checkout of its current commit and the history reachable from it. Each repository's Git objects can take up to 256 MiB. Branch names, remote addresses and Git settings stay on the source machine. Shallow clones travel as ordinary files so the source can stay offline. A destination without Git receives ordinary files for every repository.

Lithium prepares the copy beside the chosen folder, then moves it into place only if the destination is new or empty and unregistered. You can choose private files to sync and run the setup command after the copy arrives. Further source edits stay on the machine where you make them.

An agent with Full Access outside Plan mode can use `project_checkout` with `environmentId`, `folder` and `copy: true` to send the registered project folder to a machine that accepts agent work. A separate thread worktree stays local. The tool leaves setup and private file sharing to separate steps. Use `register: true` instead to link an existing folder. With just a folder and machine, the tool uses the Git remote.

### Relocating a moved project folder

When a project's folder is renamed or moved outside Lithium, it shows `folder not found` and stops accepting messages until you run **Locate project folder** (`Leader p l`). Relocation stops any background commands left running by an agent, refuses while a thread in that project is running, and rejects selecting an ancestor directory that contained the old folder. See [Moving or renaming a project folder](GUIDE.md#moving-or-renaming-a-project-folder).

### Isolated copies

Choose **Isolated copy** from the new thread’s workspace picker (`Leader p m`) on a Linux or macOS daemon. An agent launching a top-level thread can use `workspaceStrategy.type` set to `copy`. The source is the registered project folder on the machine running the new thread. Starting a thread there does not transfer edits from another machine.

Each copy holds up to 100,000 files and 512 MiB. It includes ordinary files, executable permissions and relative links to regular files in the copy. Lithium skips Git metadata, other working folders under `.worktrees`, common private file names, untracked build output and files ignored by Git. An independent Git repository directly inside a workspace can have its own ignore rules even if the workspace ignores that repository. Each included repository with a commit gets a detached worktree at its own current commit. Uncommitted changes appear as working files, with no staging information. Projects without Git use ordinary folders. Copying a Git repository requires Git on the source machine to check which files it ignores.

Before a user’s thread starts, Lithium prepares the selected private files. Project setup runs with the same rules as for a new worktree. An agent launching a thread can trigger private file preparation and setup only from Full Access outside Plan mode. Archiving or deleting the thread keeps its isolated copy.

### Removing clean worktrees on archive

Off by default under **Thread defaults** on each machine (**Remove clean worktrees on archive**). Applies to both **Archive thread** and **Archive settled threads**:

- Removes only the worktree Lithium created for that thread, including Git-ignored files inside it. The Git branch stays intact.
- Skips worktrees with uncommitted changes, untracked files, another checkout nested inside, no checked-out branch, another unarchived thread, work still running, or files Git can't inspect.
- Unarchiving restores the thread record without recreating the worktree or rerunning the setup command.

### Worktree setup command

Configure a setup command under **Settings > Projects**. The daemon runs it in your login shell with stdin closed when you start an isolated copy, create a new worktree or clone a checkout on another machine.

| Environment variable | Value |
| --- | --- |
| `LITHIUM_PROJECT_ROOT` | Path to the main project checkout |
| `LITHIUM_WORKTREE_PATH` | Path to the isolated copy, new worktree or newly cloned checkout |
| `NO_COLOR` | `1` |
| `FORCE_COLOR` | `0` |

### Private files and project secrets

- **Private file sharing.** Under **Settings > Projects > Environment**, Lithium syncs selected regular files up to 1 MiB directly between opted-in folders and copies them into new worktrees and isolated copies before the setup command runs. In a Git repository, each file must be untracked and ignored.
- **Project secrets.** The masked secrets dialog writes values to a private `.env`, `.env.*`, or `.dev.vars` file without recording them in chat history or logs. Commands and agents with file access can still read that file.

### Workflows

**Settings > Projects > Workflows** lists a project's workflows with their steps and scripts, and exports, imports, and removes them. An exported file is the bare Lua script, UTF-8, at most 100,000 characters. The app reads and writes it on its own machine and sends only the script to the project's daemon. For what a script can say, see [Workflow scripts](#workflow-scripts).

### Linear and scheduled tasks

- **Linear.** Connect one personal API key for machines with full access under **Settings > Group > Linear**, then press `Leader p i` and `t` to assign teams per project. Teams follow the project across machines, including projects without a Git remote.
- **Scheduled tasks.** Configure recurring prompts under **Settings > Scheduled tasks**. The minimum interval is 1 minute, or `60000` ms.

## Agent skills and paths

Skill management starts off. Open **Installed skills** on a machine to manage its local library, or **Settings > Group > Skills library** to share one library through the hub. The hub holds a copy and pushes updates while member machines keep working offline from their local copies.

### Library contents

A library defaults to `~/.lithium` or any folder you choose. It holds one global Markdown file named `GLOBAL-AGENTS.md`, `AGENTS.md`, `CLAUDE.md`, or `GEMINI.md`, optional files in `docs/`, and one folder per skill under `skills/<name>/` containing `SKILL.md` and supporting files. Each shared document or skill is capped at 16 MiB and 4,096 entries.

### Provider paths

| Provider | Global instructions | Personal skills |
| --- | --- | --- |
| Claude Code | `~/.claude/CLAUDE.md` | `~/.claude/skills/` |
| Codex | `~/.codex/AGENTS.md` | `~/.codex/skills/` |
| Antigravity | `~/.gemini/GEMINI.md` | `~/.gemini/config/skills/` |

The daemon honors absolute `CLAUDE_CONFIG_DIR` and `CODEX_HOME` overrides and imports personal skills from `~/.agents/skills`, `~/.gemini/antigravity-cli/skills`, `~/.gemini/skills`, and `~/.gemini/config/skills.json`. It moves replaced originals to `.lithium-originals/` and retains deleted shared skills for 30 days for recovery.

## Tokens and cost

Press `Leader a u`, type `/usage`, or click **Usage** to view live provider and proxy pool limits alongside 24-hour, 7-day, 30-day, and 90-day group token and cost totals.

![Usage and cost summary](USAGE.png)

### How Lithium counts usage

Lithium counts only work it runs, including Claude and Codex subagents, and excludes external CLI transcripts and generated titles or commits. Reasoning tokens count inside output. Claude displays Claude Code's reported cost, while Codex and Antigravity use local API rates from `prices.json`. Unpriced models show `no price` and mark totals with `+`. Estimates reflect API prices, not subscription billing.

### Read usage from the command line

`lithium usage [--since <seconds>] [--json]` prints the same totals from the local daemon for the past 30 days, or since a Unix timestamp rounded up to a UTC hour. It never starts a daemon and exits non-zero on error.

### JSON fields

`--json` prints one line. Here is the same output with indentation.

```json
{
  "since": 1798516800,
  "used": [
    {
      "hour": 1798516800,
      "provider": "antigravity",
      "model": "gemini-4-neon",
      "tokens": {
        "input": 10038,
        "cache_read": 0,
        "cache_write": 0,
        "output": 24,
        "thinking": 22
      },
      "cost": {
        "input": 30114000,
        "cache_read": 0,
        "cache_write": 0,
        "output": 360000,
        "unsplit": 0,
        "saved": 0
      }
    }
  ],
  "cached": [
    {
      "machine": "desk",
      "confirmed": 1798519952
    }
  ],
  "missing": []
}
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
| `cached` | Other group machines included, with `machine` name and `confirmed` Unix timestamp of the last report. |
| `missing` | Other group machines with no cached figures on this daemon, including all peers on a machine with limited access. |

## The thread browser

[Open Browser](GUIDE.md#browser) in the desktop app to start or rejoin one tab per thread. The Linux or macOS daemon looks for `chromium`, `chromium-browser`, `google-chrome`, or `google-chrome-stable` on its `PATH`. On macOS it first looks for Google Chrome or Chromium in `/Applications` and `~/Applications`. The viewer needs no browser installation.

The daemon starts the browser headless, with its own temporary profile and a private debugging pipe. Page requests use the thread machine’s network directly and bypass system web proxies. The pane accepts HTTP and HTTPS addresses. Downloads are disabled, popups are closed, and page dialogs are dismissed. Use a regular browser for workflows that require them.

The thread connection carries pictures and input. Pictures stop while nobody is watching. The tab survives a dropped connection while the daemon runs. A fresh app launch leaves the browser pane closed until you open it again.

After you grant control, the thread’s agent can use `thread_browser` to read page text and the positions of visible controls, navigate, click, hover, scroll, type, send keys, or release control. The viewport keeps its size until the user has control again. The tool cannot grant itself access, start a browser, or choose a different thread.

## Keeping a machine awake

**Keep awake while agents work** is on by default under **Thread defaults** on every Linux and macOS machine. It applies on both battery and external power, even when both apps are closed. Turning it off releases the sleep hold immediately.

### When Lithium blocks sleep

| Keeps the machine awake | Does not block sleep |
| --- | --- |
| Active agent turns | Viewing a thread, diff, or pull request |
| Following an active delegated task | Waiting for your approval or answer |
| Waiting on a running command or project setup | Leaving a thread terminal or background server running |
| Watching a pull request for pending checks, including up to 15 minutes for the first checks to appear | Waiting for future scheduled tasks |

One sleep hold covers overlapping work and ends after a 1-minute grace period once the last active task finishes.

### Linux and macOS

| System | What to expect |
| --- | --- |
| Linux | `systemd-inhibit` requests a sleep block from `logind`. Some desktops prompt you to override it for manual Sleep, or you can toggle the setting off first. |
| macOS | `caffeinate -i` postpones idle system sleep. Apple-menu Sleep, closing the lid, and low battery can still put the Mac to sleep. |

The OS can refuse the request, and if the system helper isn't available, work continues without sleep protection. Lithium leaves screen locking, display sleep, and lid settings untouched. It can't wake a sleeping machine or keep work running across logout or shutdown.

## Keyboard shortcuts

Both apps share one keymap rooted at the leader key: `Ctrl+Space` on Linux and Windows, or `Ctrl+X` on macOS. If a Linux input method such as `fcitx5` claims `Ctrl+Space`, unbind it there or pick another leader in [custom keybindings](#custom-keybindings). See [Finding your way](GETTING-STARTED.md#finding-your-way) for how menus and embedded terminals behave.

- **Resize mode.** `Leader w r` enters arrow-key resize mode. `Shift` moves 5 steps, `Enter` keeps the size, and `Esc` restores it.
- **Side chats.** Conversation commands act on the side chat, while diffs, pull requests, terminals, browsers, Git actions, and issues stay on the main thread.
- **Drag and drop.** In the desktop app, dropping files onto a conversation attaches them to its message, and dropping files onto a side chat attaches them to that side chat. In the terminal app, a drop arrives as pasted file paths and attaches them to the active message box, so pasting bare file paths attaches them too.

### Message box prefixes

In the message box, press `Enter` to send, and `Shift+Enter` on desktop or `Ctrl+J` in the terminal for a newline. Press `Esc` to cancel a waiting-message edit or leave a question without answering, and `Ctrl+G` to remove the waiting message being edited or stop the running turn while answering a question. Paste an image from your clipboard with `Ctrl+V` or `Ctrl+Shift+V` in the terminal, or with your normal paste shortcut on desktop.

| Input | Action |
| --- | --- |
| `/model`, `/effort`, `/permissions` | Open the model, reasoning effort, or permissions picker |
| `/workflow` | Choose the [workflow](GUIDE.md#starting-watching-and-stopping-a-run) a new thread runs, or the next one in a workflow's thread |
| `/goal <text>` | Set the agent goal; edit or clear it with **Manage agent goal** in search |
| `/compact` | Compact an idle conversation |
| `/handoff` | Draft an editable briefing for a fresh thread |
| `/resume` | Resume a [failed workflow run](GUIDE.md#resuming-a-failed-run) from where it failed |
| `/side <text>`, `/btw <text>` | Open a side chat with the question and current attachments |
| `/rename <title>` | Rename the current thread |
| `/usage` | Open usage and limits |
| `$` | Insert a skill |
| `@` | Mention a file in the thread's folder |

### Navigation and search

| Command | Default key | Scope | Action ID |
| --- | --- | --- | --- |
| Universal search | `Leader f f`, `Ctrl+P` outside terminal | Anywhere | `commandPalette.toggle` |
| Search commands | `Leader f c`, `Ctrl+K` outside terminal | Anywhere | `commandPalette.commands` |
| Find in thread or file | `Leader f t` | Conversation, side or agent pane, file viewer, list | `chat.find` |
| Next / previous project | `Leader p j` / `Leader p k`, `Ctrl+Alt+J` / `Ctrl+Alt+K`, `Ctrl+Alt+PageDown` / `Ctrl+Alt+PageUp` | Page, panes, list | `navigation.nextProject`, `navigation.previousProject` |
| Next / previous thread | `Leader t j` / `Leader t k`, `Alt+J` / `Alt+K`, `Alt+PageDown` / `Alt+PageUp` | Page, panes, list | `navigation.nextThread`, `navigation.previousThread` |
| Jump to thread 1 to 9 | `Leader t 1` to `Leader t 9` | Outside terminal | `thread.jump.1` to `thread.jump.9` |
| Go back / forward | `Leader v b`, `Leader v f` | Outside terminal | `navigation.back`, `navigation.forward` |

### Projects

| Command | Default key | Scope | Action ID |
| --- | --- | --- | --- |
| Choose project | `Leader p p` | Conversation or new thread | `composer.project` |
| Add project | `Leader p n` | Workspace | `project.add` |
| Rename project | `Leader p r` | Active or highlighted project in TUI | `project.rename` |
| Remove project | `Leader p d` | Active or highlighted project in TUI | `project.remove` |
| Locate project folder | `Leader p l` | Active or highlighted project whose folder is not found | `project.locate` |
| Project settings | `Leader p s` | Active or highlighted project | `project.settings` |
| Choose machine and workspace | `Leader p m` | New thread | `composer.host` |
| Add project to another machine | `Leader p a` | Active or highlighted project | `project.addToMachine` |
| Open issues | `Leader p i` | Page, side chat, list | `issues.open` |
| Turn into project | `Leader p t` | Scratch thread | `thread.turnIntoProject` |

### Threads

| Command | Default key | Scope | Action ID |
| --- | --- | --- | --- |
| New thread | `Leader t n` | Active or highlighted project | `chat.new` |
| New thread without a project | `Leader t w` | Outside terminal | `chat.newWithoutProject` |
| Rename thread | `Leader t r` | Open or highlighted thread, side chat | `thread.rename` |
| Regenerate title | `Leader t g` | Active or highlighted thread | `thread.regenerateTitle` |
| Pin or unpin thread | `Leader t p` | Active or highlighted thread | `thread.pin` |
| Mark thread read or unread | `Leader t u` | Open or highlighted thread | `thread.toggleRead` |
| Settle or un-settle thread | `Leader t s` | Open or highlighted thread, side chat | `thread.settle` |
| Archive or unarchive thread | `Leader t a` | Active, highlighted, or archived thread | `thread.archive` |
| Archive settled threads | `Leader t e` | All projects | `thread.archiveSettled` |
| Delete thread or draft | `Leader t d` | Active or highlighted thread or draft | `thread.delete` |
| Fork from a reply | `Leader t f` | Page, side chat, list | `thread.fork` |
| Stop thread | `Leader t x` | Running thread or side chat | `thread.stop` |
| Copy thread reference or PR link | `Leader t c` | Page, agent or side pane, list | `thread.copyReference` |

### Side chats

| Command | Default key | Scope | Action ID |
| --- | --- | --- | --- |
| Start a side chat | `Leader c n` | Thread page | `thread.sideChat` |
| Add side chat to main message | `Leader c a` | Side chat pane | `sideChat.addToChat` |
| Delete side chat | `Leader c d` | Side chat pane | `sideChat.delete` |

### Messages

| Command | Default key | Scope | Action ID |
| --- | --- | --- | --- |
| Queue message for next turn | `Leader m q` | Page, side chat | `composer.sendAlternate` |
| Send waiting message now | `Leader m s` | Page, side chat | `thread.steerQueuedMessage` |
| Edit waiting message | `Leader m e` | Page, side chat, list | `thread.editQueuedMessage` |
| Start in background | `Leader m b` | New thread | `composer.sendBackground` |
| Send and start new thread | `Leader m n` | Thread page, side chat | `composer.sendAndNewThread` |
| Edit from here | `Leader m r` | Page, side chat, list | `thread.rewind` |
| Attach files | `Leader m a` | Page, side chat on desktop | `composer.attachFiles` |
| Attach image from clipboard | `Leader m i`, `Ctrl+V` / `Ctrl+Shift+V` (TUI), paste (desktop) | Page, side chat | `composer.pasteImage` |
| Preview or remove attached image | `Leader m o` | Page, side chat | `composer.openImage` |
| Choose messages, steps, images | `Leader m m` | Page, agent or side pane, list | `thread.calls` |
| Choose links | `Leader m l` | Page, agent or side pane, list | `thread.links` |
| Next / previous turn | `Leader m j`, `Leader m k` | Page, agent or side pane, list | `thread.nextTurn`, `thread.previousTurn` |

### Agents

| Command | Default key | Scope | Action ID |
| --- | --- | --- | --- |
| Sign in to agent account | `Leader a s` | Claude or Codex thread, side chat | `agent.signIn` |
| Choose model | `Leader a m` | Page, side chat, list | `modelPicker.toggle` |
| Choose reasoning effort | `Leader a e` | Page, side chat, list | `composer.effort` |
| Choose permissions | `Leader a p` | Page, side chat, list | `composer.mode` |
| Review approval or question | `Leader a r`, `Tab` | Waiting request | `thread.review` |
| Show agents | `Leader a a` | Outside terminal | `thread.agents` |
| Show previous agents | `Leader a o` | Thread page, list | `thread.previousAgents` |
| Show usage and limits | `Leader a u` | Outside terminal | `usage.show` |
| Manage agent goal | `Leader a g` | Page, side chat | `thread.goal` |
| Compact context | `Leader a c` | Idle started thread | `thread.compact` |
| Request handoff | `Leader a h` | Idle conversation | `thread.handoff` |
| Start a workflow | `Leader a f` | New thread, workflow thread, list | `composer.workflow` |
| Resume workflow | `Leader a w` | Failed workflow run | `thread.resumeRun` |

### View and panes

| Command | Default key | Scope | Action ID |
| --- | --- | --- | --- |
| Focus or leave the thread list | `Leader v l` | Outside terminal | `sidebar.toggle` |
| Hide or show the thread list | `Leader v h` | Outside terminal | `sidebar.collapse` |
| Hide or show details column | `Leader v d` | Outside terminal | `threadPanel.toggle` |
| Group threads by status or by project | `Leader v g` | Outside terminal | `sidebar.groupByStatus` |
| Toggle terminal | `Leader v t` | Page, panes, list | `terminal.toggle` |
| New terminal | `Leader v n` | Open thread | `terminal.new` |
| Split left / up / right / down | `Leader w s ←/↑/→/↓` | Workspace | `pane.splitLeft`, `pane.splitUp`, `pane.splitRight`, `pane.splitDown` |
| Move pane to edge | `Leader w m Arrow` | Side pane | `pane.moveLeft`, `pane.moveRight`, `pane.moveUp`, `pane.moveDown` |
| Resize pane with arrows | `Leader w r` | Side pane | `pane.resize` |
| Move pane edge | `Ctrl+Alt+Arrow` | Page, panes, list | `pane.resizeLeft`, `pane.resizeRight`, `pane.resizeUp`, `pane.resizeDown` |
| Swap pane | `Leader w w` | Side pane | `pane.swap` |
| Rotate split | `Leader w t` | Side pane | `pane.rotate` |
| Equalize panes | `Leader w e` | Side pane | `pane.equalize` |
| Zoom pane | `Leader w z` | Page, panes, list | `rightPanel.toggleMaximized` |
| Undo pane arrangement | `Leader w u` | After pane change | `pane.undo` |
| Change pane contents | `Leader w c`, `/` in empty pane | Side pane | `pane.choose` |
| Open in a pane | `Leader w o` | Workspace | `pane.openIn` |
| Close pane | `Leader w x` | Side pane, with confirmation for terminals and browsers | `rightPanel.close` |
| Hide terminal or browser | `Leader w h` | Terminal or browser | `pane.hide` |
| Focus next / previous pane | `Leader w j`, `Leader w k` | Page, panes, list | `workspace.focusNext`, `workspace.focusPrevious` |
| Focus pane or column | `Leader w Arrow`, `Alt+Arrow` | Page, panes, list, details | `workspace.focusLeft`, `workspace.focusRight`, `workspace.focusUp`, `workspace.focusDown` |
| Scroll terminal a page | `Shift+PageUp` / `Shift+PageDown` | Terminal | `terminal.scrollPageUp`, `terminal.scrollPageDown` |
| Scroll terminal start / end | `Ctrl+Shift+Home` / `Ctrl+Shift+End` | Terminal | `terminal.scrollToTop`, `terminal.scrollToBottom` |

### Git

| Command | Default key | Scope | Action ID |
| --- | --- | --- | --- |
| Git actions | `Leader g g` | Thread, side chat, list | `git.actions` |
| Show changes | `Leader g c` | Outside terminal | `diff.toggle` |
| Show pull request | `Leader g p` | Thread with PR | `pullRequest.toggle` |
| Choose branch | `Leader g b` | New thread | `composer.branch` |
| Start in new worktree | `Leader g w` | New thread | `composer.workspace` |

### Settings and help

| Command | Default key | Scope | Action ID |
| --- | --- | --- | --- |
| Open settings | `Leader s s` | Workspace | `settings.open` |
| Open help | `Leader s h` | Workspace | `help.open` |
| Read the getting started guide | `Leader s g` | Anywhere | `help.gettingStarted` |
| Keyboard shortcuts | `Leader k` or `Leader s k` | Anywhere | `keybindings.toggle` |
| Check for updates | `Leader s u` | Workspace | `settings.updates` |
| Dismiss update notice | `Leader s d` | While notice visible | `settings.dismissUpdate` |
| Pair a machine | `Leader s p` | Page, list | `machines.pair` |
| Form a group | `Leader s f` | Page, list | `machines.formGroup` |
| Join an existing group | `Leader s j` | Page, list | `machines.joinGroup` |
| Create pairing link | `Leader s l` | Page, list | `machines.createPairingLink` |
| Quit Lithium | `Leader s q` | Anywhere | `app.quit` |
| Show shortcuts | `Ctrl+Space` (Linux/Windows), `Ctrl+X` (macOS) | Anywhere | `terminal.leader` |

### Custom keybindings

Put a JSON array in `~/.lithium/userdata/keybindings.json`. Both apps read it; the TUI reloads within a second and the desktop app reloads when focused. Lithium skips invalid rules without warning, so verify your bindings in **Keyboard shortcuts** (`Leader k`).

```json
[
  { "key": "ctrl+x", "command": "terminal.leader" },
  { "key": "alt+d", "command": "thread.delete" },
  { "key": "leader p o", "command": "composer.project" },
  { "key": "f3", "command": "commandPalette.toggle", "when": "!terminalFocus" },
  { "key": "ctrl+c", "command": "app.quit" }
]
```

| Field | Syntax and behavior |
| --- | --- |
| `key` | Join modifiers and a key name with `+`, such as `enter`, `esc`, `tab`, `space`, `up`, or `f5`. Separate leader steps with spaces, as in `leader p o`, `leader w s left`, or `leader t shift+s`. |
| `command` | Must match an Action ID from the tables above. |
| `when` | Optional boolean expression using `!`, `&&`, `\|\|`, and parentheses over the context variables below. |

| Modifier | Aliases |
| --- | --- |
| Control | `ctrl`, `control`, `mod` |
| Alt / Option | `alt`, `option` |
| Shift | `shift` |
| Command / Super / Meta | `cmd`, `super`, `meta` |

| `when` variable | True when |
| --- | --- |
| `composerFocus` | The message box has focus |
| `editableFocus` | Any text input has focus |
| `composerEmpty` | The message box is empty |
| `terminalFocus` | An embedded terminal has focus |
| `terminalOpen` | A thread terminal is open |
| `turnRunning` | An agent turn is running |
| `draftThreadRoute` | Viewing a new unsent thread |
| `true`, `false` | Constant boolean literals |

Precedence and unbinding rules:

- **Direct rules** replace a command's default direct shortcuts without moving its leader sequence. Repeat the default key in a second rule if you want to keep both.
- **Leader rules** move the command under the leader without changing direct shortcuts.
- **Quitting on `Ctrl+C`.** Binding `app.quit` to `ctrl+c` leaves `Ctrl+C` free inside embedded shells, though it replaces copy in the desktop app.
- **Changing the leader.** Bind `terminal.leader` to a modified or function key with no `when` clause to replace the leader key in both apps.
- **Unbinding.** Set `"when": "false"` on a direct key rule to unbind the direct shortcut, or on a `leader` rule to remove the command from the leader menu.

## Workflow scripts

A [workflow](GUIDE.md#workflows) is one script in Lua 5.4. To create one, [describe the job to your agent](GUIDE.md#getting-a-workflow).

A misspelled field, a value of the wrong kind, or a step that the workflow did not declare is an error too. It fails the run, and the message gives the line of the script.

The rest of this section is the text an agent reads before it writes a workflow. "The user" in it is you.

<!-- From bin/workflow-reference. -->

### The functions

- `workflow(name, {steps = {...}}, function(task, values) ... end)` is called once, and everything below only inside its function. `task` is the message the user typed, or the text it was started with. `values` is the table of named values that [another workflow](#running-another-workflow) gave with it, and nil where that gave none, or where a person, a schedule or an agent started the run. What the function returns is the run's [result](#the-result). The steps are shown from the start, before any has begun. Beside `steps` may stand:
  - `agents_at_once = 2`, how many agents and workflows started by a run may work at the same time, which is 4 where it is left out.
  - `max_calls = 2000`, how many calls of these functions a run may make before Lithium ends it as failed, so that a loop by mistake does not spend without limit. It is 500 where it is left out. Every call counts, `step` and `say` too.
- `step(name)` begins one of the declared steps and marks the one before it done. A loop may begin a step again.
- `agent{brief = ...}` gives an agent a brief and waits for its reply. It returns `{reply, thread}`, and `answer` too where you ask for one. The agent works in the run's folder, which is the project's own or the worktree the user chose, and knows nothing of the workflow or of other agents. It has the permission mode the user chose for the run. Also:
  - `thread = earlier.thread` sends the brief to an agent this workflow started before, which remembers the conversation. Give only `brief` and `answer` with it. What `thread` holds is text to hand back as it came.
  - `answer = {verdict = {"ship", "revise"}, findings = {"string"}}` has the agent answer in that shape, so that the script can branch on it, as [below](#an-answer-in-a-shape).
  - `title` names it for the user.
  - `agent`, `model` and `options` (such as `{effort = "high"}`) choose what it runs on, by the ids the `orchestrator_capabilities` tool lists. Leave them out to use the project's own choice.
  - `machine = "build-box"` starts it on another machine of the group, as [below](#on-another-machine).
- `run_workflow{name = ..., task = ..., values = {...}}` runs another workflow of this project and waits for it, as [below](#running-another-workflow). `values` may be left out. It returns `{result, values, stopped}`.
- `run(command)` runs a command line in the user's shell, in the run's folder, and waits for it. It returns `{ok, code, output}`. `output` is what it printed to both outputs, its last 64 KB, without the final newline. A command that exits with another code than 0 is not an error: look at `ok`. Unless the run has full access, the user is asked before each command. `run(command, {machine = "build-box"})` runs it on another machine of the group, as [below](#on-another-machine).
- `run{"git", "-C", folder, "status"}` is `run` with a list in place of the command line: a program and then its arguments. Each argument reaches the program exactly as it is, since no shell reads it: a space, a quote or a `$` in one means nothing, and neither does a `*` or a `|`. An item is text or a number, and a number is given as its digits, without a `.0`. An empty list, a nil between two items and any other kind of item are errors. The program is the one the user's shell would find by that name, though never an alias or a function of the shell's. One that is not found is no error: `ok` is false and `output` says so. The rest is as for a command line, and a machine goes after the list: `run({"git", "fetch"}, {machine = "build-box"})`.
- `read(path)` returns the text of a file in the run's folder, or nil where there is no such file, and never asks the user. An empty file gives `""`, which Lua takes as true. `path` is from the run's folder, such as `"stages/01/CONTRACT.md"`, and one that leads outside it, by `..` or a link too, is an error. So is a folder, a file that is not text, and one over 256 KB: use `run` for those. `read(path, {machine = "build-box"})` reads the file on another machine of the group, as [below](#on-another-machine).
- `ask{title = "Ship it?", choices = {"Yes", "No"}}` asks the user and waits. It returns `{choice, text}`, where both are the choice. The user may write an answer instead. One that matches a choice counts as that choice, whatever its case, the space around it or a closing `.`, `!` or `?`: `no` and `NO.` both give `"No"`. Where it fits two choices that way, only an exact match counts. Anything else, such as `n` or `no, make it bold`, leaves `choice` nil and gives what they wrote in `text`, so test for the choice that lets the run go on.
- `say(text)` shows the user a message, in Markdown.
- `parallel({function() ... end, function() ... end})` does several pieces of work at once and waits for all of them, as [below](#several-at-once).
- `stop(reason)` ends the run at once and shows the reason. Nothing can catch it, except that a workflow that runs this one goes on. A stopped run ends as done, so use it only for an ending the user chose, or where there is nothing to do.
- `error(reason)` is how a script fails its run, and shows the reason. Use it where the work did not succeed, so that the run shows as failed.

An agent or a workflow that fails, a command the user does not allow, a file that cannot be read, and any Lua error end the run as failed, with the message shown. To go on instead, use `local ok, result = pcall(agent, {brief = ...})`, or `pcall` with a function of your own around several calls. Where `ok` is false, `result` is the reason, as text.

### The result

What the function given to `workflow` returns is the run's result: text or a number, shown to the user as the run's last message. After it may come a table of named values for a workflow that runs this one: `return report, {merged = true}`, or `return nil, {merged = true}` where there is nothing to read. Returning a table as the result, or anything after it but a table of [what can be a value](#running-another-workflow), fails the run. Lua's `gsub` gives a count after its text, so put a call to it in parentheses to return the text alone: `return (report:gsub("\n+", "\n"))`.

- A workflow that runs this one is given exactly what was returned, and nothing where nothing was. It never sees what `say` showed. Return what its script needs to go on as values, such as whether the work succeeded, and leave the result for people to read: a script that looks for a word in it will misread it sooner or later.
- Nobody else is given the values. They are dropped where a person, a schedule or an agent started the run, so say in the result whatever those should know.
- An agent that runs this one is told the result too. Where nothing was returned, it is told the last thing the run said, as with any subagent.
- The user is left reading the result. Once a run has ended, the apps fold everything before its last message into one line, what `say` showed included. So return the report the run was for, which is shown in Markdown as `say` is and can hold a Markdown table, and use `say` for progress along the way. Where nothing is returned, the last thing said is what stays in view.

### Running another workflow

```lua
local landed = run_workflow{
  name = "Land a change",
  task = "Land pull request 1052.",
  values = {pull = 1052, labels = {"docs", "small"}},
}
if landed.stopped then stop("Nothing landed: " .. landed.stopped) end
if not landed.values.merged then error("It did not land:\n\n" .. landed.result) end
```

The one it runs has those values after its task, and returns values of its own after its result:

```lua
workflow("Land a change", {steps = {"Merge"}}, function(task, values)
  local pull = values and values.pull or task:match("%d+")
  if not pull then stop("The task names no pull request.") end
  step("Merge")
  for _, label in ipairs(values and values.labels or {}) do run{"gh", "pr", "edit", pull, "--add-label", label} end
  local merged = run{"gh", "pr", "merge", pull, "--squash"}
  if not merged.ok then return "Pull request " .. pull .. " did not merge:\n\n" .. merged.output, {merged = false} end
  return "Pull request " .. pull .. " is merged.", {merged = true}
end)
```

- `name` is the workflow's name as the project lists it, and `task` is the text its function is given first, which the user reads as the run's first message. `title` names the run for the user, who sees it as a subagent of this one.
- `values`, which may be left out, is what its function is given second. Put there what its script goes by, such as a number, a branch or a list, rather than in sentences it has to pick apart. The user is not shown values, so the task still says what the run is for. A workflow that a person can start too has to do without them, as the one above does.
- Values go both ways by the same rules. They are a table with text for its names, holding text, numbers, `true` and `false`, and lists and tables of those, at most 16 tables deep and 256 KB in all. Anything else, such as a function or a list with a nil in it, is an error that says which value is wrong. The other script has a copy. Lithium does not check which names are there: one that was not given is nil.
- `result` is what the other workflow's function returned, as text: nil where it returned nothing, and `""`, which Lua takes as true, where it returned empty text, as a command that printed nothing gives. What it said with `say` is never in it.
- `values` in what comes back is the table the other function returned after its result, and nil where it returned none.
- `stopped` is the reason where the run ended itself with `stop`, and nil otherwise; `result` and `values` are then nil.
- A run that fails, or that the user stops, raises an error here with the reason, as an agent that fails does. So does a name the project does not have.
- It works in the same folder and with the same permissions as this run. Ending this run ends it too.
- A workflow cannot run itself, whether directly or through another one it runs. Use a loop.
- Each `run_workflow` counts as one call toward this run's `max_calls` and holds one of its `agents_at_once` places until it ends. The other run has limits of its own, so four at once that each start four agents are sixteen agents.
- It runs the version saved when it starts.

### An answer in a shape

`reply` is prose, and a script that looks for a word in it will misread it sooner or later. Where the script decides by what an agent says, name the shape of the answer in `answer`, and read it from `answer` in what `agent` returns. Write the shape as the answer itself would look, a table of named fields, with one of these in place of each value:

- `"string"`, `"number"` or `"boolean"`.
- A list of two or more texts, such as `{"ship", "revise"}`, for exactly one of them.
- A list of one thing, for a list of any length of those: `{"string"}`, or `{{file = "string", line = "number"}}` for a list of tables.
- A table of named fields.

```lua
local review = agent{
  brief = "Review the uncommitted changes. Say \"revise\" only for a fault a user would meet.",
  answer = {verdict = {"ship", "revise"}, findings = {{file = "string", problem = "string"}}},
}
for _, finding in ipairs(review.answer.findings) do say(finding.file .. ": " .. finding.problem) end
```

- Lithium tells the agent the shape and how to hand the answer in. Your brief says what the fields mean and when to choose what.
- Every field is always there. For one that may have nothing to say, tell the agent to give `""` or an empty list.
- An answer in another shape is refused, and the agent told why. One that ends its turn with no answer accepted is asked for it twice more, without doing the work again. Then the call fails, as for any agent that fails, and `pcall` can catch it.
- The shape is checked, and what the answer claims is not. Check work with `read` or `run`.
- `answer` is for one message. Give it again with `thread` to have another.

### Several at once

`parallel` takes a list of functions, its branches, and returns a list of what each returned, in the order you wrote them, whichever ended first. A branch is ordinary script: it can start an agent, check its work and send it a fix. Build the list with a loop where the number of pieces is not fixed:

```lua
workflow("Document modules", {steps = {"Write", "Combine"}, agents_at_once = 2}, function(task)
  step("Write")
  local branches = {}
  for i, module in ipairs{"auth", "billing", "search"} do
    branches[i] = function()
      local file = "docs/" .. module .. ".md"
      local writer = agent{title = "Write " .. module, brief = task .. "\n\nCover only the module " .. module .. ". Write to " .. file .. " and change no other file."}
      if (read(file) or "") == "" then
        agent{thread = writer.thread, brief = file .. " is missing or empty. Write it."}
      end
      return file .. ":\n" .. writer.reply
    end
  end
  local written = parallel(branches)

  step("Combine")
  say(agent{title = "Combine", brief = "Write docs/index.md from these:\n\n" .. table.concat(written, "\n\n")}.reply)
end)
```

- Give `parallel` functions, not calls: `parallel{function() return agent{brief = "..."} end}`. `parallel{agent{brief = "..."}}` would run the agent first, and is an error.
- Start as many branches as there is work. Only `agents_at_once` agents and workflows work at a time, and the next one asked for begins when one of them ends. The user sees which wait. An agent that waits for the user to allow something keeps its place. Commands do not count toward it.
- One agent does one thing at a time. If two branches send to the same one, the second brief waits for the reply to the first.
- All agents on one machine work in the same folder, so give each files of its own.
- If a branch fails, the others still run to their end, and then `parallel` raises an error that says which failed and why, which fails the run. To keep what the others returned, catch the failure inside the branch: `function() local ok, result = pcall(agent, {brief = "..."}) return ok and result.reply or "Failed: " .. result end`.
- A branch that returns nothing has `false` in the list.
- `step` in a branch says where that branch is, so several steps can be under way at once, and a step is done when no branch is in it. Where the branches do the same kind of work, call `step` once before `parallel`.
- `stop` in a branch ends the whole run, and what the other branches have at work is stopped. If several branches ask the user something, the user is asked one at a time.

### On another machine

In a group, `agent`, `run` and `read` take the name of a machine to work on, so that a run started on one machine can build or test on another, or have an agent work there:

```lua
local commit = run("git rev-parse HEAD").output
run("git push origin HEAD")
local tested = 'git fetch origin && git checkout --detach "$1" && npm test'
local tests = run({"sh", "-c", tested, "sh", commit}, {machine = "build-box"})
if not tests.ok then error("The tests fail on build-box:\n\n" .. tests.output) end
```

```lua
local builder = agent{machine = "build-box", title = "Build", brief = "Build the app as the README says, and fix what stops the build. Say what you changed."}
agent{thread = builder.thread, brief = "Commit what you changed and push it, and say to which branch."}
```

- The name is the one this machine's group has for the other machine, which the `environment_links` tool lists. This machine's own name means here, so a workflow the group shares works from whichever machine starts it.
- The command runs, the file is read, and the agent works, in the project’s own folder on that machine as it stands there, whatever folder the run has here. The same project can have folders on both machines without Git.
- Lithium moves no file between the machines. What this run changed is on the other machine only once the script has put it there, as the example does with Git: committed and pushed here, fetched and checked out there. Files Git ignores, such as installed packages, are each machine's own.
- Unless the run has full access, the user is asked before each command, and allowing one for the session allows it on that machine alone. `read` never asks.
- An agent there has the run's permission mode and takes one of its `agents_at_once` places, as any agent of the run does. `agent`, `model` and `options` are that machine's, by the ids `orchestrator_capabilities` lists for it. Left out, the agent runs on that machine's own choice for the project.
- A later brief goes to it with `thread` alone, as to any agent: `thread` says which machine the agent is on, and `machine` beside it is an error.
- `answer` asks an agent there for an answer in a shape, as it asks one here. The agent hands it in on its own machine and Lithium brings it to the run. A machine whose Lithium is too old to do that raises an error that says so.
- A machine that is not in the group, cannot be reached, takes no work, or has no matching project folder or more than one, raises an error that says which, and `pcall` can catch it.
- A command goes on if the link to its machine drops, and the run waits for the link and then has what came of it. Stopping the run ends the command there. If the other machine's Lithium restarts, the command was cut off with it and starts again.
- An agent goes on too if the link drops, and stopping the run stops it there. One that hands in its answer while the link is down may be told that nothing waits for it, and is then asked for the answer again once the link is back. If the other machine's Lithium restarts, the agent was cut off with it and its call fails, as for any agent that fails. Once the user resumes the run, the agent has its brief again in the same thread.
- `run_workflow` takes no machine. The workflow it runs works on this run's machine, and names machines itself.

### What to know

- Check an agent's work with `read` or `run`, not by its reply: `if (read("report.md") or "") == "" then error("There is no report.") end`. Use `read`, not a command such as `cat` or `test`, which the user may be asked about. To write a file, use `run` or have an agent do it.
- A file can be there from an earlier run. Where that matters, have `run` remove it before the agent starts.
- Give a command its values as a list, and never join them into a command line, since a branch, a path or an agent's words may hold anything: `run{"git", "switch", branch}`. Where a command needs the shell, as for a pipe or to write a file, give it a fixed script with the values after it, which reads them as `"$1"` and on: `run{"sh", "-c", 'printf "%s\n" "$1" > "$2"', "sh", text, path}`. The text after the script only names it in errors. A program still reads its own options, so where a value could begin with `-`, put `--` before it if the program takes that.
- The script has `string`, `table`, `math` and `utf8`, and the basics such as `pairs`, `pcall` and `tostring`. It has no `os`, `io`, `require`, `load`, `print`, `coroutine` or random numbers: whatever it needs from outside comes from `read`, `run`, `agent`, `run_workflow` or `ask`. `pairs` goes over keys in order.
- Lithium can restart in the middle. It runs the script again from the top and gives it every answer it had, so nothing that finished is done twice. A workflow this one runs goes on in the same way, with the values it was given, and its result is waited for. An agent or a command that was at work is given its brief or started again, except an agent whose `answer` was accepted, so write commands that can be run twice. A command or an agent on another machine goes on there meanwhile, and is not started or given its brief again.
- A script that works for 10 seconds without calling one of these functions, or uses more than 64 MB, is stopped.
- In a group, the project's other machines with full access receive each workflow saved here. Do not write in a folder or program that only this machine has. Where two machines changed one while apart, both are kept, and the earlier is listed with `copyOf`. Combine the two with the user, then delete it.
- Saving checks the script and refuses one that does not load, saying why. It runs only what stands outside the function given to `workflow`, where plain Lua such as tables and helper functions may stand.
- The user can resume a thread's last run where it failed, with `/resume`. No tool does this. The script saved by then runs from the top with every answer the failed run had, except that the last call before the failure is made again, and in `parallel` the last call of each function that failed. So to mend a run that failed, change only what comes after the calls that went well: where the script no longer makes those calls with the same arguments and in the same order, the run cannot be resumed. An error in the script itself can be mended without any call made again. A new message in the thread starts the workflow again from the top.
- A run keeps the script it started with. Saving a change takes effect from the next run, or when a failed run is resumed.

<!-- End of bin/workflow-reference. -->

## Running as a service

Toggle **Start server at login** under **Settings > This machine > Connection & startup**, or under **Remote machines**. You can also manage the service from a shell with `lithium service`, or with `lithiumd service` on daemon-only machines.

### Service commands

| Command | Effect |
| --- | --- |
| `lithium service install [--access (limited \| full)]` | Start the daemon now and at login. Captures `LITHIUM_LISTEN`, `LITHIUM_HOME`, `LITHIUM_SOCKET`, and `LITHIUM_SERVICE` from your current shell and drops any that aren't set. `--access full` also takes `--run-threads (on \| off)` and `--take-work (on \| off)`. Passing `--access` on a fresh machine with Tailscale installed enables Tailscale pairing requests. |
| `lithium service install --keep-settings [--keep-work]` | Take over an existing service while keeping its saved `LITHIUM_*` values and login-startup state. Add `--keep-work` to abort if turns or terminals are running. |
| `lithium service restart` | Restart the installed service. Ends active turns, thread terminals, and browser sessions. |
| `lithium service uninstall` | Stop and remove the login service. |

### Service files and logs

| Platform | Service file | Log |
| --- | --- | --- |
| Linux | `~/.config/systemd/user/lithiumd.service`, or under `$XDG_CONFIG_HOME` | `journalctl --user -u lithiumd.service` |
| macOS | `~/Library/LaunchAgents/lithiumd.plist` | `~/Library/Logs/lithiumd.log` |

- The service runs `lithiumd --login` so it inherits your login shell's `PATH`, and restarts 5 seconds after an unexpected exit.
- Running `install` again restarts the service and ends active turns, thread terminals, and browser sessions.
- Set `LITHIUM_SERVICE` to install or manage an isolated trial service under a name other than `lithiumd`.
- On macOS, run `lithium service install` from your own terminal, not through an agent.

## Pairing commands

Use `lithium pair` to connect computers and phones. To use the app instead, see [Pairing machines](MACHINES.md#pairing-machines).

> [!WARNING]
> Pair only your own machines and phones. A machine with full access can open conversations, files, terminals, and browser sessions on other machines and run agents under those machines' provider logins.

One machine with full access is the **hub**. It manages group membership, each machine's access, shared preferences, and metadata, and introduces peers so they connect directly over encrypted links. Conversations, files, worktrees, terminals, and browser sessions stay on their owning machine. Open links survive a hub outage, while new connections and reconnections need the hub online.

### What a machine is for

| Access (`--access`) | Opens other machines' conversations, files, and terminals | Sends work to other machines | Manages the group |
| --- | --- | --- | --- |
| `limited` | No | No | No |
| `full` | Yes | Yes | Yes |

A machine with full access has two work switches that say what runs on the machine itself. A machine with limited access hosts no projects and always takes delegated tasks.

| Work switch | Flag | On | Off |
| --- | --- | --- | --- |
| **Run threads on this machine** | `--run-threads (on \| off)` | Hosts projects and starts your threads. | Hosts no projects and isn't offered as a place to start a thread. |
| **Take work from agents on other machines** | `--take-work (on \| off)` | Agents on other machines with full access can delegate tasks to it and read its threads. | No other machine's agent is offered it, can delegate to it, or can read its threads. |

With both switches off, the machine starts no agent turn. New members default to `limited`. Change a machine's access from any machine with full access in **Settings > Group > Members & access** or with `lithium pair --access <access> [--of <name>]`. A work switch you leave out keeps what the machine has, and starts on for a machine that has none yet. Transfer the hub before giving it limited access. Machines with limited access can't manage the group, read other members' thread lists, or receive the group Linear API key.

### Pairing CLI

Manage machines in **Settings > Group > Members & access** or with `lithium pair`. Where a command takes `<access>`, write `limited` or `full`, and after `full` add `--run-threads (on | off)` or `--take-work (on | off)` to set a work switch.

#### Joining a group

| Command | Effect |
| --- | --- |
| `lithium pair --allow <name> [--as <access>]` | Create a one-use, five-minute invitation link and code. Defaults to `limited`. |
| `lithium pair --requests` | List pending Tailscale pairing requests. |
| `lithium pair --approve <id> [--as <access>]` | Approve a pending Tailscale request and grant its access. Defaults to `limited`. |
| `lithium pair <name> <ip:port> <code> [--access <access>]` | Pair by IP address, port, and code. Append `--access` to require that the invitation grants limited or full access. |
| `lithium pair <name> <pairing-link> [--access <access>]` | Pair by pairing link. Append `--access` to require that the invitation grants limited or full access. |
| `lithium pair --tailscale` | List devices signed in to your Tailscale account. |
| `lithium pair --tailscale <device> [<name>] [--port <port>] [--access <access>]` | Request pairing with a Tailscale device, optionally setting a local name, port, or the access to ask for. |

#### Managing the group

| Command | Effect |
| --- | --- |
| `lithium pair --hub` | Show the current hub and any membership notices that need attention. |
| `lithium pair --create-group` | Create a group with this machine as the hub. |
| `lithium pair --move-hub <name>` | Transfer hub authority to another online machine with full access, or resume an interrupted move. |
| `lithium pair --recover-hub --confirm` | Replace a permanently lost group from this surviving machine with full access. |
| `lithium pair --join-replacement <name> <link>` | Leave the old group and join its replacement hub with a pairing link. |

#### Managing machines

| Command | Effect |
| --- | --- |
| `lithium pair --list` | Show machines, connection state, and unused pairing codes with their numbers. |
| `lithium pair --access` | Show every machine's access in the group. |
| `lithium pair --access <access> [--of <name>]` | Set this machine's access or another machine's access. |
| `lithium pair --lan (on \| off)` | Remember whether to listen on a trusted local network. |
| `lithium pair --reachable-by (code \| tailscale)` | Require a pairing link or also accept Tailscale approval requests. |
| `lithium pair --revoke <number>` | Revoke an unused pairing code by its number from `--list`. |
| `lithium pair --switch-off <name>` | Disconnect locally from a machine and stop work sent from here. |
| `lithium pair --switch-on <name>` | Reconnect locally to a switched-off machine. |
| `lithium pair --forget <name>` | Remove a machine from the whole group. |

#### Managing phones

| Command | Effect |
| --- | --- |
| `lithium pair --phone [<name>]` | Show a one-use, five-minute pairing link and QR code. Without a name, the phone is listed under its own device name. |
| `lithium pair --phones` | List phones paired with this machine. |
| `lithium pair --forget-phone <name>` | Remove a phone and end its connection immediately. |

> [!NOTE]
> On headless daemon-only machines, `lithiumd pair` supports `--requests`, `--approve <id> [--as <access>]`, `--allow <name> [--as <access>]`, `--revoke <number>`, `--reachable-by (code | tailscale)`, `--lan (on | off)`, `--hub`, `--access <access> [--of <name>]`, `--move-hub <name>`, `--recover-hub --confirm`, `--join-replacement <name> <link>`, `--forget <name>`, `--phone [<name>]`, `--phones`, and `--forget-phone <name>`. It doesn't include direct link/code joining, `--tailscale`, `--list`, `--create-group`, bare `--access`, `--switch-off`, or `--switch-on`.

### How a machine can be reached

Choose how new machines prove their identity with `lithium pair --reachable-by (code | tailscale)`. `code` requires a five-minute one-time link or code; `tailscale` also accepts approval requests from your own non-tagged, non-shared Tailscale devices.

Listening addresses:

- **Tailscale.** Recommended. Lithium queries `tailscale status` and `tailscale whois` and listens on TCP port `7300`.
- **Local network.** Off by default. Enable with `lithium pair --lan on` or when creating a LAN link. Lithium never scans or broadcasts on the LAN.
- **Override.** Set `LITHIUM_LISTEN` to a space- or comma-separated list of `<ip>:<port>`, `tailscale[:<port>]`, or `lan[:<port>]`, defaulting to port `7300`. An empty value suppresses the default Tailscale addresses. Saved network choices still apply.

If pairing fails, verify that `lithiumd` is running on both machines, TCP port `7300` or your chosen port is reachable, the hub is online, and both machines run compatible versions on the same release channel.

### Approvals, access, and hub recovery

- **Invitations and approvals.** `--allow <name> [--as <access>]` prints a five-minute one-use link. Paste links into the app to keep codes out of shell history. An invitation carries the access it grants, work switches included. Appending `--access <access>` when joining rejects an invitation that grants the other access. On a headless machine with full access, run `lithiumd pair --requests`, match the device and ID, and approve with `lithiumd pair --approve <id> [--as <access>]`. A request for full access carries the work switches the machine asked for, and `--approve` keeps them unless you name others.
- **Limiting members and hub backups.** Giving a member limited access drops its active work links once the hub notifies peers; revoke and replace any shared Linear key afterward. Restoring a hub backup reverts group membership and flags newer peers in **Members & access** and `lithiumd pair --hub` until you inspect them.
- **Planned hub move.** Choose **Transfer hub** in Settings or run `lithium pair --move-hub <name>` or `lithiumd pair --move-hub <name>` on the current hub. Both machines must be online with all member links enabled. The destination must accept connections. Repeat if interrupted.
- **Permanent hub loss.** On a surviving machine with full access that accepts connections, run `lithium pair --recover-hub --confirm`. Set up library sharing again. For each returning machine, including a former hub, run `lithium pair --allow <name> --as <access>` on the new hub and `lithium pair --join-replacement <hub-name> <pairing-link>` on the returning machine. Without `--as`, returning machines get limited access. On headless machines, use `lithiumd pair`.
- **Phone pairing CLI.** Generate a five-minute one-use link and QR code from **Settings > This machine > Connection & startup > Pair a phone** (or under **Remote machines** from any machine with full access to the group), or run `lithium pair --phone [<name>]` on the machine. Cancel an unused link with `lithium pair --revoke <number>`, list paired phones with `lithium pair --phones`, and disconnect one immediately from Settings, with `lithium pair --forget-phone <name>`, or with **Forget this machine** in the iPhone app. See [Pairing a phone](MACHINES.md#pairing-a-phone) for capabilities, restrictions, and setup steps.

## Building and releasing

<a id="building"></a>

Contributors building from source, running checks, or working on the desktop or iPhone apps should see [Developing Lithium](DEVELOPMENT.md). For release channels, tagging, signing, notarization, and publishing steps, see [Releasing Lithium](RELEASING.md).
