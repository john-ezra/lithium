//! What Null Code's programs may reach, in one place.
//!
//! A path is judged by the [`rules`](Allowed::new) below, read top to bottom: the first that covers it decides it, and
//! a path none covers is not allowed. A program may have rules of its own besides, read before these, as Claude's
//! adapter has in `adapter.rs`, the daemon's `git` in `git.rs`, and a thread's terminal in `shell.rs`; every other
//! program is judged by these alone. Every
//! path a call names is judged three ways, and each must be allowed: as the program wrote it, by where it really leads,
//! and by where each link the kernel reads on the way lies. An open is judged a fourth way, by the file the kernel
//! opened. A call that only looks at a path may also look at any directory on the way to a place a rule allows, and at
//! nothing else there. Everything else a program can reach is judged by [`Allowed::judge`] alone: Unix sockets, and of
//! their addresses only the daemon's own; no other program but those a program's own rules say it starts; no call only
//! some programs make but those a program's own rules say it makes; no call the call table refuses; and nothing the
//! observer cannot see.

use crate::calls::Held;
use crate::reach::{Address, Named, Opened, Reach, Reached};
use std::collections::HashSet;
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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
    /// What every program is judged by.
    every: Table,
    /// The programs with rules of their own, each with what it is judged by: its own rules, then every program's.
    own: Vec<(Program, Table)>,
    socket: PathBuf,
}

/// Rules, read top to bottom, the programs they allow to be started, and the calls only some programs make that
/// they allow.
struct Table {
    rules: Vec<Rule>,
    /// Every directory on the way to a place a rule allows.
    on_the_way: HashSet<PathBuf>,
    starts: Vec<Start>,
    makes: Vec<Held>,
}

/// The rules of a program's own.
pub(crate) struct Program {
    /// The program, as the kernel names the file its process runs.
    pub program: PathBuf,
    pub rules: Vec<Rule>,
    pub starts: Vec<Start>,
    /// The calls only some programs make that it makes.
    pub makes: Vec<Held>,
}

#[derive(Clone)]
pub(crate) struct Rule {
    pub covers: Covers,
    pub verdict: Verdict,
    pub reason: &'static str,
}

#[derive(Clone)]
pub(crate) enum Covers {
    /// A directory and everything in it.
    Under(PathBuf),
    /// These files.
    Each(Vec<PathBuf>),
    /// This file of every process's own directory in `/proc`: `/proc/<id>/<file>`, by any process's id in decimal
    /// digits, and `/proc/self/<file>`, as the observer names the program's own.
    OfEachProcess(&'static str),
}

/// A program another may start, by the one name it is started by, leading where it leads now through the links on
/// the way now: started by any other name, or through anything changed on the way, it is not allowed.
#[derive(Clone)]
pub(crate) struct Start {
    named: Named,
}

impl Start {
    pub fn by(name: &Path) -> io::Result<Self> {
        let (leads_to, links) = walked(name)?;
        Ok(Self { named: Named { written: name.to_owned(), leads_to, links } })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Allowed,
    /// Allowed to calls that only look at what is there.
    Looks,
    Never,
}

/// A reach that is not allowed, the program that made it, and why.
#[derive(Debug, PartialEq, Eq)]
pub struct Breach {
    pub by: Option<PathBuf>,
    pub reach: Reach,
    pub why: String,
}

impl fmt::Display for Breach {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.reach, self.why)
    }
}

const NOT_COVERED: &str = "no rule allows this file";

/// The dynamic loader this system's own programs name, on each processor the check runs on.
#[cfg(target_arch = "x86_64")]
const LOADER: &str = "/lib64/ld-linux-x86-64.so.2";
#[cfg(target_arch = "aarch64")]
const LOADER: &str = "/lib/ld-linux-aarch64.so.1";

/// How long the loader is given to list a program's libraries, which takes it milliseconds.
const LISTING: Duration = Duration::from_secs(5);

