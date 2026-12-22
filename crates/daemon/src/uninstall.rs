//! `lithiumd uninstall` takes away what Lithium's installer put on this machine, or one interface of it, and keeps
//! everything the user made. It removes only what leads into the installation it was run from, so that a copy tried in
//! a home of its own never touches the user's. It lists what it will remove and asks first, and where a daemon runs
//! from the installation, asks it what its ending would end before asking the user.
//!
//! The daemon ends its terminals' processes as it stops, and its agents end their commands, either of which may be
//! this command. So the daemon is stopped before anything is removed: a command that ends with it has removed
//! nothing that a second run, from a terminal of the user's own, needs.

use crate::service::{self, Service};
use lithium_local::{LocalUser, Reader, Writer, local_socket_path};
use lithium_protocol::machines::{MachinesAnswer, MachinesHello, MachinesRequest, StopOffer};
use lithium_protocol::{canonical, decode, encode};
use lithium_update::{Installer, Interface, LauncherEntry, PROGRAMS, command_folders};
use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub const COMMAND: &str = "uninstall";

const HELP: &str = "\
Usage: lithiumd uninstall [--tui | --desktop] [--dry-run | --yes]
       lithiumd uninstall [--keep-service] [--dry-run | --yes]

Remove Lithium from this machine: the login service, the command links,
the desktop launcher entry and the installed programs. Conversations,
projects, settings, pairings and worktrees are kept.

  --tui           Remove only the terminal interface
  --desktop       Remove only the desktop app
  --keep-service  Stop the login service but keep its file, for another
                  installation to take over with
                  lithiumd service install --keep-settings
  --dry-run       Show what would be removed and what work would end
  --yes           Remove without asking. Required without a terminal

Stopping the daemon ends running turns and processes in thread terminals.
Removing one interface leaves the daemon and its work running.";

const SCRIPTS: &str = "https://raw.githubusercontent.com/john-ezra/lithium";

const ANSWERED_WITHIN: Duration = Duration::from_secs(10);

/// Longer than the daemon gives its agents to end what they started.
const STOPPED_WITHIN: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Options {
    interface: Option<Interface>,
    keep_service: bool,
    dry_run: bool,
    yes: bool,
}

pub fn command(args: impl Iterator<Item = OsString>) -> ExitCode {
    let args: Vec<_> = args.collect();
    let words: Vec<_> = args.iter().map(|word| word.to_str().unwrap_or_default()).collect();
    if words.iter().any(|word| matches!(*word, "-h" | "--help")) {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let mut options = Options::default();
    let mut mistaken = None;
    for word in words {
        match word {
            "--tui" | "--desktop" if options.interface.is_some() => mistaken = Some("choose one interface"),
            "--tui" => options.interface = Some(Interface::Tui),
            "--desktop" => options.interface = Some(Interface::Desktop),
            "--keep-service" => options.keep_service = true,
            "--dry-run" => options.dry_run = true,
            "--yes" => options.yes = true,
            _ => mistaken = Some("unexpected argument"),
        }
    }
    if options.keep_service && options.interface.is_some() {
        mistaken = Some("--keep-service goes with removing all of Lithium, which alone stops the service");
    }
    if options.dry_run && options.yes {
        mistaken = Some("choose --dry-run or --yes");
    }
    if let Some(mistaken) = mistaken {
        eprintln!("lithiumd: {mistaken}\n\nRun 'lithiumd uninstall --help' for usage.");
        return ExitCode::FAILURE;
    }
    match uninstall(&options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("lithiumd: {error}");
            ExitCode::FAILURE
        }
    }
}

fn uninstall(options: &Options) -> Result<(), String> {
    if cfg!(windows) {
        return Err(
            "uninstall does not work on Windows yet. Run lithiumd service uninstall, then delete the versions \
                    folder in Lithium's home."
                .to_owned(),
        );
    }
    let found = |error: io::Error| format!("cannot find this program: {error}");
    let program = std::env::current_exe().and_then(canonical).map_err(found)?;
    let installer = Installer::of(Path::new("mise"), &program).map_err(|_| {
        format!(
            "Lithium's installer did not put {} here, so this command removes nothing. Remove it with the tool that \
             installed it.",
            program.display()
        )
    })?;
    installer.removes()?;
    match options.interface {
        Some(interface) => remove_interface(&installer, interface, options),
        None => remove_all(&installer, options),
    }
}

