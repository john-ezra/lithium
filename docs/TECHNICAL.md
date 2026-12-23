# Technical Documentation

The [README](../README.md) says what Lithium is, how to install it, and the basics of using it. This page is the reference behind it: every command-line form, file, setting, and key, how the service and pairing work, and how to build, check, and release Lithium.

Lithium is two programs. A daemon on each machine, `lithiumd`, owns that machine's agents, state, worktrees and terminals. The interface, `lithium`, connects to the local daemon. That daemon is your entry point to [the group](#pairing-machines). It opens direct links to other machines as you need them.

The daemon supports these agents. [Choose which providers to enable](#choosing-providers) on each machine.

- `claude` is Claude Code, reached through `claude -p` with streaming JSON.
- `codex` is OpenAI's Codex, reached through `codex app-server`.
- `antigravity` is Antigravity, reached through `agy acp`.
- `test` is a built-in agent that answers every message with the same text. It exists to check Lithium and uses no account.

In the terminal interface, `Ctrl+P` opens search and `Ctrl+X` shows the available shortcuts after a brief pause. A space between keys means to release the first combination before pressing the next key. Press `F1` in either app for the [full list of keys](#keys).

The [privacy policy](../PRIVACY.md) explains what Lithium saves, what deletion removes and who receives your data.

## Installing

The [terminal installer](../README.md#installing) runs on Linux (x86-64 and ARM64) and macOS (Apple silicon). The [desktop download](#the-desktop-download) runs on Linux with glibc 2.35 or newer. Neither needs a compiler, JavaScript runtime or package manager. The [Windows build](#windows) is experimental and separate.

The daemon (`lithiumd`), terminal interface (`lithium`) and [experimental desktop app](#the-desktop-app) (`lithium-gui`) each have their own version. Both installers use the same packages, so a machine with both apps has one daemon and one set of updates.

Open the desktop app or run `lithium` in a terminal. Both apps connect to the same local daemon. If it is absent, the first app to open starts it in the background, even when you open a thread on another machine. On Linux and macOS, an enabled [login service](#running-as-a-service) starts with its saved settings. Otherwise the app starts the `lithiumd` beside it. Closing the apps leaves your work running. Opening an app leaves your startup preference unchanged.

### What each machine needs

A controller needs the local daemon and an interface. It can use the agents, repositories and pull requests on other machines without installing their tools locally.

You can add agents after installing Lithium. Install and sign in to the [agents you use](../README.md#installing) on the machine that runs them. Lithium runs Claude Code (`claude`), Codex (`codex`) and Antigravity (`agy`) directly.

For Claude Code, use the [native installer](https://code.claude.com/docs/en/setup). You don’t need Node.js, npm or the Claude Agent SDK.

Each machine with a repository checkout needs `git`. On a Mac, Git comes with Apple's command line developer tools. The first time Lithium needs Git on a Mac without them, macOS offers to install them, and `xcode-select --install` makes that offer again. For GitHub pull requests and checks, sign in to `gh` on the machine running the thread. [Linear](#linear) uses its own connection and needs no CLI.

The daemon looks for these programs on its `PATH`. You can add a program to a directory already on that path without restarting Lithium. If you add a directory to `PATH`, finish any running work before restarting the daemon. On Linux and macOS, a daemon started by the app or a [login service](#running-as-a-service) reads your login shell's `PATH` at startup.

### Choosing providers

All providers start off on a new machine. The first time you open either app, choose **Start working on this machine**, [**Form a group with another machine**](#pairing-machines) or [**Join an existing group**](#pairing-machines). Neither group path needs a local agent. A machine already configured as a controller goes straight to its home screen, where Enter starts pairing.

To work here, click an installed agent or highlight it and press Enter. This enables just that provider on this machine. **Add project** suggests the folder you started in. Press Enter to add the folder, browse for another one, or press Esc to start without a project. A worker can only take tasks from another machine, so after you enable an agent it offers to connect.

When you form a group, Lithium offers to enable an agent on the computer hosting projects if needed. On an empty computer, add a folder there or start without a project. Joining an existing group opens its projects and conversations, even if you joined through a worker or controller. Existing conversations keep their permissions.

Both project choices open **Permissions** with **Supervised** highlighted. This asks before commands and file changes. The mode you confirm applies to this conversation and becomes the default for new conversations on the named computer. A project can have its own default. If you dismiss the dialog, the first attempt to send brings it back and keeps your draft. Confirm the mode, then send the message.

![Permissions on the paired computer named studio, with Supervised highlighted](FIRST-PERMISSIONS.png)

Later, use `Ctrl+X Shift+K` to choose a project, `Ctrl+X y` or `/permissions` to change permissions in the current conversation, or **Settings > Threads > Permissions** to change the default.

Close either app partway through setup and the next app you open on this computer resumes where you left off. Lithium keeps the unfinished step in `interface.json` until the computer running the agent accepts your permission choice. If it cannot save the choice, fix the reported problem and choose again.

To look around first, choose **Skip for now** in the agent picker or press Esc on the welcome screen. The welcome screen stays dismissed. Lithium still asks you to choose permissions before your first message in a new conversation. A new installation that never shows the welcome screen, such as the terminal app opened with `--agent` or a machine paired from the command line first, asks the same way.

In a new thread with no available provider, press `Ctrl+X m` or try to send a message to bring back the picker. After enabling a provider, review the draft and press Enter to send it. To enable providers on a linked machine, select it in **Settings > Machines** and press `E`. To switch providers on or off later, press `Ctrl+X ,`, open **Providers**, choose the machine that runs the provider, then press Enter on the provider. With providers enabled, `Ctrl+X m` chooses an agent and model.

![Provider settings for this machine, with Codex and Claude enabled and Antigravity missing](PROVIDERS.svg)

**Installed** in the picker and **Detected** in Settings mean the daemon found the required executables on its `PATH`. It checks again every ten seconds on machines that can run agents. Detection starts no provider and checks no credentials. Install a missing program and sign in using the provider’s own CLI. Change subscriptions there, too. The switch applies to the harness on that machine across all projects and launch presets.

After changing accounts or subscriptions in a provider’s CLI, open **Settings > Providers**, select the machine that runs it and choose **Refresh providers**. Lithium checks the programs on that machine’s current daemon `PATH` and asks enabled, detected providers for models and usage limits. Connected interfaces receive the results as they arrive. A missing reading is marked unavailable. Refresh leaves provider switches and running conversations alone.

Turning a provider off stops new work, delegation, model discovery and usage polling for it. A turn already running can finish. History stays readable and queued messages wait until the provider is available again. Check your schedules and **Text generation model** before switching off a provider they use. Lithium won’t send their work to a different provider.

Open **Settings > Providers** and look for **Text generation model** under the machine running the thread. This choice is independent of the thread's agent. It defaults to Codex and only works with an enabled provider. For example, if you enable both Codex and Claude Code, Codex can receive your first message and attached images to name a Claude Code thread or a new worktree branch. The title request also includes the project name. Regenerating a title can send later messages and images. For commit messages and pull request descriptions, the model can receive repository instructions, branch names, commits, patches and excerpts from the thread.

Agents can use Lithium's tools to read threads in other projects and [on other machines](#where-agents-may-work). Their providers can receive the results. A folder alone doesn't limit what an agent can read.

Fast mode uses up your limits sooner, so a thread an agent starts runs at its provider’s standard speed, even when the agent’s own thread is in fast mode or the provider’s saved settings ask for it. To let agents start others in fast mode, open **Settings > Threads** on the machine they run on and turn on **Fast mode for subagents**. Subagents that Claude and Codex start inside their own programs follow those programs’ rules.

Under **Launch options** you can name a preset and give Claude or Codex launch arguments. Presets share the CLI’s sign-in. Keep credentials out of the arguments, which are visible to linked interfaces.

Set any environment variables your provider needs outside Lithium. To resume a session, sign in through the provider’s CLI and use the same configuration directory. You can still read the conversation in Lithium if the provider cannot resume it.

### The desktop download

Download the [Stable Linux installer](../README.md#linux-desktop-app-experimental) for your processor, or use the desktop link on a [dated Dev release](https://github.com/john-ezra/lithium/releases). Extract the whole archive in your file manager and open **Install Lithium** in the extracted folder. Keep the hidden `.install` folder beside it until setup finishes.

![The Dev desktop download offers to start the server at login and installs the desktop app](INSTALL-DESKTOP.png)

On a new machine, choose whether the server starts at login and click **Install and open**. The download includes both programs, so a fresh install works offline. Setup adds Lithium to the app launcher and leaves your shell's startup files alone. You can delete the extracted folder afterwards. Open the installer again to restore a missing launcher entry.

If Lithium is already installed, use a download for the channel in **Settings > Updates**. Setup keeps your running server and startup preference. If [mise holds Lithium](#packages-held-by-mise), it downloads the app from the same release, which requires a connection. For an [older combined package](#from-the-older-combined-package), complete the one-time migration in the terminal first.

### The install script

Run the [terminal command](../README.md#terminal-on-linux-and-macos) to install the terminal interface and daemon. The script reads keys from your terminal even when piped to `sh`. A fresh installation defaults to Stable. The command from a dated Dev release selects that release.

![The terminal installer showing startup at login and the file that would change to put Lithium on PATH](INSTALL-TERMINAL.png)

Review the settings on one screen. Move with the arrow keys and press Space to turn a choice on or off. Enter installs. Escape or Q cancels. If the server starts at login, it starts now too, without opening a window. Otherwise, opening either app starts it.

For unattended installs, end the command with `| sh -s --` followed by the options. For example, `| sh -s -- --dev --headless --no-service` installs only the Dev daemon and leaves startup off.

| Option | What it does |
| --- | --- |
| `--stable` or `--dev` | Choose a release channel. A fresh installation defaults to Stable. Use Settings to change an existing machine's channel. Where [mise holds the packages](#changing-channel), these options change it too. |
| `--headless` | Install just the daemon on a new machine. |
| `--tui` | Add the terminal interface. This is the default for a regular install. |
| `--service` or `--no-service` | Start the background server now and at login (recommended and selected by default) or leave automatic startup off. Neither interface opens. |
| `--path` or `--no-path` | Add the command directory to your `PATH` by appending one line to your shell's startup file, or leave that file alone. Without either, an unattended install leaves it alone. Neither has any effect where mise holds the programs. See [the command directory and `PATH`](#the-command-directory-and-path). |
| `--mise` or `--no-mise` | Have [mise hold the programs](#packages-held-by-mise), or the installer's own folders. With neither, a machine keeps the owner it has and a new machine gets the installer's own folders. Naming the owner a machine does not have [moves the installation](#moving-between-owners). |
| `--migrate` | Agree, where there is no terminal to ask at, to [a move between owners](#moving-between-owners) or to the one-time move of [an older combined installation](#from-the-older-combined-package). |

With arguments or without a terminal, the script uses the defaults for omitted options. Run the command again to add the terminal interface to a desktop or daemon-only machine, or to add the command directory to your `PATH`. To add the desktop app, use the [desktop download](#the-desktop-download). Both installers keep existing apps, your startup preference and the running daemon. If an app needs a newer daemon, update the installed packages together first. On a daemon-only machine with startup off, run `lithiumd` in the foreground or enable the [login service](#running-as-a-service).

The script uses `sh`, `awk`, `curl`, `tar`, `gzip`, and `sha256sum` or `shasum`. The confirmation screen also uses `stty` and `dd`. The installer checks each download against the SHA-256 in the release's `components` file. It stages the whole selection and compares each program's `--package-info` with the release before switching one link. A failed download or incompatible selection leaves the previous installation in use.

```
~/.lithium/versions/
  set-<id>/            one verified combination of packages
    components         the release and the packages installed here
    in-use             locked by each program while it runs from this set
    install.sh         the installer for future updates
    bin/               the selected programs
  current              a link to the set in use
~/.local/bin/
  lithiumd             always installed, linked through current
  lithium              with the terminal interface
  lithium-gui          with the desktop app
```

The installer leaves existing unrelated commands alone. Set overrides on the `sh` side of the pipe.

| Variable | What it sets |
| --- | --- |
| `LITHIUM_HOME` | Lithium's home, normally `~/.lithium`. |
| `LITHIUM_INSTALL_BIN_DIR` | The directory for command links, normally `~/.local/bin`. |
| `LITHIUM_RELEASE_TAG` | An exact dated release such as `stable-2026-12-21.1`. The tag selects the channel. Any channel flag must match it. |
| `LITHIUM_RELEASE_BASE_URL` | A different download directory containing `<tag>/components` and the archives. Set `LITHIUM_RELEASE_TAG` as well for a local install. |

### The command directory and `PATH`

A terminal finds `lithium` only when the command directory is on your `PATH`, and no installer can change the `PATH` of the terminal it runs in. When the directory is missing, the terminal installer offers **Add ~/.local/bin to your PATH**, selected by default. `--path` asks for the same in an unattended install.

The installer then appends one line to the startup file of the shell your account logs in with, under the comment `# Added by the Lithium installer`:

| Shell | File | Line |
| --- | --- | --- |
| zsh | `~/.zshrc`, or `.zshrc` in `ZDOTDIR` where that is set | `export PATH="$PATH:$HOME/.local/bin"` |
| bash on Linux | `~/.bashrc` | `export PATH="$PATH:$HOME/.local/bin"` |
| fish | `~/.config/fish/config.fish`, or under `XDG_CONFIG_HOME` where that is set | `fish_add_path --append --path $HOME/.local/bin` |

The directory goes last on `PATH`, so it comes ahead of no command you already have. The installer reads the file only to see whether that exact line is already there, never adds it twice, and changes nothing else in it. Open a new terminal afterwards.

With the option off, and in an unattended install without `--path`, no shell file changes. The installer ends with the command that appends the same line, for you to run. For another shell, or bash on macOS, which reads only the first of several startup files, add the directory in its startup file yourself. If the file cannot be written, the installation still succeeds and the installer shows the line to add. Where [mise holds the programs](#packages-held-by-mise) it puts the commands on `PATH` itself and the option does not appear.

Uninstalling Lithium leaves the line in place. `~/.local/bin` is a folder other programs install into, and one installed later may rely on its being on `PATH`. Delete the line and its comment yourself if nothing else needs it.

### Packages held by mise

[mise](https://mise.jdx.dev) can hold Lithium's programs in place of the installer's own folders. Add `--mise` to the terminal command, as in `| sh -s -- --mise --dev`. To start with just the daemon and desktop app under mise, run the command with `--mise --headless`, then open the [desktop download](#the-desktop-download). The installer leaves mise itself to you. If `--mise` cannot find it on `PATH`, installation stops before anything changes.

Each package is a mise tool of its own, named for its program. All three come from the same repository, and each takes its own archive from a release. This is everything the installer writes, into your own global configuration, normally `~/.config/mise/config.toml`:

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

Stable has `version_prefix = "stable-"` and `prerelease = false`. Only the tools you selected are declared, each with its alias. The installer writes each line with mise's own commands, `mise tool-alias set` and `mise config set --global`, and never edits the file itself, so your other tools, aliases, settings and comments stay as they are, as do the other entries of `versions_host_exclude`. Writing the same lines again changes nothing. That setting keeps this repository's name from mise's version service, `mise-versions.jdx.dev`, when you run mise yourself.

The installer then has mise install each selected package from the release it resolved, the channel's newest or the one `LITHIUM_RELEASE_TAG` names, with `mise install <tool>@<date>`, the daemon last. The declaration says `latest`, so the next update moves forward from there. It confirms that each tool's program is the package the release lists, then adds the launcher entry and the login service as for its own folders, each naming the program through its tool's `latest` link so that both follow updates. If any step of a first install fails, the installer has mise remove what it declared and installed, so no half-declared tool stays behind. mise puts the commands on your `PATH` through its shims or its shell activation, and the installer says so where it finds neither.

Use the terminal command to add the terminal interface and the desktop download to add the desktop app. Both installers keep the current owner. If both owners hold an installation, the installers use their own folders by default. Naming the other owner [moves the installation](#moving-between-owners).

mise knows each release by its date, the tag without the channel, and unpacks each package it installs into a folder of that name:

```
<mise's data>/installs/
  lithiumd/
    2026-12-21.1/      one release's daemon: bin/lithiumd, install.sh
    latest             mise's link to the highest date installed
  lithium/             the terminal interface, laid out the same way
  lithium-gui/         the desktop app
```

Lithium records nothing about who installed it. A program that finds itself inside the tool named for it, beside that tool's `latest` link, belongs to this arrangement, and each program's own `--package-info` says which package and version a folder holds. What a tool's `latest` leads to is the package in use: the login service and the launcher start programs through it, and an interface that finds no daemon beside itself starts the one in the daemon's tool through that link. The packages can sit at different releases. The older arrangement, with one mise tool holding the combined package, works as before.

#### Setting up another machine from the configuration

The lines above are all mise needs. On a machine that has them in its mise configuration, `mise install` installs every declared tool at its channel's newest release. Then run `lithiumd service install` for the login service and, with the desktop app, `lithium-gui launcher install` for its launcher entry.

#### What Lithium asks of mise

- **Showing versions** reads the links and asks each program for its `--package-info`. For the channel, the `install.sh` that came with the daemon asks mise for one line of your configuration, offline.
- **Checking** does not run mise. The `install.sh` that came with the daemon decides what a release changes, by the same rules as for its own installation. Lithium names each installed package to it with its version and the release it came from.
- **Installing** runs `mise install <tool>@<date>` once for each package the confirmed update changes, the daemon last. A package that does not change is not named, so an interface update leaves the daemon running. Lithium then confirms that each `latest` leads to what you confirmed before it restarts anything.
- **Cleaning up**, when the daemon starts or an interface opens, runs `mise ls --prunable` and then `mise prune` for Lithium's tools alone. mise removes the versions that its configuration does not select, and keeps one that a running program was started from, so a daemon awaiting its restart keeps its files. mise decides what is selected from its configuration, so Lithium first reads mise's list of what it would remove and removes nothing where that list names a version that `latest` leads to, as it would where the configuration no longer declares a tool or pins an older version. No other tool's versions are touched.
- **Choosing a channel** in Settings has the `install.sh` that came with the daemon declare Lithium's tools on it, as [changing channel](#changing-channel) describes.
- **Uninstalling** has the `install.sh` that came with the daemon take back what it declared, as [uninstalling](#uninstalling) describes.

Lithium and the installer run mise from your home directory, so that it reads your own configuration and no project's. The running programs never write mise's configuration themselves. Only the install script does: when you install, when you uninstall, and when you choose a channel in Settings, where the daemon runs it for that alone.

Checking contacts GitHub as it does for the install script: `github.com` for the `components` file of the newest release and of each release an installed package came from, and on Dev `api.github.com` first for the list of releases. Installing has mise ask `api.github.com` for the release and its attestations and download the archive from GitHub. By default mise would first send the repository's name to its own version service, so Lithium and the installer turn that service off for each install they ask for, with `MISE_USE_VERSIONS_HOST=false`. Every other run of mise, to read or write the configuration, to remove a tool or to clean up, is offline. Your own `mise install` and `mise upgrade` follow your mise settings, with the `versions_host_exclude` line above.

mise may also ask its own project, `mise.jdx.dev`, whether a newer mise is out, and tell you when one is. That request is mise's own and names nothing of Lithium's. Lithium and the installer ask mise to leave it out of each run they make, with `MISE_DISABLE_UPDATE_WARNING=1`, and change no setting of yours, so your own runs of mise may still make it.

#### Changing channel

The channel a machine follows is the one your mise configuration declares its tools on: the `version_prefix` of `lithiumd`, `stable-` or `dev-`. **Settings > Updates** shows it and changes it, for one machine or for all reachable ones, as it does for an installation in the installer's own folders. The daemon then has the `install.sh` that came with it declare each of Lithium's tools on the chosen channel. That rewrites the `version_prefix` and `prerelease` lines of `lithiumd`, `lithium` and `lithium-gui`, where your configuration declares them, and nothing else in the file. Running the install command with `--mise` and `--stable` or `--dev` declares the same. Neither changes an installed package.

Each package then stays until the chosen channel has a release that comes after it, in two ways. It must be an update by the rules of [upgrading](#upgrading), a newer version that includes the installed work, so returning to Stable waits for a build that includes the installed Dev work. The release must also be later by date, because both channels share mise's dates and `latest` leads to the highest one installed. Checking for updates offers such a release for each package on its own, so for a while the daemon and an interface can be builds of different channels.

A machine follows what its configuration declares, whoever changed it, so a mise configuration shared between machines carries the channel to each of them. If declaring stops part-way, the machine still reads as the channel it was on, because the daemon's tool is declared last. Choose the channel again to finish.

### Moving between owners

Either the installer's own folders or mise hold an installation. Run the install command with `--mise` on a machine the installer's folders hold, or with `--no-mise` on a machine mise holds, and the installer moves it to the owner you named.

A move keeps the programs you have on the channel the machine follows, and takes none of them back to an older version. Your conversations, projects, settings and pairings are not touched. The steps come in this order:

1. The installer asks the installed copy what removing it would take away and end, with `lithiumd uninstall --keep-service --dry-run`, and resolves the release to install from. It stops here where that release holds a package older than the one installed, and where the command asks for a channel other than the one the machine follows. That channel is the one chosen in **Settings > Updates**, which can differ from the builds installed, so the installer says to choose the channel there first.
2. It shows what the copy said, with the turns and terminals that stopping the daemon ends, and asks. Nothing changes unless you answer yes. Without a terminal it stops unless the command has `--migrate`, so that a setup command that always names an owner never moves a machine and ends its work by surprise.
3. The new owner installs the programs as it does on a new machine. If that fails, the installer takes back what the new owner was given, and the installation is as it was.
4. The earlier copy removes itself with `lithiumd uninstall --keep-service --yes`. It stops its daemon, removes its command links, launcher entry and programs, and leaves the login service's file.
5. Where a login service's file is there, the new daemon takes it over with [`lithiumd service install --keep-settings`](#running-as-a-service). The service keeps the settings its file has and starts at login or not as it did. Where it does, the daemon starts again from the new copy, and where there was no service there is still none. The desktop app's launcher entry is written again for the new copy.

Afterwards one owner holds every program and nothing of them is left with the other: no folder of versions and no command links, or no mise tool, alias or line in mise's configuration. At most one daemon runs, from the new copy. Where the login service does not start it, opening an interface does.

If the earlier copy cannot remove itself, or the service cannot be taken over, the installer says what holds what and which command finishes the move, and stops. Running the same install command again finishes it too. A login service whose program has gone is taken over by any later run of the installer, which is also how an installation made after `lithiumd uninstall --keep-service` gets its service back.

A copy from before `lithiumd uninstall --keep-service` cannot hand itself over. The installer says so and changes nothing. Update that copy first, then run the command again.

#### From the older combined package

Releases before the dated ones put every program in one package, installed by the old script or as one mise tool, `github:john-ezra/lithium`. Use the install command in the [dated release](https://github.com/john-ezra/lithium/releases) for your channel. Such a copy cannot say what its ending would end and cannot be asked to stop, so the installer moves it once to separate packages and does not stop its daemon. Conversations, worktrees, linked machines and preferences need no migration: keep the same user account and `LITHIUM_HOME`.

Finish active turns and terminal work first, and close the interfaces. The terminal installer recognizes the old installation and asks before moving anything. Without a terminal, add `--migrate` to the command, as in `sh -s -- --migrate --dev --tui`. The installer checks the path to `lithiumd`, the login service and, if the old tool's folder exists, the program mise selects.

- **From the old script's installation.** The installer puts the separate packages in the same folders and keeps the interfaces and the login service you have. The running daemon keeps its version: run `lithiumd service restart` when ready, or quit the old daemon when it is idle and open an interface. To have mise hold the programs, run the command again with `--mise` afterwards, as `--mise` on a combined installation stops and says so.
- **From the mise tool, staying with mise.** This is what happens with no owner option. The installer declares and installs the separate tools, then takes the combined tool's line out of mise's global configuration with `mise unuse`, so that its commands do not compete with the new ones. It leaves that tool's files, which a daemon may still be running from. A login service that starts the combined tool is taken over with `lithiumd service install --keep-settings`, which restarts the daemon where the service starts at login. Where the service's file cannot be read back, the installer says so and gives the command that writes it anew. It ends by saying how many versions are left, how much space they take and the command that removes them, `mise uninstall --all github:john-ezra/lithium`.
- **From the mise tool to the installer's folders**, with `--no-mise`. The installer puts the separate packages in its own folders and leaves everything of mise's as it is. Check each new command by its full path, such as `~/.local/bin/lithiumd --version`. Run `~/.local/bin/lithiumd service install --keep-settings` to have a login service start the new copy with the settings it has. Then take the combined tool's line out of mise's configuration, open a new shell and confirm the new path with `command -v lithiumd`.

Afterwards, check that the interface opens your threads, that your other machines still connect and that startup at login is as you left it.

#### Versions the combined tool left with mise

A machine that has moved off the combined tool still has its versions in mise's data, under `installs/github-john-ezra-lithium`. When the installer runs with mise as the owner, it looks for such versions that mise's configuration does not select and that neither `lithiumd` on your `PATH` nor the login service leads into. It says how many there are and how much space they take, and asks whether to remove them. The default is no. Without a terminal it prints the command instead, `mise uninstall --all github:john-ezra/lithium`. Nothing else of mise's is touched.

### Windows

Windows (x86-64) is experimental. It is tested on Windows 11 and may lag behind Linux and macOS. No release carries its archive yet, so `install.ps1` finds nothing to download: until one does, [build the archive](#building) on Windows and unpack it where you want Lithium.

`install.ps1` needs PowerShell 5.1 or later and Windows' own `tar`. It downloads and checks the archive as `install.sh` does, and unpacks it into the same home:

```
~\.lithium\versions\
  <version>\          each version, in a folder of its own
  current             a junction to the version in use
```

A junction stands in for the link because a link to a folder needs an administrator. The script adds `current\bin` to your user `PATH`, keeping its other entries as written, and to the `PATH` of the PowerShell that ran it. Other terminals see it once opened again. It accepts `LITHIUM_HOME` and `LITHIUM_RELEASE_BASE_URL`. Windows still uses `LITHIUM_VERSION` to select a build. Lithium refuses a `LITHIUM_HOME` outside your profile, as it sets no file's access on Windows and the home would keep whatever its folder gives.

For an unattended first install, run it as a script block with `--service` or `--no-service`:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1))) --service
```

Known gaps:

- Stopping, restarting and updating the service kill the daemon and its processes rather than stop them in order. A group of processes is killed with no time to end, and a child can escape its job in the moment before it is put in it.
- An update can report a failed restart or remove the previous version before the new daemon is running. Check the running version after updating.
- Turning startup at login on in Settings requires a registered task. Use `lithiumd service install` for the first setup.
- A terminal's ConPTY blocks on writes, and its output is polled.
- Paths do not cross systems. A Linux interface misreads a Windows thread's links, and a drive letter such as `C:` is read as a link's scheme.
- Windows cannot keep a local [agent configuration](#agent-configuration) library. It can manage sharing between Linux and macOS machines and relay their updates as a hub.
- Windows checkouts cannot share private project files or save project secrets.
- The Windows CI job runs Clippy and the tests, then installs an unoptimized archive with `install.ps1` to start and uninstall the service. It skips the reach check.
- Neither `lithium uninstall` nor `lithiumd uninstall` works on Windows. Run `lithiumd service uninstall`, then delete the `versions` folder in Lithium's home.
- A task installed from an elevated shell outlives `lithiumd service uninstall`: its daemon stops, but the task, run with least privilege, is refused deleting itself. Delete it with `schtasks /Delete /TN lithiumd`.
- Signed-in providers and pairing a Windows machine are untried.
- The service sees no tool that only a PowerShell profile puts on `PATH`.
- After an update, the old interface waits on the new one.
- `install.ps1` replaces `current` in two steps, so for a moment there is none.

### Upgrading

Open **Settings > Updates** to see each machine’s channel and update status. Select a machine to see the installed versions of its daemon and interfaces, check for updates or choose **Stable** or **Dev**. When a restart is pending, the running daemon version appears alongside the installed version. To change the channel across the group, choose **Set group channel**, review the machines and select the channel to apply to all reachable machines. The page reads each machine again whenever you open it or choose **Refresh**. Any member can manage a directly reachable member when both have each other switched on. Switched-off, offline and older machines show why they were skipped. Stable (the default) follows releases from `main`. Dev follows GitHub prereleases from `dev`. Changing the setting leaves the installed programs and running daemon alone. For a machine whose [packages mise holds](#packages-held-by-mise), the choice is kept in mise's configuration, as [changing channel](#changing-channel) describes.

**Check group on startup** is off by default. Turn it on in **Settings > Updates** to check the group once in the background whenever you open the terminal interface or the desktop app on this machine. The choice stays on this machine. Reopening after an update skips the check.

When updates are available, click the notice or press `Ctrl+X Shift+U` to review the results. Checking never downloads a release or restarts a service.

Both the startup check and **Check for updates** ask each machine to check its own channel on GitHub. The installer reads public release information and the list of packages, versions and protocols. It considers only the packages installed on that machine. A new release date alone changes nothing, and a headless machine sees no interface updates. The installer keeps a newer installed package when you switch channels. Returning to Stable waits for a build that includes the installed Dev work.

Machines with unknown availability check in the background. Offline machines are skipped unless their daemon answers on another protocol. Choose **Retry** to reach one directly, even if its thread connection is down. Inside a machine, **Check for updates** asks just that one.

Choose **Update** for one machine or **Update all** as soon as any machine in the group has an update. The confirmation lists the ready machines and those it will skip, with why, such as a machine still checking. Select **Install** and press Enter. A machine that answers after the confirmation opens can be updated separately. If this interface restarts, the new one names the machines that were not updated. Remote machines update in parallel. This machine goes last. Keep the interface open until the results appear. Retry a failed machine by checking it again. A machine running a build from before remote updates needs one local upgrade first. Updates work across different thread protocols once both machines support them.

The confirmation names each changing package and its new version. Lithium checks that the proposed packages speak matching protocols before installing them. When a protocol change affects conversations with linked machines, the confirmation names the machines that may need matching updates. If a required package is missing or the confirmed selection changes, the working installation stays in place.

An interface update reopens only the updated interface. The daemon, active turns and terminal processes keep running. A daemon update requires a restart, which ends running turns and processes in thread terminals. The confirmation lists affected work. If new work starts before the restart, check again to review it. Settings can restart daemons launched by either app or by the login service, including on a machine with only the daemon installed.

Where the terminal interface is installed, `lithium update` checks the same channel and applies the same selection rules. The command asks before installing multiple packages together or restarting the daemon. With no interactive terminal, give `--yes` to approve those changes. If you started the daemon manually, finish your work and stop it before a daemon update, then run `lithiumd` again. If a restart is still pending, the next check offers it again.

Each program keeps the set it started from for as long as it runs, so an interface update leaves a running daemon's files in place. When the daemon starts or an interface opens, Lithium removes the earlier sets that no program keeps, or has mise remove the earlier versions of [the packages it holds](#packages-held-by-mise). A set from an older installer has no `in-use` file and stays until the daemon next starts from the current set, as does a combined installation's folder left beside the sets that replaced it. A combined installation removes its earlier versions once no daemon runs an older one.

Different releases can work together. Each connection announces its optional capabilities. An absent capability means to use the earlier behavior or offer an update if the feature requires it. Only an incompatible change raises the protocol number. A mismatch stops conversations on the affected machine until it is updated. The local management connection has its own version. Even when those versions differ, peers that both advertise `release_v1` can check the running version, check for an update and install a confirmed update. Where they differ, the page says which machine is behind and names the key that opens **Settings > Updates** and checks every machine, `Ctrl+X Shift+U`. Nothing is sent meanwhile, and what you type stays in the box. Dev builds can change the protocol more than once before the next stable release.

A machine with an older combined installation can report a single version. If the machine controlling an update cannot confirm the individual packages, update that machine first.

#### Reopening after an update

Each open copy of an updated interface replaces itself with the installed version, including after an update requested from another machine or by `lithium update` in another terminal. It waits until an open dialog or a question in the projects list is closed, and until an answer you have begun to an agent's question is sent, so nothing half typed there is lost. **Reopen Lithium** in **Settings > Updates** does the same by hand when a different version of this interface is installed.

The new interface takes over the same process and terminal, on the same thread or new thread. It has every unsent message with its attachments and comments, an edit of a waiting message, each new thread not yet started, and the model chosen for a next message. A message the old interface sent and the daemon had not shown it took is sent again under the same ID, so the daemon takes it once. The page says the new version and names each machine whose update failed. Where the thread cannot be opened, as while its machine is still on the older version, the interface opens on a new thread, says why, and the message waits for the thread to open.

All of this passes through one file, `userdata/left-<process id>.json`, which only you can read. The new interface removes it once it has read it. If the new program does not start, the file stays, and the error names the command that brings everything back: `lithium --resume <file>`, or `lithium-gui --resume <file>` for the desktop app. Before it ends, the interface runs the installed program with `--help`, which every version answers, and where that fails, stays open with everything and says why, since an app opened from the launcher has nowhere to show an error once it has ended, and a terminal would show only the loader's. Quitting Lithium writes no such file and discards what was not sent. Scroll positions are not carried.

### Uninstalling

`lithium uninstall` runs `lithiumd uninstall` from the same installation with all the options you give it. On a machine without the terminal interface, use `lithiumd uninstall` directly. To preview the changes and see what work would end, add `--dry-run` to either command.

By default the command lists what it will remove and waits for you to answer yes.

- the login service
- the command links `lithiumd`, `lithium` and `lithium-gui`
- the desktop launcher entry
- the installed programs in `~/.lithium/versions`, with any unfinished install beside them
- this machine from its [group](#pairing-machines), for every machine in it

Leaving the group goes through its hub. If the hub does not answer, the uninstall still finishes and names the machine to remove from another member later. After reinstalling, pair this machine again to rejoin. If this machine is the hub, the command warns you first. Cancel and [transfer the hub](#moving-or-replacing-the-hub) to keep the group. If you go ahead, the other machines can still work together but need a replacement group to change their settings or members. Changing the installer or removing one interface keeps this machine in its group.

After removing the programs, Lithium offers to clean up this machine’s data. Press Enter to keep it. Reinstalling then opens the same threads. A line the installer added to your shell's startup file for [the command directory](#the-command-directory-and-path) stays in place.

The cleanup shows how much space the data takes in Lithium’s home, normally `~/.lithium`. Confirming deletion removes `userdata/`, including conversations, attachments, settings, scheduled prompts, usage history and pairing keys. On macOS it also removes the log for the login service it uninstalled. Other machines and project folders elsewhere stay as they are.

If there is an agent library or work to review, Lithium asks for your choices before a final confirmation. Use the arrow keys to choose, Space to toggle a checkbox, Enter to continue and Escape to go back. You can quit with Q to keep the data. The programs have already been removed.

- For an agent library inside Lithium’s home, the default is to export skills, global instructions and supporting documents. Find the **Lithium-Config** folder in your home directory. An existing folder stays untouched and the new copy gets the first available name, starting with `Lithium-Config-2`. Lithium checks the copy before removing any originals. By default it updates links it still owns so your agents use the exported copy. You can turn off those updates, keep the original library in place or choose to delete it permanently. Links to removed files stop working. Libraries elsewhere are left alone.
- Scratch folders can hold whole projects. Git worktrees can hold uncommitted changes. Select only the folders you want to delete. All start unchecked, including empty scratch folders. Removing a linked worktree through Git leaves its branch in the repository. Deleting a folder containing its own Git repository also deletes its local branches and history. Unrecognized files and folders outside `userdata/` stay in place.
- Review what will be deleted, exported and kept. A second copy on the same disk takes space, so the estimated space recovered excludes exported files. Press Enter without typing `y` to cancel the cleanup.

For scripts, `lithium uninstall --yes` keeps all local data. Use `lithium uninstall --purge --dry-run` to preview private data removal and `lithium uninstall --purge --yes` to perform it. The purge deletes `userdata/` and the macOS log of the service it removes. It leaves agent configuration, skills, their links, scratch projects and worktrees in place. Without `--yes`, `--purge` asks before removing the programs and again before deleting private data. Use the ordinary interactive uninstall to export the library or choose work folders for deletion.

When a daemon is running from the installation, the command first names the active turns and terminals that stopping it ends, as an update's restart does. On yes it stops that daemon, whether the login service, an interface or you started it, and only then removes anything. If new work starts while you decide, the daemon keeps running and nothing is removed. Run the command from a terminal of your own. In a thread's terminal or through an agent it ends with the daemon, having removed nothing. Run it again to finish.

Use `--tui` or `--desktop` with either command to remove one interface. The daemon, its work and the other interface stay as they are, and the command needs no network. An open copy of the removed interface runs until you close it. Its files go with the earlier set, which Lithium removes as it does [after an update](#upgrading).

| Option | What it does |
| --- | --- |
| `--tui` | Remove only the terminal interface. |
| `--desktop` | Remove only the desktop app and its launcher entry. |
| `--dry-run` | Show what would be removed and what work would end. Nothing changes. |
| `--purge` | Include private data and the macOS service log in a full uninstall. Keeps the agent library and work. |
| `--yes` | Skip confirmation. Keeps local data unless combined with `--purge`. Required without a terminal. |
| `--keep-service` | Stop the login service and keep its file, for another installation to take over with `lithiumd service install --keep-settings`. |

The command removes only what leads into the installation it was run from: a service or launcher entry that starts its programs, and command links that point into its folders. It looks for links where it was started from, in `~/.local/bin`, in `LITHIUM_INSTALL_BIN_DIR` and on your `PATH`. What belongs to another installation stays, a running daemon included, and the command says so, even where both use the same home.

Where [mise holds the packages](#packages-held-by-mise) the command takes the same options and keeps the same promises. What it lists are mise's tools, and it has the `install.sh` that came with the daemon ask mise to remove each one: `mise unuse` takes the tool's entry out of your global configuration, `mise uninstall --all` removes its versions and `mise tool-alias unset` removes its alias. Removing everything also takes `john-ezra/lithium` out of `versions_host_exclude`. Where that was your only setting, mise leaves an empty `[settings]` heading, which does nothing. A tool counts as Lithium's only where the program its `latest` link leads to says it is that package, so no other tool, alias or setting changes. Removing one interface leaves the daemon's tool alone, so the daemon and its work carry on. mise removes the interface's files at once, and an open copy runs until you close it. The command needs `mise` on your `PATH` and runs it offline.

- An older combined installation is removed whole. It has no separate interface to remove.
- A daemon from before this command cannot say which installation it runs from. Stop it or update it first.
- Where one mise tool holds the older combined package, or something else put the programs where they are, the command says what removes them and removes nothing.

## Running

From a source tree, start the daemon, then the interface in another terminal:

```sh
cargo run --bin lithiumd
cargo run --bin lithium
```

With the daemon running, type `lithium` to open the interface.

```
lithium [--on <machine>] [--agent <name>]
lithium [--on <machine>] --thread <id>
lithium --resume <file>
lithium thread send [--on <machine>] <id> <message> [--wait] [--json]
lithium thread show [--on <machine>] <id> [--messages <n>] [--json]
lithium pair ...
lithium preferences ...
lithium update [--yes]
lithium uninstall [--tui | --desktop | --keep-service | --purge] [--dry-run | --yes]
lithiumd [--login]
lithiumd (--help | --version)
lithiumd service (install | restart | uninstall)
lithiumd uninstall [--tui | --desktop | --keep-service | --purge] [--dry-run | --yes]
```

`lithium --help` and `lithiumd --help` list commands. For details, use `-h` or `--help` after a command, as in `lithium pair --help` or `lithiumd service --help`. See [Uninstalling](#uninstalling) for both forms of the uninstall command. `lithiumd --version` prints the daemon version.

- `lithium` opens a new thread in the project you last sent a message in from this interface. If that project is unavailable, Lithium uses the most recently active project in the group, or starts without one. Use `--agent <name>` to choose an agent for a new thread or `--thread <id>` to open an existing thread.
- `--resume <file>` brings back what an interface left when an update replaced it, as [Reopening after an update](#reopening-after-an-update) says.
- `--on <machine>` opens on a linked machine. Without a thread ID, Lithium uses that machine's most recently active project.
- The command line accepts no folder arguments. Press `Ctrl+L` to open the project list. From there, press A to add a local or remote folder.
- `lithium thread send` sends a message to a thread from a script, reading it from stdin where the message is `-`. With `--wait` it prints the agent's reply once the turn ends, exits 1 where the turn does not complete, and exits 2 where the thread waits for an answer only you can give. `lithium thread show` prints where a thread stands and its latest messages. Both commands clean plain text for terminal display. Pipes, files and `--json` preserve the original message text.

### Project environments

Ask a full access agent outside plan mode to set up the project on a linked machine and verify it. It can use `project_environment` to see ignored file names and propose the files and checkouts to include. For first-time sharing, the agent can name just the machine to propose common environment files. The tool returns status for both checkouts. Review the whole list in the thread before approving. The agent can check the result on the other machine and run the project's installation and verification steps within its permissions. Lithium does not install project dependencies on its own.

Open **Settings > Projects**, select the project and choose **Environment** to inspect or change the choices. Choose the participating checkouts, press Enter on the files to share, then Ctrl+S to save. Choosing the first file includes the current checkout if you have yet to select a machine. Press L on a file to keep a separate copy here. A new checkout joins only when you include it. A local override keeps a file private to the chosen checkout and its new worktrees, even when the group shares that path. Turning sharing off leaves existing copies in place.

Lithium suggests up to 200 ignored files, with environment files first. You can name a relative path yourself. Each file must be a regular file of at most 1 MiB that Git ignores and does not track in each participating checkout. Links and paths through nested repositories are refused. For worktrees, commit the ignore rule so it applies on the new branch. When a worktree is eligible for [setup](#a-projects-setup-command), Lithium copies the selected files into it before setup or the first message. An unavailable file stops creation with an explanation. Existing worktrees keep their own copies.

The hub publishes the chosen paths, participating checkout IDs and a random revision identifier for each shared file. A checkout keeps its local choices and a digest of its last copy in `userdata/machines/environment-<project>.json`. File contents travel directly between participating machines over encrypted links. A machine needs a route to a participating checkout that has the current version. Keep using local copies while offline. On reconnect, independent edits to different files can sync. If two checkouts edited the same file, Lithium preserves both versions and reports the conflict. Choose a local override to keep them separate or reconcile the files yourself. Deleting a local copy leaves the others intact and a shared copy can be restored on the next sync.

#### Adding a secret

Use **Add secret** in the project environment or review an agent's `request_secret` in the thread. Check the variable name, file and recipients before entering a value. An agent asking for a key that already has a value gets its presence alone unless it explicitly requests a replacement. Lithium writes or replaces that variable in an ignored `.env`, `.env.*` or `.dev.vars` file, using a single line it can quote literally. It also updates the requesting worktree when the thread runs there. A new file stays local unless its path is already shared. Remote entry goes over the encrypted link to the checkout's daemon.

The private reply goes straight to the operation that requested it. The agent gets the outcome. Lithium keeps the value out of the conversation, settings and tool result. **Commands and agents with file access can read the saved value.** Avoid printing it, including in setup output. If you need to revoke access after sharing, rotate the key at its provider.

### A project's setup command

A project can have a setup command, set under Settings > Projects. Each time the daemon makes a worktree for a thread of that project, it runs the command there in your login shell, with `LITHIUM_PROJECT_ROOT` set to the project's folder and `LITHIUM_WORKTREE_PATH` to the worktree. `NO_COLOR=1` and `FORCE_COLOR=0` are set too, since what it prints is shown as text. It has no input, so a command that asks a question gets no answer.

The conversation shows the command as it runs, with the last lines it printed, and then how it ended. Opening it shows everything it printed. Stop ends it.

By default the agent starts beside it. With "Wait for it to finish before the agent starts" on, the agent is given no message until the command ends, and if the command fails, the next message is turned away without reaching the agent. Sending it again starts the agent without the setup. The worktree stays either way.

A worktree an agent asks for, for a task it delegates or a thread it launches, runs the command only where that agent works in full access and not in plan mode. A scheduled task's worktree follows the task's own permissions the same way. A daemon stopped while the command runs ends it. When the daemon starts again, it runs the command again only where the agent was still waiting for it.

### Scheduled tasks

Use an interval of at least one minute (`everyMs` of 60000). A task that continues in an existing thread uses the thread’s model, permissions and Plan setting when its turn starts. This includes changes made while the prompt was queued. A task that starts a new thread uses the settings saved with the task.

### GitHub pull requests

Pass `repository` as `owner/name`. Lithium takes the host from the thread’s Git remote when available. To link or watch a pull request on another host, sign in to that host with `gh` first. Watches report who commented and link to the discussion. Use `pull_request_read` with `"include":["comments","threads"]` for the text.

For `pull_request_list` and `pull_request_create`, pass the Git checkout root as `folder`. Relative paths start at the thread’s folder. In Full Access outside Plan mode, the checkout can belong to an independent repository you haven’t added to Lithium. In other modes, use a project on this machine, a worktree of the thread’s repository, an initialized submodule or its worktree.

To change where an open pull request will merge, pass the target branch name as `base` to `pull_request_update`. For example, `{"repository":"owner/repo","number":7,"base":"dev"}` moves PR #7 to `dev`. Name the repository receiving the contribution, even when the source branch is in a fork. Omit `base` to keep the current target.

Use `pull_request_read` with `"include":["diff"]` to confirm `baseBranch` and review the diff against the new base before merging.

### Linear

In Settings, open **Linear** to connect Linear with a personal API key. Open Issues with `Ctrl+X i` and press `t` to choose teams for the project. Agents file in the first team unless asked for another. Checkouts match by the primary Git remote. A project without a remote keeps its teams on that machine.

In Issues, press `l` to link or unlink the selected issue for the current thread. The details column shows up to three linked issues, newest link first, with the keys and titles saved when you or the agent linked them. Click an issue or select it with the arrow keys and press Enter to open it in your browser.

Agents are offered the issue and Linear tools only in a project with a team chosen. A thread already open gets them at once if its agent's program follows changes to its tool list, as Claude Code does, and otherwise when Lithium next starts that program, as in a new thread.

`read_issue` returns up to 50 comments and replies, newest first. Pass `nextCommentsCursor` as `commentsCursor` on the same issue to read older comments until the cursor is null. A reply's `parentId` identifies the first comment in its discussion. An inline comment's `quotedText` shows which passage it refers to. Archived issues have an `archivedAt` date and are read-only. A null `commentCount` in `list_issues`, pull request state or `closesIssue` means unknown.

Use `comment_on_issue` to start a discussion or pass a comment's `id` as `replyToCommentId` to reply in its thread, including discussions on highlighted text in the description. Both return the new `commentId`. To edit a comment or reply, read it first and pass the same issue key or URL, its `id` as `commentId` and the full replacement Markdown as `body` to `update_issue_comment`. The issue must belong to a team selected for the project. Linear decides whether the connected account can edit the comment.

Agents can use `list_linear_projects` to find projects for a team. Pass a Linear project UUID as `linearProjectId` to `create_issue` or `update_issue`. The numeric `projectId` selects the Lithium checkout. Set priority to urgent, high, medium, low or none. Lithium sends only the fields you edit. With `clearProject`, Linear removes the assignment and its milestone.

To file a sub-issue, give `create_issue` its `parentKey`, such as `ENG-3`. Use `update_issue` with `parentKey` to move it or `clearParent: true` to make it a top-level issue. The child and both the old and new parents must be in teams selected for the project. Lists and details show the parent. `read_issue` also reports whether the issue has children in those teams, including archived children.

Agents can inspect both directions of an issue link with `list_issue_relations`. Use `set_issue_relation` to add or remove a link. For example, when A must finish before B, use A as `key`, B as `otherKey` and `blocks` as the relation. Both teams must be selected for the Lithium project. Remove an existing link explicitly before changing its kind or direction.

To mark A as a duplicate of B, call `set_issue_relation` with A as `key`, B as `otherKey`, `duplicate` as the relation and `add` as the action. From B the same link reads `duplicatedBy`. Linear closes A and can move its attachments, customer requests, synced Slack threads and links to related issues to B. Use `remove` with the same keys and relation to undo the link and restore A’s previous status.

Use `list_linear_project_statuses` before setting a team project’s `statusId`. Agents can read, create and update Linear projects with `read_linear_project`, `create_linear_project` and `update_linear_project`. The matching initiative tools (`list_linear_initiatives`, `read_linear_initiative`, `create_linear_initiative` and `update_linear_initiative`) work across the connected workspace. For either record, `description` is the summary and `content` is the Markdown overview. Use `set_linear_project_initiative` to add or remove a single membership. These tools use the group’s Linear connection directly and need no Linear CLI.

`list_linear_issue_fields` returns the project's selected team keys and the first team's workflow states, label names and members. Pass a team key as `scope` to see that team's choices. Both team and workspace labels are available. When filing or editing an issue, use label names in `labels` and a member ID in `assignees`.

`list_issues` searches open issues across the selected teams by default. Combine `scope`, `linearProjectId`, `parentKey`, `priority`, `label`, `assigneeId` and an exact workflow `stateName` with a title, description or issue number search in `query`. An exact state name includes closed issues unless you also specify `state`. To list all direct children in the selected teams, including archived issues, pass the parent’s key as `parentKey` and set `state` to `all`. To continue, repeat the filters and pass `nextCursors` as `cursors`.

Each paired machine stores the key privately and calls Linear directly, even while the hub is offline. The key and team changes reach members through the hub over encrypted group connections. Press `x` in Issues to disconnect the group and clear its teams. Offline members catch up when they reconnect. Removing a machine cannot revoke a copy it already has. Revoke the key in Linear if that machine should lose access.

If machines already had different keys before upgrading, reconnect with the key you want the group to use and choose teams again.

### Where things are

The two programs meet at `lithium/lithiumd.sock` in `$XDG_RUNTIME_DIR`, or at `lithium-<uid>/lithiumd.sock` in the temporary directory where that is unset. Where that path is longer than a socket's may be, 103 bytes on macOS and 107 on Linux, they meet at `lithiumd.sock` in Lithium's home instead. Each side asks the kernel who is at the other end of the connection and refuses anyone but your own account.

Lithium keeps its private data in one home, `~/.lithium`, on macOS as on Linux. One daemon at a time may use a home. The files a person is most likely to look for:

```
~/.lithium/
  AGENTS.md              the default global file when you set up a library here
  skills/                one directory per personal skill
  userdata/              the state directory, private to the user
    threads/<id>.jsonl   one thread each, appended to as it happens
    content/             images and long outputs, each named by its SHA-256
    terminals/<id>/<n>   the history of each of a thread's terminals, by its number
    projects.json        local project folders and their settings before registration with the group
    schedules.json       the scheduled tasks
    agent-configuration.json  the library, instructions, peer choices and native links managed here
    library-peers/       private revision records and copies of synchronized skills and documents
    library-merges/      private review copies and unfinished proposals
    accounts.json        enabled providers and launch presets on this machine
    accounts.v1.json     a backup, if present, that may contain API keys or environment variables
    defaults.json        the permission mode new threads start in, and whether agents may start others in fast mode
    usage.json           what deleted threads used, as hourly totals by model
    linear.json          the group's Linear key, team selections and changes, including a disconnect
    machines/            this machine's key, group membership, shared preferences, projects, favorites and catalogue
    keybindings.json     your own keys, if you set any
    tool-calls           how much of the agent's work to show in chat
    interface.json       the update channel, startup check setting, display choices, pane layouts, last open thread per project and project last used
    left-<id>.json       what an interface replaced by an update had yet to send, until the next one reads it
  worktrees/             the worktrees the daemon makes for threads
  versions/              the installed package sets and the link to the one in use
  scratch/               the folders of threads started without a project
```

Keep these files private. Lithium relies on operating system permissions to protect them. It adds no encryption on disk. Other programs running under your account can read them and connect to the daemon.

A terminal's history file in `userdata/terminals/<id>/<n>` holds its output, including any passwords or secrets printed on screen. Lithium removes it when you end the terminal, its shell exits or you archive or delete the thread.

Thread shells do not inherit the host terminal's program resume token (`OSC7577_TOKEN`). OSC 7577 reports can include private command arguments, so the daemon discards them before sending output to clients or saving it in history.

Shells with OSC 133 integration can tell Lithium when a foreground command starts and ends. Programs that use OSC 7501 can report progress, an input request or a result. The daemon keeps these reports in memory so another client can see them after reconnecting. A silent terminal has unknown activity. A terminal request is a label from a program. Answer it in that terminal. Only the agent can request a Lithium approval.

When the terminal running Lithium advertises OSC 7501 support, it receives Lithium's overall status and the kind of input needed. Commands, titles, machine names and message text stay out of that report.

For diffs and rewinds, Lithium saves local Git checkpoints that include untracked files unless Git ignores them. Deleting a thread drops the references to its checkpoints. Git can keep the underlying objects until it cleans them up.

Archiving a thread keeps its conversation. Editing or rewinding can leave the original text in the thread file. Deleting a thread removes its file, its local side chats and subagent threads, and stored content no other thread uses. Forks, subagent threads on other machines, results in other threads and provider sessions stay separate. A worktree the daemon made for the thread stays unless you ask for it to go too. Deletion leaves scratch folders in place.

The thread leaves the [group catalogue](#what-pairing-keeps) as machines reconnect. Its title can include the first line of your message. What it used stays in [hourly totals](#tokens-and-cost) that do not identify the thread.

Each program's log is its standard error. Neither writes conversation content there, nor anything typed into a thread's terminal.

### Settings

| Variable | What it sets |
| --- | --- |
| `LITHIUM_HOME` | Lithium's home, in place of `~/.lithium`. |
| `LITHIUM_SOCKET` | The socket the daemon listens at and the interface connects to. |
| `LITHIUM_LISTEN` | Where the daemon listens for other machines, as [How a machine can be reached](#how-a-machine-can-be-reached) says. |
| `LITHIUM_SERVICE` | The service's name, in place of `lithiumd`, so that a trial install with a home and a socket of its own leaves yours alone. |
| `VISUAL`, `EDITOR` | The editor a file opens in, the first of them that is set, else `vi`. The terminal interface gives it `+<line>` and the file's path, as `less` does, and hands it the terminal until it ends. The desktop app follows them only where they name an editor with a window of its own, as below. |

A daemon run as a service takes these from the service, not from the shell, as [Running as a service](#running-as-a-service) says. The interface takes `VISUAL` and `EDITOR` from the shell it runs in.

The desktop app has no terminal to hand an editor, so it opens a file as T3 Code's desktop app does, in an editor with a window of its own, started apart from the app at the file and line. It knows Cursor, Trae, Kiro, VS Code, VS Code Insiders, VSCodium, Zed, Antigravity, the JetBrains IDEs and Devin. It uses `VISUAL` or `EDITOR` where one of them names one of these, and keeps the words given with it, such as `code --wait`. Otherwise it uses the first of these it finds, in that order, on `PATH`, in the folders their installers use, or in a macOS Applications folder. With none of them, it opens the file with the desktop's opener, `xdg-open`, `open` or Explorer, which cannot go to a line. An editor that runs in a terminal, such as `vi`, is never started from a window, where it would wait unseen. Where nothing can open the file, the app says why.

### Using the Settings menu

Press `Ctrl+X ,` in the terminal and start typing to find a section or setting. For example, type `thread width` and press Enter to jump to that row. Esc goes back one level, clears the search once you reach the results and closes Settings when the search is empty.

In a wide terminal you can browse sections on the left and see the current settings on the right. A narrow terminal shows one level at a time. Use ↑ and ↓ to move. The footer tells you whether Enter opens a page, edits a value or toggles a switch. In a list of choices, the dot marks the current value. Press Enter to choose or Esc to leave it unchanged.

![The Interface section shows the current value of each preference and whether it comes from the group, a preset or a machine override](SETTINGS.png)

### Shared preferences

In a group, open **Settings > Interface > Editing** and choose **Group defaults** or **This machine**. A machine override takes precedence over a named preset, and a preset takes precedence over the group default. **This machine** shows where each value comes from. Under **Preset for this machine**, choose a preset to follow its changes, or **No preset** to use the group defaults. Either choice keeps your local overrides. Open the overridden setting and choose **Use inherited value** to remove the override.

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

For example, `lithium preferences preset small thread-width full` creates or edits a preset called `small`. Run `lithium preferences follow small laptop` to apply it to the laptop, including later edits. Use `inherit` as a preset value to restore the group default. Detach every machine using a preset before removing it.

Omit the machine name to act here. `show` compares the requested settings with what the machine last confirmed. You can view saved settings, set an override or reset it while the hub is offline. Other changes need the hub. Without a group, use **Settings > Interface** for local choices.

## Agent configuration

Open **Settings > Skills & Instructions** (`Ctrl+X ,`). Until you turn on management, Lithium uses the files each provider already discovers. With no group, Settings opens your local library.

### Share one library with the group

1. Choose **Set skill directory** and select the machine that holds your library. Choose **Use an existing folder** and enter the library path or its `skills/` directory, for example `~/Documents/Agent Config/skills`. A controller or a machine set to Both can supply the library. A worker can receive it.
2. Choose **Use for group**. If the machine already has a library, its shortcut on the first page takes you straight to this review.
3. Check **Skills enabled** and choose **Apply changes**. Lithium suggests reachable machines with enabled providers. You can also turn on a machine that is offline. The hub remembers the selection and the machine catches up when it reconnects.

Edit the original folder to share a change. Lithium distributes all current and future skill packages, the selected global instructions and supporting files in `docs/`. Each receiving machine uses its own selected library or sets up the default location. If that location already contains guidance, choose the folder explicitly on that machine. Local edits on receivers stay local. The hub stores machine identities for this choice. Each machine resolves its own paths and manages its own links.

Lithium adds missing links for enabled providers, including providers you turn on later. It leaves existing files and working links alone. Choose a machine to see missing skills, manual links, conflicts and sync status by provider. **Open library** gives you imports, conflict review and recovery. Refresh checks the machines again. A running provider may need a new session to pick up changes.

Use **Skills enabled** to change which machines receive updates. Turning skills off stops automatic updates and leaves files and links in place. **Change source** lets you choose a different machine. To change the folder on the same machine, stop sharing first, then choose the folder and review it again. If existing links still point to the old folder, review the conflicts to switch them.

Update Lithium on participating machines before setup. A direct connection is needed to inspect a remote library. If a connection drops while applying changes, reconnect and refresh to see what took effect.

### Choose a local library

Settings requests details over the encrypted link as you open each view. These can include paths, skill names, file differences and, during conflict review, the first differing line. The editor opens only local files. For a remote library, select a skill to see its path on that machine.

**Create a library** suggests `~/.lithium`, or the daemon’s `LITHIUM_HOME` if set. Press Enter to use it or Ctrl+U to enter another location. Setup adds `skills/`, `docs/` and a global `AGENTS.md` if needed. Existing files stay in place. For a different location, choose a new or empty folder or pick **Use an existing folder** to keep your current setup. Both accept absolute paths and `~/`.

Put each skill in `skills/<name>/` with its `SKILL.md`, scripts and supporting files. Keep the global file alongside `skills/`. Lithium recognizes `GLOBAL-AGENTS.md`, `AGENTS.md`, `CLAUDE.md` and `GEMINI.md`. In a custom folder you can also select another top-level Markdown file. In a local library, **Edit global file** and each skill row open your editor. Refresh checks for changes.

### Harness links

When managing a library independently, choose a harness. **All skills** includes future additions while the daemon runs and catches up at startup. **Selected skills** includes only the skills you pick. **Review changes** shows the proposed links for the global file and each skill together. Esc cancels. Without group sharing, choosing a folder or enabling a provider alone changes no harness files.

| Harness | Global file | One link per skill under |
| --- | --- | --- |
| Codex | `~/.codex/AGENTS.md` | `~/.codex/skills/` |
| Claude | `~/.claude/CLAUDE.md` | `~/.claude/skills/` |
| Antigravity | `~/.gemini/GEMINI.md` | `~/.gemini/config/skills/` |

The daemon respects absolute `CODEX_HOME` and `CLAUDE_CONFIG_DIR` overrides. The links work in new sessions both inside Lithium and when you start a harness directly. Editing through any of them changes the shared source. Each harness still needs its own permissions and any programs a skill requires.

**Apply changes** creates the links. A link already pointing to the right place stays as it is. For a different personal skill or global file, **Keep existing files** skips conflicts. **Replace conflicts** saves the originals in `.lithium-originals/` outside the native skills folder and replaces the reviewed entries with links. The review shows where to find the originals. Automatic additions never replace an existing entry.

A shared search path, another global file or override, an invalid skill or a provider exclusion can block a link. Check the affected row, address the cause and refresh. Lithium leaves built-in, plugin and provider-synced skills in place.

To withdraw a link Lithium created, deselect the skill or the global file and apply the change. Changing the selected global file requires reviewing the switch on each harness. **Stop managing**, **Disconnect** and the default uninstall leave working links and files in place. The optional [uninstall cleanup](#uninstalling) lets you export the library and update its links. Moving or manually deleting the source folder can break links or remove your files. To reconnect a moved library, choose **Change folder** and review the new paths.

### Import personal skills

Choose **Import personal skills** in the machine’s library. **Locations** lists the personal skill directories on the selected machine. Open a skill and choose **Compare copies** to see shared folders, identical copies and the files that differ between versions. Refresh checks again. You can inspect skills before choosing a library, even with the providers disabled.

Lithium looks in `~/.codex/skills` and `~/.claude/skills`, respecting absolute `CODEX_HOME` and `CLAUDE_CONFIG_DIR` overrides. Codex and Antigravity share `~/.agents/skills`. Antigravity also uses `~/.gemini/config/skills`, `~/.gemini/antigravity-cli/skills`, `~/.gemini/skills` and personal registrations in `~/.gemini/config/skills.json`.

The comparison includes supporting files, hidden files, links and execute permissions. It skips Git history. A link to a skill folder identifies that folder. An unreadable file or a link inside a skill that leads outside it blocks import of that copy.

Choose a source version and the installations that should follow library edits. A path shared by two harnesses changes for both. Leave a path clear to keep using its current copy. If no library is connected, choose the default location, a new folder or an existing library. Setup adds the same missing files and folders as **Create a library**. Import never installs a global link. If **Peer updates** excludes a skill on the selected machine, you can copy it into that library with all native paths left alone. Include it in the machine selection before adding any links. **Review import** shows where the package will go, which originals will move, and which native links will change, including additions under an existing **All skills** selection. Open **Package contents** for the file list. Esc backs out without changing files or registrations.

**Apply import** copies and checks the complete package or reuses a matching library entry. A different entry at the destination blocks the import. If a file or link changed during review, refresh and review again. At each selected native path, Lithium swaps the original for a link without a gap in access. For an existing symbolic link, the original target folder stays in place. New links at standard, unshared paths join **Selected skills** unless the harness already uses **All skills**. Existing registrations and links at shared or custom paths stay manual. Deselecting a skill leaves those links in place.

The review shows each original’s location in a hidden `.lithium-originals/` folder outside the harness search path. A saved relative link works again when returned to its original location. If an import stops, open **Import personal skills** again, select the same folder and review the remaining installations. Use an existing folder if the import already created it. Completed links keep working. An unfinished copy may remain under `skills/.lithium-import-*` and is ignored.

### Peer updates

Group sharing sets up peer updates for you. The manual settings below apply when you manage libraries independently. Only the selected global file, supporting documents in `docs/` and included skill packages travel as library updates. Open **Peer updates** to review the folder and what will be shared. Pairing alone sends no library files. Choose **All skills** to include current and future skills, or **Selected skills** to start with none and choose each one. Refresh to see names from participating peers. Choose **Start peer updates** to approve the selection for the selected machine. To revise it later, choose **Apply changes**. The machine selection also limits new native links, even when a harness uses All skills. Narrowing the selection leaves existing files and links in place. To withdraw a managed link, review the selection for that harness separately.

With manual peer updates a controller or a machine set to Both can publish changes by default. Select **Local edits** to make it receive-only. Workers always receive and forward accepted updates without publishing their own changes. Lithium flags receive-only edits and keeps the working files. Switching to an editable kind allows publishing again unless you chose receive-only separately.

You can use local files and keep editing on eligible machines while the hub is offline. Sharing resumes on contact with the hub. Participants send the hub their selections, available skill names and version information, even if it has no library. Members can see each other’s skill names, selections and status before choosing what to receive. If the hub also selected an item, it can pass the item on after the editor goes offline. Otherwise only machines that selected it exchange it directly, over encrypted links. Each machine uses its chosen filename for the same global instructions. Clear the instruction selection to leave that document out.

With manual peer updates, changing folders or choosing different instructions stops sharing until you review the new setup. After moving the library on the same filesystem, select the new location and approve sharing again to continue its history. If the folder is replaced, transfers pause. Stop peer updates and review the new folder before starting again. Copies and moves to another filesystem start a separate history. You may need to resolve differences with other machines.

Share only what belongs in the selected instructions, `docs/` and included skill directories. Each document or skill package can hold up to 16 MiB and 4,096 entries. Scripts retain execute permission. Packages include hidden files and relative links within the package. Hidden items in `docs/` stay local. Git history, external link targets and unrelated top-level files stay local. A private Git directory or an external link inside an installed skill can prevent replacing it.

While peer updates are on, Lithium checks local file metadata every three seconds. **Refresh** checks local files and requests an exchange. The last check shows which machines are current, pending, offline or in conflict. Each supporting document changes independently. Different edits to the same skill, even to different files, leave both working copies in place. Lithium keeps the complete versions privately and identifies their authors. Other items continue to update. Missing files stay pending and never request deletion on other machines.

Select a conflict under **Peer updates**. Open a changed file to compare its presence, size, execute permission and first differing line, or the content hash for binary files. **Decide later** leaves the local version in use, including after a restart. On an editable machine, choose **Keep local** (or **Keep** followed by the remote machine’s name) or a numbered version to review the entire skill or document.

For a full comparison, choose **Prepare merge**. The private folder holds numbered copies matching the versions on screen, the local copy when present and a common version when available. For a local library, **Edit merge** opens the working proposal in `merged/` with your editor. It starts as the local copy or, when missing, the first surviving version. Edit only that proposal. Select **Review merge** to compare the result with your live files.

On an editable machine set to Both, **Ask an agent** opens a draft in the comparison folder on the selected machine. Choose your provider, check the permissions and edit the request before sending. This is a normal thread under **No project**. The agent works with copies and has the permissions you give that thread. Return to **Peer updates**, open the conflict and choose **Review merge** to check the proposal in `merged/`. You can edit it again or leave the conflict open.

Choose **Accept resolution** to publish a version. Deletion requires separate confirmation. If a version, the local files or the reviewed proposal changes, review again. Backing out preserves the working files and the draft. Earlier drafts remain under `userdata/library-merges/` if the inputs change. Resolutions travel the same way as other edits.

When this volume treats two names as the same path, Lithium shows both names as a conflict and keeps the working files in place. This includes a skill renamed from `Review` to `review` on a case-insensitive volume, or a package containing both `run` and `Run`. A rename never authorizes removal on another machine.

**Stop peer updates** keeps the library connected locally. Each managed harness then uses its own selection alone. A harness set to All skills can link previously excluded local skills. **Disconnect** stops managing the folder. Both actions leave your working files and links in place.

### Removal and recovery

For an independently managed library, deselect a skill for a harness and apply the change to stop using it there. The library and other destinations keep their copies. To remove an entire skill or document from participating libraries, open **Peer updates** on an editable machine and choose **Delete from group**. Select the item, review its path, select **Delete** and press Enter. Esc cancels. Links to a removed item can remain in place and work again after recovery. Move private Git data or external links out of a package before deleting it.

If you move or remove a shared item outside Lithium, **Restore** puts a copy back in the selected library. **Confirm deletion** asks whether to remove it from the group. Unpublished edits to a missing item stay in that library until you restore it. A missing library folder pauses updates. Neither disconnecting nor losing access to the folder authorizes a deletion.

An unchanged peer applies a confirmed deletion when it reconnects. If another editor changed the item independently, each machine keeps its current files. In conflict review, an empty numbered folder represents deletion. Choose a surviving copy or merge the files to keep the item. To delete it, choose **Keep deletion**, review the result, select **Delete** and press Enter.

Lithium keeps a private recovery copy of a removed skill for 30 days on each machine that had the package. On an editable machine, choose **Recover skill** under **Peer updates** to restore and share it again. When several copies are available, they appear newest first. The recovery period applies to skill packages only.

## Skills loaded

The details column shows loaded skills by default. It lists each skill once across the thread, including earlier turns after compaction, even when tool calls are hidden in chat. Click a skill with a known path or select it with the arrow keys and press Enter to read its current `SKILL.md` beside the thread. Dimmed names have no known path.

In **Settings > Interface > Skills in thread details**, choose **Hide loaded skills** or **Show loaded skills**. This [preference](#shared-preferences) applies to all threads on the interface. Upgrades keep saved settings, including the previous default of Hide.

The list appears after a successful skill call or a recognizable read of a `SKILL.md` file. For file reads the name comes from the enclosing folder. A provider can load instructions silently, so the list can be incomplete.

## Tokens and cost

A thread's details show its estimated API cost, with a line per model when it uses more than one. The estimate is independent of what a subscription charges. **Context** shows how many tokens currently occupy the model's context window.

Press `Ctrl+X u` or click **Usage** at the foot of the projects column to see token totals and estimated cost across all your threads. You can also type `/usage` in the message box. Press Tab to move between **Limits**, **Cost** and **Tokens**, or click one. Cost and Tokens add up every machine in your group over the past 24 hours, 7 days, 30 days or 90 days, which Left and Right choose. Under the chart are each provider's share, the totals, a split by type of token, and a breakdown that B switches between models and dates. Limits shows live provider limits for the thread's machine.

Each member sends hourly figures to the hub. Cost and Tokens include the last confirmed figures for an offline member and show when it reported. A fresh report replaces that machine's earlier figures, so work counts once. The view names machines for which it has no figures. Work since the last report appears when the machine catches up.

![The Cost view of /usage over 30 days, with made-up figures](USAGE.svg)

Days and weeks follow the clock of the machine you are looking from. Each machine counts by the hour, and a thread that was used on several days counts once. **Cache savings** is how much more the tokens read from the cache would have cost as new input.

- **Tokens** add up across model requests. If several requests reuse the same context, it counts each time, even when cached. The total includes new input, cache reads and writes, and output. Reasoning counts once as part of the output.
- **Subagents** are included for Claude and Codex. Antigravity does not report what its own subagents use, which both places say where it applies.
- **Cost** is Claude Code's own figure for Claude. Codex and Antigravity report no cost, so the daemon prices their tokens from a list that ships with each release. It downloads no prices. A model missing from the list shows "no price", and a cost that leaves it out says so or ends in a plus, as in "$12.40+".
- **Starting point.** Only work that Lithium runs is counted, from the first version that counts. Lithium reads no transcripts, so sessions you run in a provider's own CLI are left out. A fork starts from zero, and rewinding a thread keeps what it had already used.

During longer Claude turns, Lithium asks Claude Code for running totals after model activity and when a subagent finishes. Nearby updates are grouped. The turn's final report adds only what has yet to be counted. If live totals are unavailable, the estimate can stay unchanged until that report arrives.

If a turn is cut short, Lithium counts only what the provider has reported so far. Text Lithium has a provider write for it, such as titles and commit messages, is excluded.

When you delete a thread, its counts stay in the totals of `/usage`, kept in `userdata/usage.json`. The file holds token counts for each hour, provider and model, kept apart where speed or prompt length changes the price, with the cost where the provider gave one. Beside them is how many threads were last used in each hour.

## Markdown files

Markdown files open in Preview at your **Thread width** setting. Press W or click the width hint at the bottom to switch between full width and the same centered, 100-column reading area as a thread. This changes only the current preview. Closing the pane or switching threads resets it. Narrower panes use all available space.

A skill's YAML metadata stays visible above the rendered instructions. Press P or click the hint at the bottom of the pane to switch between Preview and the numbered Source view. Each view keeps its own scroll position.

Links to a specific line and Find (Ctrl+F) open Source so you can see the exact text. After searching, press Esc to end Find and P to return to Preview. Files over 4 MiB open in Source only.

## Thread workspaces

Press `Ctrl+X r`, right-click a pane header or choose Pane menu in Details. Use the arrows and Enter or type to narrow the menu. Try splitting the conversation below, then splitting the empty pane to the right. Fill each pane when ready. Press `/` in an empty pane to search, including files named in replies. Opening a file, pull request, agent or side chat uses its existing pane, the focused empty pane, another empty pane or a new pane. A new pane splits the focused one across its longer side, or the largest other pane when the focused one is too small. The conversation is split only when no pane is to its right. Open in lets you pick a destination. Change contents replaces the view in a pane. The conversation stays open.

Move to edge gives a pane a whole side of the workspace. Swap exchanges two views. Rotate switches the nearest split between rows and columns. Drag a divider to resize, press Esc to cancel a drag or double-click to balance its two sides. In Resize, arrows move one cell and Shift+arrows move five. Enter finishes and Esc cancels. You can also press `Ctrl+X` followed by Shift and an arrow to move a pane edge. Equalize balances all splits. Undo arrangement restores the previous layout while the same views are open.

Each pane needs 45 columns and 11 rows, plus a cell between panes. If the window shrinks, the focused pane fills the center until there is room again. `Ctrl+X o` cycles the panes even then. The interface remembers each thread's panes, their proportions, focus and zoom on this machine.

Press `Ctrl+T` to show or hide all the thread’s terminals. From inside a terminal, use `Ctrl+X t`. Hide terminal in the pane menu hides just one. The shell keeps running when hidden, when switching threads and when leaving the interface. Choose a running terminal in an empty pane to return to it. Replacing a live terminal offers to keep it running or end it. `Ctrl+X x` in a running terminal asks before ending it and removing its history.

## Keys

The terminal interface uses the same shortcuts on every platform. On macOS, you can leave Option set to type symbols. If your terminal sends Alt shortcuts, Lithium still accepts them.

Press `Ctrl+X`, release both keys, then press the next key. For example, `Ctrl+X m` opens the model picker. For `Ctrl+X Shift+K`, press Shift with K only. Pause after `Ctrl+X` to see which keys work here. You can press the next key immediately or take as long as you like. Click a shortcut to run it. Tab shows the next page if the list is long. Esc cancels.

In an embedded terminal, the shell keeps `Ctrl+P`, `Ctrl+L`, `Ctrl+N` and `Ctrl+T`. Use `Ctrl+X t` to return to the conversation, `Ctrl+X n` for a new terminal or `Ctrl+X x` to close one. To send `Ctrl+X` to the shell, press it twice.

Selecting a project in the list or palette returns to the last open thread you visited there. The interface remembers its start ID locally. If it is unavailable, Lithium opens the most recently active open thread, or a new thread when there are none. Press `Ctrl+L` for the projects list. To start a new thread, press `n` in the list or `Ctrl+N` from the message box of an existing thread. Switching preserves drafts and each thread’s panes. During a session it also keeps your place in the conversation. `Ctrl+P` searches the [catalogue](#what-pairing-keeps) of thread titles even when a machine is offline. Opening a thread requires a connection to its owner. Message search stays on the current machine.

Use `Ctrl+X [` and `Ctrl+X ]` to cycle through the threads in the list, from one project into the next. Use `Ctrl+X {` and `Ctrl+X }` to cycle through listed projects. Outside the embedded terminal, `Ctrl+X -` and `Ctrl+X =` move back and forward through visits. The Navigation section of F1 shows all six bindings. In search, type `>cycle` and move the selection to see where each action goes. If the list changes the destination while search is open, choose again.

Press `Ctrl+P` to search actions, projects, threads and messages. Start with `>` to search only actions. The palette shows the target of the selected action, its shortcut in the current view and any slash command. Actions without shortcuts work here too. When you search, unavailable actions appear below the results with a reason. `F1` or `Ctrl+X /` shows the controls for this view followed by the full key guide, including conditions on custom shortcuts.

Enter sends a message. Use `Ctrl+J` for a new line, or Shift+Enter if your terminal distinguishes it from Enter. In the message box, `/` opens conversation commands. Use `$` for the agent’s skills and `@` for files.

Click the × beside a thumbnail to remove that image from the draft. To check it first, click the thumbnail or press `Ctrl+X Shift+V`. Use Left and Right to choose an image, then Backspace or Delete to remove it, or Esc to keep it. This works in side chats too.

While an agent works, Enter sends your message into its turn and `Ctrl+X d` queues it for the next one. A message sent into the turn shows **waiting to be read** until the agent takes it in. Claude reads between steps, once a running command has finished. Its subagents continue in the background. If the turn ends before the agent reads your message, the message goes back in the queue. After you stop a turn the queue is paused, and Enter in an empty message box resumes it.

| Type | What happens |
| --- | --- |
| `/model`, `/effort`, `/permissions` | Opens a picker. These choices also appear in search (`Ctrl+P`). |
| `/goal Fix the failing test` | Sets the agent’s goal. Open **Manage agent goal** in search to edit, pause, resume or clear it. The editor warns when an action will stop the current turn. |
| `/compact` | Asks the provider to summarize an idle conversation when it supports compaction. The activity line shows **Compacting context** and the conversation keeps the result. If a new agent needs a copy of the conversation, send a message first. |
| `/handoff` | Asks the agent for an editable briefing for a fresh thread. Open Agents to move between the two threads. |
| `/side Which file is this?` | Opens a side chat and sends the question with the attached files. `/btw` also works. |

Opening a side chat from search or with `Ctrl+X Shift+A` leaves the draft and its attachments in the parent. Search also lets you rename the current thread, view usage or work on a goal while keeping the draft. The typed forms `/rename My title` and `/usage` still work. Compact, Goal and Handoff leave files and references in the tray.

Before sending the first message in a new thread, press Esc to open the draft deletion dialog. Press Esc again to keep the draft, or select **Discard** and press Enter to discard it and return to the previous conversation if available.

In the model picker, press F on a model to add it to favorites or remove it.

In a started thread the picker offers the models of every enabled provider on its machine. Choosing another provider takes effect with your next message. Its agent is given a written copy of the conversation ahead of that message, with long conversations shortened to fit, and the conversation marks the change. The thread keeps its session with each provider it has used, so going back continues that session and gives it only what it missed. A message for another provider waits for a running turn to end. Rewind reaches back as far as the last change of provider.

In the projects list a letter alone acts on the marked row. Press `Ctrl+X` then an arrow to move focus to the next pane, the projects list on the left or the details column on the right. In the details column the arrows choose a row, Enter does what a click on it does, and any other key goes back to the page and acts there.

When adding a project, `Ctrl+X d` adds the path you typed even if a folder is highlighted. In the Git commit review, `Ctrl+X n` commits on a new branch.

Confirmations start on the safe choice. Use the arrows to select an action and Enter to apply it. Esc backs out. You can also click a choice to select it and click it again to act. For **Edit from here**, choose the message and press Enter first. **Rewind chat** keeps your files. **Revert files too** also undoes local edits in a worktree.

Ctrl+C quits Lithium outside a live terminal. If quitting would discard work, even in another thread or a side chat, **Keep working** is selected first. Choose **Discard and quit** to leave. The shell keeps Ctrl+C in a live terminal.

In the message box, Ctrl+Left and Ctrl+Right move by word. If your terminal sends Alt, Alt+B and Alt+F also move by word and Alt+D deletes the next word. Ctrl+Up and Ctrl+Down scroll the conversation by a line.

Ctrl+F searches the conversation with the keyboard, including a side chat or a subagent. Enter moves to the next match, Shift+Enter to the previous one and Esc closes Find. Each open conversation keeps its own search.

In a side chat, `Ctrl+X m`, `Ctrl+X y` and the typed commands `/model`, `/effort` and `/permissions` set up the next message in that chat. The header names the provider. If a different provider is still working, the header names both. `Ctrl+X s` settles the side chat, and its header then says so. Press it again to un-settle it, or send it a message.

`Ctrl+X q` edits the most recent waiting message. Press it again to reach earlier messages until you change the text. Enter saves, Esc cancels, `Ctrl+G` removes the message and `Ctrl+X !` sends it into the running turn. If a message starts running as you edit it, the changed words go above your draft. Check the queue before resending an edit that a dropped connection left unconfirmed.

In the palette, **Previous turn** and **Next turn** jump between your messages in the focused conversation. **Copy thread reference** copies the thread ID and the machine name when known. With a current pull request, the command becomes **Copy pull request link** and copies its URL. **Mark thread read** and **Mark thread unread** apply to the latest completed turn, even in a side chat with no row in Projects.

An approval or question leaves the message box active in the thread or side chat. Enter still sends your message. It may steer the turn or wait in the queue while the agent needs an answer. The waiting notice stays in place until the request is resolved.

Press Tab, click the notice or choose **Review approval or question** in search. An open completion menu keeps Tab. Each review starts with nothing selected. Esc returns to your draft without answering. Partial answers stay with the request while you switch threads, as long as the request has not changed.

- For an approval, use the arrows to select a button. Enter acts on the highlighted button. You can also click a button to select it, then click it again to confirm. Every request offers **Allow once** and **Deny**. Some requests also offer **Allow for session** or **Deny with feedback**. Choosing **Deny with feedback** opens a separate field. Type your reason and press Enter to send it.
- For a question, use the arrows or a number to mark a row. Enter picks that answer or opens **Type your own answer**. For a single question with one choice, Enter sends the answer. For several choices, Enter toggles each one. Use Tab to move through the questions and review your answers before submitting them together. To stop the asking turn, press `Ctrl+G` while choosing an answer.

Private project requests open in a separate dialog through the same Review command. Check the destination and sharing details. Page Up and Page Down scroll longer lists. A file proposal starts on **Decline**. Use the arrows to choose **Approve** and press Enter, or click **Approve** once to select it and again to confirm. For a secret, type or paste a single line in the masked field and press Enter to save it. Ctrl+U clears the field. Esc declines either request and discards any input. You can reopen a pending request after reconnecting. Only the first reply applies.

For Claude, **Allow for session** applies all the changes shown. Those can include rules for whole tools, access to directories or a change of permission mode. An ordinary follow-up keeps the session grant. Choosing a stricter mode again applies it on your next message. An explicit ask rule or a request without an available session grant leaves this option off.

When an approval spans pages, Ctrl+PageDown and Ctrl+PageUp move through its details. If the prompt shows a preview, Ctrl+PageDown first loads the full request from the thread’s daemon.

Page shortcuts also work from Changes, a pull request, a file or an empty pane. The pane uses its own keys first. For example, Ctrl+F searches the file in the file viewer and the thread from Changes. A thread command gives the conversation the keyboard, and it keeps it when you close the dialog. Sending, pasting and reviewing a request stay with the message box. A side chat or subagent has its own conversation. A terminal keeps the shell’s keys.

The table lists each command’s name in `keybindings.json` and its default terminal shortcuts. The desktop app uses the Alt shortcuts and the other single keys shown here, with its own bindings for search (`Alt+K`), projects (`Alt+L`), new thread (`Alt+N`) and terminal (`Alt+T`). In the desktop app, `Ctrl+X` removes a waiting message while editing or stops a turn while choosing an answer.

| Command | Name | Default shortcuts | Where |
| --- | --- | --- | --- |
| Show the palette | `commandPalette.toggle` | Ctrl+P, `Ctrl+X k`, Alt+K | Anywhere but the terminal |
| Quit Lithium | `app.quit` | Ctrl+C; Ctrl+Q in the desktop app | Outside a live terminal |
| Show projects | `sidebar.toggle` | Ctrl+L, `Ctrl+X l`, Alt+L | The page, the list and panes except terminals |
| Review approval or question | `thread.review` | Tab | The message box or a side chat with a waiting request |
| Stop thread | `thread.stop` | `Ctrl+X Shift+X`, Ctrl+Alt+X | The page or a running side chat |
| Queue message | `composer.sendAlternate` | `Ctrl+X d`, Alt+Enter | The page and side chats |
| Start in background | `composer.sendBackground` | `Ctrl+X d`, `Ctrl+X b`, Alt+Enter, Ctrl+Alt+Enter | A new thread's page |
| Send and start new thread | `composer.sendAndNewThread` | `Ctrl+X b`, Ctrl+Alt+Enter | A thread's page |
| Send waiting message now | `thread.steerQueuedMessage` | `Ctrl+X !`, Alt+Shift+Enter | The page and side chats |
| Edit waiting message | `thread.editQueuedMessage` | `Ctrl+X q`, Alt+Q | The page, a side chat, and the list |
| Show changes | `diff.toggle` | `Ctrl+X c`, Alt+C | The page, the list and panes except terminals |
| Show pull request | `pullRequest.toggle` | `Ctrl+X p`, Alt+P | The page, the list and panes except terminals |
| Edit from here | `thread.rewind` | `Ctrl+X e`, Alt+E | The page and the list |
| Fork from a reply | `thread.fork` | `Ctrl+X Shift+E`, Ctrl+Alt+E | The page and the list |
| Show usage and limits | `usage.show` | `Ctrl+X u`, Alt+U | The page, the list and panes except terminals |
| Rename this thread | `thread.renameCurrent` | None | A thread's page |
| Manage agent goal | `thread.goal` | None | The page |
| Ask agent to compact context | `thread.compact` | None | An idle conversation the agent already has |
| Ask agent for a handoff | `thread.handoff` | None | An idle conversation |
| Start a side chat | `thread.sideChat` | `Ctrl+X Shift+A`, Ctrl+Alt+A | A thread's page |
| Add side chat to the thread's message | `sideChat.addToChat` | `Ctrl+X Shift+A`, Ctrl+Alt+A | A side chat's pane |
| Delete side chat | `sideChat.delete` | `Ctrl+X Shift+D`, Ctrl+Alt+D | A side chat's pane |
| Show agents | `thread.agents` | `Ctrl+X a`, Alt+A | The page, the list and panes except terminals |
| Show or hide previous agents in the details column | `thread.previousAgents` | None | A thread's page and the list |
| Choose model | `modelPicker.toggle` | `Ctrl+X m`, Alt+M | The page, a side chat, and the list |
| Choose reasoning effort | `composer.effort` | None | The page, a side chat, and the list |
| Choose permissions | `composer.mode` | `Ctrl+X y`, Alt+Y | The page, a side chat, and the list |
| Choose project | `composer.project` | `Ctrl+X Shift+K`, Ctrl+Alt+K | A new thread's page and the list |
| Choose machine | `composer.host` | `Ctrl+X h`, Alt+H | A new thread's page and the list |
| Switch to next machine | `composer.cycleHost` | None | A new thread's page and the list |
| Choose branch | `composer.branch` | `Ctrl+X j`, Alt+J | A new thread's page and the list |
| Start in a new worktree | `composer.workspace` | `Ctrl+X w`, Alt+W | A new thread's page and the list |
| Toggle terminal | `terminal.toggle` | Ctrl+T outside the terminal, `Ctrl+X t`, Alt+T | The page, its panes and the list |
| Pane menu | `pane.menu` | `Ctrl+X r`, Alt+R | A thread, its panes and the list |
| Search pane contents | `pane.choose` | / | An empty pane |
| Split left or above | `pane.splitLeft`, `pane.splitUp` | Unbound | A thread, its panes and the list |
| Split right | `pane.splitRight` | `Ctrl+X \`, Alt+\ | The page, the panes beside it, and the list |
| Split below | `pane.splitDown` | `Ctrl+X \|`, Ctrl+Alt+\ | The page, the panes beside it, and the list |
| Close pane | `rightPanel.close` | `Ctrl+X x`, Alt+X | The panes beside the page but the terminal |
| New terminal | `terminal.new` | `Ctrl+X n`, Alt+N | The terminal |
| Close terminal | `terminal.close` | `Ctrl+X x`, Alt+X | The terminal |
| Scroll terminal up or down a page | `terminal.scrollPageUp`, `terminal.scrollPageDown` | Shift+PageUp, Shift+PageDown | The terminal, while it has history to show |
| Scroll terminal to its start or its latest output | `terminal.scrollToTop`, `terminal.scrollToBottom` | Ctrl+Shift+Home, Ctrl+Shift+End | The terminal, while it has history to show |
| Zoom pane | `rightPanel.toggleMaximized` | `Ctrl+X z`, Alt+Z | The page, the panes beside it, and the list |
| Move pane edge left, right, up, or down | `pane.resizeLeft`, `pane.resizeRight`, `pane.resizeUp`, `pane.resizeDown` | `Ctrl+X Shift+←`, `Ctrl+X Shift+→`, `Ctrl+X Shift+↑`, `Ctrl+X Shift+↓`, Ctrl+Alt+Left, Ctrl+Alt+Right, Ctrl+Alt+Up, Ctrl+Alt+Down | The page, the panes beside it, and the list |
| Focus left, right, up, or down | `workspace.focusLeft`, `workspace.focusRight`, `workspace.focusUp`, `workspace.focusDown` | `Ctrl+X ←`, `Ctrl+X →`, `Ctrl+X ↑`, `Ctrl+X ↓`, Alt+Left, Alt+Right, Alt+Up, Alt+Down | The page, the panes beside it, and the list |
| Focus next pane | `workspace.focusNext` | `Ctrl+X o`, Alt+O | The page, the panes beside it, and the list |
| Focus previous pane | `workspace.focusPrevious` | `Ctrl+X Shift+O`, Ctrl+Alt+O | The page, the panes beside it, and the list |
| Choose messages, steps, and images | `thread.calls` | `Ctrl+X v`, Alt+V | The page, an agent's or side chat's pane, and the list |
| Choose links | `thread.links` | `Ctrl+X Shift+F`, Ctrl+Alt+F | The page, an agent's or side chat's pane, and the list |
| Copy thread reference or pull request link | `thread.copyReference` | Unbound | The page, an agent's or side chat's pane, and the list |
| Mark thread read or unread | `thread.toggleRead` | Unbound | The page, an agent's or side chat's pane, and the list |
| Previous or next turn | `thread.previousTurn`, `thread.nextTurn` | Unbound | The page, an agent's or side chat's pane, and the list |
| Git actions | `git.actions` | `Ctrl+X g`, Alt+G | A thread's page and the list |
| Open issues | `issues.open` | `Ctrl+X i`, Alt+I | The page and the list |
| Attach image from clipboard | `composer.pasteImage` | Ctrl+V, Ctrl+Shift+V; none in the desktop app, where Ctrl+V pastes and attaches an image pasted | The page and side chats |
| Preview or remove an attached image | `composer.openImage` | `Ctrl+X Shift+V`, Ctrl+Alt+V | The page and side chats |
| Find in current thread | `chat.find` | Ctrl+F | The page, an agent's or side chat's pane, a file, and the list |
| Settle or un-settle thread | `thread.settleCurrent` | `Ctrl+X s`, Alt+S | The page and side chats |
| Previous or next thread in the list, across projects | `navigation.previousThread`, `navigation.nextThread` | `Ctrl+X [`, `Ctrl+X ]`, Alt+PageUp, Alt+PageDown | The page, its panes and the list |
| Previous or next listed project | `navigation.previousProject`, `navigation.nextProject` | `Ctrl+X {`, `Ctrl+X }`, Ctrl+Alt+PageUp, Ctrl+Alt+PageDown | The page, its panes and the list |
| Go back | `navigation.back` | `Ctrl+X -`, Alt+- | The page, the list and panes except terminals |
| Go forward | `navigation.forward` | `Ctrl+X =`, Alt+= | The page, the list and panes except terminals |
| Jump to thread 1 to 9 | `thread.jump.1` to `thread.jump.9` | `Ctrl+X 1` to `Ctrl+X 9`, Ctrl+1 to Ctrl+9 | The page, the list and panes except terminals |
| New thread | `chat.new` | N | The list |
| New thread | `chat.newLocal` | Ctrl+N, `Ctrl+X n`, Alt+N | Ctrl+N in the message box. The other keys also work from panes except terminals. |
| New thread without a project | `chat.newWithoutProject` | `Ctrl+X Shift+N`, Ctrl+Alt+N | Anywhere but the terminal |
| Thread actions | `thread.actions` | . | The list, on a thread or draft |
| Thread actions | `thread.actionsCurrent` | `Ctrl+X .`, Alt+. | A thread's page |
| Delete thread or draft, or remove project | `thread.delete` | D | The list |
| Rename | `thread.rename` | R | The list |
| Regenerate title | `thread.regenerateTitle` | G | The list |
| Pin or unpin thread | `thread.pin` | P | The list |
| Settle or un-settle thread | `thread.settle` | S | The list |
| Set new thread defaults | `project.defaults` | S | The list, on a project |
| Archive thread | `thread.archive` | E | The list |
| Archive settled threads | `thread.archiveSettled` | Shift+E | The list |
| Mark unread | `thread.markUnread` | U | The list |
| Turn into project | `thread.turnIntoProject` | M | The list |
| Unarchive thread | `thread.unarchive` | U | The archive |
| Add project | `project.add` | A | The list |
| Hide or show the projects column | `sidebar.collapse` | `Ctrl+X ;`, Alt+; | The page, the list and panes except terminals |
| Hide or show the details column | `threadPanel.toggle` | `Ctrl+X '`, Alt+' | The page, the list and panes except terminals |
| Open settings | `settings.open` | `Ctrl+X ,`, Alt+, | The page, the list and panes except terminals |
| Form or join a group, or add a machine | `machines.pair` | None | The page and the list |
| Form a group with another machine | `machines.formGroup` | None | The page and the list |
| Join an existing group | `machines.joinGroup` | None | The page and the list |
| Create pairing link | `machines.createPairingLink` | None | The page and the list |
| Check for updates | `settings.updates` | `Ctrl+X Shift+U`, Ctrl+Alt+U | The page, the list and panes except terminals |
| Show keys | `keybindings.toggle` | `Ctrl+X /`, Alt+/, F1 | Anywhere but the terminal |

Where two commands share a key, Lithium runs the one available in the current view. Most page shortcuts also work from the projects list and return focus to the page. Sending, stopping and pasting stay with the conversation. In the list, use `n`, `s` and `.` on the marked row. On the page, `Ctrl+X .` opens actions for the current thread if it has a row in the list. A subagent’s thread appears under its parent and has no row of its own.

Some terminals send Enter for both Shift+Enter and Ctrl+Enter. Use Ctrl+J for a new line. To open an agent as the current thread, press Enter to open its pane, then Enter in the pane. If your terminal cannot send Ctrl+1 through Ctrl+9 or Alt+Shift+Enter, use `Ctrl+X 1` through `Ctrl+X 9` or `Ctrl+X !`.

To change keys, write rules in `keybindings.json` in the state directory. The file is a JSON array. Each rule names a single `key` combination, a `command` from the table and an optional `when` condition. The built-in two-key sequences work only in the terminal interface. Custom rules accept one key with any modifiers. Binding `Ctrl+X` yourself turns off the guide and two-key shortcuts so your binding still works.

```json
[
  { "key": "f2", "command": "sidebar.toggle" },
  { "key": "f3", "command": "commandPalette.toggle", "when": "!terminalFocus" }
]
```

- A key is modifiers and a key joined by `+`. The modifiers are `ctrl`, `alt` or `option`, `shift`, `cmd` or `meta`, and `mod`, which is Ctrl here. The key is a character or a name such as `enter`, `esc`, `tab`, `space`, `up`, or `f5`.
- A `when` joins the names `composerFocus`, `editableFocus`, `composerEmpty`, `terminalFocus`, `terminalOpen`, `turnRunning`, `draftThreadRoute`, `true`, and `false` with `!`, `&&`, `||`, and parentheses.
- A rule for a command replaces every default key of that command, including its Ctrl+X sequence and Alt shortcut. A command no rule names keeps its own.
- A rule whose `when` is `false` leaves its command with no key.
- A rule that cannot be read is passed over with nothing said, so check the keys view after a change. The file is read again within a second of each change.

## Running as a service

In **Settings > Machines**, choose this machine or a connected one and turn **Start server at login** on or off. This controls the background server. Signing in opens neither the desktop app nor a terminal window. After a reboot, you may need to sign in on that machine before connecting. With startup off, open Lithium or start `lithiumd` there before connecting. Lithium asks for confirmation before turning startup off remotely.

Changing this setting leaves the current daemon and its work running. Turning startup off preserves the service settings. Turning it on reuses those settings or creates a service from the running daemon. A foreground daemon stays in the foreground. To switch to the service immediately, finish any active work, stop the foreground daemon and run `lithiumd service restart`.

To install or replace the service explicitly, restart it or remove it, use these commands.

```sh
lithiumd service install [--kind (controller | worker | both)]
lithiumd service install --keep-settings
lithiumd service restart
lithiumd service uninstall
```

`install` writes a systemd user unit on Linux, `~/.config/systemd/user/lithiumd.service`, in `$XDG_CONFIG_HOME` where that is set, or a launchd agent on macOS, `~/Library/LaunchAgents/lithiumd.plist`. It has the service start at every login and starts it at once. The service manager starts the daemon again five seconds after it ends by itself.

- **Your shell's `PATH`.** A service manager gives a service none of what a terminal's shell sets up. So the service runs `lithiumd --login`, which first asks your login shell for `PATH` and takes it. The daemon then finds `claude`, `codex`, `agy`, `git`, and `gh` as a terminal does, where a tool manager such as mise supplies them.
- **Settings.** `install` writes `LITHIUM_LISTEN`, `LITHIUM_HOME`, and `LITHIUM_SOCKET` into the service, each as it is set where `install` runs, and the service's daemon takes them from there alone. To change one, run `install` again with every setting the service should have, as `LITHIUM_LISTEN=192.0.2.7:7300 lithiumd service install`. One left out is dropped. Without `LITHIUM_LISTEN`, your own Tailscale devices can discover a fresh installation. If Tailscale is installed, the service records `tailscale-after-kind`. Accepting pairing requires a separate choice. An explicit address enables listening immediately unless a previous installation explicitly disabled it. Local network access always requires an explicit choice.
- **Taking a service over.** `install --keep-settings` installs the service for the program it is run from and keeps the settings the installed service has, read back from its file. It takes none from where it runs and adds none, so another installation can take the service over from a shell that has none of them set. `LITHIUM_SERVICE` still says which service that is. Whether the service starts at login is kept as well: one that is turned off stays off and is not started, nothing running is stopped, and the daemon starts when an interface opens. The machine's kind stays as it is, so `--kind` does not go with it. Where no service is installed, or its file gives a setting in a form `install` does not write, as one edited by hand may, the command says so and changes nothing. It is not available on Windows yet.
- **Kind.** `--kind` saves the kind before starting the service. Omit it to keep the current choice. A service installed with `LITHIUM_LISTEN=tailscale` keeps listening across upgrades.
- **Upgrades.** The service follows the installer’s link through `current`. When you update the daemon and agree to restart it, the service uses the newly selected binary.
- **Restarts.** A restart ends every running turn and every process in the threads' terminals. Nothing restarts the service but you, or `lithium update` once you agree.
- **The log.** On Linux it goes to the journal, read with `journalctl --user -u lithiumd.service`. On macOS it goes to `~/Library/Logs/lithiumd.log`.
- **While signed in.** With startup on or off, agents and thread terminals keep running when you close both apps, lock the screen or let the display turn off. Logging out or shutting down can interrupt work.
- **On macOS, run `install` from a terminal, not through an agent.** launchd reads a changed agent file only by letting the agent go and taking it again. That is two requests, and an agent's command ends with the daemon before the second is made.

## Pairing machines

On a new machine choose **Form a group with another machine** if you already run Lithium on one computer, or **Join an existing group** if your computers already work together. Find these commands with `Ctrl+P`, open **Settings > Machines > Form or join a group**, or press Enter on an unpaired controller’s home screen. An existing member offers **Add machine**. Connect only your own trusted machines. Members can open each other’s conversations, files and terminals.

When forming a group, choose either machine as the **hub**. Pick a machine that stays online. When joining, check the group’s hub and member names. To see the catalogue and open threads, the new machine needs a route to the hub and the computers hosting the work. Then choose [how you’ll use this machine](#what-a-machine-is-for), review any changes to listening and confirm. A new controller can connect out without opening a listener for work unless you make it the hub. A failed join never starts another group.

**Tailscale (recommended)** lists standalone machines when forming a group and groups when joining. Each group appears once, even when several members answer. A member that accepts pairing takes precedence, with the hub preferred when possible. If Tailscale is unavailable, install or start it, sign in with the same account on both machines and choose **Check again**. You can switch to **Local network** at any time before pairing.

A machine can appear here before it accepts pairing. To allow pairing without a code, choose **Allow my Tailscale devices** in **Settings > Machines** there. To keep requiring a code, use a pairing link. On a fresh machine with no display, `lithiumd service install --kind both` enables Tailscale pairing if Tailscale is installed. For an existing service, run `lithium pair --reachable-by tailscale` to allow devices on your account.

**If pairing fails**, confirm Lithium is running on the other machine. Check **Settings > Machines > This machine > Listening at** and that the other machine’s firewall allows TCP from this machine on the listed port, normally 7300. Check that the hub is available. Reviewing a pairing requires an updated daemon on both machines and on the hub. Compare the running versions in **Settings > Updates**. If the group runs Dev and the new machine runs Stable, switch the new machine to Dev, check for updates and install the offered build. Changing the channel alone leaves the old version running.

**Local network** uses a pairing link. Lithium sends no discovery requests on your LAN and publishes no local discovery service.

1. Connect both machines to the same trusted network. On the new computer, choose **Local network**.
2. On the other computer, open Lithium and dismiss Welcome with Esc if needed. Press `Ctrl+P` and choose **Create pairing link**. Choose **Local network** if offered. If prompted, confirm that Lithium can keep listening on local networks.
3. Choose **Copy pairing link**. Keep it private. It works once for five minutes. To revoke a link, open **Settings > Machines** and select this machine.
4. Paste the link on the new machine and press Enter. You can also enter the address and code separately. Check the invitation before confirming. Backing out of the review leaves the link usable.

Lithium checks the selected machine and group again when you confirm. If the group changed, review the invitation again. If an attempt fails after confirmation, you may need a fresh link. To stop listening on local networks, open **Settings > Machines**, select this machine and turn off **Local network**.

The command line retains its automatic choice when pairing two standalone machines. The machine accepting the connection becomes the hub regardless of [kind](#what-a-machine-is-for). To designate a hub in advance, open **Settings > Machines** on a machine that [accepts connections](#how-a-machine-can-be-reached) and choose **Make this machine a hub**, or run `lithium pair --create-group`.

The hub publishes membership, [preferences](#shared-preferences) and [projects](#where-a-project-lives). Check the current hub in **Settings > Machines** or with `lithium pair --hub`. A new machine can join through any listening member that can reach the hub. The hub must confirm each addition or removal.

If the hub goes offline, members keep their last confirmed group. You can start Lithium, open threads on reachable machines and delegate work directly between them. Any member can still manage updates, release channels, startup at login and kind on a directly reachable machine when both have each other switched on. No machine takes over automatically.

```
lithium pair --hub
lithium pair --create-group
lithium pair --move-hub <name>
lithium pair --recover-hub --confirm
lithium pair --join-replacement <name> <pairing-link>
lithium pair --allow <name> [--kind <kind>]
lithium pair <name> <ip:port> <code> [--kind <kind>]
lithium pair <name> <pairing link> [--kind <kind>]
lithium pair --tailscale [<device> [<name>] [--port <port>] [--kind <kind>]]
lithium pair --list
lithium pair --forget <name>
lithium pair (--switch-off | --switch-on) <name>
lithium pair --revoke <number>
lithium pair --kind
lithium pair --kind (controller | worker | both) [--of <name>]
lithium pair --reachable-by (code | tailscale)
lithium pair --lan (on | off)
```

Open Settings with `Ctrl+X ,` and choose **Machines**. This page offers **Form or join a group** on a new machine and **Add machine** on an existing member. It lists each member with its kind and availability in the group. The first machine row shows the name the group knows this machine by, followed by **(this machine)**. Until it learns that name, the row reads **This machine**. Click the row or press Enter to change the local kind and pairing settings, see listening addresses or revoke unused codes. Esc returns to the list.

- **Online** means the machine has a live Lithium connection to at least one member. For example, two controllers connected to the same desktop see each other as Online.
- **Offline** means Lithium can account for every possible connection to the machine and there are none.
- **Unknown** means Lithium cannot tell. This can happen if a member that could report a connection is unreachable or running an older version.

Open another member to see its known connections, the direct connection to this machine, its addresses and its settings. Switching a member off here still lets you see whether it is online elsewhere. Availability does not change where you can run threads or send work. **Add machine** offers standalone machines running Lithium on your Tailscale account and pairing by link.

Members receive changes from the hub over an encrypted connection. A machine can follow the hub even if it accepts no incoming connections. Press **r** to refresh the list and retry failed connections.

A fresh machine defaults to **Both** when you pair. You can change it in its settings or specify `--kind` when pairing from the command line. For example, `lithium pair --tailscale desktop --kind controller` connects to the desktop and configures this computer to send work only. The setting takes effect before pairing and stays even if pairing fails.

For command-line pairing, use `lithium pair --allow <name>` on a listening machine. This prints a one-use code and link. On the other machine, run `lithium pair <name> <pairing link>` or `lithium pair <name> <ip:port> <code>`. The command line can retain secrets in shell history, so use **Paste a pairing link** to avoid recording them. Use `--revoke <number>` to cancel an unused link.

The link contains the first machine’s listening addresses and code. A daemon supporting `pairing_links` tries the addresses in order until one pairs. An earlier version 16 daemon receives only the first address. The machines prove the code in a Noise handshake and learn each other’s public keys. Subsequent connections use those keys.

- `--list` shows each member, its kind, addresses, availability, known connections and local switch.
- `--forget <name>` removes a member for the whole group. Move the hub first if you want to remove it. Offline machines can still trust a removed member until they catch up. Pair again to add it back.
- `--switch-off <name>` stops this machine from connecting to that member and asks tasks delegated there from here to stop. The member stays in the group and can still connect here. Use `--switch-on <name>` to reconnect.

### Moving or replacing the hub

**Planned move.** On the current hub, open **Settings > Machines**, choose a reachable member that accepts connections and select **Transfer hub**. You can also run `lithium pair --move-hub <name>`. Keep every member switched on at both hubs so cached listings and usage can transfer. Only the two hubs need to be online. Group changes pause during the transfer. The current hub signs the move and retires before the new hub takes over. If interrupted, repeat the command on the original hub. Members that were offline can verify the move with the new hub even if the previous one is gone.

**Permanent loss.** On one surviving member that accepts connections, run `lithium pair --recover-hub --confirm`. This creates a replacement group from that machine's last confirmed settings. It cannot restore anything held only on the lost machine.

Each other machine must explicitly join the replacement group, including the former hub if it returns. For each one, run `lithium pair --allow <returning-machine>` on the new hub. On the returning machine, run `lithium pair --join-replacement <name> <pairing-link>` with the new hub's name and the fresh link. Its local files and threads stay in place.

### What a machine is for

Each machine's kind determines where work runs.

- `both` sends and takes work. You can start new threads in its checkouts.
- `controller` sends work to other machines and runs no new agent turns. You can read existing threads. When switching to Controller, active turns can finish and queued messages wait until the machine can run work again.
- `worker` takes delegated work and cannot send work to other machines. Its checkouts are available to agents. You can open existing threads there, including with `lithium --on <machine> --thread <id>`. A delegated thread appears under its parent. New tasks remember which machine accepted them, so reusing its name on another machine cannot redirect the task. Tasks from before the upgrade use the name they recorded. Start your own conversations on a machine set to Both.

`lithium pair --kind` shows local and reported kinds. Use `lithium pair --kind controller`, `lithium pair --kind worker`, or `lithium pair --kind both` to change this machine. Add `--of <name>` to change a member. Changing roles keeps existing connections and pairing settings.

Each machine reports its kind and listening addresses to the group. Changing kind leaves the hub role alone.

### Where a project lives

A project belongs to the group. Its name, defaults and actions, including the [setup command](#a-projects-setup-command), apply across its checkouts. Each checkout is a folder on one machine. Git and the local files determine what is in it. You can share [selected private files](#project-environments) across checkouts. All other files stay where you put them.

- **Add a checkout.** Press `Ctrl+L`, then A, and choose the machine and folder. Lithium groups clones by the primary Git remote. Folders without a matching remote stay separate. Add a local project while the hub is offline and you can use it immediately. It registers automatically when the hub returns.
- **Ask an agent to set up a checkout.** With full access outside plan mode, an agent can use `project_checkout` to find this project's checkouts on a linked worker or a machine set to Both. With a folder, it registers a matching Git checkout or clones into a new or empty folder. It leaves existing changes in place. The folder can be an absolute path or start with `~/` for that machine's home directory. The agent can delegate work using the returned project ID.
- **Choose a default.** In **Settings > Projects**, select a project and choose **Preferred machine** for new threads. It must be set to **Both**. Changing the preference or other shared project settings requires the hub. Existing threads stay on their original machines.
- **Choose for one thread.** Press `Ctrl+X h` in a new thread to see eligible checkouts and their branches. If the preferred machine is unavailable, Lithium offers other reachable checkouts. Choosing one leaves the preference unchanged.
- **Remove a checkout.** In **Settings > Projects**, open the project, choose the removal action for the checkout and review the confirmation from its machine. Removing the entry also deletes its threads from Lithium. Files on disk and provider sessions stay in place.

For an agent's checkout request, Lithium sends the primary Git remote address without credentials and any chosen path directly to the destination over the encrypted link. The agent receives matching folder paths and project IDs. Git on the destination fetches from the remote using its own settings and sign-in. Use an HTTPS or SSH remote such as `git@example.org:team/project.git`. Local paths and remote helpers cannot identify a project to clone on another machine.

### How a machine can be reached

How another machine proves itself when it pairs with this one is a setting the daemon keeps, with two values:

- `code`. A machine pairs with it by code, and the members of its group link to it.
- `tailscale`. As `code`, and a device signed in to Tailscale as the same user pairs with it with no code.

`lithium pair --reachable-by <value>` changes the pairing policy immediately and remembers it. A saved choice of `code` still requires a code. On first launch the apps explain any new listener before pairing. A link over Tailscale can enable code-only listening on Tailscale without enabling LAN access. The command line’s explicit `--kind` on a fresh installation allows your Tailscale devices if Tailscale is installed.

`lithium pair --lan on` lets the daemon listen on local networks. `lithium pair --lan off` returns it to its previous listening addresses. This choice survives restarts. Local network pairing requires a code or a link. When Tailscale pairing is enabled, your own Tailscale devices can still pair without a code. A daemon without the `pairing_links` capability needs an update before you can change this setting.

`LITHIUM_LISTEN` can set explicit listening addresses separated by spaces or commas. Explicit addresses take precedence over the local network setting. Use an IP address and port, `tailscale` or `tailscale:<port>` for the machine’s Tailscale address, or `lan` or `lan:<port>` for all IPv4 interfaces. The default port is 7300. A LAN listener accepts connections from loopback, private and link-local IPv4 addresses and the Tailscale range. It advertises the Tailscale address and the address used for the default route, checking them every minute. Each listener allows up to 16 simultaneous handshakes from one address and 256 in total.

### Pairing over Tailscale

`lithium pair --tailscale` lists the devices on the tailnet that are signed in to Tailscale as the same user as this machine. `lithium pair --tailscale <device>` adds one to the group, with no code and nothing to do on the other machine, provided that machine is set to be reached by `tailscale`.

What proves that the two machines belong together is Tailscale's word, on each machine, that the other is signed in as the same Tailscale user. That is the price of pairing in one step. Anyone who can add a device to that Tailscale account, and any program running on one of its devices, can pair with these machines and run agents on them as their user. Pairing by code stays for machines that are not on the same tailnet as the same user.

Lithium uses `tailscale status` and `tailscale whois` to list devices, pair, find its listening address and recognize group members. It reads none of Tailscale’s files. When you select Tailscale, the app asks your own online devices on TCP port 7300 which run Lithium. Both ends check Tailscale ownership. Devices tagged or shared from another tailnet are excluded. A fresh daemon can answer these requests on its Tailscale address before pairing is enabled. This listener accepts only discovery. An explicit empty `LITHIUM_LISTEN` disables it.

Discovery returns the machine’s name, public key, kind, pairing availability and, where present, the group identifier, hub and member names over an encrypted connection. The local daemon uses a temporary identity for discovery. No projects or conversations travel in a preview. The command-line device list also shows devices without Lithium and marks paired devices even when they are offline or have no listening address.

Lithium keeps a member's Tailscale device ID alongside its public key in `group.json` and shares it only over encrypted group connections. For older groups and code pairings, Lithium learns missing IDs when the machines next exchange group membership with Tailscale available. Until then it can match known listening addresses. A device ID helps identify a machine after a rename or address change. It grants no access. Removing a member clears its device ID.

### Where agents may work

Showing a member's threads is one thing. Letting a machine's agents work on another, delegating tasks to it and reading its threads, is another, and the kinds of the two machines alone decide it. There is nothing to switch on:

| The machine whose agents ask | The other machine | Its agents may work there |
| --- | --- | --- |
| `worker` | any | never |
| `controller` or `both` | `controller` | never |
| `controller` or `both` | `worker` or `both` | always |

A task already delegated runs to its end whatever kind is set afterwards.

### What pairing keeps

Each member keeps the following files under `userdata/machines/`, private to your account.

- `key` holds this machine's private key. Pairing codes stay in the daemon's memory. The daemon logs neither keys nor codes.
- `reachable.json` holds this machine's kind, pairing policy and optional local network setting. A machine set to be reached by nobody in Lithium 0.19.2 or earlier starts as a controller with listening disabled.
- `group.json` holds membership, public keys, addresses, kinds, the hub and signed moves, shared preferences, project settings and favorite models. Local names and switches stay on this machine.
- `catalogue-<public-key>.json` holds one machine's last confirmed listing. Each owner reports to the hub, which shares the listings with members. They include project and scratch paths, repositories and settings, thread IDs, start IDs, titles, agents, branches, dates, relationships, unread and archive state, linked issues and pull requests, and [hourly usage](#tokens-and-cost). A disconnected thread's activity is unconfirmed.

Only the owner stores the conversation, images, tool output, worktrees, terminals and provider sessions. The parent of a delegated task keeps the result. Drafts stay with the interface. The catalogue lets you find a thread while its owner is away, but you need the owner to read it.

Daemons also share reports of live connections over encrypted links, identifying members by public key. These reports can pass through several members. Each daemon keeps them in memory until the link closes. They contain no threads, projects, local names or switches.

## Working on Lithium

### Layout

The main Cargo workspace has eight crates. The desktop app has its own workspace. `apps` holds each program a person opens to use Lithium. `crates` holds the daemon, what the apps share, and the tools that test them. Nothing in `crates` depends on an app, and no app depends on another, so the daemon never needs an interface's libraries and a new app brings its own.

- `apps/tui`, the program `lithium`, is the terminal interface, built on OpenTUI. It reaches the daemons through the client crate, and depends on nothing else of the daemon's but the protocol crate.
- `apps/gui`, the program `lithium-gui`, is the desktop app, built on GPUI, Zed's interface toolkit. It is a Cargo workspace of its own, with its own lockfile, because GPUI needs a newer Rust than the rest; the main workspace leaves it out, and `bin/check` never builds it. It reaches the daemons through the client crate. [The desktop app](#the-desktop-app) says how to build and check it.
- `crates/protocol`, the crate `lithium-protocol`, holds the messages the daemon and its clients exchange, one JSON message per line. It opens no sockets. Its doc comments give what a client needs beyond the names and types, such as when a message is sent and what an absent field means.
- `crates/local`, the crate `lithium-local`, holds where this machine's daemon and its clients meet, how each side makes the connection, and who is at the other end. What is particular to a system is in a file of its own, `unix.rs` for Linux and macOS.
- `crates/daemon`, the program `lithiumd`, is the daemon. Under `src`, `claude`, `codex`, and `antigravity` each speak to one provider. `child` runs a provider's program as a child process. `terminal` keeps each thread's terminals, `service` installs the daemon as a service, and `machines` holds pairing, the group, and the links between machines. `tools` serves the daemon's own tools to agents by the Model Context Protocol, and `linear` is its connection to Linear.
- `crates/client`, the crate `lithium-client`, is what every client knows of the daemons it reaches, apart from drawing: the links to each daemon, reconnecting and catching up after a drop, matching each answer to what was asked, and the one copy of the threads followed, the accounts, the models, and the machines. It also holds the commands every app runs, the keys that run them, the reading of `keybindings.json`, and where a key goes among the dialog, the columns, the panes and the page, each app saying only what is showing and what each part does with a key it is offered; what search lists, ranks and explains, and what the keys view lists; how projects group, and the projects list's rules: the order of its projects and threads, the project a new thread is placed in at home and what home's headline says, which row is chosen as the rows move, where cycling and jumping go, what it asks the user, the visits Back and Forward step through, and when the page's thread is marked seen; Lithium's palette and the user's choice of theme; which columns show beside the page, and which the user has shown, kept in `interface.json` for both apps; how both apps start a missing daemon and share it, and the first launch dialog's rows, words and keys; what each app says of a daemon it cannot use, whether not running, of another protocol, dropped or yet to catch up; how a thread stands, on its page and in a list of threads, with its word, its color and its turning mark; what the page's bar says, in what order, and which parts it drops first where it is narrow, each app measuring in its own unit; what a conversation shows of a thread, apart from drawing it: how the agent's work folds, what the **Tool calls in chat** preference leaves out, the words of its notes and task cards, and what the activity line says; what the choosers of model, effort, permissions, machine, branch, project and text generation model list and what a choice in them takes, and what the folder browser lists of a machine's folders as the path is typed; what the row under a new thread's box says of where it will run, and which folder's Git standing it needs; the options the apps start with; and Settings, apart from drawing: its sections and what typing on its first page finds, the rows of each page the apps share, the preferences kept on this machine in `interface.json` and `tool-calls`, the last project used among them, how a group default, a preset and this machine's override make the value in force, and the rows and steps of **Updates** and of **Projects**, with a project's setup command and its environment, whose secret is held only by a field that never shows it. So a setting changed in one app reads the same in the other. It depends on the protocol, local and update crates and on nothing of a terminal's. A native app reaches it through `Client`, which runs the library on a thread of its own: the app posts commands that return a ticket at once, reads owned snapshots, and is told what moved through an observer it implements. The terminal interface assembles the library by hand.
- `crates/update`, the crate `lithium-update`, knows what installed Lithium, the install script or mise, from where a program is. For the daemon and the update command it reads what is installed, has the install script select what a release changes, has that owner install it and removes the versions nothing uses. It tells the client crate which version is installed and where its daemon is, for an app that starts a daemon or replaces itself after an update. What is particular to mise's packages is in `mise.rs`.
- `crates/reach`, the crate `lithium-reach`, is the tool `bin/check` watches the programs with, and `bin/check-gui` the desktop app. Its rules are in `crates/reach/src/allowed.rs`.
- `crates/testing`, the crate `lithium-testing`, is support for the other crates' tests. No program links it.

### Building

OpenTUI's Rust crate links a prebuilt native library. Fetch it once:

```sh
bin/fetch-opentui
```

The script downloads the archive for this machine, checks it against the SHA-256 pinned in the script, and unpacks it into `.native/opentui`. The terminal interface draws with it, and the desktop app uses its terminal emulator. Both link the library's shared form and never its static archive, because the library carries FFmpeg under the LGPL, which asks that whoever receives Lithium can replace it. Nothing is installed outside the repository.

To check or package either app, put Node.js on `PATH`. The main CI job uses Node.js 26. Two development scripts use it, `bin/check` to run checks and `bin/crate-notices` to collect licence notices. Neither script needs npm.

On Linux and macOS, `bin/package lithiumd 0.29.0` builds only the daemon and `bin/package lithium 0.30.1` builds only the terminal interface. These are example package versions. With no arguments a local source build makes both at the development version. Each archive has one folder named `<package>-<version>-<platform>` and a SHA-256 file beside the archive in `target/dist`. The supported platforms are `linux-x64`, `linux-arm64` and `macos-arm64`.

- The daemon archive contains `bin/lithiumd`, `install.sh`, Lithium's license, Rust dependency notices and notices for the T3 Code text and LiteLLM prices. On macOS the command links to the executable in `lib/Lithium.app`.
- The terminal archive contains `bin/lithium`, Lithium's license, Rust dependency notices and the native library and notices under `lib/opentui`.
- The separate Windows build keeps the combined archive with `install.ps1`, `lithiumdw.exe` and `opentui.dll` alongside the programs.

Run any program with `--version` to see its own version. `--package-info` also reports the thread and machines protocol numbers used at connection time.

`bin/crate-notices` collects notices from the locked Rust packages for the build platform. If a crate omits its license file, put the upstream notice in `licenses/<crate>-<version>` in the source tree with the source URL at the top. Use the exact commit recorded in the crate's `.cargo_vcs_info.json`. Where the repository holds no licence text, or not that commit, say so under the URL and give what the package declares. Under a crate licensed under the MPL, it also says where the crate's source is. `bin/check`, `bin/check-gui`, `bin/package` and `bin/package-gui` check for missing notices offline.

The archive runs wherever you unpack it. The terminal interface finds OpenTUI's library relative to its executable, resolving links so it also runs through a tool manager's shim. A source build uses the absolute path from `.cargo/config.toml`.

On macOS the daemon runs inside an app because macOS keeps a folder permission, such as reaching `~/Documents`, against a bare program's path, and each version unpacks into a folder of its own. A bare daemon would be asked again after every upgrade. An app keeps the permission against its identifier and signing team, wherever it is. The login service starts the daemon by its path inside the app, never through the `bin/lithiumd` link, so that Login Items lists it as Lithium. `bin/package` signs what goes into the archive:

- `LITHIUM_MAC_SIGN_IDENTITY` names the signing identity, as `security find-identity -v -p codesigning` lists it. With none, everything is signed ad hoc and the script says so. Only a Developer ID keeps the permission across upgrades.
- `LITHIUM_MAC_NOTARY_PROFILE` names a keychain profile that `xcrun notarytool store-credentials` made. Setting a profile requires a Developer ID Application identity. The script sends the library, the app, and the interface to Apple's notary service and makes no archive unless Apple accepts them.

### Checking

```sh
bin/check
```

It fetches the native library if it is missing, checks formatting, runs Clippy with warnings denied, runs every test and checks that the Rust dependency notices can be collected.

On Linux it checks that disabled providers stay idle, then runs conversations with the test agent and a stand-in for `claude`. No provider installation or login is needed. The check watches every file the programs open, every program they start and every address they reach. It fails on a socket that is neither Unix nor Internet, a connection or a message to anywhere but the daemon's own socket or the C library's cache of who the user is, or a file opened in the home directory outside Lithium's own places. Its last line says what was observed. On macOS nothing is observed, the check still passes, and the last line says so.

It also compares the daemon's types for Codex with the schema the `codex` on `PATH` prints, and reports the result in one line. That comparison never fails the check.

The same check runs on Linux in GitHub Actions for every pull request and every push to `dev` or `main`. The workflow pins the Rust compiler to match the Linux development machine so formatting and lints agree with a local run. Move the pin in `.github/workflows/check.yml` when that compiler moves. The runner has no `codex`, so the Codex comparison there says so. A repository ruleset requires `bin/check` on `dev` and `main`. A separate [Windows check](../.github/workflows/windows.yml) runs Clippy and the tests on the same events. Windows is experimental. Its result is advisory, pull requests and watches do not wait on it, and the release trigger follows only the Linux check.

### The desktop app

The desktop app needs Rust 1.100 or newer, as GPUI follows the newest stable Rust; `rust-version` in `apps/gui/Cargo.toml` says which. The rest of Lithium keeps building with the Rust the development machines run. On Linux, GPUI's build links the libraries of `xkbcommon`, `xcb`, Wayland, fontconfig and FreeType, which a desktop system has. Build and run it from its folder, with that Rust's cargo first on `PATH`:

```sh
cd apps/gui
cargo run
```

It takes the terminal interface's `--on <machine>`, `--agent <name>` and `--thread <id>`, parsed once in the client library (`crates/client/src/launch.rs`), so `cargo run -- --agent test` opens a new thread on the built-in test agent.

```sh
bin/check-gui
```

It fetches OpenTUI's native library as `bin/fetch-opentui` does, checks the app's formatting, runs Clippy on the app's own code with warnings denied, builds the app and runs its tests, with whichever cargo is first on `PATH`, and stops with a plain message where that cargo is older than the app needs. The crates the app shares with the rest are linted by `bin/check`. The same check runs in GitHub Actions on Rust 1.100.1 for every pull request and push that changes the app, the crates, the root manifest or lockfile, or the library's pinned fetch. Move that pin in `.github/workflows/check-gui.yml` with the app's `rust-version`.

On Linux its last step watches the app as `bin/check` watches the terminal interface. It builds the daemon and the watcher into `target/check-gui`, starts a daemon of its own, and takes the app through a conversation with the test agent: it opens the app with `--agent test`, starts a thread, sends a message, shows the reply, opens the changes and a terminal, Settings and the usage dialog, and quits. Before typing, the check finishes a turn on a thread of its own over the daemon's socket and presses the key that jumps to that thread until the daemon hears the app mark it seen, which shows the window has the keyboard. The app is shown on a desktop of the check's own, in a runtime directory of its own: a Wayland compositor whose only screen is a virtual one, and a session bus and a system bus that run no services, on which every message the app sends is heard. The compositor is `sway` without a screen where it is installed, and otherwise Hyprland nested in the Wayland session the check runs in, which shows no window there. Keys are typed with `wtype`, and the buses are run with `dbus-daemon` and heard with `dbus-monitor`. The step fails on anything the terminal interface may not reach, apart from the compositor's socket and the two buses; in the home directory, the places where fontconfig, the Vulkan loader, Mesa and xkbcommon look for the user's fonts, drivers, shaders and compose keys; and on the buses, anything but the bus itself, the desktop portal's settings, whether a screen reader listens, and the power profile. Where no compositor, `wtype` or bus can be found, it passes and its last line says that what the app reaches was not observed.

With the newer Cargo on `PATH`, `bin/package-gui 0.4.2` builds the individual Linux desktop app archive and checksum. Its folder, `lithium-gui-<version>-<platform>`, contains these files.


- `bin/lithium-gui`, the desktop app.
- `lib/lithium-gui/opentui/`, OpenTUI's shared library, which the app finds beside itself as the terminal interface finds its own, with the library's notices.
- `lib/lithium-gui/LICENSE.md`, Lithium's license, and `lib/lithium-gui/licenses/Rust`, the notices for what the app's lockfile compiled, which say where the source of each crate under the MPL is.

Unpacked into an empty folder, the app runs from there, with no setting. An app unpacked on its own can use a running daemon. To start one automatically, install the app alongside `lithiumd`. `bin/check-gui` checks that every crate the app compiles has its notice, as `bin/check` does for the rest.

For each Linux release, `bin/release-files check` combines the verified daemon and desktop app with their notices, installer and inventory in `lithium-desktop-<platform>.tar.gz`. The visible **Install Lithium** link opens the desktop binary in setup mode. It runs the included installer against the extracted files and opens the installed app. The download has a checksum of its own. Updates still use the individual archives.

`lithium-gui launcher install` lists the app in the desktop's app launcher, with `lithium-gui.desktop` in `$XDG_DATA_HOME/applications`, or `~/.local/share/applications`. Its entry starts the app by the path the command was run by, links kept, as `lithiumd service install` names the daemon to the service, so run it through the link an install keeps, not a version's folder. The entry has no icon, as the app has none yet. `lithium-gui launcher uninstall` removes the entry where it starts this app, and leaves one that starts another.

The window is a shell and the views that fill it. The shell, `apps/gui/src/shell.rs`, lays the frame out as the terminal interface lays out its screen, offers each key to the shared command table (`keys.rs`) and then to what has the keys, runs its own commands, names the keys of what has the keys where that view is, as the terminal interface does (inside the projects column, under a dialog's panel, or at the foot of the pane the view is in: the page's and the details column's on one line under the message box, and a pane beside the thread its own, whether or not it has the keys), draws confirmations, and carries out what views ask (`shell/asks.rs`). `apps/gui/src/feature.rs` holds the contract every view is built to, and its module doc is the guide to building one. In short:

- **A view** is a GPUI entity that draws itself and implements `View`, whose every method has a default. **A feature** is a view the window has one of in one place, the projects column, the page, the activity line, the request that asks over the message box, the message box, the details column or a dialog: it also implements `Feature`, which names its `Place` and makes it, and it is added with one line in `apps/gui/src/features/mod.rs`. Two views may own one owner's commands, as the page's conversation and the request share the conversation's, each running those it can (`available`).
- **A view that shows more than once**, a conversation, a diff, a terminal or a file, implements `View` only and is made with a constructor that takes what it shows. The page or a pane holds it as a child view. A kind of pane meets the view that draws it in one place, `apps/gui/src/panes.rs`, whose module doc says how to add one: a view, its pane keys in `key_state`, a focus handle it keeps, its keys in `key`, and one arm in `view_of`. The `match` there names every kind. Panes are opened with `Ask::OpenPane` and found by what they show (`PaneOf`). While a pane has the keys, the commands its kind reaches run on its view before the page's, and a command of the thread's that it lets through takes the keys back to the thread's pane, by the rule both apps read from the client library (`Answers` and `returns_to_thread` in `crates/client/src/keys`). The shell holds every view by its entity, never by its type.
- **The workspace** of a thread's panes, its arrangement, sizes, focus and zoom, opening, focusing and closing a pane, and the layout kept for each thread in `interface.json`, belongs to the client library (`crates/client/src/panes.rs`), which both apps read. So do the pane menu's rows and lists (`panes/menu.rs`), what a new pane offers and the files the replies shown name that "Show in this pane" adds to it (`panes/offers.rs`), and the last arrangement that undo restores (`panes/arrangement.rs`). The desktop app lays the panes out in pixels (`shell/workspace.rs`) where the terminal interface lays them out in cells, draws the pane menu over the pane with the keys (`shell/controls.rs`), and draws a handle over each line between panes that the pointer drags (`shell/dividers.rs`); the kept sizes are proportions, so a thread arranged in one app comes back the same in the other.
- **It reads** the client library's `Snapshot` through `Daemons::global(cx).snapshot()`, what the window shows (the page's thread or new thread, the panes, and the notes said on the page) through `Showing::global(cx)`, and the look through `Look::global(cx)`. The shell alone tells the library what the window shows, with `Client::show`.
- **It hears** everything in `View::heard`: each notice once the snapshot holds it, the link starting, failing, dropping or coming back, what the window shows moving, a word another view said, and a confirmation the user went on with, by which of its named choices. It calls `cx.notify()` only when what it draws from moved. The columns and the page are drawn as cached views, so one redrawing leaves the others alone. The activity line and the message box size to what they hold, which a cached view cannot, so they are drawn on every frame the window draws and must stay cheap to render.
- **It sends** through `Daemons::global(cx).client()`, whose commands return a ticket at once. The outcome comes back to every view as a `Notice::Answered` with that ticket.
- **It asks the shell** by emitting an `Ask`: show a thread, start or enter a new thread, run a command, put up a dialog with what it is to show (`Opening`), ask for a confirmation (`Confirmation`: the question, what going on costs, and a button for each named choice, the safe one first and chosen as it opens), say a note on the page, open a pane, or pass a word to the other views.
- **A dialog** is a feature at `Place::Dialog` whose `OWNERS` name the kinds of dialog it is shown as. It sets itself up only in `View::opened`, from the `Opening` it was put up with, and lets go in `View::put_away` of what it held only while it showed, however it went; the palette's opening carries every listed command with its title, its key, its slash command, what it acts on and why it cannot run, and the keys of what had them. The layer under a dialog takes every click.
- **Preferences** kept on this machine are read and written by `apps/gui/src/preferences.rs`, from which every view reads the value in force; Settings changes them and says `Word::Preferences` when one changed. A view that draws from one follows it where `preferences::moved` says it heard that word or a change to the group's values, which another app or machine may have made.
- **What fits.** Where a row shows the fullest form of something that fits, as the page's bar shows its parts and a launch option's account its limits, the client library chooses the form through `measure::Measure`, so both apps drop the same words in the same order. The desktop app measures in pixels in its own face (`apps/gui/src/measure.rs`), the terminal interface in columns (`fit::Columns`). A dialog is never wider than the window, and narrows with it as the terminal's does.
- **Keys** are routed by the client library, as for the terminal interface: the shell (`shell/routing.rs`) says what is up and carries out what each layer does with a key it is offered. Each command the shared table runs only in the projects list acts on the row marked there, which only the projects column holds, so the window gives the column every one of them whatever owner the table names (`keys::owner_of`), and leaves a command the list's keys line only names beside the page's, as opening Settings, with the owner the table names: setting a project's defaults (`s`) is Settings' in the terminal interface, and the column's here, which puts Settings up on that project choosing them. A view says which of the commands it owns can run (`available`), runs them (`run`), takes a key it is offered (`key`, or `key_at` for the page's layers), names its keys (`hints`), which both apps break over lines or fit to one by the client library's rules (`keys::line`), says what is true of it for a binding's `when` (`context`), and says what it has up that changes where a key goes (`key_state`): find, a menu, a choosing or a review on the page, a question the projects column asks, a row marked in the details. The view that has the keys is the one GPUI has focused, so a view takes them by focusing itself, and one that can be clicked does so on the click. A click is settled in two halves. Before it lands, a click within a pane that lacks the keys gives them to that pane (`Shell::clicked_in`), so that a control acts for its own pane. Once the frame is drawn, the shell compares GPUI's focus with what the view that has the keys names in `focus`, and focuses that again if the click took the focus anywhere outside it (`Shell::keep_focus`): a reply's text, the page beneath the message box, or the window itself under a button or a divider. So a view names in `focus` where typing goes, its field while one is up, and typing goes on there whatever is clicked. GPUI tells a view of focus moving while it draws a frame, when `cx.notify()` asks for no new frame, so a view that draws itself differently with the keys notifies from `cx.defer_in`, as the projects column does. A key GPUI marks as typing a character, as AltGr gives on many layouts, is typed and never matched against a command.
- **A window's keys.** The desktop app uses the window shortcuts in the shared table (`Host::Window`). Alt+K opens search. Ctrl+C copies, Ctrl+Q quits and Ctrl+V pastes, including images in the message box. A rule in `keybindings.json` rebinds a command in both apps. Press F1 to see the window's shortcuts.
- **Notifications.** When a thread wants attention and why are the client library's (`crates/client/src/notify.rs`), as for the terminal interface; the choice in Settings > Interface is kept in `notifications` in the state directory, one for both apps. The app tells through the desktop's notification service on the session bus, only while its window is not the one in use, and choosing a notification opens its thread (`apps/gui/src/notify.rs`). It plays no sound, so it refuses the choices with sound.
- **Reopening after an update.** In the three cases [Reopening after an update](#reopening-after-an-update) names, an update confirmed in Settings, a daemon that comes back speaking a newer protocol, and **Reopen Lithium**, the app replaces itself with the one installed as the terminal interface does, and the page's bar says "reopening" meanwhile (`apps/gui/src/reopen.rs`, `shell/reopening.rs`). Settings asks the shell with `Ask::Reopen`. The app waits while a confirmation is up, the projects column asks something, a view holds something typed of its own, or a dialog is up that does not let it go on (`View::lets_reopen`, which Settings says only on its Updates page, where the update was asked). A menu or question in the projects column is put away when the column loses the keys, as is a step open in Skills & Instructions when Settings opens another page, so neither holds the app back unseen.

  What both apps do is the client library's (`crates/client/src/reopen.rs`): finding the installed program, here `bin/lithium-gui` beside the terminal's, and checking that it starts; the `left-<process id>.json` it writes, with everything typed (`Typed`) and what Settings had left to say of machines not updated (`View::left_notes`); running the new program in its place with `--resume <file>`; and what is said where that fails. The new app hands `Typed` to `Client::start`, which takes it up before the first snapshot, so a resumed new thread keeps its project, handoff and worktree base and is never placed afresh. The app then opens the thread the page showed with its panes as kept, removes the file, and skips the check at startup. Where that thread does not open, the page opens on a new thread and says why, beside whatever else it had to say. Where the app cannot be replaced, it says why, in Settings where that is up, and gives up on this machine's daemon only where that runs a newer protocol, as the terminal interface does; otherwise **Reopen Lithium** asks again. The install script's kept test checks that an upgrade carries the app to the new version's folder, where this finds it.
- **Quitting** by Ctrl+Q or by closing the window asks first, as the terminal interface does, where the library holds anything typed that no daemon has taken or a view says it holds something typed of its own (`View::has_input`: a dialog's field while it is up, a name the projects column asks for, an answer begun to a request).

A thread's terminals are drawn by the app (`apps/gui/src/terminal.rs` and `terminal/screen.rs`) over the emulator the terminal interface uses, OpenTUI's `EmbeddedTerminal`, which is Ghostty's terminal core in OpenTUI's native library. Using that one emulator keeps how a shell's output reads, and the bytes each key and paste sends, the same in both apps, where a second emulator would differ from the first in ways nobody would notice until they did. The app uses the emulator alone, headless: it turns the shell's bytes into a grid of cells, keeps the scrollback and the selection, and encodes keys, pastes, focus and the pointer. The app never makes OpenTUI's renderer, its clipboard service, or anything else of it that draws or reads a terminal. Everything that names OpenTUI is in one module, `apps/gui/src/terminal/emulator.rs`, whose doc says what another emulator would have to give to replace it. What is not drawing, the terminal's stages, its bar's words and keys, and asking before a live one is ended, is the client library's (`crates/client/src/terminal_pane.rs`), which both apps read. So the app needs the native library as the terminal interface does: `bin/check-gui` fetches it, and `apps/gui/build.rs` points the program at it as `apps/tui/build.rs` does, from `LITHIUM_OPENTUI_LIBRARY_DIR` in `.cargo/config.toml`. The app's archive ships the shared library and its notices in `lib/lithium-gui/opentui/`, as the terminal interface's archive ships its own in `lib/opentui/`, so that whoever receives it can replace the library the LGPL covers, and carries the notices of the app's own lockfile. In a terminal, Ctrl+Shift+V pastes, as a desktop terminal does, and Ctrl+V goes to the shell. Selecting text with the pointer copies it.

A pane draws its title bar from `View::bar`, a `PaneBar` of its title, a detail cut at its start, and the parts on the right, each a key that runs its command when clicked and the words it says, in a short form where the bar is narrow. A pane whose view says none shows its name.

The daemons are reached only through the client library's `Client`, which `apps/gui/src/daemons.rs` starts on the daemon at the usual socket, or at `LITHIUM_SOCKET`. Where no daemon answers yet, or the one that answers runs an older Lithium, it tries again every two seconds and links once one it can use is there; to an older daemon it sends nothing but its hello. It stops trying where the daemon runs a newer Lithium or the socket is not one it may use. The page says why in the terminal interface's words while the link is down, and with no thread open it shows home (`apps/gui/src/home.rs`), placed and worded by the client library as the terminal's is. Its notices come on the library's own thread; that module carries each to the app's thread, keeps the snapshot views read, and hands the notice to the shell, which passes it to every view. Nothing redraws the whole window but a change of look.

The conversation, `apps/gui/src/conversation.rs`, is a list with a row for each item of the thread and one more at its foot for the messages waiting their turn, which lays out only the rows in sight. Each notice of its thread asks the library what changed since the revision it last drew, and only the rows those changes touched are measured again, so a reply streaming into a long thread costs no more than one into a short one. How a row folds, what its notes and cards say, what the activity line says, which files and addresses a reply names, which code blocks copy on their own, which waiting messages show and with what word, and what its commands about the thread ask and say all come from the client library, as the terminal interface's do.

The file viewer, `apps/gui/src/viewer.rs`, reads its file through `Client` on the thread's machine, never from the app's own disk, and shows Markdown through the conversation's Markdown view and everything else as numbered lines colored by the same grammars, laying out only the lines in sight. Those lines are selected with the mouse as a diff's are, described below. Its keys, find, words and status come from the client library's `viewer`, as the terminal interface's do. Find's line and the way a match is marked are drawn once, in `apps/gui/src/find_line.rs`, for the viewer and the conversation, and each places the line where the terminal interface does: along a file pane's foot, and above the conversation at the right. A view that opens a file at a line says `Word::ShowLine` after `Ask::OpenPane`. The file opens in an editor as `opener::edit_apart` in the client library says, for an app with a window and no terminal, and the pane reads the file again when what opened it ends. Settings' Skills & Instructions opens its files the same way, through `apps/gui/src/opener.rs`, and says under its rows why where one did not open.

Pictures are drawn by the app (`apps/gui/src/pictures.rs`, `conversation/gallery.rs`, and `features/large.rs` for one shown large) by the rules the terminal interface draws its own by (`crates/client/src/pictures.rs`): which attachments and which of a reply's images show as pictures, how large each shows beside the others, how many of a draft's thumbnails show before the rest are counted, how much is kept decoded, and the keys that look through a set large. A picture's bytes come only from the daemon, a stored attachment through `Client::read_attachment` or a file a reply names through `Client::read_picture`, or from the file the user attached, and GPUI decodes them on its background executor. A reply's Markdown view loads no image itself: every image source it would resolve fails, and an inline plugin draws a reply's pictures where it names them and every other image, one on the web above all, as its alt text.

The changes pane, `apps/gui/src/changes.rs`, draws the client library's `ChangesState` (`crates/client/src/changes.rs`), which the terminal interface's changes pane reads too: which changes are read, the file and lines chosen, what each key does and every word the pane says. The library lays a file's change out as rows, in one column or two sides (`crates/client/src/diff/layout.rs`); the app draws a row for each, a long line wrapping within it, where the terminal breaks them into cells. The kit's diff view is not used, because it binds keys of its own outside the shared table and has no place for comments under lines or for a file whose contents do not show. How the app draws a diff, its files, the chosen file's change, the notes that not all of it shows and how it scrolls, is `apps/gui/src/diff_view.rs`, which the changes pane and the pull request pane share.

The lines of a file and of a diff are selected with the mouse by one module, `apps/gui/src/selecting.rs`, through the kit's window text selection. It is one participant over all of a list's rows, whose two ends are kept as bytes of the text the rows were laid out from, the file's or the hunks Git gave, so a selection stays on its text as the rows scroll or are laid out afresh, a drag held past the edge scrolls on, and a copy holds the lines no longer drawn. A drag stays within the rows it began in. What is copied is the text itself, without numbers or signs, and with a line break only where the text has one. For a diff the rule is the client library's (`selected` in `crates/client/src/diff/hunks.rs`): hunk headers and Git's notes are left out, one column gives removed and added lines in the order shown, and side by side a selection keeps to the side it began in. Each pane copies a selection there itself, as the kit's copy would trim away a first line's indent and a last line break. A line of a diff is marked for a comment when a click on it ends, not when it begins, so that a drag selects and marks nothing. A selection in a diff is kept exactly while the same file shows the same way with its hunks byte for byte as they were, so one outlasts every read that did not change them, a drag under way included, and one whose lines may have moved is gone before it can be copied. While a diff is being read again, the pane keeps the selection in the window under what it says instead, as the kit forgets a selection that one frame leaves out.

The pull request pane, `apps/gui/src/pull_request.rs`, draws the client library's `PullRequestState` (`crates/client/src/pull_request.rs`), which the terminal interface's pull request pane reads too: what is read and how often, the review thread marked, the box written in and the drafts kept when the pane closes, the merge's ways, what each key does and every word the pane says (`pull_request/words.rs`). Its description, comments and reviews are drawn as Markdown by the conversation's path, so they read as a reply does, and its changes by the shared diff view. Every act goes to the daemon, which alone reaches the host, and a merge or a close is confirmed in the shell's dialog.

The text input and Markdown views come from `gpui-component`, drawn in Lithium's palette (`look.rs`), with code in replies and changes highlighted by the kit's tree-sitter grammars in Lithium's code colors; everything else the app draws is its own. `dialog.rs` holds what any dialog draws with: its frame and bar, the heading over a group of rows, a row with what is said at its right, and a row of buttons, one for each named choice. A dialog that lists choices, with headings, a cursor the arrow keys move and a mark on what is in force, draws them with `choices.rs`, in `dialog.rs`'s frame and rows, and a field that filters them with `dialog::field`. `tabs.rs` draws choices side by side, plain or boxed, as a dialog names its views.

### Measuring

```sh
bin/measure
```

It runs the daemon's storage through two loads and reports the bytes written to disk against the bytes kept, and the bytes kept against the conversation's text. Then it times the changes view on 5,000 changed lines, for the daemon and for the interface. Its state goes in `target/` and is removed afterwards.

### Following Codex

```sh
bin/codex-schema
bin/codex-schema --check
```

The first makes `crates/daemon/src/codex/schema/schema.json` again from the `codex` on `PATH`. Then run the daemon's tests, which say whether its types still match, and set `SCHEMA_OF` in `crates/daemon/src/codex/protocol.rs` to the version the script names. The second writes nothing and fails, naming each mismatch, if the types do not match what this `codex` prints.

A session with Codex is recorded by `cargo run -p lithiumd --example codex-record`, whose documentation says how to use it. A recording holds the paths, machine, and account it was made on. So record a throwaway conversation in a scratch folder, read every line, and replace anything identifying before it is kept. `crates/daemon/tests/fixtures/codex/lithium/SOURCES.md` lists what was replaced in each.

### Updating prices

```sh
bin/prices
```

It writes `crates/daemon/src/usage/prices.json` again from [LiteLLM](https://github.com/BerriAI/litellm)'s public price list and records the commit it came from. It needs `curl` and `jq`. Run it when a provider brings out a model or changes a price, and read the difference before committing it. Threads keep token counts rather than prices, so a corrected price also corrects what earlier work shows.

### Releasing

Keep `main` as the default branch. Start ordinary work from `dev` and target `dev` in pull requests. [Check](../.github/workflows/check.yml) runs on pull requests and pushes to both branches.

- **Dev.** At 6 AM and 6 PM Pacific time, [Release](../.github/workflows/release.yml) selects the latest push to `dev` that passed Check. A newer push still in testing can ship on the next run. For an early release, use **Actions > Release > Run workflow** on `main`. This builds the current tip of `dev` only if it passed Check. Both paths skip commits that have already shipped. An early release leaves the schedule unchanged.
- **Stable.** Promote tested work with a pull request from `dev` into `main`. Check that its head is the commit you tested. Use a merge commit between these permanent branches so the next release includes only new work. After Check passes on the push to `main`, Release publishes the stable build as Latest. Its notes start at the previous stable tag, even if there have been several prereleases.
- **Emergency fixes.** Branch from `main` under `fix/hotfix-*` and open a pull request into `main`. Merge `main` back into `dev` through a pull request with a merge commit before publishing another Dev build.

Release runs from `main` so the release environment stays restricted to that branch. The Dev release notes pin the installer and its downloads to the same tag. Changes to the schedule take effect when they reach `main`. The repository variable `AUTOMATIC_RELEASES` enables automatic releases on both branches when set to `true`. A manual Dev run can still be requested while automation is paused.

Each channel publishes a complete collection. Its tag includes the channel, Pacific date and workflow run number, as in `dev-2026-12-21.105` or `stable-2026-12-21.106`. The date is for finding a download. Each program has its own semantic version. Source checkouts build as `0.0.0`.

When adding a feature or breaking change, advance the affected packages’ entries in `workspace.metadata.release-lines` in [Cargo.toml](../Cargo.toml) by one minor version from Stable. Keep those lines for the rest of the release. Leave them unchanged for fixes. [bin/next-version](../bin/next-version) compares the build dependencies Cargo reports, their local sources and the packaging inputs against the last collection on that channel. A changed package on a new line starts at patch zero. On the same line its Stable patch increases by one. Dev appends `-build.<number>`, counting commits reachable from that build. Protocol numbers describe compatibility independently.

The `components` download starts with the channel and tag. Each following line gives one package’s command, version, thread protocol, machines protocol, platform, SHA-256 and the count of commits through its last common ancestor with `dev`. This last number distinguishes a Stable promotion that includes a Dev change from a hotfix that leaves it out. The first four fields come from running the packaged program with `--package-info`.

Three read-only runners build changed packages and fetch unchanged archives and their checksums byte for byte from the preceding release. Each runner checks the files, runs each program and tries the installer in a fresh home. On Linux it also assembles and extracts the desktop download, checks the launcher, removes the extracted copy and adds the terminal app. Each runner runs `lithium update` against that same collection and checks which channel the installed daemon reports. Changes to the packaging workflow also exercise these steps on pull requests with different test versions for the three programs. A pull request never signs with a Developer ID or publishes.

A fresh macOS runner signs and notarizes only changed Mac packages using code from `main`. It never runs the candidate programs. [bin/release-files](../bin/release-files) checks compatibility across the collection. A publishing runner creates a draft only after those checks pass, then compares the names and digests GitHub reports against the eight package archives, two desktop downloads, their ten checksums and the inventory before making it public. The notes identify changed packages and mark the Linux desktop app experimental. The previous release remains available if a check fails. Rerun the entire failed workflow to retry. A new Dev run selects its commit again.

#### Setting up automatic releases

Restrict the repository's `release` environment to the `main` branch. Export the existing Developer ID Application certificate with its private key as a password-protected `.p12`. The runner reads the team ID from the signing identity. For [notarization](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow), use the Apple Account email and an [app-specific password](https://support.apple.com/en-us/102654) for that account. Keep the account's primary password out of GitHub.

From a checkout of this repository on the machine holding the file, set the following environment secrets. Enter the export password, Apple Account email and app-specific password at the last three commands' hidden prompts.

```sh
base64 < identity.p12 | gh secret set DEVELOPER_ID_P12 --env release
gh secret set DEVELOPER_ID_PASSWORD --env release
gh secret set NOTARY_APPLE_ID --env release
gh secret set NOTARY_PASSWORD --env release
```

After setting the secrets, run `gh variable set AUTOMATIC_RELEASES --body true`. The next successful Check on a new push to `main` will cut a stable release.

#### Manual releases

To publish a Stable release manually, turn off `AUTOMATIC_RELEASES` before merging into `main`. Wait for Check to pass on the merge commit.

1. Start with a clean checkout of the checked merge commit and run `git fetch origin --tags`. Set `stable=$(gh release view --json tagName --jq .tagName)`. For a dated tag, download its inventory with `gh release download "$stable" --pattern components --dir "$stable"`. The first collection uses the last `v0.x.y` tag directly.
2. Run `PLAN=$(bin/next-version stable HEAD "$stable")` with a Cargo new enough for the desktop workspace. Stop on an error or empty output. Pass this same JSON to each machine as the environment variable `PLAN`. Set `tag=$(jq -r .tag <<< "$PLAN")` and create `files/$tag` in each checkout.
3. Use the same commit on Linux x64, Linux arm64 and Apple silicon. For each entry in `.packages` supporting that platform, fetch the archive and its `.sha256` from the previous collection if the entry has `rows`. Otherwise run `bin/package <name> <version>` for the daemon or TUI, or `bin/package-gui <version>` for the Linux desktop app with [the app’s Cargo](#the-desktop-app). Put each pair of files in `files/$tag`.
4. Verify the collection on each machine with `bin/release-files check files <platform>`. This runs every program and installs them in a temporary home. On Linux it also builds and tests the desktop download. Gather each resulting `files/$tag` folder, including its `components` file, under its platform name in one place, giving `files/linux-x64`, `files/linux-arm64` and `files/macos-arm64`.
5. On the Mac, unpack each newly built archive into a separate empty directory. Set `LITHIUM_MAC_SIGN_IDENTITY` and `LITHIUM_MAC_NOTARY_PROFILE`, then run `bin/archive <unpacked-package-folder> files/signed` for each. Verify the signatures with `codesign --verify` on the daemon’s `lib/Lithium.app`, the TUI’s `bin/lithium` and its `lib/opentui/libopentui.dylib` as applicable. Include `files/signed` beside the three platform folders. Leave unchanged signed archives as they were.
6. In the checkout holding those folders, run `bin/release-files assemble files > files/notes`. Check the notes and the resulting `files/$tag` folder. Stop on any failure. Confirm that `$stable` is still the latest published Stable tag.
7. Create a draft with `gh release create "$tag" --draft --target "$(git rev-parse HEAD)" --title "Lithium $tag" --notes-file files/notes "files/$tag/"*`. Read its numeric ID with `id=$(gh api 'repos/{owner}/{repo}/releases' | jq -er --arg tag "$tag" '.[] | select(.draft and .tag_name == $tag) | .id')`. Run `gh api "repos/{owner}/{repo}/releases/$id" | bin/release-files verify-draft files`. Only after it succeeds, publish with `gh release edit "$tag" --draft=false --latest`.

The README's install command fetches `install.sh` from `main`. The desktop links point to the two installers in the latest Stable release. Dev release notes link to that release's own downloads.