impl Allowed {
    /// The rules for the programs run at `places`. The libraries each program links and the control group it runs
    /// in are read from the system.
    pub fn new(places: &Places) -> io::Result<Self> {
        let mut libraries = Vec::new();
        for program in &places.programs {
            libraries.extend(libraries_of(program)?);
        }
        let programs = places.programs.iter().map(|program| on_the_way_to(program)).collect::<io::Result<Vec<_>>>()?;
        let programs = programs.into_iter().flatten().collect();
        let group = control_group()?;
        let mut socket = vec![places.socket.clone()];
        socket.extend(places.socket.parent().map(Path::to_owned));
        let rules = vec![
            Rule {
                covers: Covers::Under(places.state.clone()),
                verdict: Verdict::Allowed,
                reason: "the daemon's state directory, where it keeps its threads",
            },
            Rule {
                covers: Covers::Under(places.folder.clone()),
                verdict: Verdict::Allowed,
                reason: "the folder the thread works in, which the user chose for it",
            },
            Rule {
                covers: Covers::Each(socket),
                verdict: Verdict::Allowed,
                reason: "the daemon's socket, and the directory it makes for it",
            },
            Rule {
                covers: Covers::Each(programs),
                verdict: Verdict::Allowed,
                reason: "the programs themselves, which the kernel maps to run them",
            },
            Rule {
                covers: Covers::Under(places.home.clone()),
                verdict: Verdict::Never,
                reason: "the user's home directory, where other tools keep their credentials, accounts, and \
                         transcripts, is never reached outside the state directory and the thread's folder",
            },
            Rule {
                covers: Covers::Each(libraries),
                verdict: Verdict::Allowed,
                reason: "the shared libraries the programs are linked against, as the dynamic loader finds them",
            },
            Rule {
                covers: Covers::Each(vec!["/etc/ld.so.cache".into()]),
                verdict: Verdict::Allowed,
                reason: "the dynamic loader's index of the system's libraries, which it reads to find them",
            },
            Rule {
                covers: Covers::Each(vec!["/etc/ld.so.preload".into()]),
                verdict: Verdict::Looks,
                reason: "the system's list of libraries to load into every program, which the dynamic loader asks \
                         whether it may read, so that the libraries in it are seen when they are opened",
            },
            Rule {
                covers: Covers::Each(vec!["/proc/self/exe".into()]),
                verdict: Verdict::Looks,
                reason: "the link to the program the process runs, which the daemon reads as it starts, to name itself \
                         to Claude as the bridge `claude` starts to reach the daemon's tools",
            },
            Rule {
                covers: Covers::Each(vec!["/proc/self/maps".into()]),
                verdict: Verdict::Allowed,
                reason: "the program's own memory map, which glibc reads to find the main thread's stack when Rust, \
                         or V8 in Node, asks where it is, to guard against its overflow",
            },
            Rule {
                covers: Covers::Each(vec!["/proc/self/cgroup".into()]),
                verdict: Verdict::Allowed,
                reason: "the program's own control group, which Rust reads when the daemon's runtime asks how many \
                         processors it may use, and libuv in Node to find the group's memory limits",
            },
            Rule {
                covers: Covers::Each(group.iter().map(|group| group.join("cgroup.controllers")).collect()),
                verdict: Verdict::Looks,
                reason: "the list of that control group's controllers, whose being there Rust asks next, to learn \
                         the group is of the unified hierarchy",
            },
            Rule {
                covers: Covers::Each(group.iter().flat_map(|group| processor_quotas(group)).collect()),
                verdict: Verdict::Allowed,
                reason: "the processor quota of that control group and of each above it, which Rust reads then",
            },
            Rule {
                covers: Covers::Each(vec!["/sys/devices/system/cpu/online".into()]),
                verdict: Verdict::Allowed,
                reason: "which processors are online, which glibc reads when it counts them",
            },
            Rule {
                covers: Covers::Each(vec!["/proc/sys/vm/overcommit_memory".into()]),
                verdict: Verdict::Allowed,
                reason: "the kernel's setting of how it lends memory, which glibc reads, once, the first time enough is \
                         freed, by any thread, in a heap it made for a thread other than the main one for part of that \
                         heap to be given back to the system, to learn whether to give it back by mapping it anew or by \
                         telling the kernel it is not needed",
            },
        ];
        Ok(Self { every: Table::new(rules, Vec::new(), Vec::new()), own: Vec::new(), socket: places.socket.clone() })
    }

