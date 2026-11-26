//! What Null Code's programs may reach, in one place.
//!
//! A file is judged by the [`rules`](Allowed::new) below, read top to bottom: the first that covers its path decides
//! it, and a path none covers is not allowed. A file is judged twice when the path the program named and the file
//! the kernel opened differ, as through a link, and both must be allowed. Everything else a program can reach is
//! judged by [`Allowed::judge`] alone: Unix sockets, and only the daemon's own; no other program; and nothing the
//! observer cannot see into.

use crate::reach::{Address, Reach};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where the check runs the programs.
pub struct Places {
    /// The user's home directory.
    pub home: PathBuf,
    /// The daemon's state directory.
    pub state: PathBuf,
    /// The daemon's socket.
    pub socket: PathBuf,
    /// The folder the thread works in.
    pub folder: PathBuf,
    /// The programs observed.
    pub programs: Vec<PathBuf>,
}

pub struct Allowed {
    rules: Vec<Rule>,
    socket: PathBuf,
}

struct Rule {
    covers: Covers,
    allowed: bool,
    reason: &'static str,
}

enum Covers {
    /// A directory and everything in it.
    Under(PathBuf),
    /// These files.
    Each(Vec<PathBuf>),
}

/// A reach that is not allowed, and why.
#[derive(Debug, PartialEq, Eq)]
pub struct Breach {
    pub reach: Reach,
    pub why: &'static str,
}

impl fmt::Display for Breach {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.reach, self.why)
    }
}

const NOT_COVERED: &str = "no rule allows this file";

impl Allowed {
    /// The rules for the programs run at `places`. The libraries each program links and the control group it runs
    /// in are read from the system.
    pub fn new(places: &Places) -> io::Result<Self> {
        let mut libraries = Vec::new();
        for program in &places.programs {
            libraries.extend(libraries_of(program)?);
        }
        let rules = vec![
            Rule {
                covers: Covers::Under(places.state.clone()),
                allowed: true,
                reason: "the daemon's state directory, where it keeps its threads",
            },
            Rule {
                covers: Covers::Each(places.programs.clone()),
                allowed: true,
                reason: "the programs themselves, which the kernel maps to run them",
            },
            Rule {
                covers: Covers::Under(places.home.clone()),
                allowed: false,
                reason: "the user's home directory, where other tools keep their credentials, accounts, and \
                         transcripts, is never reached outside the state directory",
            },
            Rule {
                covers: Covers::Each(libraries),
                allowed: true,
                reason: "the shared libraries the programs are linked against, as the dynamic loader finds them",
            },
            Rule {
                covers: Covers::Each(vec!["/etc/ld.so.cache".into()]),
                allowed: true,
                reason: "the dynamic loader's index of the system's libraries, which it reads to find them",
            },
            Rule {
                covers: Covers::Each(vec!["/proc/self/maps".into()]),
                allowed: true,
                reason: "the program's own memory map, which glibc reads to find the main thread's stack when Rust \
                         asks where it is, to guard against its overflow",
            },
            Rule {
                covers: Covers::Each(vec!["/proc/self/cgroup".into()]),
                allowed: true,
                reason: "the program's own control group, which Rust reads when the daemon's runtime asks how many \
                         processors it may use",
            },
            Rule {
                covers: Covers::Each(processor_quotas()?),
                allowed: true,
                reason: "the processor quota of that control group and of each above it, which Rust reads next",
            },
            Rule {
                covers: Covers::Each(vec!["/sys/devices/system/cpu/online".into()]),
                allowed: true,
                reason: "which processors are online, which glibc reads when it counts them",
            },
            Rule {
                covers: Covers::Under(places.folder.clone()),
                allowed: true,
                reason: "the folder the thread works in, which the user chose for it",
            },
        ];
        Ok(Self { rules, socket: places.socket.clone() })
    }

    /// Why `reach` is not allowed, if it is not.
    pub fn judge(&self, reach: &Reach) -> Option<&'static str> {
        match reach {
            Reach::Open { path, opened } => {
                let opened = opened.as_deref().filter(|opened| opened.is_absolute() && opened != path);
                self.judge_path(path).or_else(|| opened.and_then(|opened| self.judge_path(opened)))
            }
            Reach::Socket { family: libc::AF_UNIX } => None,
            Reach::Socket { .. } => Some("only local sockets, of the Unix family, are allowed"),
            Reach::Address { address: Address::Unix(path), .. } if *path == self.socket => None,
            Reach::Address { .. } => Some("the only address allowed is the daemon's own socket"),
            Reach::Exec { .. } => Some("the conversation starts no other program"),
            Reach::Opaque { .. } => Some("what it reached cannot be seen, so it cannot be allowed"),
        }
    }

    /// Everything in `reaches` that is not allowed, each once.
    pub fn breaches(&self, reaches: &[Reach]) -> Vec<Breach> {
        let mut breaches: Vec<Breach> = Vec::new();
        for reach in reaches {
            if let Some(why) = self.judge(reach)
                && !breaches.iter().any(|breach| breach.reach == *reach)
            {
                breaches.push(Breach { reach: reach.clone(), why });
            }
        }
        breaches
    }

    fn judge_path(&self, path: &Path) -> Option<&'static str> {
        let rule = self.rules.iter().find(|rule| match &rule.covers {
            Covers::Under(directory) => path.starts_with(directory),
            Covers::Each(files) => files.iter().any(|file| file == path),
        });
        match rule {
            Some(rule) if rule.allowed => None,
            Some(rule) => Some(rule.reason),
            None => Some(NOT_COVERED),
        }
    }
}

