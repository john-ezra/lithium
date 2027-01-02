# Lithium Privacy Policy

Pre-release draft · January 1, 2027

Lithium runs on your machines without a Lithium account. Your agents talk directly to their providers unless you route them through a proxy. Null.ltd, the developer of Lithium, runs no relay and receives no copy of your code or conversations through the app.

Lithium collects no telemetry or analytics and sends us no usage or crash reports. It never tracks or fingerprints you, sells your data or uses your work for advertising or model training.

## Who receives your messages

### Providers

You choose which providers to enable on each machine. Lithium runs Claude Code from Anthropic, Codex from OpenAI and Antigravity from Google under your existing sign-ins. It asks these programs for sign-in status, models and usage limits without reading their credential files. Where supported, Lithium identifies itself by name and version.

Providers can receive messages, images, instructions, code and command output. Agents can read threads in other projects. Switching providers, forking a thread or delegating work can pass earlier messages or results to another provider. Scheduled tasks can run while the interface is closed.

### Titles and Git text

By default, a lightweight model from the conversation's current provider writes this text. If you choose a **Text generation model** under **Providers** in a machine's settings, its provider receives this work for every conversation on that machine, even when you chat with another provider. Select **Same as conversation** to restore the default. If writing fails, Lithium never tries another provider.

The provider writing a title can receive your first message, attached images and project name. Asking for a new title can send later messages and images too. Naming a branch can send your first message and images. Generating commit messages and pull request text can send code changes, commit history and repository instructions. Pull request text can also draw on recent messages and replies.

### Proxies

If you connect a proxy that pools your Claude and Codex accounts, such as CLIProxyAPI, under **Proxies** in a machine's settings, the machine you connect it on contacts that proxy at the address you gave. It sends your management key to that address to list the Claude and Codex accounts the proxy pools, then asks the proxy to pass one usage request per account to Anthropic or OpenAI. The proxy adds each account's sign-in itself, so Lithium never holds it. The request to Anthropic names Claude Code as its sender, and the request to OpenAI names Codex's desktop app as its sender. Both are sent that way because that is how these requests are known to be accepted.

From each answer Lithium reads the limits and nothing else. It asks when you add or change a connection, on the same schedule as other limits while an interface is open, and when you refresh providers. If a turn through the proxy stops on a usage limit without a reset time, Lithium checks that proxy again right away to see when you can retry. It never follows a redirect from the proxy, and it skips accounts of a provider you turned off on that machine.

While a conversation that runs through the proxy is open, or a delegated task is running in it, the machine also sends the proxy that conversation's id, to ask which of the pooled accounts it is on. It does not ask about conversations of a provider you turned off on that machine. The proxy usually has the id already, from the provider's program. If the conversation last ran without the proxy, such as before you required one, the proxy can receive the id this way first. Lithium sends it nowhere else.

A proxy can pool a subscription that you also sign in to directly on that machine. To show it once, the machine compares the address and workspace that Claude Code or Codex gives for its own sign-in with those the proxy lists. The comparison stays on that machine, in memory. The address is never saved or logged, and it is sent nowhere for this. While the proxy reports that subscription's limits, Lithium does not also ask the provider for them. The machine still starts the provider's program to check who is signed in, on the same schedule as other limits.

You can choose a proxy for one thread, prefer it for new threads or require it for all Claude and Codex model requests on that machine. Requiring it also sends existing conversations, delegated and scheduled work, and text generation through that proxy starting with the next turn or request.

When Lithium starts Claude Code or Codex through a proxy, the machine sends the management key to the proxy once more, to read the API keys the proxy takes from its clients. It gives the provider's program the first of them and the proxy's address, so that the program sends your conversation to your proxy, which passes it to Anthropic or OpenAI under an account it picks. Lithium holds that API key only while it starts the program and never saves it. The provider's program holds it while it runs, as it holds any key it is given. If the selected or required proxy cannot serve a request, Lithium never retries it with your own sign-in or another proxy.

### Turning off a provider

Turning off a provider stops new work and usage checks. A running turn can finish. Check the terms and settings of each provider for what it keeps and whether it uses your data for training.

