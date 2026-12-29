# Technical Documentation

Reference for installing, running, configuring, pairing, building, and releasing Lithium. See the [README](../README.md) for an overview and installation, the [getting started guide](GETTING-STARTED.md) for a tour of everyday use, and the [privacy policy](../PRIVACY.md) for what Lithium stores and sends.

Lithium runs as a local daemon (`lithiumd`), a terminal interface (`lithium`), and an experimental Linux desktop app (`lithium-gui`). Each machine runs one `lithiumd` that owns its agents, state, worktrees, and terminals. Interfaces connect to that local daemon, which opens encrypted peer connections to other machines in the group.

## Contents

- [Installing](#installing)
- [Running](#running)
- [Keys](#keys)
- [Running as a service](#running-as-a-service)
- [Pairing machines](#pairing-machines)
- [Working on Lithium](#working-on-lithium)

## Installing

Lithium supports Linux on x86-64 and ARM64 and macOS on Apple silicon. Windows on x86-64 is experimental and ships separately. You need no compiler, Node.js, npm, or provider SDK to install or run Lithium.

`lithiumd`, `lithium`, and `lithium-gui` each have their own package and semantic version. The terminal installer and the Linux desktop download manage the same installation, so a machine with both interfaces runs one daemon and updates as a unit. On a Mac, the desktop app is all of Lithium in one app: it carries the daemon and the terminal interface and holds the installation itself. Opening either interface starts the local daemon if it is not running. Closing the interface leaves agents and terminals running.

### What each machine needs

A controller needs only Lithium. Any machine that runs agents or holds repositories needs those tools on the daemon's `PATH`:

| Tool | Required for |
| --- | --- |
| `claude` | Claude Code via the [native installer](https://code.claude.com/docs/en/setup); Node.js is not required |
| `codex` | OpenAI Codex via `codex app-server` |
| `agy` | Antigravity via `agy acp` |
| `git` | Repository checkouts, diffs, and worktrees; on macOS, `xcode-select --install` installs Apple's command line tools |
| `gh` | GitHub pull requests and CI checks, signed in on the machine running the thread |

A built-in `test` agent is always available for local checks and needs no account. On Linux and macOS, a daemon started by an app or the [login service](#running-as-a-service) reads `PATH` from your login shell at startup and also looks in `~/.local/bin`, where the agents' own installers put them.

### Choosing providers

In Settings choose **This machine** or select the computer that runs your agents under **Remote machines**. All providers start disabled on a new machine. Enable them during first launch or in **Providers**. Choose **Refresh providers** there to recheck `PATH`, models and usage limits. Manage subscriptions through the provider. Sign in to Claude or Codex under **Accounts** or with the provider's CLI.

**Settings > Group > Account overview** compares Claude and Codex logins by provider and name. Open a machine’s **Accounts** to make changes. Each machine signs in independently. Matching names are labels you chose. **Show addresses** checks which identities are in use on one machine. Lithium shows a warning in Accounts during the last week before a sign-in deadline reported by Claude Code. Access can end sooner.

Select a login in **Accounts** to connect or reconnect. **Add and connect** creates a new folder on a machine where the named login is missing. This runs `claude auth login` or `codex login --device-auth` there. Enable device code login in your ChatGPT settings if Codex requires it. Open the provider's link on the device in front of you with `Ctrl+O` or click **Open sign-in link**. Follow the provider's prompts in the browser and the private terminal. Only the requesting app receives that terminal. Its contents stay out of chat, saved terminal history and logs. Closing it or losing the connection cancels an unfinished attempt.

From a conversation, use `Leader a s` to sign in on its machine with its account. Escape returns to the conversation. Your draft stays put and nothing is sent again automatically. After sign-in your next message resumes the conversation in a fresh provider process. If a background command is still running under the old login, let it finish before trying again.

**Show accounts** checks each enabled, installed provider on the selected machine. It shows the email address or, when the provider omits it, the sign-in method or status. **Account unavailable** means the check failed. While accounts are visible, **Refresh providers** checks them again. **Hide accounts** or leaving the page clears the results.

![Provider settings showing the accounts on a connected machine](PROVIDERS.svg)

- **Text generation model.** In the machine’s **Providers** page, the default is **Same as conversation**. A lightweight model from the conversation’s current provider writes titles, branch names, commit messages and pull request text. If it cannot write a title, a new thread keeps the first line of your message. Lithium never retries with another provider.
  - Choose a provider and model to use them for every conversation on that machine. Select **Same as conversation** to clear the override.
  - If you’re upgrading, Lithium keeps saved choices. Earlier versions sometimes left Codex unsaved because it was the default. If you want Codex to write for every conversation, select it here.
- **Separate logins.** In the machine’s **Providers** page, enable Claude or Codex, then open **Launch options** and choose **Add Claude account** or **Add Codex account**. Select the account by name when starting a conversation. Each uses its own private CLI folder on that machine. Renaming the account keeps its folder and conversations. Removing it leaves the folder and sign-in on disk. Its threads stay listed and readable after a restart. Choose another agent with `/model` in a thread to continue it. Adding the same name again creates a fresh account.
  - For example, adding Work on a machine with no folder of that name creates `~/.claude-work` or `~/.codex-work`. Run the CLI directly with `CLAUDE_CONFIG_DIR="$HOME/.claude-work" claude` or `CODEX_HOME="$HOME/.codex-work" codex`. If a folder already exists, Lithium picks a fresh name. The machine keeps the path in its `userdata/accounts.json`. Your provider handles credentials in its own store. Other machines need their own sign-in.
  - When delegating to a different machine, select its agent ID. The available agents list includes the provider and your account label for separate logins. Matching labels do not establish that the provider identity is the same.
  - When you manage skills and instructions for that provider, the same selection applies to the added accounts. Existing files in their folders stay in place. Changes to shared skills reach the CLI even outside Lithium.
- **Shared defaults.** Once you have a separate account, open **Launch options** on that machine. Expand **Shared defaults** under the provider’s first account to change the model, effort, theme or attribution. Other accounts automatically follow those settings. Lithium uses the first account’s native values until you publish a group default by editing it here. On a standalone machine, edits change the machine default.
  - Open **Preferences** on an added account to override one setting. Press `r` on an override to follow the default again. For attribution, Enter switches between off and the provider’s built-in behavior. Custom attribution stays local.
  - Lithium updates just these fields in Claude’s `settings.json` or Codex’s `config.toml`. Changes also apply when you launch the CLI directly. A different existing choice, or a change you make in the CLI to an inherited field, becomes a local override. The original account can also have an override after a group default is published. Lithium records the last inherited values and override markers in `userdata/provider-preferences.json` on that machine. Linked or unreadable files are left alone.
- **Launch presets.** In **Launch options**, select a provider and press `a` for a named set of CLI arguments that shares the default login. **Show accounts** checks each preset separately. Linked machines can see the arguments, so keep credentials out of them.
- **Proxies.** If you run a proxy that pools several subscriptions behind one address, connect it on the machine that reaches it. Lithium connects to CLIProxyAPI and to proxies built on it, which answer the same management API. Choose that machine in Settings, open **Proxies** and choose **Connect a proxy**. Lithium asks for the proxy’s address, offering `http://127.0.0.1:8317`, where the proxy listens on its own machine unless you set it up otherwise, and then for its management key, which you type masked. The connection is named Proxy until you rename it.
  - Once connected, the connection is a choice wherever you choose what a thread runs on, beside your own accounts: **Proxy · Claude** and **Proxy · Codex**, after the connection’s name. A thread started on one runs through the proxy, which picks the pooled account for each request. There is a choice for each provider that is on for that machine and that the proxy pools an account of. While the proxy cannot be reached, its choices stay as it last answered, and until it has answered once both are offered: a thread started then says that the proxy could not be reached, and runs on nothing else. An interface on another machine of the group can choose it for a thread on the machine that holds the connection. ![Choosing what a new thread runs on in the desktop app, where a connection’s Claude and Codex sit beside the machine’s own](PROXY-CHOICE.png)
  - Open **Routing** under an enabled connection in either app. The choice belongs to the machine running the agents, even if you make it from another machine. Keep Claude and Codex enabled there. Only one connection can be Preferred or Required. Return it to Optional before turning it off, removing it or picking another connection for the machine.
    - **Optional** is the initial setting. Use the proxy by choosing one of its accounts.
    - **Preferred** starts new threads and new scheduled tasks through this connection when it offers the provider. It keeps the model and reasoning effort. An account you choose for the thread, task or project takes precedence. Existing threads, saved tasks and a separately chosen text generation model keep their choices.
    - **Required** sends every Claude and Codex model request through this connection, including existing threads, delegated work, scheduled tasks and background text generation. An account marked **via** keeps its own settings and history and uses the named proxy. If the proxy cannot serve a request, Lithium stops there. It never tries another connection or a direct login. Leaving Required restores the saved choices.
  - Finish active Claude and Codex turns and their background work before choosing Required or changing the required proxy’s address. A running agent can still receive messages on its original connection. Lithium asks you to try again when it is idle. You can still manage sign-ins while Required is on. Lithium leaves out custom launch arguments that could change the endpoint or login.
  - Codex saves the model provider with each conversation. When a thread moves between a direct login and a proxy, Lithium continues its history and goal in a new Codex session within the same Lithium thread. To rewind before taking a turn on the new route, restore the previous routing first.
  - Nothing more is saved for that choice. As each of the provider’s programs starts, Lithium asks the proxy for the API keys it takes from its clients, with `GET /v0/management/api-keys`, and gives the program the first one and the proxy’s address. Claude Code starts with `ANTHROPIC_BASE_URL` set to the address, `ANTHROPIC_AUTH_TOKEN` set to the key, `ANTHROPIC_API_KEY` set and empty, and `ENABLE_PROMPT_CACHING_1H` set to `1`. Codex starts with `-c model_provider=lithium-proxy`, that provider’s `base_url` set to the address followed by `/v1`, its `wire_api` set to `responses` and its `env_key` set to `LITHIUM_PROXY_API_KEY`, the variable that holds the key. Any sign-in or endpoint variable of the provider’s that the daemon itself inherited is left out of that program. The key is never saved, shown or sent anywhere else. The provider’s program does receive it, as it receives a sensitive variable.
  - Choosing a proxy account uses the provider’s first account folder for settings, instructions, skills and history. Requiring a proxy keeps each selected account’s own folder.
  - A change to the connection’s address or management key, or switching it off and on, applies from the thread’s next message, which resumes the conversation in a fresh provider process. If a background command is still running in the old one, let it finish before trying again.
  - A thread never falls back to your own sign-in. While its connection is off, the proxy cannot be reached, the proxy refuses the management key or the proxy lists no API key, the thread starts nothing and says which of these it is. If the proxy lists no API key, add one under `api-keys` in the proxy’s configuration.
  - The choice has no sign-in, so **Show accounts**, **Accounts** and `Leader a s` leave it out. **Launch options** lists it as **Runs through a proxy**, with nothing to set. A thread that runs through the proxy, by this choice or because Routing is Required, shows the pool’s limits in **Details**, under a heading that names the provider, such as **Claude pool limits**, and a line that says how many accounts the pool is of and on which connection, such as **Average of 3 accounts on Proxy**. Each window gives the average use of the accounts that have it and the first of their resets, such as **first reset in 2d**. Where the proxy says which account it keeps the conversation on, that account is under the pool, marked **this thread**, with its own use and resets. A pool of one account shows alone, since its limits are that account’s own. A new thread shows the limits of what it would start on in the same way, and they change with the account you choose. Every account counts the same, whatever its plan. An account without a window, such as one with no five-hour limit, is left out of that window’s average, and one that has used up its week counts as full in its shorter windows too. A window that belongs to one model family goes by the family’s name, such as **Fable**. The choice’s row in **Launch options** and the terminal interface’s row above the conversation show the pool alone, after the word **average**, or in a few words why there is none to show. `/usage` shows every pool with all of its accounts. ![The Limits section of a new thread’s Details in the terminal and in the desktop app, with the average use of the three Claude accounts its proxy pools](PROXY-LIMITS.png)
  - Lithium checks a connection as soon as you add or change it. Its row says what it found, such as **2 Claude accounts, 1 Codex account**, or what failed: the proxy did not answer within 15 seconds, it refused the management key, it answered with another HTTP status, or a provider refused or rate limited one account’s check. A failure never shows what the proxy or a provider answered, since an answer can hold credentials. ![A proxy connection in the desktop app, whose proxy pools two Claude accounts and one Codex account](PROXIES.png)
  - `/usage` shows a pool for each provider the proxy pools an account of, with each account’s limits under it. An account that fails alone keeps its last reading there, with the reason under its name. A proxy that fails shows only the reason.
  - A subscription that you sign in to directly on the machine and that the proxy also pools has one meter. `/usage` shows it once, in its pool, and a thread on the direct account shows the same numbers. Each window shows the latest reading, whether it came from the proxy or from a turn on the direct account. While the proxy reports the subscription, Lithium does not also ask the provider for the direct account’s limits. If the connection is off, removed or fails, or the proxy stops listing the account, the direct account shows and is asked about on its own again. If only that pooled account’s check fails, Lithium asks through the direct account instead, and the meter stays in the pool with the reason under it.
  - Lithium takes the two for one subscription when the provider and the sign-in address are the same, and for Codex the workspace too where both say it. An API key or a cloud provider’s login never matches. Claude Code and Codex say who is signed in each time Lithium starts one, for a turn and every five minutes while an interface is open, so signing in as someone else in a terminal separates the two at the next check. If one address holds two subscriptions that neither side tells apart, they show as one.
  - Lithium lists the proxy’s accounts with `GET /v0/management/auth-files`. For each Claude and Codex account it asks the provider for the account’s usage through the proxy’s relay, `POST /v0/management/api-call`: `https://api.anthropic.com/api/oauth/usage` for Claude and `https://chatgpt.com/backend-api/wham/usage` for Codex. The proxy puts in the account’s token, so Lithium never holds a provider credential. The request to Anthropic names Claude Code as its sender, in its `User-Agent`, and the request to OpenAI names Codex’s desktop app as its sender, in its `Originator`. Both are sent that way because that is how these requests are known to be accepted. Accounts the proxy has disabled, accounts of other providers and accounts of a provider you turned off on that machine are not asked about.
  - A proxy can keep each conversation on one account, and some say which with `GET /v8/management/routing/session-affinity`. For a thread that runs through the connection, Lithium asks with the id the provider’s program gave the conversation, and shows the account the proxy uses for the thread’s model, or the one it used last. It asks only while an interface has the thread open or a delegated task is running in it, and only while the thread’s provider is on: as the thread is opened or changes agent, after each answer its agent hears, as a turn ends, and each time it reads the pool’s limits. The answer belongs to that conversation, so a thread that goes on in another one, such as on a second agent or on Claude once its first message is reverted, shows the pool alone until the proxy says where the new conversation is. A proxy that answers 404 does not offer this. Lithium then asks nothing more until it next reads the pool’s limits, so it notices a proxy you upgrade without a restart. ![The Limits section of a thread’s Details in the terminal and in the desktop app, with the pool of three Claude accounts and under it the one the thread is on](PROXY-THREAD-ACCOUNT.png)
  - It reads on the same five-minute rhythm as other limits while an interface is open, at once when a connection changes, and when you choose **Refresh providers**. A slow proxy never delays other accounts’ limits. Readings stay in memory.
  - If a turn stops on a usage limit without a reset time, Lithium checks that proxy again immediately. When every account for the thread’s provider is out of room, the failed turn shows the earliest time one can serve that model again, in your local time. An account must clear all the limits blocking it. If any account has room, cannot be read or has no known reset for a blocking limit, Lithium shows no estimate.
  - A pooled account shows as its provider and a number, such as **Claude 2**, until you name it at the proxy. The name is the account’s `note` in CLIProxyAPI, which [Prxy](https://github.com/john-ezra/prxy) sets under **Account details** in its dashboard. Lithium shows it from its next reading, on every machine that shows the connection’s limits. A note of more than one line or 64 characters is not taken for a name. **Show accounts** asks the machine for the address the proxy has for each account and shows it until you hide accounts or leave the page. It asks again when the proxy lists an account it has no address for yet.
  - The address is `http` or `https`, with a host, any port, and any path that comes before the proxy’s own. A pasted address ending in `/management.html` works. Lithium refuses an address with a user name, a query or a fragment, one whose port is not a number from 1 to 65535, and a second connection to the same address. It never follows a redirect from the proxy and does not use the daemon’s own HTTP proxy settings to reach it. Changing the address asks for the management key again and deletes the one saved for the old address.
  - Enter on an Optional connection’s row switches it off or on. For a Preferred or Required connection it opens the routing choices. While it is off, Lithium does not contact the proxy, and its choices are not offered. A project whose default is one of its choices then starts new threads on another agent, as it does while a provider is off, and the thread’s header says which. `d` removes the connection and deletes its saved key. To pause a connection, switch it off: its threads go on when it is on again. Threads that ran through a removed connection stay listed and readable after a restart. Choose another agent with `/model` in a thread to continue it. Connecting the same proxy again makes a new connection, which they do not follow.
  - The machine keeps each connection’s name, address and routing choice in its `userdata/proxies.json` and the management key in a file of its own under `userdata/secrets`, which only your user can read. An interface managing that machine sees the name and the address. Other machines see the name, routing and limits. The key goes to the proxy at that address and to nothing else. Preferred and Required use file version 2. Choosing Optional restores version 1. Return to Optional before downgrading. Earlier builds that understand only version 1 refuse version 2, and builds from before `proxies.json` ignore the file entirely.
- **Fast mode for subagents.** Under **Thread defaults** on the machine delegating the work, this starts off by default. Delegated threads run at standard speed unless you enable it on that machine.

### The desktop download

On a Mac with Apple silicon, download `lithium-desktop-macos-arm64.dmg` from the [latest Stable release](https://github.com/john-ezra/lithium/releases/latest) or a [dated Dev release](https://github.com/john-ezra/lithium/releases). Open it and drag **Lithium** onto **Applications**, then open Lithium from there. Opened from the disk image, it says only that it must be moved to Applications.

There is no setup step. Each time it opens, the app starts the daemon it carries if none is running, registers that daemon to start at login where no service is registered, and links the `lithium` command into the [command directory](#the-command-directory-and-path). Startup turned off stays off, and the app never changes a shell's startup file. Where the install script or mise already holds Lithium, the app [moves that installation into itself](#the-desktop-app) as it opens, and asks first only where that would end a running turn or a thread terminal process. The app [updates itself](#upgrading), and moving it to the Trash [removes it](#uninstalling).

On Linux, download `lithium-desktop-linux-x64.tar.gz` or `lithium-desktop-linux-arm64.tar.gz` from the [latest Stable release](https://github.com/john-ezra/lithium/releases/latest) or a [dated Dev release](https://github.com/john-ezra/lithium/releases). The desktop app requires Linux with glibc 2.35 or newer.

Extract the full archive, keep the hidden `.install` directory beside **Install Lithium** until setup finishes, and open **Install Lithium**. Setup installs the desktop app and a compatible daemon, adds a launcher entry, and leaves your shell startup files alone.

![The Dev desktop download offers to start the server at login and installs the desktop app](INSTALL-DESKTOP.png)

If Lithium is already installed, use a download for the channel shown in **Settings > Updates**. Existing installations keep their running daemon, startup setting, and package owner. Where [mise](#packages-held-by-mise) holds the packages, setup downloads the desktop package through mise from the same release.

### The install script

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
```

The script requires `sh`, `awk`, `curl`, `tar`, `gzip`, and `sha256sum` or `shasum`. The interactive confirmation screen also uses `stty` and `dd`. It installs verified package sets under `~/.lithium/versions/` and links commands into `~/.local/bin/`.

![The terminal installer showing startup at login and the file that would change to put Lithium on PATH](INSTALL-TERMINAL.png)

For unattended or custom installs, pass flags with `| sh -s -- <options>`, such as `| sh -s -- --dev --headless --no-service`:

| Option | Effect |
| --- | --- |
| `--stable`, `--dev` | Select release channel. Defaults to Stable on a new machine. |
| `--headless` | Install only `lithiumd`. |
| `--tui` | Install or add `lithium` beside `lithiumd`. Default for a new install. |
| `--service`, `--no-service` | Enable or skip starting `lithiumd` now and at login. Default is on. |
| `--path`, `--no-path` | Append or skip adding the command directory to your login shell's `PATH`. Default is off when unattended. |
| `--mise`, `--no-mise` | Have [mise](#packages-held-by-mise) or the installer's own folders hold the packages. Naming the other owner moves the installation. Where the Mac app holds Lithium, naming either moves it out of the app. |
| `--migrate` | Approve a move between owners or a migration from an [older combined package](#from-the-older-combined-package) without a terminal prompt. |

Set environment overrides on the `sh` side of the pipe:

| Variable | Effect |
| --- | --- |
| `LITHIUM_HOME` | Override Lithium's home directory, normally `~/.lithium`. |
| `LITHIUM_INSTALL_BIN_DIR` | Override the command symlink directory, normally `~/.local/bin`. |
| `LITHIUM_RELEASE_TAG` | Install an exact dated release tag such as `stable-2026-12-21.1`. |
| `LITHIUM_RELEASE_BASE_URL` | Use a custom base URL or directory holding `<tag>/components` and the archives. Pair this with `LITHIUM_RELEASE_TAG`. |

### The command directory and `PATH`

When `LITHIUM_INSTALL_BIN_DIR` is missing from `PATH`, the interactive installer offers to append one line under `# Added by the Lithium installer` to your login shell's startup file. Pass `--path` to do the same unattended. Open a new terminal afterwards.

| Shell | File | Line appended |
| --- | --- | --- |
| zsh | `~/.zshrc`, or `$ZDOTDIR/.zshrc` when set | `export PATH="$PATH:$HOME/.local/bin"` |
| bash on Linux | `~/.bashrc` | `export PATH="$PATH:$HOME/.local/bin"` |
| fish | `~/.config/fish/config.fish`, or under `$XDG_CONFIG_HOME` | `fish_add_path --append --path $HOME/.local/bin` |

For bash on macOS or other shells, add the line yourself. Uninstalling Lithium leaves this line in place because other tools also install into `~/.local/bin`.

### Packages held by mise

Pass `--mise` to the install script, such as `| sh -s -- --mise --dev`, to have [mise](https://mise.jdx.dev) hold Lithium. mise must already be on `PATH`. To install only the daemon and desktop app under mise, run with `--mise --headless` and then open the [desktop download](#the-desktop-download).

The installer writes these entries to your global mise config, normally `~/.config/mise/config.toml`, via `mise tool-alias set` and `mise config set --global`. It declares only the packages you selected:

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

Stable uses `version_prefix = "stable-"` and `prerelease = false`. The `versions_host_exclude` setting keeps this repository off `mise-versions.jdx.dev` during your own mise runs. When Lithium runs mise itself, it sets `MISE_USE_VERSIONS_HOST=false` and `MISE_DISABLE_UPDATE_WARNING=1`.

To set up another machine from the same config, run `mise install`, then `lithium service install`, and `lithium-gui launcher install` if you use the desktop app.

Lithium recognizes mise ownership from each binary's location beside its `latest` symlink under `<mise data>/installs/<tool>/`. Changing the channel in **Settings > Updates** updates `version_prefix` and `prerelease` for Lithium's tools in your global mise config. After a channel switch under mise, each package waits for a release that is newer in both version and release date.

To move an existing installation between the install script and mise without disturbing conversations, settings, pairings, or service configuration, rerun the install script with `--mise` or `--no-mise`. Add `--migrate` when running unattended.

Where the [Mac app](#the-desktop-app) holds Lithium, the install script names the app, says so and changes nothing, since the app updates itself. Run with `--no-mise` or `--mise` it moves Lithium out of the app as it moves any installation, only to a release whose daemon is no older than the app's. The app stays where it is and moves Lithium back into itself when it is next opened, so move the app to the Trash to keep Lithium out of it.

#### From the older combined package

Earlier releases shipped every binary in one archive or one mise tool, `github:john-ezra/lithium`. Finish active turns and terminal work, close open interfaces, and run the install command from the [dated release](https://github.com/john-ezra/lithium/releases) for your channel. Pass `--migrate` if there is no interactive terminal.

- **Old script install.** Installs the separate packages in the same folders and keeps your service. Restart the daemon with `lithium service restart` when idle, or run again with `--mise` afterwards to hand it to mise.
- **Old mise tool, staying with mise.** Declares and installs the separate tools, removes `github:john-ezra/lithium` from global config via `mise unuse`, and updates the login service with `lithium service install --keep-settings`. Once no daemon runs from the old tool, remove its leftover versions with `mise uninstall --all github:john-ezra/lithium`.
- **Old mise tool to the install script.** Run with `--no-mise` to install the separate packages into `~/.lithium/versions/` and `~/.local/bin/` without changing mise. Check `~/.local/bin/lithium --version`, run `~/.local/bin/lithium service install --keep-settings`, remove `github:john-ezra/lithium` from mise config, and confirm `command -v lithium` in a new shell.

### Windows

Windows on x86-64 is experimental, tested on Windows 11, and may lag behind Linux and macOS. Until a release publishes a Windows archive, [build the archive](#building) on Windows and unpack it locally. Once published, install with PowerShell 5.1 or newer and Windows `tar`:

```powershell
irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1 | iex
```

For an unattended install, pass `--service` or `--no-service`:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1))) --service
```

`install.ps1` unpacks to `~\.lithium\versions\<version>\`, maintains a `current` junction, and adds `current\bin` to your user `PATH`. It reads `LITHIUM_HOME`, `LITHIUM_RELEASE_BASE_URL`, `LITHIUM_VERSION`, and `LITHIUM_SERVICE`. Lithium refuses a `LITHIUM_HOME` outside your user profile on Windows.

Known gaps:

- Stopping, restarting, or updating kills the daemon process tree instead of shutting it down in order.
- Updates can report a failed restart or remove the previous version early. Check the running version after updating.
- Turning login startup on in Settings requires registering the task first with `lithium service install`.
- ConPTY terminals block on writes and poll output. Windows paths and drive letters such as `C:` do not cross to Linux interfaces.
- Local [agent configuration](#agent-configuration) libraries, private project file sync, and project secrets are unsupported. A Windows hub can still keep the group’s shared library and distribute updates to Linux and macOS members.
- `lithium uninstall` does not work on Windows. Run `lithium service uninstall`, or `schtasks /Delete /TN lithiumd` if installed from an administrator shell, then delete `~\.lithium\versions`.
- Signed-in providers and pairing on Windows are untried. The service ignores PowerShell profile `PATH` additions.

### Checking an installation

Run `lithium doctor` on the machine you want to check. If the terminal app won't start, `lithiumd doctor` runs the same checks. Use that [without the terminal app](#without-the-terminal-app) too.

Doctor checks the selected packages and their protocol versions, the data folder and startup settings, the login service and the local daemon connection. It checks command links in the install script's command directory. If you moved the links, set `LITHIUM_INSTALL_BIN_DIR` to that directory. For the Mac app it checks the app's `lithium` link there, and where that directory is not on `PATH` it gives the line to add to your shell's startup file. For a standalone build it skips the package checks.

An idle daemon is normal when startup at login is off. If a daemon answers, doctor compares its version and both protocols with the installed daemon. A headless installation needs no interface.

Doctor suggests a repair for each problem. It leaves files and services alone, runs no providers and contacts no other machines. It exits with `0` if the checks pass or `1` if it finds a problem or cannot finish a check. Run it again after making repairs.

### Upgrading

Open **Settings > Updates** to see installed versions and choose Stable or Dev for one machine. Under **Release channel**, **Group** sets the channel for all reachable machines. **Check for updates** checks this machine and the group. `Leader s u` opens the same page and checks for updates unless there’s already a startup notice to review.

Choose **Update** on one machine’s row or **Update all** to update every machine that was ready when you opened the confirmation. Review the machines, packages and restarts before confirming. Machines that finish checking later need a separate confirmation.

Both apps check once per launch, except when reopening after an update. Under **Check for updates on startup**, choose **This machine** (the default) or **All machines**. The choice applies to both apps on this computer. An upgrade keeps **All machines** if you selected it and changes **Off** to **This machine**.

The terminal command updates this machine.

```sh
lithium update [--yes]
```

For remote updates, keep the hub online. Each machine checks its own channel and downloads its own packages. An update of all machines waits for other remote installations to finish before restarting the hub and updates the machine running your interface last. If a restart interrupts the reply, Lithium checks the running version and installed packages before reporting success.

Lithium checks only the packages installed on each machine and verifies protocol compatibility before installing. An interface update leaves the daemon, running turns, and thread terminals alone. Open copies of the updated interface replace themselves through a private handoff file, `userdata/left-<pid>.json`, so unsent drafts carry over. If reopening fails, recover drafts with `lithium --resume <file>` or `lithium-gui --resume <file>`. A daemon update asks before restarting because restarting ends running turns and thread terminal processes.

Copy unsent work before switching off a machine or removing it from the group. Its threads disappear from the list. If the desktop app still holds a draft for that connection, it stays open after an update and explains why it could not reopen. Enabling the machine again creates a fresh connection that cannot take over the old draft.

The Mac app updates as one thing. An update downloads the release's whole `Lithium.app` and puts it where the app is, under the same name, so any change to a package replaces the app. The app it replaces moves to `replaced/` in Lithium's home, where its running programs carry on, so an update that changes only an interface still leaves the daemon alone. Before anything moves, the download must match its SHA-256, be signed as the same app as the one installed, be accepted by macOS as notarized, and carry the packages that were offered. Otherwise the app stays as it was and the update says why. It also stays as it was where the app is on another disk than Lithium's home, or in a folder your account may not change: replace it then with the download from the [releases](https://github.com/john-ezra/lithium/releases).

Lithium removes unused version sets, unused mise versions of Lithium's tools, or Mac apps that an update replaced, when `lithiumd` starts or an interface opens, once no running process still uses them.

### Uninstalling

```sh
lithium uninstall [--tui | --desktop | --keep-service | --purge] [--dry-run | --yes]
```

Use `lithiumd uninstall` [without the terminal app](#without-the-terminal-app).

| Option | Effect |
| --- | --- |
| `--tui` | Remove only the terminal interface. Leave the daemon and desktop app running. |
| `--desktop` | Remove only the desktop app and its launcher entry. |
| `--dry-run` | Preview what would be removed and what active work would end, without changing anything. |
| `--purge` | Also delete `userdata/` and, on macOS, the service log during a full uninstall. Keeps agent libraries, scratch folders, and worktrees. |
| `--yes` | Skip confirmation prompts. Required without a terminal. Keeps local data unless paired with `--purge`. |
| `--keep-service` | Stop the login service but keep its unit or plist file for `lithium service install --keep-settings`. |

A full uninstall stops the daemon for that installation, removes its login service, command links, launcher entry, and installed binaries, and asks the hub to remove this machine from its group. Under mise it unuses and uninstalls Lithium's tools instead. Run it from your own terminal, not from a thread terminal or an agent. Transfer the hub before uninstalling a hub machine.

Interactive full uninstalls keep local data by default. A separate cleanup prompt lets you delete `userdata/`, export an agent library inside `~/.lithium` to `~/Lithium-Config/` with numeric suffixes if needed, and pick individual scratch folders or worktrees to remove.

To remove the Mac app, quit it and move it to the Trash, as Finder moves no app that is open. Within a few seconds everything that runs from it ends, with nothing asked: the daemon it carries, with its running turns and thread terminal processes, the desktop app, and terminal interfaces started from it. Its login service and the `lithium` link go with it, where they are the app's own. Lithium's home stays, and so does the machine's place in its group, so a fresh copy of the app picks up where the old one left off. An update, a new copy put in the app's place, and a move to another folder on the same disk end nothing. A move to another disk copies the app and deletes the original, which ends what runs from it until the copy is opened. Where the install script's folders or mise still hold Lithium, as when the app could not take the installation over or was not opened since, removing the app ends the app's own programs and leaves that installation as it is.

`lithium uninstall` under the Mac app removes what the app set up, the login service and the `lithium` link, and the data it removes for any installation, with the same prompts. It leaves the app itself and ends by saying to move it to the Trash. Opening the app again sets Lithium up again. The app carries its programs as one, so `--tui` and `--desktop` remove nothing there.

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

Every binary accepts `-h`, `--help`, `-V`, `--version`, and `--package-info`, which prints the package name, version, thread protocol, and machines protocol. Pass `--help` after any subcommand for details.

- Neither `lithium` nor `lithium-gui` accepts folder arguments. Add projects inside the app, with `Leader p n`.
- `lithium thread send` reads from stdin when `<message>` is `-`. With `--wait`, it prints the reply and exits `0` on completion, `1` if the turn did not complete, or `2` if the thread needs user input.

`lithium serve` runs the daemon in your terminal, with its log on screen, until you press Ctrl+C. Use it to see why a daemon does not start, or on a machine where the login service is off and no interface opens.

### Without the terminal app

A `--headless` or desktop-only installation has no `lithium` command. There, `lithiumd` takes `doctor`, `serve`, `service`, and `uninstall` itself, with the same options, such as `lithiumd service restart`. Use `~/.local/bin/lithiumd` if the command directory is not on `PATH`.

### Where things are

The daemon and local interfaces connect at `$XDG_RUNTIME_DIR/lithium/lithiumd.sock`, or `<tmp>/lithium-<uid>/lithiumd.sock` when `XDG_RUNTIME_DIR` is unset. If that path exceeds the OS socket limit of 103 bytes on macOS or 107 on Linux, Lithium uses `<LITHIUM_HOME>/lithiumd.sock` instead. Both sides check OS peer credentials and refuse other users.

Only one daemon at a time may use a home directory, `~/.lithium` by default:

```
~/.lithium/
  AGENTS.md                     default global instructions file, if the library lives here
  skills/                       personal skills, if the library lives here
  userdata/                     private daemon and interface state; see PRIVACY.md
    keybindings.json            custom keyboard shortcuts
    left-<pid>.json             temporary draft handoff while reopening after an update
  worktrees/                    Git worktrees created by the daemon
  versions/                     installed packages when managed by install.sh
  replaced/                     Mac apps an update replaced, until nothing runs from them
  scratch/                      folders for threads started without a project
```

Logs go to standard error or the [service log](#running-as-a-service) and never record conversation content or terminal input.

### Settings

Environment variables:

| Variable | Effect |
| --- | --- |
| `LITHIUM_HOME` | Override `~/.lithium`. |
| `LITHIUM_SOCKET` | Override the local Unix socket path. |
| `LITHIUM_LISTEN` | Explicit listening addresses for linked machines. See [How a machine can be reached](#how-a-machine-can-be-reached). |
| `LITHIUM_SERVICE` | Override the login service name `lithiumd` when running a separate trial install. |
| `VISUAL`, `EDITOR` | External editor for opening files. The TUI runs the chosen command with `+<line> <path>` and defaults to `vi`. The desktop app honors `VISUAL` or `EDITOR` only when it names a supported GUI editor (Cursor, Trae, Kiro, VS Code, VS Code Insiders, VSCodium, Zed, Antigravity, JetBrains IDEs, or Devin). Otherwise it searches `PATH` and standard install folders for those editors and falls back to `xdg-open`, `open`, or Explorer. |

A daemon run as a login service reads `LITHIUM_*` from the service definition, not your shell.

Open Settings with `Leader s s`. Type to search pages, machines, settings and menu options. Use `Enter` to open a dropdown and confirm a choice, or `Esc` to cancel.

| Destination | Settings |
| --- | --- |
| This machine | Interface, Keybindings and the machine settings below |
| Remote machines | Select a machine for Providers, Accounts, Proxies, Thread defaults, Installed skills and Connection & startup. Use the machine menu or `M` to switch machines. |
| Group | Members & roles, Interface defaults, Skills library, Account overview and Linear |
| Updates | Installed versions, updates, release channels and startup checks |
| Workspace | Projects, Scheduled tasks and Archive |

![The Interface section shows the current value of each preference and whether it comes from the group, a preset or a machine override](SETTINGS.svg)

### Theme

Choose a theme in **Settings > This machine > Interface > Theme**. Both apps remember the same choice on this machine.

| Theme | Colors |
| --- | --- |
| Light mode | Lithium’s [light palette](PALETTE-LIGHT.png) at all times |
| Dark mode | Lithium’s [dark palette](PALETTE-DARK.png) at all times |
| System (default) | Lithium’s colors, switching between light and dark with the desktop or terminal |
| Omarchy | The full Omarchy palette, updated as you change themes. Available where Omarchy publishes a theme. |

In System, the terminal interface follows Omarchy’s light or dark mode when available. Otherwise it uses the background your terminal reports to tell light from dark. If the terminal reports none, Lithium uses dark mode.

### Shared preferences

In a group, preferences resolve from most specific to least: machine override, then named preset, then group default. Use **Settings > This machine > Interface** for the preset and overrides. Reset an override to inherit the value again. Change shared values under **Settings > Group > Interface defaults**. The `lithium preferences` command accepts these keys.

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

`override` and `reset` work locally even while the hub is offline. Every other subcommand requires the hub.

### Project setup, environments, and integrations

- **Adding a project to another machine.** Choose **Add to another machine** where a new thread picks its machine, or under **Settings > Projects**. The other machine clones the project's Git remote with its own Git sign-in, including submodules, and suggests the same place under your home folder. If an SSH remote refuses the sign-in it tries HTTPS, and for GitHub the other way round. The private files you choose then join private file sharing, and the setup command runs last. A checkout that is already in the folder is used as it is, and a private file there that differs is kept and reported. That machine finishes the work even if you close Lithium, but only an open Lithium can say how it went. Commits you have not pushed stay behind.
- **Setup command.** Set under **Settings > Projects**. The daemon runs it in your login shell for each new worktree, and in a project added from another machine unless you turn it off there, with `LITHIUM_PROJECT_ROOT`, `LITHIUM_WORKTREE_PATH`, `NO_COLOR=1`, and `FORCE_COLOR=0` set, and stdin closed.
- **Private file sharing.** Under **Settings > Projects**, select a project and open **Environment** to sync untracked, Git-ignored regular files up to 1 MiB between participating checkouts over encrypted links. Lithium copies selected files into new worktrees before running setup.
- **Project secrets.** When you enter a secret in the masked dialog, Lithium writes it to a Git-ignored `.env`, `.env.*`, or `.dev.vars` file without putting it in chat history or logs. Any command or agent with file access can still read that file.
- **Scheduled tasks.** Minimum interval under **Settings > Scheduled tasks** is 1 minute, or `60000` ms.
- **Linear.** Connect once for the full members of a group with a personal API key under **Settings > Group > Linear**, then open Issues with `Leader p i` and press `t` to choose teams for a project. Checkouts match across machines by primary Git remote.

### Agent configuration

Management starts off. Open **Installed skills** on a machine to manage its library of global instructions and personal skills. Use **Settings > Group > Skills library** to choose a source and share it across machines.

The hub keeps a private copy of every shared skill, the shared global file and supporting documents. Its local selections control which files it uses. Members send and receive updates through the hub and keep working on local copies while it is offline. Moving the hub transfers the shared library.

Use **Stop sharing** to end updates and keep existing files and links on each machine. Starting again creates a fresh shared library from the folder you approve, even on the same machine. To add or remove recipients while keeping the current library, change the selection of machines. If sharing restarts while a review is open, review the new library before saving. A deleted skill stays recoverable in its original folder for the rest of its 30 days. Choosing **Recover skill** shares it with the current recipients.

When upgrading an existing group, update the hub first. Reconnect machines with shared files so the hub can collect their latest versions before you take them offline.

Select a machine to inspect its setup or configure its library. When the hub forwards a conflict review between two other machines, the review lists the files that differ. Open the library on the machine you selected to compare the text of unpublished edits.

A library folder defaults to `~/.lithium`, or you can point to an existing folder. It holds one global Markdown file (`GLOBAL-AGENTS.md`, `AGENTS.md`, `CLAUDE.md`, or `GEMINI.md`), optional files in `docs/`, and one folder per skill under `skills/<name>/` containing `SKILL.md` and its supporting files. Lithium limits each shared document or skill package to 16 MiB and 4,096 entries.

Managed native symlink paths:

| Harness | Global file | Skill symlinks |
| --- | --- | --- |
| Codex | `~/.codex/AGENTS.md` | `~/.codex/skills/` |
| Claude | `~/.claude/CLAUDE.md` | `~/.claude/skills/` |
| Antigravity | `~/.gemini/GEMINI.md` | `~/.gemini/config/skills/` |

The daemon honors absolute `CODEX_HOME` and `CLAUDE_CONFIG_DIR` overrides. When importing personal skills, it also scans `~/.agents/skills`, `~/.gemini/antigravity-cli/skills`, `~/.gemini/skills`, and `~/.gemini/config/skills.json`. Lithium moves replaced originals into a hidden `.lithium-originals/` folder outside each harness search path and keeps a 30-day recovery copy of deleted shared skills on each machine that held them.

### Tokens and cost

Press `Leader a u`, type `/usage`, or click **Usage** to view live provider limits (**Limits**) and group totals (**Cost**, **Tokens**) over 24 hours, 7 days, 30 days, or 90 days. **Limits** lists the accounts of the conversation’s machine, then the pools of each of its [proxy](#choosing-providers) connections with their accounts under them. An account that is both shows once, in its pool.

![The Cost view of /usage over 30 days, with made-up figures](USAGE.svg)

- **Scope.** Lithium counts only work it runs, never external CLI transcripts. Totals include Claude and Codex subagents; Antigravity does not report subagent usage. Reasoning tokens count once inside output, and text Lithium generates for itself such as titles and commit messages stays out.
- **Cost.** Lithium displays Claude Code's reported cost for Claude and prices Codex and Antigravity locally from the bundled `prices.json` list without network lookups. Estimates do not reflect subscription billing. Models missing a price show `no price` and mark totals with `+`.

`lithium usage` prints the same counts in a shell: each model's tokens and estimated cost over the past 30 days, or since the Unix time given in seconds with `--since`. It asks only this machine's daemon, so another machine's figures are those this machine last had from it. On any failure, such as a daemon that is not running or is of another version, it exits non-zero with the reason on stderr and nothing on stdout. It never starts a daemon or waits for input.

`lithium usage --json` prints one JSON object on one line for other programs to read. Fields may be added. Those below keep their names and meaning.

```json
{"since":1798516800,"used":[{"hour":1798516800,"provider":"antigravity","model":"gemini-4-neon","tokens":{"input":10038,"cache_read":0,"cache_write":0,"output":24,"thinking":22},"cost":{"input":30114000,"cache_read":0,"cache_write":0,"output":360000,"unsplit":0,"saved":0}}],"cached":[{"machine":"desk","confirmed":1798519952}],"missing":[]}
```

| Field | Meaning |
| --- | --- |
| `since` | When the first hour covered began, as a Unix time in seconds. `--since` is rounded up to the start of an hour of UTC, and every hour from there until now is covered. |
| `used` | A row for each hour, provider and model that used anything, added up across the machines counted. |
| `used[].hour` | When the hour of UTC began, as a Unix time in seconds. |
| `used[].provider` | `antigravity`, `claude` or `codex`. |
| `used[].model` | The model as Lithium counts it, such as `gemini-4-neon`. |
| `used[].tokens` | `input`, `cache_read`, `cache_write` and `output`, with no token in two of them. `thinking` is already in `output`, and is left out where the provider did not report it. |
| `used[].cost` | The estimate in billionths of a US dollar: `input`, `cache_read`, `cache_write` and `output`, and `unsplit` for a cost the provider reported that no price divides among them. `saved` is no part of the cost: it is how much more the tokens read from the cache would have cost sent afresh. Left out where the model has no price, which is never printed as zero. |
| `cached` | Each other machine of the group whose figures are included: `machine`, its name on this machine, and `confirmed`, when this machine last had its figures, as a Unix time in seconds. |
| `missing` | The name of each other machine of the group whose figures are left out because this machine holds none: one that has yet to report, or every other machine where this one is a Worker. |

## Keys

Both apps use the same keys. Press and release the leader, `Ctrl+Space` on Linux and Windows or `Ctrl+X` on macOS, to explore shortcuts. Press `k` to search the guide, or choose a category and then an action. For example, `Leader p d` removes a project and `Leader t r` renames a thread. Keys pressed without a pause run at once and show nothing. Search, the command palette and switching threads and projects also have direct shortcuts. You can [bind your own](#custom-keybindings) for any command.

An input method that claims `Ctrl+Space` for itself, as fcitx5 does unless told otherwise, takes the key before either app sees it. Free the key there, or [set another leader](#custom-keybindings).

| Key | Thing | Holds |
| --- | --- | --- |
| `p` | Project | Choosing, adding, renaming and removing projects, their settings, machine and issues |
| `t` | Thread | Starting, renaming, pinning, settling, archiving, deleting, forking and stopping threads, and moving between them |
| `c` | Side chat | Starting a side chat, adding it to the thread's message, deleting it |
| `m` | Message | Queuing and sending, editing from an earlier message, images, and choosing messages, steps and links |
| `a` | Agent | Model, reasoning effort, permissions, reviews, agents, usage, goal, compacting and handoff |
| `v` | View | The projects and details columns, terminals, and going back and forward |
| `w` | Pane | Splitting, moving, resizing, swapping, zooming, closing and focusing panes |
| `g` | Git | Git actions, changes, the pull request, branch and worktree |
| `f` | Find | Universal search, commands, and find in the thread or file |
| `s` | Settings | Settings, Help, keys, updates, pairing and quitting |

Pause after the leader to list the things, or after a thing's letter to list its actions under a heading that names the project, thread or pane they act on. An action that does nothing where you are is dimmed, and pressing it says why. `Esc` steps back one list and then cancels, and `Tab` pages a list too long for the screen. Click a single shortcut to run it, the page count to turn the page, or outside the menu to cancel. Shared actions use the same letter in each category, including `n` for new, `r` for rename, `d` for delete, `j` for next and `k` for previous. `Leader w r` starts resizing. The arrows move the pane's edge one step, or five with `Shift`. `Enter` keeps the size and `Esc` restores it.

The desktop app shows each list as a panel over its window. The [first list](SHORTCUTS-DESKTOP.png) shows the categories and Keyboard shortcuts. Choose Find for search and the command palette, or Thread for actions on that thread.

![The desktop app lists a thread's actions under the thread's name, each beside its letter](SHORTCUTS-DESKTOP-THREAD.png)

Movement keys work directly. `Alt+Arrow` gives the keys to the pane or column on that side, `Ctrl+Alt+Arrow` moves the pane's edge, and `Shift+PageUp`, `Shift+PageDown`, `Ctrl+Shift+Home` and `Ctrl+Shift+End` scroll an embedded terminal's history. The first two are also in the pane's list. Open **Keyboard shortcuts** with `Leader k` or `Leader s k` to search by key or action. The keys for the current view come first. In an empty pane, `/` searches the available contents. The desktop app's text fields also copy and cut with `Ctrl+C` and `Ctrl+X`.

`Alt+K` or `Alt+PageUp` moves to the previous thread. `Alt+J` or `Alt+PageDown` moves to the next. Both directions cross project boundaries. Add `Ctrl` to any of these shortcuts to switch projects and resume the last thread you visited there.

An embedded shell keeps every key except the leader and the keys for moving between panes, threads and projects and scrolling its history. The shell receives `Ctrl+P`, `Ctrl+K` and `Ctrl+C`. The leader reaches every command from inside the shell. `Leader v t` returns to the conversation. Press the leader twice to send it to the shell. Outside a shell `Ctrl+C` runs nothing in the terminal interface and says that `Leader s q` quits. In the desktop app it copies what is selected, and closing the window quits as `Leader s q` does, asking first where something typed would be lost.

`Ctrl+P` or `Leader f f` searches commands, projects, threads and messages. `Ctrl+K` or `Leader f c` opens the command palette, the same as typing `>` in search. The terminal interface lists actions for the selected thread, project or pane first. `Leader p p` chooses a project. It moves an unstarted draft with its contents or resumes the last thread you visited in the project. Use `Leader t n` to start a new thread.

Thread and project actions act on the open conversation or its project. While the projects list has focus, a thread's actions act on the highlighted thread, and a project's on the highlighted project or the project the highlighted thread is in. A thread's action is unavailable on a project row.

Insert a newline in the message box with `Shift+Enter`, or `Ctrl+J` in the terminal. While editing a waiting message or answering an agent question, `Ctrl+G` discards the edit or stops the turn.

Message box prefixes:

| Input | Action |
| --- | --- |
| `/model`, `/effort`, `/permissions` | Open the model, effort, or permissions picker. |
| `/goal <text>` | Set the agent's goal. Use **Manage agent goal** in search to edit, pause, or clear it. |
| `/compact` | Ask the provider to compact an idle conversation. |
| `/handoff` | Ask the agent for an editable briefing for a fresh thread. |
| `/side <text>`, `/btw <text>` | Open a side chat and send the question with current attachments. |
| `/rename <title>` | Rename the current thread. |
| `/usage` | Open usage and limits. |
| `$` | Insert an agent skill. |
| `@` | Attach or mention a file. |

In a side chat, commands about a conversation act on the side chat, such as choosing its model, renaming it, or editing from one of its messages. Changes, the pull request, terminals, Git actions, and issues stay with the main thread.

The table gives the commands in the order of the leader's lists, and ends with what has no place under the leader: the leader itself, and the moves made inside a terminal or a resize. The Where column describes the target. The Direct shortcut column gives the key that runs the command without the leader.

| Command | Name | After the leader | Direct shortcut | Where |
| --- | --- | --- | --- | --- |
| Choose project | `composer.project` | `Leader p p` | None | Conversation or new thread |
| Add project | `project.add` | `Leader p n` | None | Workspace |
| Rename project | `project.rename` | `Leader p r` | None | Active or highlighted project in the terminal interface |
| Remove project | `project.remove` | `Leader p d` | None | Active or highlighted project in the terminal interface |
| Project settings | `project.settings` | `Leader p s` | None | Active or highlighted project. Opens **Settings > Projects** at the project, on the row that sets what its new threads start on |
| Choose machine | `composer.host` | `Leader p m` | None | New thread page and list |
| Add project to another machine | `project.addToMachine` | `Leader p a` | None | Active or highlighted project |
| Open issues | `issues.open` | `Leader p i` | None | Page, side chat, and list |
| Turn into project | `thread.turnIntoProject` | `Leader p t` | None | Active or highlighted thread without a project |
| Next or previous project | `navigation.nextProject`, `navigation.previousProject` | `Leader p j`, `Leader p k` | `Ctrl+Alt+J` or `Ctrl+Alt+PageDown`, `Ctrl+Alt+K` or `Ctrl+Alt+PageUp` | Page, panes, and list |
| New thread | `chat.new` | `Leader t n` | None | The open conversation's project, or the highlighted row's while the projects list has the keys |
| New thread without a project | `chat.newWithoutProject` | `Leader t w` | None | Anywhere but the terminal |
| Rename thread | `thread.rename` | `Leader t r` | None | Open thread, side chat or highlighted thread |
| Regenerate title | `thread.regenerateTitle` | `Leader t g` | None | Active or highlighted thread |
| Pin or unpin thread | `thread.pin` | `Leader t p` | None | Active or highlighted thread |
| Mark thread read or unread | `thread.toggleRead` | `Leader t u` | None | Open conversation, or the highlighted thread, which it marks unread |
| Settle or un-settle thread | `thread.settle` | `Leader t s` | None | Open thread, side chat or highlighted thread |
| Archive or unarchive thread | `thread.archive` | `Leader t a` | None | Active or highlighted thread. In Settings > Archive, restores the highlighted thread |
| Archive settled threads | `thread.archiveSettled` | `Leader t e` | None | All projects |
| Delete thread or draft | `thread.delete` | `Leader t d` | None | Active thread, draft or highlighted thread |
| Fork from a reply | `thread.fork` | `Leader t f` | None | Page, side chat, and list |
| Stop thread | `thread.stop` | `Leader t x` | None | Page or running side chat |
| Copy thread reference or PR link | `thread.copyReference` | `Leader t c` | None | Page, agent or side chat pane, list |
| Next or previous thread | `navigation.nextThread`, `navigation.previousThread` | `Leader t j`, `Leader t k` | `Alt+J` or `Alt+PageDown`, `Alt+K` or `Alt+PageUp` | Page, panes, and list |
| Jump to thread 1 to 9 | `thread.jump.1` to `thread.jump.9` | `Leader t 1` to `Leader t 9` | None | Page, list, panes except terminals |
| Start a side chat | `thread.sideChat` | `Leader c n` | None | Thread page |
| Add side chat to the thread's message | `sideChat.addToChat` | `Leader c a` | None | Side chat pane |
| Delete side chat | `sideChat.delete` | `Leader c d` | None | Side chat pane |
| Queue message for the next turn | `composer.sendAlternate` | `Leader m q` | None | Page and side chats |
| Send waiting message now | `thread.steerQueuedMessage` | `Leader m s` | None | Page and side chats |
| Edit waiting message | `thread.editQueuedMessage` | `Leader m e` | None | Page, side chat, and list |
| Start in background | `composer.sendBackground` | `Leader m b` | None | New thread page |
| Send and start new thread | `composer.sendAndNewThread` | `Leader m n` | None | Thread page and side chats |
| Edit from here | `thread.rewind` | `Leader m r` | None | Page, side chat, and list |
| Attach image from clipboard | `composer.pasteImage` | `Leader m i` | `Ctrl+V`, `Ctrl+Shift+V` in the terminal. The desktop app's message box attaches an image pasted into it | Page and side chats |
| Preview or remove an attached image | `composer.openImage` | `Leader m o` | None | Page and side chats |
| Choose messages, steps, and images | `thread.calls` | `Leader m m` | None | Page, agent or side chat pane, list |
| Choose links | `thread.links` | `Leader m l` | None | Page, agent or side chat pane, list |
| Next or previous turn | `thread.nextTurn`, `thread.previousTurn` | `Leader m j`, `Leader m k` | None | Page, agent or side chat pane, list |
| Sign in to this agent’s account | `agent.signIn` | `Leader a s` | None | Claude or Codex conversation or side chat |
| Choose model | `modelPicker.toggle` | `Leader a m` | None | Page, side chat, and list |
| Choose reasoning effort | `composer.effort` | `Leader a e` | None | Page, side chat, and list |
| Choose permissions | `composer.mode` | `Leader a p` | None | Page, side chat, and list |
| Review approval or question | `thread.review` | `Leader a r` | `Tab` | Message box or side chat with a waiting request |
| Show agents | `thread.agents` | `Leader a a` | None | Page, list, panes except terminals |
| Show previous agents | `thread.previousAgents` | `Leader a o` | None | Thread page and list |
| Show usage and limits | `usage.show` | `Leader a u` | None | Page, list, panes except terminals |
| Manage agent goal | `thread.goal` | `Leader a g` | None | Page and side chats |
| Ask agent to compact context | `thread.compact` | `Leader a c` | None | Idle started thread |
| Ask agent for a handoff | `thread.handoff` | `Leader a h` | None | Idle conversation |
| Show projects | `sidebar.toggle` | `Leader v l` | None | Page, list, panes except terminals |
| Hide or show projects column | `sidebar.collapse` | `Leader v h` | None | Page, list, panes except terminals |
| Hide or show details column | `threadPanel.toggle` | `Leader v d` | None | Page, list, panes except terminals |
| Toggle terminal | `terminal.toggle` | `Leader v t` | None | Page, panes, and list |
| New terminal | `terminal.new` | `Leader v n` | None | Open thread |
| Go back | `navigation.back` | `Leader v b` | None | Page, list, panes except terminals |
| Go forward | `navigation.forward` | `Leader v f` | None | Page, list, panes except terminals |
| Split left or above | `pane.splitLeft`, `pane.splitUp` | `Leader w s ←`, `Leader w s ↑` | None | Thread, panes, and list |
| Split right | `pane.splitRight` | `Leader w s →` | None | Page, panes, and list |
| Split below | `pane.splitDown` | `Leader w s ↓` | None | Page, panes, and list |
| Move pane to an edge | `pane.moveLeft`, `pane.moveRight`, `pane.moveUp`, `pane.moveDown` | `Leader w m Arrow` | None | Panes beside a conversation |
| Resize pane with the arrows | `pane.resize` | `Leader w r` | None | Panes beside a conversation |
| Swap pane with another | `pane.swap` | `Leader w w` | None | Panes beside a conversation |
| Rotate split | `pane.rotate` | `Leader w t` | None | Panes beside a conversation |
| Equalize panes | `pane.equalize` | `Leader w e` | None | Panes beside a conversation |
| Zoom pane | `rightPanel.toggleMaximized` | `Leader w z` | None | Page, panes, and list |
| Undo pane arrangement | `pane.undo` | `Leader w u` | None | After arranging panes |
| Change or search pane contents | `pane.choose` | `Leader w c` | `/` in an empty pane | Pane beside a conversation |
| Open in a pane | `pane.openIn` | `Leader w o` | None | Thread, panes, and list |
| Close pane or terminal | `rightPanel.close` | `Leader w x` | None | Pane beside a conversation. A terminal's shell ends once you confirm |
| Hide terminal | `pane.hide` | `Leader w h` | None | Terminal |
| Focus next pane | `workspace.focusNext` | `Leader w j` | None | Page, panes, and list |
| Focus previous pane | `workspace.focusPrevious` | `Leader w k` | None | Page, panes, and list |
| Focus pane or column | `workspace.focusLeft`, `workspace.focusRight`, `workspace.focusUp`, `workspace.focusDown` | `Leader w Arrow` | `Alt+Arrow` | Page, panes, list, and details |
| Git actions | `git.actions` | `Leader g g` | None | Thread page, side chat, and list |
| Show changes | `diff.toggle` | `Leader g c` | None | Page, list, panes except terminals |
| Show pull request | `pullRequest.toggle` | `Leader g p` | None | Thread with a pull request |
| Choose branch | `composer.branch` | `Leader g b` | None | New thread page and list |
| Start in a new worktree | `composer.workspace` | `Leader g w` | None | New thread page and list |
| Universal search | `commandPalette.toggle` | `Leader f f` | `Ctrl+P` | Anywhere (direct shortcut outside embedded terminals) |
| Search commands | `commandPalette.commands` | `Leader f c` | `Ctrl+K` | Anywhere (direct shortcut outside embedded terminals) |
| Find in current thread or file | `chat.find` | `Leader f t` | None | Page, agent or side chat pane, file viewer, list |
| Open settings | `settings.open` | `Leader s s` | None | Workspace |
| Open help | `help.open` | `Leader s h` | None | Workspace |
| Keyboard shortcuts | `keybindings.toggle` | `Leader k` or `Leader s k` | None | Anywhere |
| Check for updates | `settings.updates` | `Leader s u` | None | Workspace |
| Dismiss update notice | `settings.dismissUpdate` | `Leader s d` | None | While the update notice is visible |
| Pair a machine | `machines.pair` | `Leader s p` | None | Page and list |
| Form a group | `machines.formGroup` | `Leader s f` | None | Page and list |
| Join an existing group | `machines.joinGroup` | `Leader s j` | None | Page and list |
| Create pairing link | `machines.createPairingLink` | `Leader s l` | None | Page and list |
| Quit Lithium | `app.quit` | `Leader s q` | None | Anywhere, an embedded terminal included |
| Show shortcuts | `terminal.leader` | The leader itself | `Ctrl+Space`, or `Ctrl+X` on macOS | Anywhere, in both apps |
| Move pane edge | `pane.resizeLeft`, `pane.resizeRight`, `pane.resizeUp`, `pane.resizeDown` | None | `Ctrl+Alt+Arrow` | Page, panes, and list |
| Scroll terminal a page | `terminal.scrollPageUp`, `terminal.scrollPageDown` | None | `Shift+PageUp`, `Shift+PageDown` | Terminal with history |
| Scroll terminal to start or end | `terminal.scrollToTop`, `terminal.scrollToBottom` | None | `Ctrl+Shift+Home`, `Ctrl+Shift+End` | Terminal with history |

### Custom keybindings

Put a JSON array in `userdata/keybindings.json`. The terminal interface and the desktop app read the same file, so a rule holds in both. The terminal interface reloads changes within a second, and the desktop app when its window next takes the focus. Invalid rules are skipped without warning, so check **Keyboard shortcuts** at `Leader k` to verify.

```json
[
  { "key": "ctrl+x", "command": "terminal.leader" },
  { "key": "alt+d", "command": "thread.delete" },
  { "key": "leader p o", "command": "composer.project" },
  { "key": "f3", "command": "commandPalette.toggle", "when": "!terminalFocus" },
  { "key": "ctrl+c", "command": "app.quit" }
]
```

- `key` joins modifiers (`ctrl` or `control`, `alt` or `option`, `shift`, `cmd` or `meta`, and `mod` for `ctrl`) and a character or key name (`enter`, `esc`, `tab`, `space`, `up`, `f5`) with `+`. For a place under the leader, write `leader` and then the keys pressed after it, each apart by a space: a thing's letter and the action's key, as `leader p d`, or `leader w s left` for an action inside one of the pane's lists. Write `leader t shift+s` for uppercase S.
- Direct rules replace all of a command's default direct shortcuts and leave its place under the leader. To keep a default alongside a custom key, list both keys in separate rules for the same command. The second rule above adds `Alt+D` for deleting a thread, which stays at `Leader t d`. The fourth rule makes `F3` open search in place of `Ctrl+P`. If you assign a default shortcut to another command, your rule takes priority wherever it applies.
- A key bound to quitting stays an embedded shell's while the shell runs, so the last rule above quits with `Ctrl+C` everywhere else and still interrupts what runs in a terminal. In the desktop app that rule takes `Ctrl+C` from copying.
- A rule with a `leader` key moves the command to that place and leaves its direct shortcuts. The third rule above moves choosing a project from `Leader p p` to `Leader p o`. The keys before the last must open one of the leader's lists.
- A rule written as `leader` and one key, as files from before the three steps have them, still means the leader and then that key. The command shows in the first list after the things. On a thing's letter, the rule takes that letter and the thing's list can no longer be opened.
- Set `terminal.leader` to a modified key or function key on the machine running the interface, where it is the leader of both apps. Omit `when` for the leader. The first rule above changes the leader for every list. Assigning the default leader to another command disables the lists until you choose a free leader.
- `command` names an entry from the table above. A rule that names anything else is skipped. These names went as the leader's lists took over, each with the name that does its job now: `chat.newLocal` is `chat.new`, `thread.renameCurrent` is `thread.rename`, `thread.settleCurrent` is `thread.settle`, `thread.markUnread` is `thread.toggleRead`, `thread.unarchive` is `thread.archive`, `terminal.close` is `rightPanel.close`, and `project.defaults` is `project.settings`. `pane.menu`, `thread.actions` and `thread.actionsCurrent` opened menus that the pane's and the thread's lists replace, and `composer.cycleHost` is covered by `composer.host`.
- `when` is optional. Combine `composerFocus`, `editableFocus`, `composerEmpty`, `terminalFocus`, `terminalOpen`, `turnRunning`, `draftThreadRoute`, `true`, and `false` with `!`, `&&`, `||`, and parentheses. Set `"when": "false"` on a direct key to leave a command no direct shortcut, or on a `leader` key to take it out of the leader's lists.

## Running as a service

Choose the machine in Settings and toggle **Start server at login** under **Connection & startup**, or manage the service from the command line:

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

- The service starts `lithiumd --login` so it takes your login shell's `PATH`, and restarts 5 seconds after an unexpected exit.
- `install` records `LITHIUM_LISTEN`, `LITHIUM_HOME`, `LITHIUM_SOCKET`, and `LITHIUM_SERVICE` from the shell where you run it, dropping any that are unset. Run `install` again with every variable you want to keep, or pass `--keep-settings` to take over an existing service file without changing its settings or login startup state. With `--keep-work` after it, a service that starts at login is left as it is, and the command fails, while its daemon has turns or terminal processes running.
- On a fresh machine with Tailscale installed, `install --kind <kind>` enables Tailscale pairing requests. A group member keeps the role assigned by the hub.
- `restart` ends running turns and thread terminal processes.
- On macOS, run `lithium service install` from your own terminal, not through an agent. launchd unloads the running daemon before loading the updated plist.

## Pairing machines

Connect only your own machines. A full member (Controller or Both) can open conversations, files, and terminals on other members and run agents with the accounts signed in there. Treat a full member as trusted with the entire group. Letting someone else use your account can break its provider's terms.

Manage machines in **Settings > Group > Members & roles** or with `lithium pair`:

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

One full machine is the hub. It alone decides who is a member and what kind each machine is, and publishes shared preferences, project metadata, and thread summaries. Full conversations, attachments, worktrees, terminals, and provider sessions stay on the owning machine. The hub arranges a direct connection when one machine first needs another. Threads, terminals, delegated tasks and private file transfers share that connection. A full member uses it to delegate, follow, and stop tasks on a Worker. The hub arranges no connection for a Worker. A Worker reaches the hub alone, and on a connection a full member opened to it, it can only fetch the private files a full member chose for its checkout. If the hub goes offline, existing connections remain available, including for follow-ups after a task ends. New connections and reconnections need the hub. When upgrading from a version that opens a separate connection for each task, update all machines in the group. Earlier versions cannot use shared work connections. No machine takes over automatically.

### Group permissions and upgrades

**Adding a machine.** A one-use invitation grants Worker access by default. Choose another role on the inviting full machine if you trust the new device with the whole group. For example, `lithium pair --allow Laptop --as controller` allows a laptop to open work on other machines. Keep the link private. It lasts five minutes. Paste it in the app to keep the code out of your shell history. When joining by code, link or Tailscale, append `--kind <kind>` to require that role. A different approval stops the join. Pairing never changes an existing member’s role.

**Tailscale requests.** Leave the request open for up to five minutes. In **Settings > Group > Members & roles** on any connected Controller or machine set to Both in the group, match the request number and approve the device and role. If the other machine is standalone, approve there. Pairing finishes automatically. To withdraw a pending request, press Esc in the app or Ctrl+C in the terminal running the command.

**A headless machine.** From any full member of the group, or on the standalone machine receiving an invitation, run `lithiumd pair --requests`, check the device and request number, and run `lithiumd pair --approve <id>`. A device asking to join gets Worker access unless you add `--as controller` or `--as both`. When a full machine invites this one into its group, the request names the role offered here, and approving it accepts that role. You can also issue a link with `lithiumd pair --allow <name> [--as <kind>]`. The first hub must be a full machine that listens for connections. To approve an existing Worker as a full member, run `lithiumd pair --kind both --of <name>` from a full machine. Use `controller` for a machine that only sends work.

**Upgrading an existing group.** This version changes how machines recognize each other, so a machine that has it and one that does not exchange nothing. Pairings, kinds and local work carry over, and nothing waits for a review.

1. Let delegated tasks finish and collect their results. An older parent can lose contact when its child upgrades. Finish any hub transfer.
2. From the existing app, open **Settings > Updates**, check **All machines** for updates and choose **All machines** under **Install updates** while the machines still run compatible versions. It updates reachable members before the local machine. If you already upgraded, update any remaining older machines locally or over SSH. An upgraded daemon cannot manage an earlier one. Until a machine is updated, the others send it nothing. **Settings > Group > Members & roles** and `lithiumd pair --hub` name it on the hub, or on each member when the hub is the one still to update.
3. Check each machine's kind in **Settings > Group > Members & roles**. Earlier versions let each machine choose its own kind and trusted every member alike. The hub now holds the kind each machine last gave, and changes one only when a full member asks. A hub that was a Worker becomes Both, because the machine that decides every kind is a full member. To keep that machine a Worker, transfer the hub to another full machine first.
4. Earlier versions gave every member the Linear key. If the group has a Worker, revoke the key in Linear and connect a new one on a full member.

**How a kind is enforced.** Each machine holds every other member to the kind the hub last gave it, whatever that member says of itself. A machine refuses a Worker every group request but the few a Worker needs, checks the kind of whoever opens each stream on a work connection, and takes its own kind from the hub. The hub introduces and passes on requests for full members only.

**While the hub is offline.** Only the hub can change membership or kinds, and no machine takes over automatically. A machine acts on what the hub last told it. One that cannot reach the hub keeps serving a machine the hub has since demoted or removed on a connection already open between them, until it reaches the hub again. New connections need the hub.

**After a demotion.** The hub ends its work connections with the demoted machine at once. Each other machine ends its own, and the demoted machine ends all of its own, as soon as the hub tells it. A full member that delegates to it afterwards opens a new one. A demotion cannot erase copies of data a full member already received. Where the group shares a Linear key, **Settings > Group > Members & roles** asks you to replace it: revoke the old key in Linear and connect a new one in Lithium.

**After restoring a backup.** A hub restored from a backup brings back the members and kinds of that backup, and the group follows it. A demotion or removal made since then is undone. When a full member reconnects with a newer copy of the group than the hub holds, the hub says so in **Settings > Group > Members & roles** and `lithiumd pair --hub` until its daemon restarts. Check each machine's kind and remove any machine that no longer belongs.

Remote updates, startup at login, machine roles and skill management go through the hub. You can manage a machine that connects out to the hub even if it has no listening address. Each machine along the way checks membership, its own switches, and that the request came from a full member. With the hub offline, you can still check for updates and change local settings on each machine.

### What a machine is for

A machine's kind governs where projects live and where work runs:

| Kind | Hosts projects and threads | Accepts delegated tasks | Sends work to other machines |
| --- | --- | --- | --- |
| `both` | Yes | Yes | Yes |
| `controller` | No; opens remote projects | No | Yes |
| `worker` | No; delegated tasks only | Yes | No |

A full member can request a change in **Settings > Group > Members & roles** or with `lithium pair --kind <kind> [--of <name>]`. Transfer the hub to another full machine before making it a Worker. Workers cannot promote themselves, change group settings, publish instructions or skills, or receive the Linear key. They receive their own work, assigned materials, and the list of the group's machines with their kinds and addresses. They do not receive other members' thread listings. Include any required issue context in the delegated task and make Linear updates from a full member.

### How a machine can be reached

Set how another machine proves itself when pairing with `lithium pair --reachable-by`:

- `code` requires a one-time pairing code or link.
- `tailscale` also accepts requests from devices signed in to your own Tailscale account, excluding tagged and shared devices. Each request needs approval. Only full members can review and approve requests to join their group.

Listening addresses:

- **Tailscale, recommended.** Lithium queries `tailscale status` and `tailscale whois` without reading Tailscale's files and listens on TCP port `7300` by default.
- **Local network.** Off by default. Enable with `lithium pair --lan on` or when creating a LAN link in the app. Lithium never scans or broadcasts on the LAN.
- **Explicit override.** Set `LITHIUM_LISTEN` to a space- or comma-separated list of `<ip>:<port>`, `tailscale[:<port>]`, or `lan[:<port>]`, defaulting to port `7300`. An empty `LITHIUM_LISTEN` also disables Tailscale discovery.

If pairing fails, check four things: `lithiumd` is running on both machines, firewalls allow TCP port `7300` or the address under **This machine > Connection & startup**, the hub is reachable, and both machines run compatible versions on the same channel under **Settings > Updates**.

### Pairing a phone

`lithium pair --phone` prints a link for a phone to open, and in a terminal the same link as a QR code. It works once, for five minutes, and `lithium pair --revoke <number>` takes it back sooner. The phone is listed under its own name for itself, with a number where another paired phone has that name, as in `iPhone 2`. To choose the name, add it, as in `lithium pair --phone Pocket`. A name you choose must be one no paired phone has. Creating it lets the machine accept connections, as an invitation for a machine does, and the phone must be able to reach one of the machine's [listening addresses](#how-a-machine-can-be-reached). A machine's link cannot pair a phone, and a phone's cannot pair a machine. On a headless machine, use `lithiumd pair` with the same options.

On an iPhone, scan the QR code with the Camera, which opens the Lithium app with the link, or copy the link and tap **Paste** on the app's first page. The app then lists the machine's projects and threads as the desktop app's projects column does, and says how its link to the machine stands. A thread opens its conversation, where you can write: a message sent while a turn runs joins it, or waits for a turn of its own with **Queue**, and **Stop** ends the turn. What is typed and not sent stays with its thread until the app is closed. The button beside **Projects** opens a new thread, which asks what to build in the project a message last went to, or else the one most lately at work. Tap the project's name to choose another, and what stands in and under the message box to choose the model, its options, the permissions and, where more than one machine has the project, the machine. The thread starts with your first message, as the page shows it. Starting without a project, in a new worktree, or in a project the machine does not have yet is done at a machine. It works through one machine at a time: a pairing link opened while it is paired asks before pairing with that machine instead, and only once the new pairing works forgets the old one and tells the old machine to remove the phone. **Forget this machine**, in the list's menu and wherever the app cannot reach the machine, deletes the pairing on the phone, goes back to the first page at once, and tells the machine to remove the phone. Where the machine cannot be told within a few seconds, the first page says so, with the command to run there. A phone the machine removed shows nothing more of it, and offers to pair again.

A phone runs no daemon and is not a member of the group. It connects to the one machine it paired with, and reaches the others through it. There it can work with threads, projects, files and terminals as an app on that machine can. It cannot pair anything, remove anything but itself, change machine roles or settings, manage accounts, skills or updates, or stop the daemon. The machine it is paired with enforces this, for itself and for the machines behind it.

`lithium pair --phones` lists the phones paired with this machine. `lithium pair --forget-phone <name>` removes one, ends its connection at once and has the phone say so when it next connects. Forgetting the machine in the phone’s app removes the phone here too, if the machine can be reached at that moment. If it cannot, the phone stays listed until you remove it with `--forget-phone`, though the app no longer has the key to connect. A phone can remove only itself. Work the phone started keeps running. Pair only your own phone: one that can run agents and terminals can do anything you can from a shell on those machines. If a phone is lost, also check `lithium pair --list` for machines and unused codes you did not add.

### Moving or replacing the hub

- **Planned move.** On the current hub, choose **Transfer hub** in **Settings > Group > Members & roles** or run `lithiumd pair --move-hub <name>`. Keep both hubs online with members switched on, and repeat the command if interrupted.
- **Permanent loss.** On one surviving full member that accepts connections, run `lithium pair --recover-hub --confirm` to create a replacement group from its last confirmed state. For each other machine, including a returning former hub, run `lithium pair --allow <name>` on the new hub and `lithium pair --join-replacement <hub-name> <pairing-link>` on the returning machine. On a headless machine, use `lithiumd pair` with the same options for all three steps.

## Working on Lithium

### Layout

The main Cargo workspace contains nine crates. `apps/gui` is a separate workspace so its newer Rust requirement stays isolated from the rest, and `apps/ios` is one so that UniFFI stays out of every other build.

| Path | Package | Role |
| --- | --- | --- |
| `crates/daemon` | `lithiumd` | Daemon binary: providers (`claude`, `codex`, `antigravity`), MCP tools, storage, terminals, Git, Linear, pairing, and service management. |
| `crates/protocol` | `lithium-protocol` | Line-delimited JSON protocol types shared by daemon and clients, with no I/O. |
| `crates/local` | `lithium-local` | Local socket path resolution, connection setup, and OS peer credential checks. |
| `crates/remote` | `lithium-remote` | The encrypted connection between machines, and between a phone and its machine: handshakes, streams, dialing and pairing a phone. Shared by the daemon and the client library, with no local sockets and no programs started. |
| `crates/client` | `lithium-client` | Shared client logic for connections, state snapshots, commands, key routing, pane layout, search, settings, and reopening. |
| `crates/update` | `lithium-update` | Detects install script vs mise ownership, plans and applies updates, and removes unused versions. |
| `crates/reach` | `lithium-reach` | Runtime filesystem and network watcher used by `bin/check` and `bin/check-gui`; rules live in `crates/reach/src/allowed.rs`. |
| `crates/testing` | `lithium-testing` | Test helpers, never linked into shipping binaries. |
| `apps/tui` | `lithium` | Terminal interface built on OpenTUI. |
| `apps/gui` | `lithium-gui` | Experimental desktop app built on GPUI in its own Cargo workspace. |
| `apps/ios` | `lithium-bridge` | iPhone app in SwiftUI, with the bridge that carries `lithium-client` to Swift through UniFFI, in its own Cargo workspace. |

### Building

Fetch OpenTUI's prebuilt native library once. The script verifies its pinned SHA-256 and unpacks it into `.native/opentui/`:

```sh
bin/fetch-opentui
```

Both interfaces link OpenTUI's shared library rather than its static archive so recipients can replace the LGPL FFmpeg component. Running `bin/check`, `bin/check-gui`, `bin/check-ios`, `bin/ios-bridge`, `bin/package`, or `bin/package-gui` requires Node.js on `PATH`. CI uses Node 26, and npm is not required.

Build release archives and `.sha256` checksums into `target/dist/`:

```sh
bin/package                        # local dev build of lithiumd and lithium
bin/package lithiumd 0.31.0        # single package archive
bin/package lithium 0.30.0         # single package archive
```

Supported targets are `linux-x64`, `linux-arm64`, `macos-arm64`, and a combined archive for `windows-x64`.

- **Crate notices.** `bin/crate-notices` reads Cargo compiler-artifact JSON on stdin, collects third-party notices offline, and emits MPL source locations automatically from `Cargo.toml` and `.cargo_vcs_info.json`. When a crate omits its top-level license file, add it at `licenses/<crate>-<version>` with the upstream source URL on line 1.
- **macOS signing and notarization.** `bin/package` wraps `lithiumd` inside `lib/Lithium.app` so macOS keeps folder permissions across upgrades and shows **Lithium** in Login Items. `bin/archive`, which every package ends with, signs each library, each program in a `bin` folder, and each app it finds in the package, an app inside another first. Set `LITHIUM_MAC_SIGN_IDENTITY` to sign with a Developer ID instead of ad hoc, and optionally set `LITHIUM_MAC_NOTARY_PROFILE` to an `xcrun notarytool` keychain profile. A notarized app at the top of its package has its ticket stapled to it. For the Mac's desktop download it also makes the disk image, signed and notarized in its own right and stapled.

### Checking

```sh
bin/check
```

`bin/check` fetches OpenTUI if missing, checks formatting, runs Clippy with warnings denied, and runs all workspace tests, doctests, `bin/crate-notices`, and an advisory Codex schema check. On Linux it also runs `lithium-reach` over conversations with the `test` agent and a fake `claude` binary. `lithium-reach` fails on unexpected home-directory reads or network connections outside the daemon socket and libc user cache.

GitHub Actions runs `bin/check` on pull requests and pushes to `dev` and `main`, with the Rust toolchain pinned in `.github/workflows/check.yml`. The Windows workflow in `.github/workflows/windows.yml` is advisory.

### The desktop app

`apps/gui` requires Rust `1.100` or newer, recorded as `rust-version` in `apps/gui/Cargo.toml`. On Linux, building GPUI requires development headers for `xkbcommon`, `xcb`, Wayland, `fontconfig`, and FreeType. On macOS, it requires Xcode with its Metal Toolchain component, which `xcodebuild -downloadComponent MetalToolchain` adds.

Put that toolchain's `cargo` first on `PATH`:

```sh
cd apps/gui && cargo run -- --agent test   # build and run locally
bin/check-gui                              # format, clippy, build, tests, crate notices, Linux reach check
bin/package-gui 0.30.0                     # build target/dist/lithium-gui-<version>-<platform>.tar.gz
```

On Linux, `bin/check-gui` drives the app in a headless Wayland session using `sway` or nested Hyprland, `wtype`, and isolated `dbus-daemon` and `dbus-monitor` processes, failing on disallowed file or bus access. CI runs it in `.github/workflows/check-gui.yml` on Linux and on macOS when `apps/gui` or shared crates change.

On macOS on Apple silicon, `bin/package-gui` builds the app as `Lithium.app`, identifier `null.lithium.desktop`, signed as `bin/package` signs. The package holds the app and a link to its program:

```text
lithium-gui-<version>-macos-arm64/
  bin/lithium-gui -> ../Lithium.app/Contents/MacOS/lithium-gui
  Lithium.app/Contents/
    Info.plist
    MacOS/lithium-gui
    Frameworks/libopentui.dylib
    Resources/Lithium.icns
    Resources/LICENSE.md
    Resources/licenses/          # Rust, Inter
    Resources/opentui/           # OpenTUI's licenses and FFmpeg source notice
```

That app alone connects to a daemon already on the Mac. To replace OpenTUI's library, swap `Frameworks/libopentui.dylib` and sign the app again with `codesign --force --sign - --entitlements bin/package.entitlements Lithium.app`.

`bin/mac-app` builds the whole of Lithium for a Mac as one `Lithium.app`, from the three packages unpacked, and signs it as `bin/package` signs. It writes the Mac's desktop download to `target/dist` twice, each with its `.sha256`: `lithium-desktop-macos-arm64.tar.gz` holds the app alone, and `lithium-desktop-macos-arm64.dmg` is a disk image named Lithium that holds the app beside a link to `/Applications`, and opens as a window with the app on the left, the Applications folder on the right and an arrow from one to the other.

```sh
bin/mac-app <lithium-gui package> <lithiumd package> <lithium package> [<components file>]
```

The app is the desktop app's own, with the other two packages in `Contents/Resources`, laid out as the install script lays out a version set:

```text
lithium-desktop-macos-arm64/
  Lithium.app/Contents/
    MacOS/lithium-gui
    Frameworks/libopentui.dylib
    Resources/
      bin/lithium
      bin/lithiumd -> ../lib/Lithium.app/Contents/MacOS/lithiumd
      bin/lithium-gui -> ../../MacOS/lithium-gui
      lib/Lithium.app/           # the daemon's app, null.lithium
      lib/opentui/               # the terminal interface's library and its notices
      licenses/lithiumd/
      licenses/lithium/
      install.sh
      components                 # the packages the app carries
      in-use
```

An installation in such an app belongs to the app, as others belong to the install script or to mise. Each time it opens, the app sets itself up with no question asked, by running `install.sh app` from `Contents/Resources`:

- It links `lithium` into `~/.local/bin`, or `LITHIUM_INSTALL_BIN_DIR`, pointing into the app. A link that leads nowhere is replaced. Anything else named `lithium` there stays. It changes no shell startup file: `lithium doctor` gives the line to add where that directory is not on `PATH`.
- Where there is no login service, it installs one that starts the daemon inside the app, as `lithium service install` does, so the first open starts the daemon now and at login.
- Where the service's program is gone, as after the app is moved, it takes the service over with `lithium service install --keep-settings --keep-work`. A daemon with running work keeps the service as it is until an open that finds it idle.
- A service whose program is still there stays as it is, on or off at login.
- Where the install script's folders or mise hold Lithium, it moves the installation into the app first, as the install script moves one between those two. The copy that holds it says what its removal would end, then removes itself with `lithium uninstall --keep-service`, which stops its daemon, and the service it leaves is taken over with its settings, on or off at login and listening where it was. Lithium's home, with its threads and settings and the machine's place in its group, is not touched. macOS privacy permissions granted to the older daemon do not carry over to the app's.

Nobody is asked where the move ends no work: no daemon is running, or it has no running turn and no thread terminal process. Where it would end some, `install.sh app` changes nothing, prints what would end and exits with status 3, and the app asks in its window, naming what ends. **Move** runs it again with `--migrate`. **Not now** leaves everything as it is, the app works with the daemon that is running, and it asks again when it is next opened. The app links to no daemon until this is settled, so two daemons never serve one home.

The app goes on working with what is installed, and says in its window what to do, where it cannot take the installation over: the older combined package, which cannot hand itself over, so run the install command once and open the app again; a daemon newer than the app's, as a move takes no program back, so replace the app with a newer one; a copy from before `--keep-service`, so update it first; and mise's installation where the app cannot find `mise` on its `PATH`, in `~/.local/bin` or in `/opt/homebrew/bin`. Each is checked before anything is stopped. A move that stops part way is finished by opening the app again. Until then the app's daemon serves when the app opens, since a login service whose program is gone starts nothing.

An open that finds all of this in place changes nothing. `lithium doctor` names the app and checks its packages against `components`. `lithium update` and Settings [update the app whole](#upgrading), by `install.sh app plan` and `install.sh app upgrade` from the same folder, and only an app whose `components` is a release's can be updated, so a build without one stays as it is. Moving the app to the Trash [removes it](#uninstalling), and `lithium uninstall` removes what it set up. Given a release's `components` file for `macos-arm64`, `bin/mac-app` checks that its rows describe the three packages and makes it the app's record. Without one, `components` names no release, as `stable stable-local` or `dev dev-local`, and its rows carry `-` and `0` where a release's carry an archive's digest and a revision.

Opened from its disk image, or from where macOS runs a download that Finder has not moved, the app only says that it must be moved to the Applications folder. It tells either by the volume being read-only.

The app's Mac icon is `apps/gui/macos/Lithium.icns`, built from the master drawing `Lithium.svg` beside it: the logo's tile as an 824-point rounded square on a 1024-point canvas, which is Apple's icon grid. After changing the master, rebuild the icon on a Mac and commit both, and rebuild the iPhone app's icon from it too:

```sh
bin/mac-icon
bin/ios-icon
```

The disk image's window is `apps/gui/macos/DiskImage.DS_Store`, the file in which Finder keeps a folder's layout, and `DiskImage.tiff`, the picture behind the icons. `bin/archive` copies them into the image as `.DS_Store` and `.background/background.tiff`, which Finder hides. Both are built from the drawing `DiskImage.svg` beside them, whose size is the window's, and from the icon size and the two icons' places at the top of `bin/mac-disk-image`. The picture is a middle grey, over which the icons' names read whether Finder writes them dark or light. After changing either, rebuild on a Mac and commit all three:

```sh
bin/mac-disk-image
```

`lithium-gui launcher install` writes `applications/lithium-gui.desktop` and the app icons under `icons/hicolor/` in `$XDG_DATA_HOME` (default `~/.local/share`). The entry points to the path the command was run through. `lithium-gui launcher uninstall` removes the entry and its icons when it still points to this binary.

Contributors working in `apps/gui` can read the shell, view contract, and pane registration rules in [`apps/gui/src/feature.rs`](../apps/gui/src/feature.rs) and [`apps/gui/src/panes.rs`](../apps/gui/src/panes.rs).

The app's look lives in two files, over the tones of the Panel look, which [`crates/client/src/panel.rs`](../crates/client/src/panel.rs) steps from the palette for every app, so they follow light, dark, and an Omarchy theme. [`apps/gui/src/look.rs`](../apps/gui/src/look.rs) holds its sizes and radii and turns those tones into GPUI's colors. [`apps/gui/src/parts.rs`](../apps/gui/src/parts.rs) holds what is drawn the same way wherever it shows: icons, key chips, pills, tags, buttons, icon buttons and the tips that say in words what an icon stands for, a choice between values, a switch that is on or off, rows and the taller entries of a list, a change's counts, what a pane says in place of what it shows, a pane's panel and head, the surface of a text field, the sunk well that holds code and output, the bordered card and its head row, the floating surface, the meter, and the mark of how a thread stands. Draw a view from those parts and sizes instead of styling it by hand. GPUI clips to rectangles only, so a pane's panel covers its own corners and whatever floats keeps its contents inside its padding. The rule is written beside each part.

A dialog floats as a confirmation does. The shell stands it on the floating surface, with its keys as that surface's foot, and keeps it clear of the window's edges, so in a small window its list shrinks and scrolls between a bar and a foot that stay put. [`apps/gui/src/dialog.rs`](../apps/gui/src/dialog.rs) holds what dialogs share inside that surface: the bar that titles one, the field that finds among its rows, and its headings, the rule between its groups, rows, and notes. A picture shown large covers the window instead.

The app carries its typeface, Inter, as static files in `apps/gui/fonts/inter`, beside its license and a `SOURCES.md` naming the release they came from. The files are compiled into the program, so no font is fetched or installed, and `bin/package-gui` ships the license as `licenses/Inter`, under `lib/lithium-gui` on Linux and the app's `Contents/Resources` on macOS. Monospace text uses the system's monospace font. Icons are Lucide's. The build takes the files that `apps/gui/src/parts/icons.rs` names from the `gpui-kit-assets` crate, so only those are in the program, and Lucide's license ships with the other crate notices.

### The iPhone app

`apps/ios` holds the iPhone app, in Swift 6 with SwiftUI, and needs a Mac with Xcode and rustup's iPhone targets:

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
```

| Path | What it is |
| --- | --- |
| `apps/ios/Lithium.xcodeproj` | The Xcode project, written by hand and kept small: it builds every file in `apps/ios/Lithium` and in the generated Swift folder without listing them. Bundle identifier `null.lithium.ios`, iPhone only, iOS 26.0 or newer. |
| `apps/ios/Lithium` | The app's Swift and its asset catalog. The mark is the desktop app's `lithium.svg`, linked into the catalog. The pairing is kept in the Keychain as `lithium-client` writes it, under the service `null.lithium.ios`. |
| `apps/ios/Checks` | `LithiumChecks`, the one run of the app that `bin/check-ios` makes against a daemon of its own: pairing from a link, the threads listed, one started from elsewhere appearing, a conversation read with its work unfolded and what is said in it from elsewhere, messages sent in it, one joining a turn and another turn stopped, words left in its box found again, a thread started in a chosen project on a chosen model, effort and permissions, which the daemon is asked about after, forgetting the machine, which then lists the phone no more, and pairing again from a link pasted. |
| `apps/ios/fixture` | `lithium-ios-fixture`, which seeds a scratch daemon with threads of the test agent, starts one, sends a message to one, says what one runs on, lists those with a reply not yet read, makes a phone's pairing link, lists the phones paired, and removes one, for that run and for seeing the app by hand. |
| `apps/ios/bridge` | `lithium-bridge`, what the app reaches of `lithium-client`. Swift draws and takes input, and everything else is the library's. |
| `apps/ios/bindgen` | UniFFI's generator, which writes the Swift side of the bridge from the built library. |
| `apps/ios/target/bridge` | What `bin/ios-bridge` builds and the project takes in: `LithiumBridge.xcframework`, the generated Swift, `Icons.xcassets` and `Notices`. The icons are Lucide's, from the `gpui-kit-assets` crate at the version and checksum `apps/gui/Cargo.lock` pins, downloaded from crates.io and read without being built, since that crate builds only with GPUI. The thread marks Lithium draws itself are the desktop app's files in `apps/gui/src/parts/own`. |

```sh
bin/ios-bridge                     # build the bridge for iPhone and the simulator, write its Swift, gather notices
bin/check-ios                      # format, lint, build and test the bridge and the app, then run it against a daemon
bin/ios-simulator                  # print the id of Lithium's own simulated iPhone, made on first use
```

Run `bin/ios-bridge` before building the app in Xcode or with `xcodebuild`, and again after changing the bridge or the crates it is built from. The last step of `bin/check-ios` builds `lithiumd` from the checkout, starts it with a home, socket and port of its own and an empty environment, seeds it with `lithium-ios-fixture`, clears the simulator's Keychain, and runs `LithiumChecks` on Lithium's own simulated iPhone, ending the daemon by its process id. It builds for the iOS version the project names in `IPHONEOS_DEPLOYMENT_TARGET`. CI runs `bin/check-ios` in `.github/workflows/check-ios.yml` when the app or what it is built from changes.

The daemon's built-in `test` agent answers every message with one short reply. To a message that begins `Pretend to work`, it first goes through a step of each kind, a thought, its list of tasks, a command, a read and an edit, and answers with a table, code and a list. To one that begins `Pretend to keep working`, it runs a command that does not end until a message joins the turn, which it then answers, or the turn is stopped. Nothing is run or changed.

To run the app without Simulator's window, on Lithium's own simulated iPhone, after `bin/check-ios` or a build to the same folder:

```sh
device=$(bin/ios-simulator)
xcrun simctl boot "$device"
xcrun simctl install "$device" apps/ios/target/xcode/Build/Products/Debug-iphonesimulator/Lithium.app
xcrun simctl ui "$device" appearance dark          # or light
xcrun simctl launch "$device" null.lithium.ios
xcrun simctl io "$device" screenshot lithium.png
xcrun simctl shutdown "$device"
```

Give every `simctl` command a device id, never `booted`, which can name another project's simulator.

The app draws in the Panel look's tones from the client library, through the bridge, and keeps its own sizes in `apps/ios/Lithium/Look.swift`. It carries Inter, from `apps/gui/fonts/inter`, which the project takes in from there. The app's bundle holds `Notices/LICENSE.md`, `Notices/licenses/Rust` from `bin/crate-notices`, which says where UniFFI's source is, and `Notices/licenses/Inter`. Device signing is not set up yet.

The app's icon is `apps/ios/Lithium/Assets.xcassets/AppIcon.appiconset/Lithium.png`, built from the desktop app's master drawing, `apps/gui/macos/Lithium.svg`, with its tile filling the square. After changing the master, rebuild it on a Mac and commit it:

```sh
bin/ios-icon
```

### Measuring

```sh
bin/measure
```

`bin/measure` tests daemon storage write amplification and disk overhead on two workloads, then times diff rendering on 5,000 changed lines. It puts temporary files under `target/` and removes them afterwards.

### Following Codex

```sh
bin/codex-schema          # regenerate crates/daemon/src/codex/schema/schema.json from codex on PATH
bin/codex-schema --check  # fail if daemon protocol types drift from installed codex
```

After regenerating the schema, run the daemon tests and update `SCHEMA_OF` in `crates/daemon/src/codex/protocol.rs`. Record anonymized test fixtures with `cargo run -p lithiumd --example codex-record` in a scratch folder, scrub identifying paths and accounts, and note replacements in `crates/daemon/tests/fixtures/codex/lithium/SOURCES.md`.

### Updating prices

```sh
bin/prices
```

`bin/prices` refreshes `crates/daemon/src/usage/prices.json` from LiteLLM's public price list using `curl` and `jq`. Inspect the diff before committing.

### Releasing

Open ordinary pull requests against `dev`. Keep `main` for promotions from `dev` using a merge commit and emergency fixes from `fix/hotfix-*`, which merge back into `dev` with a merge commit.

Each release publishes a complete collection tagged `dev-YYYY-MM-DD.N` or `stable-YYYY-MM-DD.N` using the Pacific date and workflow run number. Unchanged archives carry forward byte for byte from the previous collection.

- **Versioning.** Source builds report `0.0.0`. For each package, compare its minor line in `workspace.metadata.release-lines` in [Cargo.toml](../Cargo.toml) with the latest Stable release. Keep the Stable line for fixes alone. Advance it once for the first feature or breaking change since Stable. Keep that line for all further Dev builds until the next Stable release. `bin/next-version` calculates each package's next Stable patch or Dev `-build.<number>` version.
- **Dev schedule.** [Release](../.github/workflows/release.yml) runs from `main` at 6 AM and 6 PM Pacific on the latest passing `dev` push, or on demand from **Actions > Release > Run workflow**.
- **Stable.** Merging `dev` into `main` triggers Release after Check passes whenever `AUTOMATIC_RELEASES` is `true`. Promote a commit that a Dev release already holds. The Dev channel takes only Dev releases, and none is planned while `dev` holds nothing that Stable lacks, so promoting a commit ahead of the last Dev release leaves that channel behind Stable until `dev` next changes.
- **Mac desktop app.** `const publishMacDesktop = true;` in [bin/next-version](../bin/next-version) puts `lithium-gui` for `macos-arm64` in every release's plan, and with it the package, its inventory row, both downloads and their line in the notes. Changing that one line to `false` keeps them out, from the first release planned after the change reaches `main`, whose tooling plans every release. A check plans the Mac app whatever the switch says, so a pull request's dry run and `bin/next-version check HEAD` build and check its files.

With the switch on, a release holds these for the Mac:

| File | What it is |
| --- | --- |
| `lithium-gui-<version>-macos-arm64.tar.gz` | The desktop app's package, with a `lithium-gui` row for `macos-arm64` in `components` |
| `lithium-desktop-macos-arm64.tar.gz` | `lithium-desktop-macos-arm64/Lithium.app`, the whole app, signed, notarized and stapled, which an installed app updates itself from |
| `lithium-desktop-macos-arm64.dmg` | The disk image for a person, signed, notarized and stapled, holding the same app |

Each has a `.sha256` beside it. Both downloads are made anew for every release, because the app's `Contents/Resources/components` is that release's record: the header of the release's `components` and its three `macos-arm64` rows, byte for byte. The first release with the switch on builds `lithium-gui` for every platform under a new version, as the release before it has no Mac archive to carry forward.

The `package` job on macOS builds the app with `bin/mac-app` from the three tested packages and checks it in `bin/release-files check`: the app's signature, its three programs, its record, and that opening it, as `install.sh app`, links the command and registers the daemon under a service name of the check's own, which it then removes. The `sign` job runs no program from the app. It writes the record again with `bin/release-files record files macos-arm64`, as signing changes the digests of the changed packages' archives, and `bin/archive` then signs, notarizes and staples the app and its disk image.

#### Setting up automatic releases

Restrict the GitHub `release` environment to `main`, export the Developer ID Application certificate as a password-protected `.p12`, and configure the environment secrets and repository variable:

```sh
base64 < identity.p12 | gh secret set DEVELOPER_ID_P12 --env release
gh secret set DEVELOPER_ID_PASSWORD --env release
gh secret set NOTARY_APPLE_ID --env release
gh secret set NOTARY_PASSWORD --env release
gh variable set AUTOMATIC_RELEASES --body true
```

#### Manual releases

Turn off `AUTOMATIC_RELEASES` before merging into `main`, then wait for Check to pass on the merge commit:

1. Start from a clean checkout of the checked merge commit and run `git fetch origin --tags`. Set `stable=$(gh release view --json tagName --jq .tagName)` and download its inventory with `gh release download "$stable" --pattern components --dir "$stable"`.
2. With Rust `1.100+` on `PATH`, run `export PLAN=$(bin/next-version stable HEAD "$stable")`. Export that same `PLAN` on every build machine, set `tag=$(jq -r .tag <<< "$PLAN")`, and create `files/$tag` on each.
3. Build from the same commit on `linux-x64`, `linux-arm64`, and `macos-arm64`, using Ubuntu 24.04 for Linux because a newer system's builds can need a newer glibc than the 2.35 step 4 allows. For each package in `.packages` matching that platform, copy the unchanged archive and `.sha256` from the previous release if `rows` is present; otherwise run `bin/package <name> <version>` or `bin/package-gui <version>`. Put all outputs in `files/$tag`.
4. Verify on each machine with `bin/release-files check files <platform>`, which also builds and tests `lithium-desktop-<platform>.tar.gz` on Linux, and on macOS once the plan holds the Mac desktop app. Collect the three `files/$tag` folders into one checkout as `files/linux-x64`, `files/linux-arm64`, and `files/macos-arm64`.
5. On macOS, unpack each newly built archive into an empty staging directory so it yields `<package>-<version>-macos-arm64/`. Set `LITHIUM_MAC_SIGN_IDENTITY` and `LITHIUM_MAC_NOTARY_PROFILE`, then run `bin/archive <unpacked-package-folder> files/signed` for each inner package folder. Verify signatures with `codesign --verify` and copy `files/signed` beside the three platform folders. Where the plan holds the Mac desktop app, then unpack `files/macos-arm64/lithium-desktop-macos-arm64.tar.gz` the same way, run `bin/release-files record files macos-arm64 > <unpacked-folder>/Lithium.app/Contents/Resources/components`, and run `bin/archive <unpacked-folder> files/signed`, which also makes the disk image. Check both with `spctl -a -vv <unpacked-folder>/Lithium.app` and `spctl -a -vv -t open --context context:primary-signature files/signed/lithium-desktop-macos-arm64.dmg`.
6. Run `bin/release-files assemble files > files/notes`, inspect `files/notes` and `files/$tag`, and confirm `$stable` is still the latest Stable release.
7. Publish via a verified draft:

```sh
gh release create "$tag" --draft --target "$(git rev-parse HEAD)" --title "Lithium $tag" --notes-file files/notes "files/$tag/"*
id=$(gh api 'repos/{owner}/{repo}/releases' | jq -er --arg tag "$tag" '.[] | select(.draft and .tag_name == $tag) | .id')
gh api "repos/{owner}/{repo}/releases/$id" | bin/release-files verify-draft files
gh release edit "$tag" --draft=false --latest
```
