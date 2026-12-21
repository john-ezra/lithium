//! What an app offers when it is first launched on a machine where no daemon runs: to install the login service,
//! which starts the daemon now and at every login, or to start the daemon by hand. When the offer is made, what it
//! says, what a key does to it, what declining leaves behind, and what installing runs are all here, so that every
//! app offers the same. The offer must never reinstall a stopped service: it is made only where none is configured.

use crate::keys::Hint;
use crate::link::Link;
use crate::local::{LoginService, private_folder, started_as};
use std::error::Error;
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

pub const TITLE: &str = "Welcome to Lithium";

pub const SAID: &str = "The background service keeps agents working when you close Lithium.";

/// Said by an app that ends once the user has chosen to start the daemon by hand.
pub const BY_HAND: &str = "Run lithiumd in a separate terminal, then run lithium here.";

/// How long an installed service has to answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);

/// How the daemon is to start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Startup {
    /// The login service, installed now: it starts the daemon now and at every login.
    #[default]
    Automatic,
    /// By hand, in a terminal.
    Manual,
}

impl Startup {
    /// Each, in the order offered.
    pub const EVERY: [Self; 2] = [Self::Automatic, Self::Manual];

    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Start now and at login  ·  Recommended",
            Self::Manual => "Start manually",
        }
    }

    /// Said under the choices of the one under the cursor.
    pub fn note(self) -> &'static str {
        match self {
            Self::Automatic if cfg!(target_os = "linux") => {
                "Linux user lingering lets all your user services run after logout."
            }
            Self::Automatic => "Lithium will run in the background each time you log in.",
            Self::Manual => "Run lithiumd in a separate terminal before opening Lithium.",
        }
    }
}

/// A key the offer takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Enter,
    Escape,
}

/// What came of a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The cursor moved, or the key did nothing.
    Took,
    Chose(Startup),
    /// Put away with nothing chosen, so that the next launch offers again.
    Closed,
}

/// The offer as the user moves through it, the recommended choice under the cursor as it opens.
#[derive(Clone, Copy, Debug, Default)]
pub struct Offer {
    cursor: Startup,
}

impl Offer {
    pub fn cursor(&self) -> Startup {
        self.cursor
    }

    pub fn key(&mut self, key: Key) -> Step {
        match key {
            Key::Up => self.cursor = Startup::Automatic,
            Key::Down => self.cursor = Startup::Manual,
            Key::Enter => return Step::Chose(self.cursor),
            Key::Escape => return Step::Closed,
        }
        Step::Took
    }

    /// A click on the choice at `at`, counted from the first, chooses it.
    pub fn point(&mut self, at: usize) -> Step {
        let Some(&chosen) = Startup::EVERY.get(at) else { return Step::Took };
        self.cursor = chosen;
        Step::Chose(chosen)
    }

    /// Its keys, Escape doing what `escape` says: an app that ends with the offer exits, and one that stays open
    /// closes the offer.
    pub fn hints(escape: &'static str) -> [Hint; 3] {
        [Hint::own("↑↓", "move"), Hint::own("enter", "choose"), Hint::own("esc", escape)]
    }
}

/// Whether the error says nothing listens at the socket: no daemon runs.
pub fn absent(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
}

/// Whether a launch that found no daemon running offers to start one: only where no daemon has ever kept anything in
/// `state`, this machine's Lithium home's user data, and no login service is configured, running or not.
pub fn offered(state: &Path) -> Result<bool, String> {
    let kept = state.try_exists().map_err(|error| format!("Cannot check {}: {error}", state.display()))?;
    Ok(!kept && unconfigured()?)
}

/// The user starts the daemon by hand: `state` is made, so that no later launch offers again.
pub fn decline(state: &Path) -> io::Result<()> {
    private_folder().recursive(true).create(state)
}

fn unconfigured() -> Result<bool, String> {
    let service = LoginService::of_this_user()?;
    match service.file.symlink_metadata() {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(format!("Cannot check the login service: {error}")),
    }
}

/// Installs the login service with the `lithiumd` beside this program, and waits for its daemon to answer `connect`.
/// A daemon that answers first, as one a second launch started while this one asked, is used as it is.
pub fn install<T>(mut connect: impl FnMut() -> io::Result<T>) -> Result<T, Box<dyn Error>> {
    match connect() {
        Err(error) if absent(&error) && unconfigured()? => {}
        result => return Ok(result?),
    }
    // An install puts each app beside the daemon it was installed with, and an app unpacked on its own has none.
    let daemon = started_as()?.with_file_name(format!("lithiumd{}", std::env::consts::EXE_SUFFIX));
    let output = match Command::new(&daemon).args(["service", "install"]).output() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(format!(
                "There is no lithiumd beside this program, at {}. Install Lithium, or run lithiumd in another \
                 terminal to continue.",
                daemon.display()
            )
            .into());
        }
        output => output?,
    };
    if !output.status.success() {
        return Err(format!(
            "Cannot start the service. {} Run lithiumd manually in another terminal to continue.",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    let until = Instant::now() + ANSWER_WITHIN;
    loop {
        match connect() {
            Err(error) if absent(&error) && Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            Err(error) if absent(&error) => return Err(
                "The service was installed but did not answer. Check the service log or run lithiumd service restart."
                    .into(),
            ),
            result => return Ok(result?),
        }
    }
}

/// [`install`], for an app whose client reaches the daemon once it answers at `socket`: the link made to see it
/// answer is let go. It blocks, so an app runs it away from the thread it draws on.
pub fn install_at(socket: &Path) -> Result<(), String> {
    let runtime =
        tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|error| error.to_string())?;
    install(|| runtime.block_on(Link::connect(socket)).map(drop)).map_err(|error| error.to_string())
}
