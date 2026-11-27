//! Every system call Null Code's programs may make, and how each is judged. A call this table does not list is
//! refused, whatever it is, so a call the kernel adds later is refused until a rule here says what it does.
//!
//! The calls allowed outright are the ones the daemon and the interface are seen to make in a conversation, each
//! listed for what it does: it reaches nothing outside what the process already holds. Every call that names a path
//! or an address is listed to be judged by what it names, against the rules in `allowed.rs`. A call only some
//! programs make, or one use of a call, is [`Held`]: judged as any other, and then allowed only to the programs whose
//! own rules say they make it, so that a program that never does is given no room to.

use libc::{c_int, c_long};

/// How a call is judged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Treatment {
    /// Allowed: it reaches nothing outside what the process already holds.
    Contained,
    /// Opens the path it names; `how` is the argument of `openat2`'s resolution flags.
    Open { path: PathArg, how: Option<usize> },
    /// Names paths without opening them. A call that `looks` learns only what working out where a path leads needs:
    /// whether something is at it, of what kind, and where a link there leads.
    Names { paths: &'static [PathArg], looks: bool },
    /// Starts the program at a path.
    Exec(PathArg),
    /// Makes a socket, or a pair joined to each other, of the family in its first argument.
    Socket,
    /// Names the socket address of `length` bytes in argument `address`, which `sendto` may leave out.
    Address { address: usize, length: usize },
    /// Sends messages, `count` of them or one, each of which may name an address.
    Messages { headers: usize, count: Option<usize> },
    /// Starts a thread or a process, with the flags in an argument, in the structure an argument points to, or
    /// none.
    Start(Flags),
    /// Acts on the process or thread in argument `pid`: allowed for this process and its own threads.
    OwnProcess { pid: usize },
    /// Reads the capabilities of the process named in the header argument `header` points to: allowed for this
    /// process and its own threads.
    OwnCapabilities { header: usize },
    /// Acts on the process in argument `pid`: allowed only for a child of this process's own.
    OwnChild { pid: usize },
    /// Moves the process in argument `pid` into the group in argument `group`: allowed only for a process making
    /// itself, by 0 or its own id, the leader of a new group of its own id, by 0 or that id.
    OwnNewGroup { pid: usize, group: usize },
    /// Sends the signal in argument `signal` to the process, or the group by its negated id, in argument `pid`:
    /// allowed only of one of those `signals`, each held as the use beside it, and only to a child of this process's
    /// own, to the group such a child leads, or to a group a live process is in whose session such a child leads, as
    /// each job of a terminal's shell is.
    SignalsOwnChild { pid: usize, signal: usize, signals: &'static [(c_int, Held)] },
    /// Sends the signal in argument `signal` to the thread in argument `thread` of the process in argument
    /// `process`: allowed only of one of those `signals`, and only to the thread that makes the call, as a C
    /// library's `raise` does.
    SignalsCallingThread { process: usize, thread: usize, signal: usize, signals: &'static [c_int] },
    /// Makes the request in its second argument of the descriptor in its first: allowed for those [`REQUESTS`]
    /// lists, which are a terminal's, only of a terminal, as the descriptor really is, since the same number can mean
    /// another thing to another device; and held, for those [`OF_ANY`] lists, of any descriptor, for those
    /// [`OF_A_TERMINAL`] lists, of a terminal, for those [`OF_A_CONTROLLER`] lists, of a pseudo-terminal's
    /// controller side, and for those [`OF_A_PIPE`] lists, of a pipe.
    TerminalRequest,
    /// Allowed only when argument `argument`, the `what` it asks for, is one of those `listed`, or judged as the
    /// treatment beside it when it is one of those `uses`: a call that with some arguments reaches nothing beyond what
    /// the process holds, and with others reaches more.
    Listed { argument: usize, what: &'static str, listed: &'static [u32], uses: &'static [(u32, Treatment)] },
    /// Judged as the treatment it holds, and then allowed only to the programs whose own rules say they make it.
    Only(Held, &'static Treatment),
    /// Refused, for this reason.
    Refused(&'static str),
    /// Made to fail before the kernel runs it, as a kernel without the call fails it, so that a program that can do
    /// without it does.
    Denied,
}

/// What a call only some programs make, or one use of a call, is made for, by the programs whose own rules, in
/// `allowed.rs`, `adapter.rs`, `git.rs`, and `shell.rs`, say they make it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Held {
    /// Reading its own process's id, or its parent's.
    ProcessIds,
    /// Reading whether it runs with more rights than its user's: its user and group, real and effective, and its own
    /// capabilities.
    Rights,
    /// Giving up, for itself and every program it starts, running a program with more rights than it has, which it
    /// cannot take back.
    GainsNoRights,
    /// Reading the name and version of the system it runs on.
    SystemName,
    /// Reading where its working directory is.
    WorkingDirectory,
    /// Making a folder it holds open its working directory, which reaches no folder it has not opened already.
    MovesIntoAHeldFolder,
    /// Reading its own threads' scheduling policy and priority.
    Scheduling,
    /// Giving up the processor to another thread, which reaches nothing.
    Yields,
    /// Raising a signal at the thread that makes the call.
    SignalsItself,
    /// Setting the sizes of the buffers for sending and receiving of a socket it holds, which can only be of the
    /// Unix family.
    SocketBuffers,
    /// Giving a descriptor it holds another number.
    Renumbers,
    /// Setting a descriptor to be closed when a program starts.
    ClosedOnStart,
    /// Setting whether a descriptor is read and written without waiting.
    NoWaiting,
    /// Asking whether a pipe is a terminal, by reading the terminal settings a pipe does not have.
    AsksIfATerminal,
    /// Making itself the leader of a process group of its own.
    LeadsANewGroup,
    /// Making itself the leader of a session of its own, and so of a process group of its own, with no terminal.
    LeadsANewSession,
    /// Waiting for a child of its own to end.
    WaitsForChildren,
    /// Holding a descriptor that refers to a child of its own.
    WatchesChildren,
    /// Signalling a child of its own, the group one leads, or a group in the session one leads.
    SignalsChildren,
    /// Hanging up a child of its own, the group one leads, or a group in the session one leads, as a terminal that
    /// closes does, and letting it go on if it was stopped, so that it can take the hangup.
    HangsUpChildren,
    /// Keeping a pseudo-terminal of its own, by its controller side: unlocking it, learning its number, opening its
    /// terminal side, and giving it a size.
    KeepsATerminal,
    /// Making the terminal it holds the controlling terminal of the session it leads.
    TakesATerminal,
}

impl std::fmt::Display for Held {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match self {
            Self::ProcessIds => "reading its own process's id, or its parent's",
            Self::Rights => "reading whether it runs with more rights than its user's",
            Self::GainsNoRights => "giving up running a program with more rights than it has",
            Self::SystemName => "reading the system's name and version",
            Self::WorkingDirectory => "reading where its working directory is",
            Self::MovesIntoAHeldFolder => "making a folder it holds open its working directory",
            Self::Scheduling => "reading its own threads' scheduling",
            Self::Yields => "giving up the processor to another thread",
            Self::SignalsItself => "raising a signal at the thread that makes the call",
            Self::SocketBuffers => "setting the sizes of a socket's buffers",
            Self::Renumbers => "giving a descriptor it holds another number",
            Self::ClosedOnStart => "setting a descriptor to be closed when a program starts",
            Self::NoWaiting => "setting whether a descriptor is read and written without waiting",
            Self::AsksIfATerminal => "asking whether a pipe is a terminal",
            Self::LeadsANewGroup => "making itself the leader of a process group of its own",
            Self::LeadsANewSession => "making itself the leader of a session of its own",
            Self::WaitsForChildren => "waiting for a child of its own to end",
            Self::WatchesChildren => "holding a descriptor that refers to a child of its own",
            Self::SignalsChildren => {
                "signalling a child of its own, the group one leads, or a group in the session one leads"
            }
            Self::HangsUpChildren => {
                "hanging up a child of its own, the group one leads, or a group in the session one leads"
            }
            Self::KeepsATerminal => "keeping a pseudo-terminal of its own, by its controller side",
            Self::TakesATerminal => "making the terminal it holds its session's controlling terminal",
        };
        formatter.write_str(what)
    }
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
    None,
}

const FIRST: PathArg = PathArg { directory: None, path: 0 };
const SECOND: PathArg = PathArg { directory: None, path: 1 };
const AT_FIRST: PathArg = PathArg { directory: Some(0), path: 1 };
const AT_SECOND: PathArg = PathArg { directory: Some(2), path: 3 };

pub(crate) const CHANGES_NAMES: &str = "changes what paths and addresses lead to, out of the observer's sight";
const KEYRINGS: &str = "reaches the kernel's keyrings, where credentials are kept";
const MESSAGES: &str = "exchanges messages with other programs through no file or address";
pub(crate) const OTHER_PROCESSES: &str = "reaches into another process";
const UNSEEN_OPENS: &str = "opens files or connections in a way the observer cannot see into";

// Each list is of values the kernel takes as an int.

/// The requests allowed of a terminal, made of the terminal the program runs in. A C library reads and
/// changes the terminal's settings with the first of each pair below or the second, by its version.
pub(crate) const REQUESTS: &[u32] = &[
    // Reads the terminal's settings.
    libc::TCGETS as u32,
    libc::TCGETS2 as u32,
    // Changes them, as to take each key as it is pressed, and back: at once, once what was written has been sent,
    // or once that has been sent and input not yet read discarded.
    libc::TCSETS as u32,
    libc::TCSETSW as u32,
    libc::TCSETSF as u32,
    libc::TCSETS2 as u32,
    libc::TCSETSW2 as u32,
    libc::TCSETSF2 as u32,
    // Discards input typed but not yet read.
    libc::TCFLSH as u32,
    // Reads the terminal's size.
    libc::TIOCGWINSZ as u32,
];

/// The requests held of any descriptor, which the kernel answers alike for every descriptor, before any device
/// sees them.
pub(crate) const OF_ANY: &[(u32, Held)] = &[
    // Sets whether it is read and written without waiting, as `F_SETFL` does.
    (libc::FIONBIO as u32, Held::NoWaiting),
];

/// The requests held of a terminal: making it the controlling terminal of the session the program leads, as the
/// shell of a thread's terminal is given its terminal, in the moment between its start and its running.
pub(crate) const OF_A_TERMINAL: &[(u32, Held)] = &[(libc::TIOCSCTTY as u32, Held::TakesATerminal)];

/// The requests held of a pseudo-terminal's controller side, by which the daemon keeps one for a thread's terminal:
/// learning its number, as a C library's `grantpt` does to be sure it is one; unlocking its terminal side; opening that
/// side, as a descriptor of its own; and giving the terminal a size, which the kernel tells the programs on it of.
pub(crate) const OF_A_CONTROLLER: &[(u32, Held)] = &[
    (libc::TIOCGPTN as u32, Held::KeepsATerminal),
    (libc::TIOCSPTLCK as u32, Held::KeepsATerminal),
    (libc::TIOCGPTPEER as u32, Held::KeepsATerminal),
    (libc::TIOCSWINSZ as u32, Held::KeepsATerminal),
];

/// The requests held of a pipe, which takes none of a terminal's requests, and fails them: reading a terminal's
/// settings, which is how a C library asks whether a descriptor is a terminal, by the first or the second by its
/// version.
pub(crate) const OF_A_PIPE: &[(u32, Held)] =
    &[(libc::TCGETS as u32, Held::AsksIfATerminal), (libc::TCGETS2 as u32, Held::AsksIfATerminal)];

/// The commands allowed of a descriptor the program holds.
const COMMANDS: &[u32] = &[
    // Reads whether the descriptor is closed when a program starts.
    libc::F_GETFD as u32,
    // Reads and changes how it is read and written, as without waiting. Asking there to be signalled when it is
    // ready signals no process until one is named, which only the refused `F_SETOWN` and `F_SETOWN_EX` do.
    libc::F_GETFL as u32,
    libc::F_SETFL as u32,
    // Makes a second descriptor for the same file, closed when a program starts.
    libc::F_DUPFD_CLOEXEC as u32,
];

/// The commands held of a descriptor the program holds.
const HELD_COMMANDS: &[(u32, Treatment)] = &[
    // Sets whether the descriptor is closed when a program starts, held only to set it, which takes the descriptor
    // from what that program gets; clearing it would hand the descriptor on.
    (
        libc::F_SETFD as u32,
        Treatment::Only(
            Held::ClosedOnStart,
            &Treatment::Listed { argument: 2, what: "descriptor flags", listed: &[libc::FD_CLOEXEC as u32], uses: &[] },
        ),
    ),
];

/// The levels of socket options held, each of which lists the options it holds: the sizes of a socket's buffers for
/// sending and receiving.
const SOCKET_LEVELS: &[(u32, Treatment)] = &[(
    libc::SOL_SOCKET as u32,
    Treatment::Listed {
        argument: 2,
        what: "option",
        listed: &[libc::SO_SNDBUF as u32, libc::SO_RCVBUF as u32],
        uses: &[],
    },
)];

/// The options of its own process the program may set.
const OPTIONS: &[u32] = &[
    // Names the calling thread, as tools that list threads show it.
    libc::PR_SET_NAME as u32,
];

/// The options of its own process held: giving up, for good, running a program with more rights than it has, which
/// only narrows what it and every program it starts may do, and only set, as it is the one setting the kernel takes.
const HELD_OPTIONS: &[(u32, Treatment)] = &[(
    libc::PR_SET_NO_NEW_PRIVS as u32,
    Treatment::Only(Held::GainsNoRights, &Treatment::Listed { argument: 1, what: "setting", listed: &[1], uses: &[] }),
)];

macro_rules! calls {
    ($($(#[$only:meta])* $($call:ident)|+ => $treatment:expr;)*) => {
        /// The name of the call numbered `nr` and how it is judged, or `None` for a call no rule lists.
        pub(crate) fn treatment(nr: c_long) -> Option<(&'static str, Treatment)> {
            use Treatment::*;
            use Held::*;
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
    // Its own memory.
    SYS_brk | SYS_mmap | SYS_munmap | SYS_mprotect | SYS_madvise => Contained;
    // Its own threads: waiting on and waking each other, and each thread's own records for the kernel.
    SYS_futex | SYS_set_robust_list | SYS_set_tid_address | SYS_rseq | SYS_gettid | SYS_exit | SYS_exit_group
        => Contained;
    #[cfg(target_arch = "x86_64")]
    SYS_arch_prctl => Contained;
    // Its own signals.
    SYS_rt_sigaction | SYS_rt_sigprocmask | SYS_sigaltstack => Contained;
    // Calls the kernel has the program make as a signal comes, which the program never asks for: returning from a
    // handler, and resuming a wait that a signal, or the observer's own stop, interrupted. The resumed wait is the
    // call the program made, which the kernel saved from that call's own arguments, so it takes none and reaches
    // nothing the first did not.
    SYS_rt_sigreturn | SYS_restart_syscall => Contained;
    // Descriptors it holds: reading and writing them, syncing them to disk, waiting on them, and making new ones
    // that name nothing, a pipe, an event counter, and a waiting list.
    SYS_read | SYS_write | SYS_writev | SYS_lseek | SYS_close | SYS_fstat | SYS_getdents64 | SYS_fsync
        | SYS_fdatasync | SYS_flock | SYS_epoll_create1 | SYS_epoll_ctl | SYS_eventfd2 | SYS_pipe2 | SYS_ppoll
        | SYS_epoll_pwait | SYS_epoll_pwait2 => Contained;
    #[cfg(target_arch = "x86_64")]
    SYS_poll | SYS_epoll_wait => Contained;
    // Sockets it holds: listening and accepting on one bound already, and receiving, and its options. Listening on
    // one not yet bound gives an Internet socket an address of the kernel's choosing, but making one is refused.
    SYS_listen | SYS_accept4 | SYS_recvfrom | SYS_getsockopt | SYS_shutdown => Contained;
    // Time, randomness, and which user it runs as.
    SYS_clock_nanosleep | SYS_getrandom | SYS_geteuid => Contained;

    // Which processors it may run on, and its own limits.
    SYS_sched_getaffinity | SYS_prlimit64 => OwnProcess { pid: 0 };
    SYS_ioctl => TerminalRequest;
    SYS_fcntl => Listed { argument: 1, what: "command", listed: COMMANDS, uses: HELD_COMMANDS };
    SYS_prctl => Listed { argument: 0, what: "option", listed: OPTIONS, uses: HELD_OPTIONS };
    SYS_clone => Start(Flags::Argument(0));
    SYS_clone3 => Start(Flags::Structure(0));
    #[cfg(target_arch = "x86_64")]
    SYS_fork | SYS_vfork => Start(Flags::None);

    SYS_openat => Open { path: AT_FIRST, how: None };
    SYS_openat2 => Open { path: AT_FIRST, how: Some(2) };
    #[cfg(target_arch = "x86_64")]
    SYS_open | SYS_creat => Open { path: FIRST, how: None };
    SYS_execve => Exec(FIRST);
    SYS_execveat => Exec(AT_FIRST);

    SYS_newfstatat | SYS_statx | SYS_faccessat | SYS_faccessat2 | SYS_readlinkat => Names { paths: &[AT_FIRST], looks: true };
    // What a file's attributes hold, and what its filesystem has, are more than where a path leads.
    SYS_getxattr | SYS_lgetxattr | SYS_listxattr | SYS_llistxattr | SYS_statfs => Names { paths: &[FIRST], looks: false };
    #[cfg(target_arch = "x86_64")]
    SYS_stat | SYS_lstat | SYS_access | SYS_readlink => Names { paths: &[FIRST], looks: true };
    SYS_chdir | SYS_truncate | SYS_setxattr | SYS_lsetxattr | SYS_removexattr | SYS_lremovexattr
        => Names { paths: &[FIRST], looks: false };
    SYS_unlinkat | SYS_mkdirat | SYS_mknodat | SYS_fchmodat | SYS_fchownat | SYS_utimensat
        => Names { paths: &[AT_FIRST], looks: false };
    SYS_linkat | SYS_renameat2 => Names { paths: &[AT_FIRST, AT_SECOND], looks: false };
    #[cfg(target_arch = "x86_64")]
    SYS_renameat => Names { paths: &[AT_FIRST, AT_SECOND], looks: false };
    // A new link reaches nothing until it is followed, and following it is judged then.
    SYS_symlinkat => Names { paths: &[PathArg { directory: Some(1), path: 2 }], looks: false };
    #[cfg(target_arch = "x86_64")]
    SYS_unlink | SYS_rmdir | SYS_mkdir | SYS_mknod | SYS_chmod | SYS_chown | SYS_lchown | SYS_utime | SYS_utimes
        => Names { paths: &[FIRST], looks: false };
    #[cfg(target_arch = "x86_64")]
    SYS_futimesat => Names { paths: &[AT_FIRST], looks: false };
    #[cfg(target_arch = "x86_64")]
    SYS_link | SYS_rename => Names { paths: &[FIRST, SECOND], looks: false };
    #[cfg(target_arch = "x86_64")]
    SYS_symlink => Names { paths: &[SECOND], looks: false };

    SYS_socket | SYS_socketpair => Socket;
    SYS_connect | SYS_bind => Address { address: 1, length: 2 };
    SYS_sendto => Address { address: 4, length: 5 };
    SYS_sendmsg => Messages { headers: 1, count: None };
    SYS_sendmmsg => Messages { headers: 1, count: Some(2) };

    SYS_unshare | SYS_setns | SYS_mount | SYS_umount2 | SYS_pivot_root | SYS_chroot | SYS_open_tree | SYS_move_mount
        | SYS_fsopen | SYS_fsconfig | SYS_fsmount | SYS_fspick | SYS_mount_setattr => Refused(CHANGES_NAMES);
    SYS_keyctl | SYS_add_key | SYS_request_key => Refused(KEYRINGS);
    SYS_msgget | SYS_msgsnd | SYS_msgrcv | SYS_msgctl | SYS_semget | SYS_semop | SYS_semctl | SYS_shmget | SYS_shmat
        | SYS_shmctl | SYS_mq_open | SYS_mq_unlink | SYS_mq_timedsend | SYS_mq_timedreceive | SYS_mq_notify
        => Refused(MESSAGES);
    SYS_process_vm_readv | SYS_process_vm_writev | SYS_ptrace | SYS_pidfd_getfd => Refused(OTHER_PROCESSES);
    // Makes a ring through which the kernel opens, reads, and writes files, and makes and connects sockets, out of the
    // observer's sight. It fails as on a kernel without it, so that libuv, Node's event loop, does each of those by a
    // call of its own; using a ring, which nothing then has, is refused.
    SYS_io_uring_setup => Denied;
    SYS_io_uring_enter | SYS_io_uring_register | SYS_open_by_handle_at | SYS_name_to_handle_at
        => Refused(UNSEEN_OPENS);
    #[cfg(target_arch = "x86_64")]
    SYS_uselib => Refused(UNSEEN_OPENS);

    // Held: each allowed only to the programs whose own rules say they make it.
    SYS_getpid | SYS_getppid => Only(ProcessIds, &Contained);
    SYS_getuid | SYS_getgid | SYS_getegid => Only(Rights, &Contained);
    SYS_capget => Only(Rights, &OwnCapabilities { header: 0 });
    SYS_uname => Only(SystemName, &Contained);
    SYS_getcwd => Only(WorkingDirectory, &Contained);
    SYS_fchdir => Only(MovesIntoAHeldFolder, &Contained);
    SYS_sched_getparam | SYS_sched_getscheduler => Only(Scheduling, &OwnProcess { pid: 0 });
    SYS_sched_yield => Only(Yields, &Contained);
    SYS_tgkill => Only(SignalsItself, &SignalsCallingThread { process: 0, thread: 1, signal: 2, signals: &[libc::SIGTERM] });
    SYS_setsockopt => Only(SocketBuffers, &Listed { argument: 1, what: "level", listed: &[], uses: SOCKET_LEVELS });
    #[cfg(target_arch = "x86_64")]
    SYS_dup2 => Only(Renumbers, &Contained);
    SYS_setpgid => Only(LeadsANewGroup, &OwnNewGroup { pid: 0, group: 1 });
    // A process can make only itself the leader of a new session.
    SYS_setsid => Only(LeadsANewSession, &Contained);
    // Only a process's own children can be waited for.
    SYS_waitid | SYS_wait4 => Only(WaitsForChildren, &Contained);
    SYS_pidfd_open => Only(WatchesChildren, &OwnChild { pid: 0 });
    // Asking a process to end, and ending it; and hanging up a terminal's session, and letting a stopped process in it
    // go on to take the hangup.
    SYS_kill => SignalsOwnChild {
        pid: 0,
        signal: 1,
        signals: &[
            (libc::SIGTERM, SignalsChildren),
            (libc::SIGKILL, SignalsChildren),
            (libc::SIGHUP, HangsUpChildren),
            (libc::SIGCONT, HangsUpChildren),
        ],
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The daemon syncs each thread's file to disk as its store closes, on a descriptor it holds already, and how it
    /// syncs reaches nothing more than the file.
    #[test]
    fn syncing_a_file_the_program_holds_to_disk_reaches_nothing_more() {
        for call in [libc::SYS_fsync, libc::SYS_fdatasync] {
            assert_eq!(treatment(call).map(|(_, treatment)| treatment), Some(Treatment::Contained), "call {call}");
        }
    }
}