fn remove_all(installer: &Installer, options: &Options) -> Result<(), String> {
    let listed = Installed::of(installer, &PROGRAMS)?;
    let folders = installer.folders()?;
    let running = Listening::at_socket(installer)?;

    println!("This will remove:");
    if let Some(service) = listed.service.as_ref().filter(|_| !options.keep_service) {
        println!("  the login service {}, {}", service.name, service.file.display());
    }
    listed.list();
    for (what, folder) in &folders {
        println!("  {what} in {}", folder.display());
    }
    if let Some(service) = listed.service.as_ref().filter(|_| options.keep_service) {
        println!("The login service {} is stopped, and its file stays: {}", service.name, service.file.display());
    }
    // A package manager holds the programs outside the home, where nothing then goes.
    let (all, home) = match installer.home() {
        Some(home) => ("Everything else", Some(home.to_owned())),
        None => ("Everything", lithium_protocol::Home::of_this_user().ok().map(|home| home.path().to_owned())),
    };
    if let Some(home) = home {
        println!(
            "{all} in {} is kept: your conversations, projects, settings, pairings, worktrees and agent library.",
            home.display()
        );
    }
    println!("To install Lithium again: {}", install_command(installer));
    listed.say_left();
    match &running {
        Listening::Here(daemon) => daemon.say_work(),
        Listening::Elsewhere(program) => println!(
            "The daemon listening at {} runs from {program}, which is not this installation, so it keeps running.",
            local_socket_path().display()
        ),
        Listening::Nothing => {}
    }
    if options.dry_run || !agreed(options, "Remove Lithium from this machine?")? {
        return Ok(());
    }

    if let Listening::Here(daemon) = running {
        daemon.stop()?;
        println!("Stopped the daemon.");
    }
    let now = Installed::of(installer, &PROGRAMS)?;
    match (&listed.service, &now.service) {
        (Some(service), None) => {
            println!("Left the login service {}: it no longer starts this installation.", service.name)
        }
        (Some(_), Some(service)) if options.keep_service => {
            service.stop()?;
            println!("The service {} is stopped, and its file kept.", service.name);
        }
        (Some(_), Some(service)) => println!("{}", service.uninstall()?),
        (None, _) => {}
    }
    listed.remove(&now)?;
    installer.remove_programs()?;
    println!("Lithium is uninstalled.");
    Ok(())
}

/// The command that installs Lithium again with the owner this installation has. A Dev installation names the
/// collection it came from, for the script and the packages alike, as a Dev release's notes do: the default script
/// installs Stable, and may be older than the collection.
fn install_command(installer: &Installer) -> String {
    let option = installer.option().map(|option| format!(" -s -- {option}")).unwrap_or_default();
    match installer.collection() {
        Ok(Some(tag)) if tag.starts_with("dev-") => {
            format!("curl -fsSL {SCRIPTS}/{tag}/install.sh | LITHIUM_RELEASE_TAG={tag} sh{option}")
        }
        _ => format!("curl -fsSL {SCRIPTS}/main/install.sh | sh{option}"),
    }
}

fn remove_interface(installer: &Installer, interface: Interface, options: &Options) -> Result<(), String> {
    let (name, package) = (named(interface), interface.package());
    let Some(components) = installer.components()? else {
        return Err("this installation is one combined package, which has no separate interface to remove. lithiumd \
                    uninstall removes all of it."
            .to_owned());
    };
    let installed = components.version(package);
    let listed = Installed::of(installer, &[package])?;
    if installed.is_none() && listed.entry.is_none() && listed.links.is_empty() {
        println!("The {name} is not installed.");
        return Ok(());
    }

    println!("This will remove:");
    if let Some(version) = installed {
        println!("  the {name}, {package} {version}");
    }
    listed.list();
    println!(
        "The daemon and its work keep running, and nothing else installed changes. An open {name} runs until closed."
    );
    listed.say_left();
    if options.dry_run || !agreed(options, &format!("Remove the {name}?"))? {
        return Ok(());
    }

    // What leads to the interface is found before it goes, as a package manager's tool then says nothing. The
    // interface goes first: where that fails, nothing has changed.
    let now = Installed::of(installer, &[package])?;
    if installed.is_some() {
        installer.remove_interface(interface)?;
    }
    listed.remove(&now)?;
    println!("The {name} is removed.");
    Ok(())
}