## What Lithium saves

The machine running a thread saves messages, attachments and tool results so you can reopen it. These files live in `~/.lithium/userdata` by default, alongside settings, scheduled prompts, workflows and usage records. Lithium relies on file permissions and adds no encryption on disk. Programs running as you can read these files and talk to Lithium.

Lithium reads files to show their contents and changes. Local Git snapshots for diffs and rewinds include untracked files unless Git ignores them.

A proxy connection's name, address and routing choice are saved with the settings of the machine you connected it on. Its management key is saved in a file of its own that only your user can read, and goes only to that connection's address. Changing the address or removing the connection deletes the saved key. The limits read through the proxy stay in memory, and nothing the proxy or a provider answered is written to a log.

Lithium keeps conversations out of diagnostic logs. Terminal history can include secrets printed on screen. Lithium clears that history when you end the terminal, its shell exits or you archive or delete the thread.

### The desktop browser pane

Opening **Browser** starts or rejoins a separate Chromium session on the machine running the thread. It uses a temporary profile, without importing your personal browser history, cookies, passwords or extensions. Websites and the services they load receive requests directly from that machine, bypassing system web proxies. The browser can reach sites on that machine’s private network.

The pane sends input to the machine and receives pictures of the page over the thread connection. Other machines with full access to your group can open the same tab. Lithium does not record this stream in the conversation. Picking an element adds a screenshot and page details to your draft. If you send them, they go to the provider like other message attachments.

Choosing **Allow agent** lets the thread’s agent read page content and act on sites, including sites where you have signed in. The provider can receive that content and actions can appear in tool results. Hiding the pane or disconnecting leaves access in place until you take control, the agent releases control or the session ends.

Closing the browser, archiving or deleting the thread, or stopping the daemon ends the session. Lithium removes the temporary profile on normal shutdown. An abrupt shutdown can leave temporary files behind. Ending the session does not recall information already sent to a website or provider.

## What deletion removes

Archiving keeps the conversation. Editing or rewinding can leave earlier text on disk. Deleting a thread removes its record and its local side chats and subagent threads. Lithium also removes attachments and tool results no other thread uses. Offline machines can retain the title until they reconnect.

Hourly token counts and costs remain without message text or thread IDs. Deleting a thread leaves forks, remote subagent threads, results in other conversations and copies providers keep. Project and scratch folders stay on disk. You can choose to remove a worktree. Uninstalling the background service leaves your data in place.

A full `lithium uninstall` keeps local data by default. Its optional cleanup deletes this machine's saved conversations, attachments, settings, usage records and pairing keys. It can also remove the background server log on macOS. You can export your agent library, leave it in place or delete it. Scratch projects and Git worktrees are kept unless selected for deletion. Cleanup leaves other machines, providers' copies and project folders elsewhere alone.

## What paired machines share

### Group connections and access

Pair only your own machines. A machine with full access can manage the group, open conversations, files and terminals on other machines, and run agents with the accounts signed in there. The hub knows which machines ask to connect. Conversations, terminals and private project files travel directly between the machines using them over encrypted connections. Machines with full access keep project paths, thread titles, linked work and usage totals across the group. They also keep a copy of the workflow scripts of every registered project, including ones without Git. Those scripts reach them through the hub. Treat anything written into a script as visible to every machine with full access. Removing a workflow deletes its script from each of them as it reconnects. A machine removed from the group keeps the copies it has. Titles can include your first line. A compromised machine with full access can expose the whole group.

A machine with full access has two work switches that say what runs on the machine itself. Turning off **Take work from agents on other machines** keeps agents on other machines from being offered it, delegating tasks to it or reading its threads. Turning off **Run threads on this machine** keeps it from hosting projects and starting your threads. Neither switch limits what the machine can open on other machines, or what you open on it yourself from another machine with full access.

A machine with limited access can receive delegated tasks. It sees the task, its context and the files and tools available where it runs. A machine with full access can follow and stop the task. A workflow on a machine with full access can also run a command or read a project file on a machine with limited access, or on another machine with full access that takes work from agents on other machines. That machine sees the command or the file's path, and sends what the command printed or the file's text back to the machine running the workflow, which keeps it with the thread. An answer the workflow asks of an agent there comes back the same way. Machines with limited access cannot open work on other machines, read the group's catalogue or workflows, publish skills or instructions, change membership or manage other machines. Treat the contents of a task and any files, instructions or credentials you give a machine with limited access as visible to that machine.