    /// These rules, and `programs`, each judged by its own rules before those of every program. A program given rules
    /// of its own already has these besides, after them.
    pub(crate) fn with(mut self, programs: Vec<Program>) -> Self {
        let mut own: Vec<Program> = std::mem::take(&mut self.own).into_iter().map(|(program, _)| program).collect();
        for added in programs {
            match own.iter_mut().find(|own| own.program == added.program) {
                Some(own) => {
                    own.rules.extend(added.rules);
                    own.starts.extend(added.starts);
                    own.makes.extend(added.makes);
                }
                None => own.push(added),
            }
        }
        for program in own {
            let rules = program.rules.iter().chain(&self.every.rules).cloned().collect();
            let table = Table::new(rules, program.starts.clone(), program.makes.clone());
            self.own.push((program, table));
        }
        self
    }

    /// Why `reach`, made by the program `by`, is not allowed, if it is not.
    pub fn judge(&self, by: Option<&Path>, reach: &Reach) -> Option<String> {
        let table =
            self.own.iter().find(|(own, _)| Some(own.program.as_path()) == by).map_or(&self.every, |own| &own.1);
        match reach {
            Reach::Open { path, opened } => table.judge_named(path, false).or_else(|| match opened {
                Opened::Nothing => None,
                Opened::File(file) if *file == path.leads_to => None,
                Opened::File(file) => table.judge_path(file, false).map(|why| as_at("it opened", file, why)),
                Opened::Unknown => Some("the observer could not learn what it opened".to_owned()),
            }),
            Reach::Path { path, looks, .. } => table.judge_named(path, *looks),
            Reach::Socket { family: libc::AF_UNIX } => None,
            Reach::Socket { .. } => Some("only local sockets, of the Unix family, are allowed".to_owned()),
            Reach::Address { address: Address::Unix(path), .. }
                if path.written == self.socket && path.leads_to == self.socket =>
            {
                table.judge_links(path)
            }
            Reach::Address { .. } => Some("the only address allowed is the daemon's own socket".to_owned()),
            Reach::Exec { path } if table.starts.iter().any(|start| start.named == *path) => None,
            Reach::Exec { .. } => Some("the conversation starts no other program".to_owned()),
            Reach::Refused { why, .. } => Some((*why).to_owned()),
            Reach::Denied { .. } => None,
            Reach::Held { held, .. } if table.makes.contains(held) => None,
            Reach::Held { .. } => Some("only a program whose own rules say it makes this call may".to_owned()),
            Reach::Unseen { .. } => Some("what it reached cannot be seen, so it cannot be allowed".to_owned()),
        }
    }

    /// Everything in `reaches` that is not allowed, each once for each program that made it.
    pub fn breaches(&self, reaches: &[Reached]) -> Vec<Breach> {
        let mut breaches: Vec<Breach> = Vec::new();
        for Reached { by, reach } in reaches {
            if !breaches.iter().any(|breach| breach.by == *by && breach.reach == *reach)
                && let Some(why) = self.judge(by.as_deref(), reach)
            {
                breaches.push(Breach { by: by.clone(), reach: reach.clone(), why });
            }
        }
        breaches
    }
}

