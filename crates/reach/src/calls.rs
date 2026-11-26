//! Every system call Null Code's programs may make, and how each is judged. A call this table does not list is
//! refused, whatever it is, so a call the kernel adds later is refused until a rule here says what it does.
//!
//! The calls allowed outright are the ones the daemon and the interface are seen to make in a conversation, each
//! listed for what it does: it reaches nothing outside what the process already holds. Every call that names a path
//! or an address is listed to be judged by what it names, against the rules in `allowed.rs`.

use libc::c_long;

/// How a call is judged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Treatment {
    /// Allowed: it reaches nothing outside what the process already holds.
    Contained,
    /// Opens the path it names; `how` is the argument of `openat2`'s resolution flags.
    Open { path: PathArg, how: Option<usize> },
    /// Names paths without opening them. A call that `looks` only learns what is at them.
    Names { paths: &'static [PathArg], looks: bool },
    /// Starts the program at a path.
    Exec(PathArg),
    /// Makes a socket, of the family in its first argument.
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
    /// Makes the device request in its second argument of a descriptor it holds: allowed only for those
    /// [`REQUESTS`] lists.
    DeviceRequest,
    /// Refused, for this reason.
    Refused(&'static str),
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

/// The device requests allowed, each a terminal's, made of the terminal the program runs in.
pub(crate) const REQUESTS: &[libc::Ioctl] = &[
    // Reads the terminal's settings.
    libc::TCGETS2,
    // Changes them, as to take each key as it is pressed, and back.
    libc::TCSETS2,
    // Discards input typed but not yet read.
    libc::TCFLSH,
    // Reads the terminal's size.
    libc::TIOCGWINSZ,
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
        | SYS_arch_prctl | SYS_prctl => Contained;
    // Its own signals.
    SYS_rt_sigaction | SYS_rt_sigprocmask | SYS_rt_sigreturn | SYS_sigaltstack => Contained;
    // Descriptors it holds: reading and writing them, waiting on them, and making new ones that name nothing,
    // a pipe, an event counter, a waiting list, and a pair of sockets joined to each other.
    SYS_read | SYS_write | SYS_writev | SYS_lseek | SYS_close | SYS_fstat | SYS_getdents64 | SYS_fsync | SYS_fcntl
        | SYS_flock | SYS_epoll_create1 | SYS_epoll_ctl | SYS_eventfd2 | SYS_pipe2 | SYS_socketpair => Contained;
    #[cfg(target_arch = "x86_64")]
    SYS_poll | SYS_epoll_wait => Contained;
    // Sockets it holds: listening and accepting on one bound already, and receiving, and its options.
    SYS_listen | SYS_accept4 | SYS_recvfrom | SYS_getsockopt | SYS_shutdown => Contained;
    // Time, randomness, and which user it runs as.
    SYS_clock_nanosleep | SYS_getrandom | SYS_geteuid => Contained;

    // Which processors it may run on, and its own limits.
    SYS_sched_getaffinity | SYS_prlimit64 => OwnProcess { pid: 0 };
    SYS_ioctl => DeviceRequest;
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
    SYS_getxattr | SYS_lgetxattr | SYS_listxattr | SYS_llistxattr | SYS_statfs => Names { paths: &[FIRST], looks: true };
    SYS_inotify_add_watch => Names { paths: &[SECOND], looks: true };
    #[cfg(target_arch = "x86_64")]
    SYS_stat | SYS_lstat | SYS_access | SYS_readlink => Names { paths: &[FIRST], looks: true };
    SYS_chdir | SYS_truncate | SYS_setxattr | SYS_lsetxattr | SYS_removexattr | SYS_lremovexattr
        => Names { paths: &[FIRST], looks: false };
    SYS_unlinkat | SYS_mkdirat | SYS_mknodat | SYS_fchmodat | SYS_fchownat | SYS_utimensat
        => Names { paths: &[AT_FIRST], looks: false };
    SYS_linkat | SYS_renameat | SYS_renameat2 => Names { paths: &[AT_FIRST, AT_SECOND], looks: false };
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

    SYS_socket => Socket;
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
    SYS_io_uring_setup | SYS_io_uring_enter | SYS_io_uring_register | SYS_open_by_handle_at | SYS_name_to_handle_at
        => Refused(UNSEEN_OPENS);
    #[cfg(target_arch = "x86_64")]
    SYS_uselib => Refused(UNSEEN_OPENS);
}
