use crate::calls::Held;
use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

/// One thing a program asked the kernel for that reaches beyond what it already holds: a file, a path, another
/// program, an address, a call only some programs make, or a call the rules refuse. It is recorded when asked, so an
/// attempt that fails is recorded as one that succeeds.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reach {
    /// A file asked to be opened, and what the kernel opened for it.
    Open { path: Named, opened: Opened },
    /// A path a call names without opening it, by the call that named it. A call that `looks` learns only whether
    /// something is there, of what kind, and where a link there leads; any other reads more of it, as its
    /// attributes, or makes, changes, moves, or removes it, or moves the program to it.
    Path { call: &'static str, path: Named, looks: bool },
    /// A program asked to be started.
    Exec { path: Named },
    /// A socket made, of the address family numbered `family`.
    Socket { family: i32 },
    /// An address a socket was connected to, sent to, or bound at, by the call that named it.
    Address { call: &'static str, address: Address },
    /// A call the rules refuse, and why.
    Refused { call: String, why: &'static str },
    /// A call the observer made fail before the kernel ran it, as a kernel without it fails it, so that it reached
    /// nothing.
    Denied { call: &'static str },
    /// A call only some programs make, by what it is made for.
    Held { call: &'static str, held: Held },
    /// What the observer could not see, and why, said in full, so that what the program reached there is unknown.
    Unseen { what: String },
}

/// A reach, and the program whose process made it: the file the process ran, as the kernel names it, or `None` if
/// the observer could not learn it, which is reached as [`Reach::Unseen`] besides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reached {
    pub by: Option<PathBuf>,
    pub reach: Reach,
}

/// A path as a program named it, made absolute, and where it really leads.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Named {
    /// The path as named, with `.` and `..` taken by name alone.
    pub written: PathBuf,
    /// The path the kernel reaches by it: every link followed and each `..` taken as it takes them, as far as the
    /// path exists, and the rest as written.
    pub leads_to: PathBuf,
    /// Where each link the kernel reads on the way lies, in the order it reads them.
    pub links: Vec<PathBuf>,
}

/// What an open opened.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Opened {
    /// Nothing: the open failed, or never returned.
    Nothing,
    /// The file at this path, as the kernel names what the new descriptor refers to.
    File(PathBuf),
    /// Something the observer could not name.
    Unknown,
}

/// Where a socket reaches.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Address {
    /// A Unix socket at a path in the filesystem.
    Unix(Named),
    /// A Unix socket in Linux's abstract namespace, by its name, which is empty for an unnamed socket.
    Abstract(Vec<u8>),
    /// An Internet address and port.
    Inet(SocketAddr),
    /// An address of the family numbered here, which the observer does not decode.
    Other(i32),
}

impl fmt::Display for Reach {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open { path, opened } => {
                write!(formatter, "open {path}")?;
                match opened {
                    Opened::Nothing => write!(formatter, " (not opened)"),
                    Opened::File(file) if *file == path.leads_to => Ok(()),
                    Opened::File(file) => write!(formatter, " (opened {})", file.display()),
                    Opened::Unknown => write!(formatter, " (opened what the observer could not name)"),
                }
            }
            Self::Path { call, path, .. } => write!(formatter, "{call} {path}"),
            Self::Exec { path } => write!(formatter, "exec {path}"),
            Self::Socket { family } => write!(formatter, "socket of family {}", family_name(*family)),
            Self::Address { call, address } => write!(formatter, "{call} {address}"),
            Self::Refused { call, .. } => write!(formatter, "{call}"),
            Self::Denied { call } => write!(formatter, "{call}, made to fail before the kernel ran it"),
            Self::Held { call, held } => write!(formatter, "{call}, {held}"),
            Self::Unseen { what } => write!(formatter, "{what}"),
        }
    }
}

impl fmt::Display for Named {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.written.display())?;
        if self.leads_to != self.written {
            write!(formatter, " (leading to {})", self.leads_to.display())?;
        }
        Ok(())
    }
}

impl fmt::Display for Address {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unix(path) => write!(formatter, "unix:{path}"),
            Self::Abstract(name) => write!(formatter, "unix:@{}", String::from_utf8_lossy(name)),
            Self::Inet(address) => write!(formatter, "{address}"),
            Self::Other(family) => write!(formatter, "an address of family {}", family_name(*family)),
        }
    }
}

fn family_name(family: i32) -> String {
    match family {
        libc::AF_UNIX => "unix".to_owned(),
        libc::AF_INET => "inet".to_owned(),
        libc::AF_INET6 => "inet6".to_owned(),
        libc::AF_NETLINK => "netlink".to_owned(),
        other => other.to_string(),
    }
}