Your hub decides each machine's access and passes along requests from a machine with full access for remote updates, startup at login and library settings. It can read the requests and replies it forwards over encrypted links. These can include installed versions, skill names, file paths and configuration choices. When the hub forwards a library conflict review between other machines, the owner leaves out the file excerpts. Each machine downloads its own updates.

### Accounts, proxies and preferences

Opening **Accounts** in a machine's settings checks the status of its enabled Claude and Codex logins. **Group > Account overview** compares sign-in status across connected machines. **Show addresses** in Accounts and **Show accounts** in Providers ask for identities on the selected machine. Only the requesting interface receives the results. Lithium does not save them. Labels you give separate accounts are visible to linked interfaces and agents choosing where to run work.

An interface managing a machine sees the names and addresses of its proxy connections. Other machines receive each connection's name, routing choice and pooled accounts' limits, with every account told as a provider, a number and any name you gave it at the proxy, and which of the machine's own accounts is the same subscription as one of them. An interface with a conversation open is also told which pooled account it is on. **Show accounts** also asks the selected machine for the address the proxy has for each pooled account, which is usually an email address. The management key and the proxy's API keys are never sent to an interface, another machine or an agent.

Connecting an account starts the provider's own sign-in program on the machine you choose. Its private terminal sends the screen directly to your interface and returns your input over the same connection. A sign-in link you open goes to your local browser. Lithium keeps this interaction out of conversations, terminal history and diagnostic logs. Each provider stores its credentials on the machine running its program. Removing an account from Lithium leaves that sign-in and its folder in place.

When you add a separate account, Lithium reads that provider's native settings on the machine running it and updates shared preferences there. Linked interfaces can see the model, effort, theme and whether attribution is off. Editing a group default shares that preference with the hub and other members. Each machine keeps a local record of inherited values and overrides. Custom attribution text, commands, environment variables, permissions and credentials stay out of this exchange.

### Phone pairing and the iPhone app

Pairing a phone gives it the machine's name, addresses and public key. The phone keeps these with a private key of its own, made for that machine, and the machine keeps the phone's public key, any name you gave it, the name it gave itself and when it was paired. The phone connects directly to that machine over an encrypted connection. Through it, the phone receives what an app on the machine would: conversations, projects, files, terminals, usage and the names and addresses of the group's machines.

Other machines are not told about the phone unless you open the machine's **Connection & startup** page on a machine with full access. That machine then receives, through the hub, each phone's names and when it was paired, and any pairing link waiting to be used, so that it can show you the QR code. Machines with limited access are told nothing of it. What the phone opens on other machines passes through the machine it is paired with.

Removing a phone ends its connection. Forgetting the machine on the phone deletes what the phone kept of the pairing and asks the machine to remove the phone. If the machine cannot be reached then, it keeps the phone's entry until you remove it. The machine keeps the removed phone's public key so it can tell the phone it was removed. Removal cannot erase what the phone already received.

The iPhone app keeps one thing: its pairing, in the iPhone's Keychain. That item is readable only on that iPhone, once it has been unlocked since it started, and is never synchronized with iCloud Keychain or restored to another phone. The app writes no list, conversation or log of its own to the phone.

What it shows, conversations included, is held in memory while it shows it. So is what you type in a message box or begin of an answer, for as long as the app runs, and a message you send, until its machine has it. The app also holds in memory, for as long as it runs, a log of its connection to the machine: when it connected, at which of the machine's addresses, and when and why the connection ended. You can read it from the app's menu, and it is sent nowhere.

iOS keeps a picture of every app's last screen for the app switcher, so when you leave the app it covers its screen with Lithium's mark first, and that picture holds nothing a machine sent. When pairing, the app gives the machine the name iOS lets apps read for the phone, which is usually just "iPhone". The app connects to the machine it is paired with and to nothing else, and iOS asks once for permission when that machine is on the local network.

