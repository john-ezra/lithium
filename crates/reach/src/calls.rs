//! A call this table does not list reaches nothing the check judges, and passes.

use libc::c_long;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Treatment {
    Open(PathArg),
    Exec(PathArg),
    Socket,
    /// `sendto` may leave the address out.
    Address {
        address: usize,
        length: usize,
    },
    /// `count` of them, or one where it is none. Each may name an address.
    Messages {
        headers: usize,
        count: Option<usize>,
    },
    Start(Flags),
    Refused(&'static str),
    /// Made to fail before the kernel runs it, as a kernel without the call fails it, so that a program that can do
    /// without it does.
    Denied,
}

/// Read from the directory open as argument `directory`, or from the current directory.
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
        pub(crate) fn traced() -> Vec<u32> {
            let mut calls = Vec::new();
            $(
                $(#[$only])*
                {
                    $(calls.push(libc::$call as u32);)+
                }
            )*
            calls
        }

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
