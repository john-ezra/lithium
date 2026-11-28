//! The system calls the check judges, and how each is judged: those that open a path, start a program, make a socket,
//! or name an address to connect or send to, and those that would hide an open or a connection from the observer. A
//! call this table does not list reaches nothing the check judges, and passes.

use libc::c_long;

/// How a call is judged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Treatment {
    /// Opens the path it names.
    Open(PathArg),
    /// Starts the program at a path.
    Exec(PathArg),
    /// Makes a socket, or a pair joined to each other, of the family in its first argument.
    Socket,
    /// Names the socket address of `length` bytes in argument `address`, which `sendto` may leave out.
    Address { address: usize, length: usize },
    /// Sends messages, `count` of them or one, each of which may name an address.
    Messages { headers: usize, count: Option<usize> },
    /// Starts a thread or a process, with the flags in an argument or in the structure an argument points to.
    Start(Flags),
    /// Refused, for this reason.
    Refused(&'static str),
    /// Made to fail before the kernel runs it, as a kernel without the call fails it, so that a program that can do
    /// without it does.
    Denied,
}

/// A path argument, read from the directory open as argument `directory`, or from the current directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PathArg {
    pub directory: Option<usize>,
    pub path: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flags {
    Argument(usize),
    Structure(usize),
}

const FIRST: PathArg = PathArg { directory: None, path: 0 };
const AT_FIRST: PathArg = PathArg { directory: Some(0), path: 1 };

const UNSEEN_OPENS: &str = "opens files or connections in a way the observer cannot see into";

macro_rules! calls {
    ($($(#[$only:meta])* $($call:ident)|+ => $treatment:expr;)*) => {
        /// The name of the call numbered `nr` and how it is judged, or `None` for a call the check does not judge.
        pub(crate) fn treatment(nr: c_long) -> Option<(&'static str, Treatment)> {
            use Treatment::*;
            $(
                $(#[$only])*
                {
                    $(
                        if nr == libc::$call {
                            return Some((&stringify!($call)[4..], $treatment));
                        }
                    )+
                }
            )*
            None
        }
    };
}

calls! {
    SYS_openat | SYS_openat2 => Open(AT_FIRST);
    #[cfg(target_arch = "x86_64")]
    SYS_open | SYS_creat => Open(FIRST);
    SYS_execve => Exec(FIRST);
    SYS_execveat => Exec(AT_FIRST);

    SYS_socket | SYS_socketpair => Socket;
    SYS_connect => Address { address: 1, length: 2 };
    SYS_sendto => Address { address: 4, length: 5 };
    SYS_sendmsg => Messages { headers: 1, count: None };
    SYS_sendmmsg => Messages { headers: 1, count: Some(2) };

    SYS_clone => Start(Flags::Argument(0));
    SYS_clone3 => Start(Flags::Structure(0));
    // Makes a ring through which the kernel opens, reads, and writes files, and makes and connects sockets, out of the
    // observer's sight. It fails as on a kernel without it, so that libuv, Node's event loop, does each of those by a
    // call of its own; using a ring, which nothing then has, is refused.
    SYS_io_uring_setup => Denied;
    SYS_io_uring_enter | SYS_io_uring_register | SYS_open_by_handle_at | SYS_name_to_handle_at
        => Refused(UNSEEN_OPENS);
    #[cfg(target_arch = "x86_64")]
    SYS_uselib => Refused(UNSEEN_OPENS);
}