**Forget this machine** deletes the pairing from the Keychain and asks the machine to remove the phone, as above. iOS can keep Keychain items after an app is deleted, so forget the machine before deleting the app, or remove the phone on the machine. Once the machine removes the phone, the app stops showing what it received from it.

### Discovery and pairing links

In versions with group discovery, choosing Tailscale checks your own online devices for a running copy of Lithium. A daemon on Tailscale can answer these requests before you enable pairing. Both devices must be signed in as the same Tailscale user. Shared and tagged devices are excluded. The encrypted preview includes the machine's name, public key, access and pairing availability. For a group it also includes the group ID, hub and member names. It grants no access to projects or conversations.

Members exchange addresses, public keys and available Tailscale device IDs. If you enable Tailscale pairing requests, a device signed in to the same Tailscale account can ask to pair without a code. For a request to join a group, the hub shares the device name, requested access, request number and expiry over encrypted connections with machines with full access only. Any machine with full access can approve the device and its access. Machines with limited access cannot see or approve these requests. A standalone machine accepts an invitation for itself. Pending requests stay in memory for up to five minutes. You can require a code instead.

Lithium never broadcasts its presence or scans for devices on a local network. If you enable local network connections, it remembers that choice and also listens on future networks. Turn off **Local network** in this machine's settings to stop. Pairing links contain addresses and a one-use code. Anyone with the link and a route to your machine can inspect the invitation and pair within five minutes, so share it privately. Copying a link places it on your clipboard. You can revoke unused links on the machine that issued them.

### Shared libraries, private files and secrets

The hub keeps a copy of every skill, instruction file and supporting document you share with the group, even if its own agents use none of them. It sends updates to machines that select them. Moving the hub copies the shared library to the new hub. Local-only skills stay on your machine.

Stopping group sharing leaves existing files and links in place. If you start sharing again, only the files from the folder you approve enter the new shared library. The hub records a new publication number so machines that were offline can recognize the change. If you delete a shared skill, each machine that had it keeps a recovery copy for 30 days.

When you choose **Copy current files**, the source machine sends project files and uncommitted changes directly to the machine you select over their encrypted link. With Git available on the receiving machine, the copy also includes the history reachable from each repository's current commit, except for shallow clones. That history can contain files you later deleted or marked private. Review what you have committed before sending a copy. The receiving machine uses temporary storage while it prepares the project.

You choose which checkouts receive private project files. They exchange those files directly.

The masked secret field saves the value in a private file and keeps it out of chat. In a repository Git must ignore the file. Agents and commands with file access can read it. Selected files also go to new worktrees.

## Git, GitHub and Linear

Git uses your settings to fetch changes and push commits to your remotes. Lithium can fetch and check GitHub for pull requests and build results in the background. Reviews and pull requests go to GitHub through your `gh` account.

When you open the terminal or desktop app, Lithium automatically checks [GitHub](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement) for updates to this machine. If you choose **All machines**, each reachable machine in your group checks for its own updates. The apps skip this check when reopening after an update. Checks can reveal your installed version to GitHub. Lithium downloads updates only when you ask. Downloads identify the release and platform.

Connecting Linear shares your API key with machines with full access. Machines with limited access do not receive the key. A machine with full access can include issue details in a task it sends to a machine with limited access. Earlier versions shared the key with every member. Disconnecting clears the key on participating machines as they reconnect. When upgrading an older group, removing a member or giving a machine limited access in place of full access, revoke the old key in Linear and connect a new one. An offline or former member may still have a copy.

## When you visit lithium.space

Our pages use no analytics, tracking cookies or third-party embeds. [Vercel](https://vercel.com/legal/privacy-notice) hosts the site and receives your IP address, browser information and requested page. We can see [request logs](https://vercel.com/docs/observability) to diagnose problems. Vercel uses a [sign-in cookie](https://vercel.com/docs/deployment-protection/methods-to-protect-deployments/vercel-authentication) on protected pages.

For general questions, [open a GitHub issue](https://github.com/john-ezra/lithium/issues). Issues are public. Leave out private code, conversations, logs and credentials.
