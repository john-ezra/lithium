use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

/// Recorded when asked, so an attempt that fails is recorded as one that succeeds.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reach {
    Open {
        path: NamedPath,
    },
    Exec {
        path: NamedPath,
    },
    Socket {
        family: i32,
    },
    Address {
        call: &'static str,
        address: Address,
    },
    Refused {
        call: String,
        why: &'static str,
    },
    /// Made to fail before the kernel ran it, so it reached nothing.
    Denied {
        call: &'static str,
    },
    Unseen {
        what: String,
    },
}

/// `by` is `None` when the observer could not learn the program, which is also recorded as [`Reach::Unseen`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramReach {
    pub by: Option<PathBuf>,
    pub reach: Reach,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NamedPath {
    /// With `.` and `..` taken by name alone.
    pub written: PathBuf,
    /// Every link followed and each `..` taken as the kernel takes them, as far as the path exists, and the rest as
    /// written.
    pub leads_to: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Address {
    Unix(NamedPath),
    /// Empty for an unnamed socket.
    Abstract(Vec<u8>),
    Inet(SocketAddr),
    Other(i32),
}

impl fmt::Display for Reach {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open { path } => write!(formatter, "open {path}"),
            Self::Exec { path } => write!(formatter, "exec {path}"),
            Self::Socket { family } => write!(formatter, "socket of family {}", family_name(*family)),
            Self::Address { call, address } => write!(formatter, "{call} {address}"),
            Self::Refused { call, .. } => write!(formatter, "{call}"),
            Self::Denied { call } => write!(formatter, "{call}, made to fail before the kernel ran it"),
            Self::Unseen { what } => write!(formatter, "{what}"),
        }
    }
}

impl fmt::Display for NamedPath {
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
