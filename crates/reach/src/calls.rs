//! Every system call Null Code's programs may make, and how each is judged. A call this table does not list is
//! refused, whatever it is, so a call the kernel adds later is refused until a rule here says what it does.
//!
//! The calls allowed outright are the ones the daemon, the interface, and Claude's adapter are seen to make in a
//! conversation, each listed for what it does: it reaches nothing outside what the process already holds. Every call
//! that names a path or an address is listed to be judged by what it names, against the rules in `allowed.rs`.

use libc::c_long;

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
    /// Makes the request in its second argument of the descriptor in its first: allowed for those [`ANY_DESCRIPTOR`]
    /// lists, which the kernel answers alike for every descriptor before any device sees them, and for those
    /// [`REQUESTS`] lists, which are a terminal's, only of a terminal, as the descriptor really is, since the same
    /// number can mean another thing to another device, or of a pipe or a socket, which takes none of them and fails.
    TerminalRequest,
    /// Allowed only when argument `argument`, the `what` it asks for, is one of those `listed`: a call that with
    /// some arguments reaches nothing beyond what the process holds, and with others reaches more.
    Listed { argument: usize, what: &'static str, listed: &'static [u32] },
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

/// The requests the kernel answers alike for every descriptor, before any device sees them, allowed of any.
pub(crate) const ANY_DESCRIPTOR: &[u32] = &[
    // Sets whether it is read and written without waiting, as `F_SETFL` does.
    libc::FIONBIO as u32,
];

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
    // Sets whether the descriptor is closed when a program starts.
    libc::F_SETFD as u32,
];

/// The options of its own process the program may set.
const OPTIONS: &[u32] = &[
    // Names the calling thread, as tools that list threads show it.
    libc::PR_SET_NAME as u32,
];

macro_rules! calls {
    ($($(#[$only:meta])* $($call:ident)|+ => $treatment:expr;)*) => {
        /// The name of the call numbered `nr` and how it is judged, or `None` for a call no rule lists.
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
    // Its own memory.
    SYS_brk | SYS_mmap | SYS_munmap | SYS_mprotect | SYS_madvise => Contained;
    // Its own threads: waiting on and waking each other, and each thread's own records for the kernel.
    SYS_futex | SYS_set_robust_list | SYS_set_tid_address | SYS_rseq | SYS_gettid | SYS_exit | SYS_exit_group
        => Contained;
    #[cfg(target_arch = "x86_64")]
    SYS_arch_prctl => Contained;
    // Its own signals.
    SYS_rt_sigaction | SYS_rt_sigprocmask | SYS_rt_sigreturn | SYS_sigaltstack => Contained;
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
    SYS_fcntl => Listed { argument: 1, what: "command", listed: COMMANDS };
    SYS_prctl => Listed { argument: 0, what: "option", listed: OPTIONS };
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

    // What Claude's adapter is seen to make besides: Node, and the program it starts for the SDK.
    // Which process, user, and group it is, which processors and system it runs on, where its working directory is,
    // and its own scheduling.
    SYS_getpid | SYS_getppid | SYS_getuid | SYS_getgid | SYS_getegid | SYS_uname | SYS_getcwd => Contained;
    SYS_sched_getparam | SYS_sched_getscheduler => OwnProcess { pid: 0 };
    SYS_capget => OwnCapabilities { header: 0 };
    // Signals one of its own threads, as a process does when it signals itself.
    SYS_tgkill => OwnProcess { pid: 0 };
    // Descriptors it holds: the options of a socket, which can only be of the Unix family, and giving one another
    // number, as a process does to give a program it starts its standard streams.
    SYS_setsockopt => Contained;
    #[cfg(target_arch = "x86_64")]
    SYS_dup2 => Contained;
    // Waits for a process it started to end, which only its own children can be waited for.
    SYS_wait4 => Contained;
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