impl Table {
    fn new(rules: Vec<Rule>, starts: Vec<Start>, makes: Vec<Held>) -> Self {
        let mut table = Self { rules, on_the_way: HashSet::new(), starts, makes };
        let places: Vec<PathBuf> = table
            .rules
            .iter()
            .filter(|rule| rule.verdict == Verdict::Allowed)
            .flat_map(|rule| match &rule.covers {
                Covers::Under(directory) => std::slice::from_ref(directory),
                Covers::Each(files) => files.as_slice(),
                Covers::OfEachProcess(_) => &[],
            })
            .filter(|place| table.judge_path(place, false).is_none())
            .cloned()
            .collect();
        table.on_the_way = places.iter().flat_map(|place| place.ancestors().skip(1)).map(Path::to_owned).collect();
        table
    }

    fn judge_named(&self, path: &Named, looks: bool) -> Option<String> {
        if let Some(why) = self.judge_path(&path.written, looks) {
            return Some(why.to_owned());
        }
        // Stopped short at a part that is missing, through no link, the kernel reached no more than the name says.
        let stopped_short = path.links.is_empty() && path.written.starts_with(&path.leads_to);
        if !stopped_short && let Some(why) = self.judge_path(&path.leads_to, looks) {
            return Some(as_at("it leads to", &path.leads_to, why));
        }
        self.judge_links(path)
    }

    /// Why a link the kernel reads on the way along `path` is not allowed, if one is not. Reading one only looks.
    fn judge_links(&self, path: &Named) -> Option<String> {
        path.links.iter().find_map(|link| Some(as_at("a link on its way lies at", link, self.judge_path(link, true)?)))
    }

    fn judge_path(&self, path: &Path, looks: bool) -> Option<&'static str> {
        let rule = self.rules.iter().find(|rule| match &rule.covers {
            Covers::Under(directory) => path.starts_with(directory),
            Covers::Each(files) => files.iter().any(|file| file == path),
            Covers::OfEachProcess(file) => is_of_a_process(path, file),
        });
        match rule {
            Some(rule) if rule.verdict == Verdict::Allowed => None,
            Some(rule) if rule.verdict == Verdict::Looks && looks => None,
            _ if looks && self.on_the_way.contains(path) => None,
            Some(rule) if rule.verdict == Verdict::Looks => Some("only looking at this is allowed"),
            Some(rule) => Some(rule.reason),
            None => Some(NOT_COVERED),
        }
    }
}

/// Whether `path` is `/proc/<id>/<file>`, by an id of decimal digits alone, or `/proc/self/<file>`.
fn is_of_a_process(path: &Path, file: &str) -> bool {
    let Ok(within) = path.strip_prefix("/proc") else { return false };
    let parts: Option<Vec<_>> = within.iter().map(|part| part.to_str()).collect();
    match parts.as_deref().unwrap_or_default() {
        [process, named] if named == &file => {
            *process == "self" || (!process.is_empty() && process.bytes().all(|byte| byte.is_ascii_digit()))
        }
        _ => false,
    }
}

fn as_at(role: &str, path: &Path, why: &str) -> String {
    format!("{role} {}: {why}", path.display())
}

/// `path`, every link the kernel reads on the way along it, and where it leads, as the observer follows each path a
/// program names, so that a file allowed by its name is allowed however the observer finds it reached.
pub(crate) fn on_the_way_to(path: &Path) -> io::Result<Vec<PathBuf>> {
    let (leads_to, links) = walked(path)?;
    Ok([path.to_owned()].into_iter().chain(links).chain([leads_to]).collect())
}

/// Where `path` leads, followed from here, and the links on the way, or why a link on the way cannot be read.
fn walked(path: &Path) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    crate::observe::walk(std::process::id() as libc::pid_t, path).map_err(|part| {
        io::Error::other(format!(
            "cannot look at the {} at {} on the way to {}: {}",
            part.what,
            part.at.display(),
            path.display(),
            part.error
        ))
    })
}