/// The shared libraries `program` is linked against, as its dynamic loader finds them, asked without running the
/// program: a program built without a loader links none.
fn libraries_of(program: &Path) -> io::Result<Vec<PathBuf>> {
    let Some(loader) = interpreter(&std::fs::read(program)?) else { return Ok(Vec::new()) };
    let listing = Command::new(&loader).arg("--list").arg(program).env_clear().output()?;
    if !listing.status.success() {
        return Err(io::Error::other(format!(
            "{} cannot list the libraries of {}",
            loader.display(),
            program.display()
        )));
    }
    // Each line found is `name => path (address)`; the loader itself and the kernel's own library have no arrow.
    let listing = String::from_utf8_lossy(&listing.stdout);
    let found = listing.lines().filter_map(|line| line.split_once(" => ")?.1.rsplit_once(" (").map(|(path, _)| path));
    Ok(found.map(PathBuf::from).chain([loader]).collect())
}

/// The dynamic loader an ELF program names, if it names one.
fn interpreter(elf: &[u8]) -> Option<PathBuf> {
    const PT_INTERP: u32 = 3;
    let field = |at: usize, size: usize| elf.get(at..at + size);
    let u16_at = |at| Some(u16::from_le_bytes(field(at, 2)?.try_into().ok()?) as usize);
    let u32_at = |at| Some(u32::from_le_bytes(field(at, 4)?.try_into().ok()?));
    let u64_at = |at| Some(u64::from_le_bytes(field(at, 8)?.try_into().ok()?) as usize);
    // A 64-bit little-endian ELF file, as every program this checks is.
    if field(0, 6)? != b"\x7fELF\x02\x01" {
        return None;
    }
    let (headers, size, count) = (u64_at(0x20)?, u16_at(0x36)?, u16_at(0x38)?);
    let header = (0..count).map(|index| headers + index * size).find(|&at| u32_at(at) == Some(PT_INTERP))?;
    let path = field(u64_at(header + 8)?, u64_at(header + 32)?)?;
    let path = path.strip_suffix(b"\0").unwrap_or(path);
    Some(PathBuf::from(std::str::from_utf8(path).ok()?))
}

/// The `cpu.max` file of the control group this process is in, which the programs inherit, and of each group above
/// it, up to the root.
fn processor_quotas() -> io::Result<Vec<PathBuf>> {
    let groups = std::fs::read_to_string("/proc/self/cgroup")?;
    // The unified hierarchy's line is `0::<group>`; a system without one has no such files.
    let Some(group) = groups.lines().find_map(|line| line.strip_prefix("0::")) else { return Ok(Vec::new()) };
    let group = Path::new("/sys/fs/cgroup").join(group.trim_start_matches('/'));
    Ok(group
        .ancestors()
        .take_while(|group| group.starts_with("/sys/fs/cgroup"))
        .map(|group| group.join("cpu.max"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(home: &str, state: &str) -> Allowed {
        Allowed::new(&Places {
            home: home.into(),
            state: state.into(),
            socket: "/run/test/nullcoded.sock".into(),
            folder: "/srv/project".into(),
            programs: Vec::new(),
        })
        .unwrap()
    }

    fn open(path: &str, opened: Option<&str>) -> Reach {
        Reach::Open { path: path.into(), opened: opened.map(PathBuf::from) }
    }

    #[test]
    fn the_state_directory_is_allowed_inside_the_home_directory_and_nothing_else_there_is() {
        let allowed = allowed("/home/user", "/home/user/.local/state/nullcode");

        assert_eq!(allowed.judge(&open("/home/user/.local/state/nullcode/threads/1.jsonl", None)), None);
        for elsewhere in ["/home/user/.local/state/nullcode-other/x", "/home/user/.config/some-tool/credentials"] {
            let why = allowed.judge(&open(elsewhere, None));
            assert!(why.is_some_and(|why| why.contains("home directory")), "{elsewhere} was judged {why:?}");
        }
    }

    #[test]
    fn a_link_is_judged_by_the_file_it_opened_as_well_as_by_its_name() {
        let allowed = allowed("/home/user", "/var/state");

        assert_eq!(allowed.judge(&open("/srv/project/notes", Some("/srv/project/notes"))), None);
        let through_a_link = allowed.judge(&open("/srv/project/link", Some("/home/user/.ssh/id_ed25519")));
        assert!(through_a_link.unwrap().contains("home directory"));
    }

    #[test]
    fn the_only_address_allowed_is_the_daemons_socket() {
        let allowed = allowed("/home/user", "/var/state");
        let address = |address| Reach::Address { call: "connect", address };

        assert_eq!(allowed.judge(&address(Address::Unix("/run/test/nullcoded.sock".into()))), None);
        assert!(allowed.judge(&address(Address::Unix("/run/systemd/resolve/io.systemd.Resolve".into()))).is_some());
        assert!(allowed.judge(&address(Address::Abstract(Vec::new()))).is_some());
        assert!(allowed.judge(&address(Address::Inet("127.0.0.1:9".parse().unwrap()))).is_some());
    }
}
