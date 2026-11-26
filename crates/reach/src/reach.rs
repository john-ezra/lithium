use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

/// One thing a program asked the kernel for that reaches beyond the program itself: a file, another program, or an
/// address. It is recorded when asked, so an attempt that fails is recorded as one that succeeds.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reach {
    /// A file asked to be opened, by its path as the program named it, made absolute, and the file the kernel
    /// opened for it, when it opened one.
    Open { path: PathBuf, opened: Option<PathBuf> },
    /// A program asked to be started, by its path.
    Exec { path: PathBuf },
    /// A socket made, of the address family numbered `family`.
    Socket { family: i32 },
    /// An address a socket was connected to, sent to, or bound at, by the call that named it.
    Address { call: &'static str, address: Address },
    /// A call that can reach a file or an address in a way the observer cannot see into, so what it reached is
    /// unknown.
    Opaque { call: &'static str },
}

/// Where a socket reaches.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Address {
    /// A Unix socket at a path in the filesystem, made absolute.
    Unix(PathBuf),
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
            Self::Open { path, opened: None } => write!(formatter, "open {} (not opened)", path.display()),
            Self::Open { path, opened: Some(opened) } if opened == path => write!(formatter, "open {}", path.display()),
            Self::Open { path, opened: Some(opened) } => {
                write!(formatter, "open {} (opened {})", path.display(), opened.display())
            }
            Self::Exec { path } => write!(formatter, "exec {}", path.display()),
            Self::Socket { family } => write!(formatter, "socket of family {}", family_name(*family)),
            Self::Address { call, address } => write!(formatter, "{call} {address}"),
            Self::Opaque { call } => write!(formatter, "{call}, which the observer cannot see into"),
        }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unix(path) => write!(formatter, "unix:{}", path.display()),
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