fn named(interface: Interface) -> &'static str {
    match interface {
        Interface::Tui => "terminal interface",
        Interface::Desktop => "desktop app",
    }
}

/// What on this machine, outside the installation's own folders, leads into it. Found afresh each time, so that what
/// has changed hands while the user was asked is left.
struct Installed {
    service: Option<Service>,
    entry: Option<LauncherEntry>,
    links: Vec<PathBuf>,
    /// What was found and is another installation's, in words for the user.
    left: Vec<String>,
}

impl Installed {
    /// The service starts the daemon and the entry the desktop app, so each is looked for with its program.
    fn of(installer: &Installer, programs: &[&str]) -> Result<Self, String> {
        let mut left = Vec::new();
        let mut another = |what: String, program: &Path| {
            left.push(format!("{what} starts {}, which is not this installation, so it stays.", program.display()));
        };
        let mut service = None;
        if programs.contains(&"lithiumd") {
            let found = service::service()?;
            match found.program() {
                Some(program) if installer.holds(&program) => service = Some(found),
                Some(program) => another(format!("The login service {}", found.name), &program),
                None => {}
            }
        }
        let mut entry = None;
        if programs.contains(&Interface::Desktop.package())
            && let Some(found) = LauncherEntry::of_this_user()
            && let Some(program) = found.program()
        {
            match installer.holds(&program) {
                true => entry = Some(found),
                false => another(format!("The launcher entry {}", found.file().display()), &program),
            }
        }
        Ok(Self { service, entry, links: installer.links(command_folders(), programs), left })
    }

    fn list(&self) {
        for link in &self.links {
            println!("  the command link {}", link.display());
        }
        if let Some(entry) = &self.entry {
            println!("  the launcher entry {}", entry.file().display());
        }
    }

    fn say_left(&self) {
        for left in &self.left {
            println!("{left}");
        }
    }

    /// Removes the entry and the links that were listed and still lead into the installation `now`. The entry goes
    /// first, as it can lead there through a link.
    fn remove(&self, now: &Self) -> Result<(), String> {
        let removed = |file: &Path, removed: io::Result<()>| {
            removed.map_err(|error| format!("cannot remove {}: {error}", file.display()))?;
            println!("Removed {}.", file.display());
            Ok::<(), String>(())
        };
        let kept = |file: &Path| println!("Left {}: it no longer leads to this installation.", file.display());
        match &self.entry {
            Some(entry) if now.entry.is_some() => removed(entry.file(), entry.remove())?,
            Some(entry) => kept(entry.file()),
            None => {}
        }
        for link in &self.links {
            match now.links.contains(link) {
                true => removed(link, std::fs::remove_file(link))?,
                false => kept(link),
            }
        }
        Ok(())
    }
}

/// Without a terminal there is no one to ask, as in T3 Code's `t3 uninstall`.
fn agreed(options: &Options, question: &str) -> Result<bool, String> {
    if options.yes {
        return Ok(true);
    }
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        return Err("this is not a terminal, so nothing was removed. Run it again with --yes to confirm.".to_owned());
    }
    print!("{question} [y/N] ");
    let _ = io::stdout().flush();
    let mut answer = String::new();
    let agreed = io::stdin().lock().read_line(&mut answer).is_ok()
        && matches!(answer.trim().to_lowercase().as_str(), "y" | "yes");
    if !agreed {
        println!("No changes made.");
    }
    Ok(agreed)
}

enum Listening {
    Nothing,
    Here(Running),
    /// Another installation's daemon, by its program.
    Elsewhere(String),
}

/// The daemon that runs from this installation, on the connection it was asked over, which ends when it does.
struct Running {
    runtime: tokio::runtime::Runtime,
    reader: BufReader<Reader>,
    writer: Writer,
    offer: StopOffer,
}

