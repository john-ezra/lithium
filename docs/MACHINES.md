# Computers and iPhone

Lithium links your own computers into a private group so you can start threads, delegate tasks, view diffs, and use terminals across machines from one interface. You can also pair an iPhone to watch and continue threads away from your desk.

## Machine groups

Linking your computers puts them in a **group** connected over direct, encrypted links on Tailscale or your local network. There is no Lithium account and no central relay server.

### How a group works

Every computer in the group runs its own `lithiumd` daemon. Repositories, thread history, files, terminals, and browser sessions stay on the machine that runs them. One always-on machine with full access is the **hub**. It tracks group membership, each machine's access, shared preferences, and project metadata, passes each project's [workflows](GUIDE.md#workflows) between machines with full access, and introduces machines when they connect. If the hub goes offline, open direct links between machines keep working until a machine reconnects or membership changes.

![Single-machine and multi-machine Lithium architecture](ARCHITECTURE.svg)

> [!WARNING]
> **Pair only your own machines.** A machine with full access can open conversations, files, terminals, and browser sessions on other machines in the group and run agents under the provider accounts signed in there. [Anthropic's terms](https://www.anthropic.com/legal/consumer-terms) prohibit sharing your account with other people.

### Access and work switches

Each machine in a group has **limited access** or **full access** to the group. The hub keeps that choice for every machine.

| Access | Opens other machines' conversations, files, and terminals | Sends its agents' work to other machines | Manages the group |
| --- | --- | --- | --- |
| **Limited access** (default) | No | No | No |
| **Full access** | Yes | Yes | Yes |

A machine with limited access does the work agents on other machines hand it and sees nothing else of the group. New machines join with limited access by default so a newly paired device never gains broad access by accident.

A machine with full access has two **work switches** that say what runs on the machine itself. Each is set on its own, and all four settings are valid.

| Work switch | On | Off |
| --- | --- | --- |
| **Run threads on this machine** | The machine hosts projects. You can start threads in its checkouts from its own interface or from any other machine with full access. | The machine hosts no projects and isn't offered as a place to start a thread. |
| **Take work from agents on other machines** | Agents on other machines with full access can delegate tasks to it and read its threads. | No other machine's agent is offered it, can delegate a task to it, or can read its threads. Its own agents can still work on other machines. |

| Run threads | Take work | Suits |
| --- | --- | --- |
| On | On | A main workstation or build box. |
| On | Off | A computer you work at that no other machine's agent should reach. |
| Off | On | A machine nobody sits at that does delegated work and still manages the group. |
| Off | Off | A laptop with no local Git checkouts or agents installed. It drives your other machines and starts no agent turn of its own. |

From any machine with full access, change a machine's access and work switches under **Settings > Group > Members & access**. In the CLI, `--access` takes `limited` or `full`, and `--run-threads on|off` and `--take-work on|off` set the work switches of full access. A switch you leave out keeps what the machine has. Transfer the hub to another machine with full access before giving the hub itself limited access.

Turning **Run threads on this machine** off lets running turns finish. Threads already on the machine keep answering while **Take work from agents on other machines** is on. With both switches off, messages queued on the machine's threads wait, even across a restart, until you turn a switch back on. Turning **Take work from agents on other machines** off leaves a task already delegated to the machine running, and the agent that sent it follows it to its end.

Giving a machine limited access drops its active work connections once the hub notifies peers. Its copies of the group's workflows are removed, except a change it had not sent yet. Machines with full access share the group Linear API key and machines with limited access don't, so revoke and replace your Linear key after limiting a machine you no longer want holding it.

## Pairing machines

Choose the [access for each machine](#access-and-work-switches) before connecting your computers. Check that `lithiumd` is running on both machines, both run compatible versions on the same release channel, and TCP port `7300` (or your custom `LITHIUM_LISTEN` port) is reachable between them.

### Over Tailscale

Tailscale is the fastest way to pair machines across networks because Lithium finds your other devices for you. Discovery lists only your own non-tagged, non-shared Tailscale devices and listens on TCP port `7300`.

1. Press `Leader s p` or open **Settings > Group > Members & access**.
2. Choose **Form a group with another machine**, **Join an existing group**, or add a machine to your current group, then choose **Tailscale**.
3. Pick the target computer from the list. If you're forming a new group, choose which machine will be the hub.
4. Select the access and send the request. To join an existing group, approve on any machine with full access to that group. When forming a group or adding a standalone computer, approve on the other computer. A request for full access shows its two work switches, which the approver can change before approving.
5. If you paired the machine with **Limited access** and want it to drive other machines or host regular projects, open **Settings > Group > Members & access** and give it **Full access**.

### On a local network

Local network pairing starts off, and Lithium never scans or broadcasts on your LAN. Instead, you pass a private five-minute, one-use pairing link from one machine to the other.

1. On the machine issuing the invite, open **Settings > This machine > Connection & startup** and turn **Local network** on, or let **Create pairing link** turn it on for you.
2. Press `Leader s l`, or choose **Create pairing link** from `Ctrl+K` or **Members & access**, pick the invited machine's access, and copy the link.
3. On the new machine, press `Leader s p`, choose **Local network**, and paste the pairing link, or enter the address and code manually.
4. Review the machine identity and access, confirm, and adjust the access later under **Settings > Group > Members & access** if needed.

## Headless servers

To bring a server with no terminal or desktop interface into your group, install `lithiumd` and manage pairing with `lithiumd pair`.

### Install the daemon

Run the installer on the server to start the login service.

```sh
curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh -s -- --headless
```

### Choose a network

Use the first command for Tailscale or the second for a trusted local network.

```sh
lithiumd pair --reachable-by tailscale
# Or on a local network:
lithiumd pair --lan on
```

### Pair from your workstation

The examples below give a new workstation **Full access** with both work switches on, so it can host projects and control the server. If the workstation already belongs to a group, keep its current access.

- **Over Tailscale.** Start pairing on the workstation with `Leader s p` or `lithium pair --tailscale <device> --access full`. On the server, inspect pending requests and approve the matching ID.

```sh
lithiumd pair --requests
lithiumd pair --approve <id> --as full
```

- **With a pairing link.** On the server, generate a five-minute one-use link that grants your workstation's access, then paste it into **Settings > Group > Members & access** on your workstation or run `lithium pair`:

```sh
# On the headless server (add --run-threads off or --take-work off to turn a work switch off):
lithiumd pair --allow my-workstation --as full

# On your workstation:
lithium pair build-box "<pairing-link>"
```

If you need to change the server's access afterward, update it from any machine with full access under **Settings > Group > Members & access** or with `lithium pair --access <access> --of <name>`. For every pairing command and flag, see the [Pairing CLI reference](TECHNICAL.md#pairing-cli).

## Working across machines

Once machines are linked, projects and threads from across your group appear in one sidebar.

### Choosing where a thread runs

Before sending the first message in a new thread, press `Leader p m` or open the machine picker to pick which machine runs it. If a project exists on several computers, open it under **Settings > Projects** and set its **Preferred machine** so new threads start there whenever that computer is online.

### Adding a project to another machine

Select the project and press `Leader p a`, or open **Settings > Projects** and choose **Add to another machine**. Choose the machine and folder.

- **Copy current files.** On Linux and macOS, choose a new or empty folder. Lithium sends the project straight from the machine shown, including local edits and new files. You can do this without a repository or remote. When Git is available on both machines, each repository brings the history of its current commit. Shallow clones send only their current files. The copy skips common dependency folders and build caches, files ignored by Git, and private files. Choose private files separately and use the setup command to install dependencies on the other machine. [See what travels with a copy](TECHNICAL.md#adding-a-project-to-another-machine).
- **Use existing folder.** Choose the folder that holds this project on the other machine. Lithium leaves that folder’s source files in place. A folder already registered to another project stays separate.
- **Clone the repository.** With a supported Git remote, Lithium can clone the repository and its submodules into an empty folder or use an existing matching checkout. If SSH fails, it tries HTTPS. On GitHub it also tries SSH when HTTPS fails.

Review which private files to share and whether to run the setup command. Linked folders share project settings, workflows and Linear team choices, even without Git. When independently added Git checkouts first join the group, Lithium can recognize them by a unique matching remote. Changing a remote later leaves the project association intact.

### Test a site on another machine

Start the server in the thread's terminal. On your workstation, [open Browser](GUIDE.md#browser) in the desktop app and enter the address the server printed. A loopback address such as `localhost:5173` reaches the machine running the thread. You can leave its port closed to the network.

### Delegating across machines

An agent on one computer can delegate tasks to an agent on another machine in the group. For example, Codex on a Linux workstation can ask Claude Code on a Mac mini to build and test a macOS installer while you watch both panes side by side from a laptop. See [Subagents](GUIDE.md#subagents) for how to follow, open, or stop delegated runs.

### Sharing your Skills library

To keep one set of global instructions and skills synced across your computers, open **Settings > Group > Skills library** and pick a source library. The hub keeps a copy and pushes updates over your encrypted links while every machine keeps working from its own local copy offline. Machines with full access can share edits back to the group or switch to **Receive only**. Machines with limited access are always receive-only and keep their own local edits private.

## iPhone

> [!NOTE]
> The iPhone app is in development and isn't in the App Store yet. You need a Mac with Xcode to build and install it from source. See [Building the iPhone app](DEVELOPMENT.md#the-iphone-app).

A phone runs no daemon and isn't a member of your group. Instead, it pairs with one computer in your group and connects through that machine to reach the rest of your group. Pair only your own phone.

### Pairing a phone

1. Open **Settings**, then open **Connection & startup** under **This machine** on the computer you want to pair with, or under **Remote machines** from any machine with full access to the group, and choose **Pair a phone**. On that machine's command line, you can run `lithium pair --phone [<name>]` instead.
2. Lithium displays a five-minute, one-use pairing link and a QR code. Cancel the link early on that same page or with `lithium pair --revoke <number>` if you change your mind.
3. Scan the QR code with the iPhone Camera app or paste the link into the Lithium iPhone app. Make sure the phone can reach one of that computer's listening addresses, such as over Tailscale or the same Wi-Fi network.

### Work from your phone

| On your iPhone | On a computer |
| --- | --- |
| Start, read, steer, and stop threads across the group | Pair or remove machines and phones |
| Choose a project, machine, model, and permissions | Open file and terminal panes or change group settings |
| Answer normal agent approvals and questions | Manage provider accounts, proxies, or updates |
| Settle, pin, rename, archive, and delete threads | Restore archived threads |
| Follow running work away from your desk | Stop `lithiumd` or answer secret and project-setup prompts |

On the phone, swipe a thread to the left to settle it, and swipe it again on the **Settled** shelf to bring it back. Touch and hold a thread for the same menu that a right click opens on a computer.

### Disconnect a phone

To see which phones are paired with a computer, open its **Connection & startup** page or run `lithium pair --phones` on that machine. To disconnect a phone, select it on **Connection & startup**, run `lithium pair --forget-phone <name>` on the machine, or tap **Forget this machine** in the iPhone app. If the computer was offline when you forgot it on your phone, remove the phone on the computer too. Disconnecting leaves running threads and terminals alone.

## Hub and members

Move the hub before retiring a computer, recover a group if a hub is lost, or silence a machine without removing it.

### Moving or replacing the hub

- **Planned move.** On the current hub, make sure the destination machine has full access, is online and accepts connections. Keep links to all members enabled on both computers. Open **Settings > Group > Members & access**, choose the destination machine, and select **Transfer hub**, or run `lithiumd pair --move-hub <name>` on the current hub. Threads stay on their own machines while membership and shared settings move over. If the transfer is interrupted, run it again.
- **Emergency recovery when the hub is lost.** On a surviving machine with full access that accepts incoming connections, promote it to a replacement hub with `lithium pair --recover-hub --confirm`. Set up library sharing again after recovery. For each returning computer, including the old hub if it comes back, create a link on the new hub with `lithium pair --allow <name> --as <access>` and run `lithium pair --join-replacement <hub-name> <pairing-link>` on the returning machine. Omitting `--as` grants limited access. Use `lithiumd pair` on headless servers.

### Switching off or removing a machine

Copy any unsent drafts on the machine's threads before disconnecting it.

- **Switch off locally.** Open the machine under **Settings > Group > Members & access** and toggle **Link to this machine** off, or run `lithium pair --switch-off <name>` and `--switch-on <name>`. This hides that machine's threads on the computer in front of you and stops tasks delegated to it from here, while leaving the machine in the group for everyone else.
- **Remove from the group.** Choose **Remove from the group** under **Settings > Group > Members & access**, or run `lithium pair --forget <name>`. Every machine in the group drops its link to that machine.

For the full list of pairing flags and recovery commands, see the [Pairing CLI reference](TECHNICAL.md#pairing-cli).