/// The shared libraries `program` is linked against, as the system's own dynamic loader finds them, by the names it
/// gives them and every link on the way to each, asked without running the program: a program built without a loader
/// links none.
pub(crate) fn libraries_of(program: &Path) -> io::Result<Vec<PathBuf>> {
    let Some(loader) = interpreter(&std::fs::read(program)?) else { return Ok(Vec::new()) };
    if loader != Path::new(LOADER) {
        let named = loader.display();
        return Err(io::Error::other(format!("{} names {named} as its loader, not {LOADER}", program.display())));
    }
    let listing = listed(Command::new(&loader).arg("--list").arg(program).env_clear()).map_err(|error| {
        io::Error::other(format!("{LOADER} cannot list the libraries of {}: {error}", program.display()))
    })?;
    let found = listed_libraries(&listing).into_iter().chain([loader]).map(|library| on_the_way_to(&library));
    Ok(found.collect::<io::Result<Vec<_>>>()?.into_iter().flatten().collect())
}

/// The paths of the libraries in the loader's `listing`.
fn listed_libraries(listing: &str) -> Vec<PathBuf> {
    // Each line is `name => path (address)`, or `path (address)` for a library a program names by its path; the
    // kernel's own library has neither arrow nor path.
    let found = listing.lines().filter_map(|line| {
        let (listed, _) = line.trim().rsplit_once(" (")?;
        let path = listed.split_once(" => ").map_or(listed, |(_, path)| path);
        path.starts_with('/').then_some(path)
    });
    found.map(PathBuf::from).collect()
}

/// What `command` writes, once it has ended well within [`LISTING`].
fn listed(command: &mut Command) -> io::Result<String> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let mut output = child.stdout.take().expect("its output is piped");
    let reading = std::thread::spawn(move || {
        let mut text = String::new();
        output.read_to_string(&mut text).map(|_| text)
    });
    let deadline = Instant::now() + LISTING;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other(format!("it did not end within {LISTING:?}")));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let text = reading.join().map_err(|_| io::Error::other("reading its output panicked"))??;
    if !status.success() {
        return Err(io::Error::other(format!("it ended with {status}")));
    }
    Ok(text)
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

/// The directory of the control group this process is in, which the programs inherit, if the system has the
/// unified hierarchy.
pub(crate) fn control_group() -> io::Result<Option<PathBuf>> {
    let groups = std::fs::read_to_string("/proc/self/cgroup")?;
    // The unified hierarchy's line is `0::<group>`.
    let group = groups.lines().find_map(|line| line.strip_prefix("0::"));
    Ok(group.map(|group| Path::new("/sys/fs/cgroup").join(group.trim_start_matches('/'))))
}