impl Listening {
    /// Whatever listens where this environment's programs meet their daemon. `Err` where it cannot say which
    /// installation it runs from: removing the programs could then take them from under it.
    fn at_socket(installer: &Installer) -> Result<Self, String> {
        let socket = local_socket_path();
        let unasked = |why: String| {
            format!(
                "a daemon is listening at {} that cannot say which installation it runs from ({why}). Stop it, or \
                 restart it on this version with lithium update, then run this again.",
                socket.display()
            )
        };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let runtime = runtime.map_err(|error| format!("cannot ask the daemon: {error}"))?;
        let asked = runtime.block_on(async { tokio::time::timeout(ANSWERED_WITHIN, asked(&socket)).await });
        let (reader, writer, offer) = match asked {
            Ok(Ok(Some(asked))) => asked,
            Ok(Ok(None)) => return Ok(Self::Nothing),
            Ok(Err(why)) => return Err(unasked(why)),
            Err(_) => return Err(unasked(format!("no answer in {} seconds", ANSWERED_WITHIN.as_secs()))),
        };
        if !installer.holds(Path::new(&offer.program)) {
            return Ok(Self::Elsewhere(offer.program));
        }
        Ok(Self::Here(Running { runtime, reader, writer, offer }))
    }
}

impl Running {
    /// In the words an update's restart uses.
    fn say_work(&self) {
        let StopOffer { turns, terminals, threads, .. } = &self.offer;
        let turn = if *turns == 1 { "turn" } else { "turns" };
        let terminal = if *terminals == 1 { "terminal" } else { "terminals" };
        println!("Stopping the daemon ends {turns} active {turn} and all processes in {terminals} {terminal}.");
        for thread in threads {
            // A title is the user's or an agent's words, which the terminal must not take for its own.
            println!("  {}", thread.chars().filter(|char| !char.is_control()).collect::<String>());
        }
    }

    /// The daemon ends itself, however it was started, unless work has started that it did not count.
    fn stop(mut self) -> Result<(), String> {
        let ended = async {
            // A daemon that has ended since takes no request, and has nothing left to stop.
            if self.writer.write_all(&encode(&MachinesRequest::Stop { offer: Some(self.offer.offer) })).await.is_err() {
                return None;
            }
            let mut line = String::new();
            while self.reader.read_line(&mut line).await.is_ok_and(|read| read > 0) {
                if let Ok(MachinesAnswer::Refused { reason }) = decode(&line) {
                    return Some(reason);
                }
                line.clear();
            }
            None
        };
        match self.runtime.block_on(async { tokio::time::timeout(STOPPED_WITHIN, ended).await }) {
            Ok(None) => Ok(()),
            Ok(Some(refused)) => Err(format!("{refused} Nothing was removed.")),
            Err(_) => Err(format!(
                "the daemon did not end within {} seconds, so nothing was removed. Run this again once it has.",
                STOPPED_WITHIN.as_secs()
            )),
        }
    }
}

/// `None` where nothing listens. The daemon greets a client of threads first, and is then told this one asks of the
/// machine.
async fn asked(socket: &Path) -> Result<Option<(BufReader<Reader>, Writer, StopOffer)>, String> {
    let stream = match lithium_local::connect(socket).await {
        Ok(stream) => stream,
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
            return Ok(None);
        }
        Err(error) => return Err(error.to_string()),
    };
    let said = |error: io::Error| error.to_string();
    LocalUser::of_peer(&stream).and_then(|peer| LocalUser::current().check_peer(&peer)).map_err(said)?;
    let (reader, mut writer) = lithium_local::split(stream);
    let mut reader = BufReader::new(reader);
    line(&mut reader).await?;
    writer.write_all(&encode(&MachinesHello::current())).await.map_err(said)?;
    let hello: MachinesHello = decode(&line(&mut reader).await?).map_err(|error| format!("its greeting {error}"))?;
    if !hello.can_stop() {
        return Err("it is from before this command".to_owned());
    }
    writer.write_all(&encode(&MachinesRequest::Stop { offer: None })).await.map_err(said)?;
    match decode(&line(&mut reader).await?) {
        Ok(MachinesAnswer::Stop { offer }) => Ok(Some((reader, writer, offer))),
        Ok(MachinesAnswer::Refused { reason }) => Err(reason),
        _ => Err("it answered with what was not asked".to_owned()),
    }
}

async fn line(reader: &mut BufReader<Reader>) -> Result<String, String> {
    let mut line = String::new();
    match reader.read_line(&mut line).await {
        Ok(0) => Err("it closed the connection".to_owned()),
        Ok(_) => Ok(line),
        Err(error) => Err(error.to_string()),
    }
}