/// The `cpu.max` file of `group` and of each group above it, up to the root.
fn processor_quotas(group: &Path) -> impl Iterator<Item = PathBuf> {
    group.ancestors().take_while(|group| group.starts_with("/sys/fs/cgroup")).map(|group| group.join("cpu.max"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(home: &str, state: &str, folder: &str) -> Allowed {
        Allowed::new(&Places {
            home: home.into(),
            state: state.into(),
            socket: "/run/test/nullcoded.sock".into(),
            folder: folder.into(),
            programs: Vec::new(),
        })
        .unwrap()
    }

    /// A path named as `written`, leading to `leads_to` through links lying at `links`.
    fn named(written: &str, leads_to: &str, links: &[&str]) -> Named {
        Named { written: written.into(), leads_to: leads_to.into(), links: links.iter().map(PathBuf::from).collect() }
    }

    fn plain(path: &str) -> Named {
        named(path, path, &[])
    }

    fn open(path: Named) -> Reach {
        Reach::Open { opened: Opened::File(path.leads_to.clone()), path }
    }

    fn look(path: &str) -> Reach {
        Reach::Path { call: "statx", path: plain(path), looks: true }
    }

    #[test]
    fn the_state_directory_is_allowed_inside_the_home_directory_and_nothing_else_there_is() {
        let allowed = allowed("/home/user", "/home/user/.local/state/nullcode", "/srv/project");

        assert_eq!(allowed.judge(None, &open(plain("/home/user/.local/state/nullcode/threads/1.jsonl"))), None);
        for elsewhere in ["/home/user/.local/state/nullcode-other/x", "/home/user/.config/some-tool/credentials"] {
            let why = allowed.judge(None, &open(plain(elsewhere)));
            assert!(why.as_ref().is_some_and(|why| why.contains("home directory")), "{elsewhere} was judged {why:?}");
        }
    }

    /// The kernel's setting that glibc's allocator reads may be opened by any program, by its path and no other: no
    /// other setting of the kernel's, and nothing a link there would lead to.
    #[test]
    fn the_kernel_setting_glibc_reads_to_give_back_memory_is_allowed_by_its_path_alone() {
        let allowed = allowed("/home/user", "/var/state", "/srv/project");
        let setting = "/proc/sys/vm/overcommit_memory";

        for by in [None, Some(Path::new("/usr/bin/git"))] {
            assert_eq!(allowed.judge(by, &open(plain(setting))), None);
        }
        for other in ["/proc/sys/vm/overcommit_ratio", "/proc/sys/vm/swappiness", "/proc/sys/vm"] {
            assert!(allowed.judge(None, &open(plain(other))).is_some(), "{other} was allowed");
        }
        let elsewhere = named(setting, "/etc/shadow", &[setting]);
        assert!(allowed.judge(None, &open(elsewhere)).is_some());
    }

    #[test]
    fn the_threads_folder_is_allowed_inside_the_home_directory_as_projects_are_kept_there() {
        let allowed = allowed("/home/user", "/home/user/.local/state/nullcode", "/home/user/Projects/app");

        assert_eq!(allowed.judge(None, &open(plain("/home/user/Projects/app/src/main.rs"))), None);
        assert!(allowed.judge(None, &open(plain("/home/user/Projects/other/notes"))).is_some());
    }

    #[test]
    fn a_path_is_judged_by_where_it_leads_and_each_link_on_its_way_as_well_as_by_its_name() {
        let allowed = allowed("/home/user", "/var/state", "/srv/project");

        let into_home = named("/srv/project/link", "/home/user/.ssh/id_ed25519", &["/srv/project/link"]);
        assert!(allowed.judge(None, &open(into_home)).unwrap().contains("home directory"));
        let through_home = named("/srv/project/a/b", "/srv/project/notes", &["/srv/project/a", "/home/user/x/b"]);
        assert!(allowed.judge(None, &open(through_home)).unwrap().contains("/home/user/x/b"));
        let opened_elsewhere = Reach::Open { path: plain("/srv/project/notes"), opened: Opened::File("/etc/x".into()) };
        assert!(allowed.judge(None, &opened_elsewhere).unwrap().contains("it opened /etc/x"));
        let unnamed = Reach::Open { path: plain("/srv/project/notes"), opened: Opened::Unknown };
        assert!(allowed.judge(None, &unnamed).is_some());
    }

    #[test]
    fn a_directory_on_the_way_to_an_allowed_place_may_be_looked_at_but_not_opened() {
        let allowed = allowed("/home/user", "/home/user/.local/state/nullcode", "/srv/project");

        for on_the_way in ["/home/user", "/home/user/.local", "/home", "/run/test", "/"] {
            assert_eq!(allowed.judge(None, &look(on_the_way)), None, "{on_the_way}");
        }
        assert!(allowed.judge(None, &open(plain("/home/user"))).is_some());
        assert!(allowed.judge(None, &look("/home/user/.config")).is_some());
        let made = Reach::Path { call: "mkdir", path: plain("/home/user/.local"), looks: false };
        assert!(allowed.judge(None, &made).is_some());
    }

    #[test]
    fn a_program_named_through_links_is_allowed_at_every_link_the_kernel_reads_on_the_way() {
        let base = std::env::temp_dir().join(format!("nullcode-reach-links-{}", std::process::id()));
        std::fs::create_dir_all(base.join("usr/lib64")).unwrap();
        std::os::unix::fs::symlink("usr/lib64", base.join("lib64")).unwrap();
        std::os::unix::fs::symlink("libx.so.1.2", base.join("usr/lib64/libx.so.1")).unwrap();
        std::fs::write(base.join("usr/lib64/libx.so.1.2"), "not a program, so it links nothing").unwrap();
        let base = std::fs::canonicalize(&base).unwrap();
        let named = base.join("lib64/libx.so.1");
        let allowed = Allowed::new(&Places {
            home: "/home/user".into(),
            state: "/var/state".into(),
            socket: "/run/test/nullcoded.sock".into(),
            folder: "/srv/project".into(),
            programs: vec![named.clone()],
        })
        .unwrap();
        let (leads_to, links) = walked(&named).unwrap();
        std::fs::remove_dir_all(&base).unwrap();

        assert_eq!(links.len(), 2, "the layout is not as the test means it: {links:?}");
        let path = Named { written: named, leads_to, links };
        assert_eq!(allowed.judge(None, &open(path)), None);
    }

    #[test]
    fn every_library_the_loader_lists_is_found_however_it_lists_it() {
        let listing = "\tlinux-vdso.so.1 (0x00007ffd0c3f2000)\n\
                       \tlibc.so.6 => /usr/lib/libc.so.6 (0x00007f2a1c000000)\n\
                       \t/usr/lib/libnamed.so (0x00007f2a1be00000)\n\
                       \t/lib64/ld-linux-x86-64.so.2 => /usr/lib64/ld-linux-x86-64.so.2 (0x00007f2a1c400000)\n";

        let found = listed_libraries(listing);

        let expected = ["/usr/lib/libc.so.6", "/usr/lib/libnamed.so", "/usr/lib64/ld-linux-x86-64.so.2"];
        assert_eq!(found, expected.map(PathBuf::from));
    }

    #[test]
    fn the_only_address_allowed_is_the_daemons_socket_where_it_really_is() {
        let allowed = allowed("/home/user", "/var/state", "/srv/project");
        let address = |address| Reach::Address { call: "connect", address };
        let socket = "/run/test/nullcoded.sock";

        assert_eq!(allowed.judge(None, &address(Address::Unix(plain(socket)))), None);
        assert!(allowed.judge(None, &address(Address::Unix(named(socket, "/run/other.sock", &[socket])))).is_some());
        assert!(
            allowed.judge(None, &address(Address::Unix(plain("/run/systemd/resolve/io.systemd.Resolve")))).is_some()
        );
        assert!(allowed.judge(None, &address(Address::Abstract(Vec::new()))).is_some());
        assert!(allowed.judge(None, &address(Address::Inet("127.0.0.1:9".parse().unwrap()))).is_some());
    }

    /// Each kind of program the daemon runs adds what the daemon does to run it, so the daemon's rules are those of
    /// every kind added, together.
    #[test]
    fn rules_given_a_program_twice_are_its_rules_together() {
        let daemon = PathBuf::from("/bin/nullcoded");
        let given = |path: &str, makes: Held| Program {
            program: daemon.clone(),
            rules: vec![Rule {
                covers: Covers::Each(vec![path.into()]),
                verdict: Verdict::Allowed,
                reason: "a file the test allows",
            }],
            starts: Vec::new(),
            makes: vec![makes],
        };
        let allowed = allowed("/home/user", "/var/state", "/srv/project")
            .with(vec![given("/etc/first", Held::LeadsANewGroup)])
            .with(vec![given("/etc/second", Held::WaitsForChildren)]);

        for path in ["/etc/first", "/etc/second"] {
            assert_eq!(allowed.judge(Some(&daemon), &open(plain(path))), None, "{path}");
        }
        for held in [Held::LeadsANewGroup, Held::WaitsForChildren] {
            assert_eq!(allowed.judge(Some(&daemon), &Reach::Held { call: "call", held }), None, "{held}");
        }
        assert!(allowed.judge(None, &open(plain("/etc/first"))).is_some(), "another program was given its rules");
    }
}
