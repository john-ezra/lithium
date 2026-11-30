//! The shell a terminal runs, and what it is given to start with.

use std::ffi::{CStr, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// The program a terminal starts.
#[derive(Clone, Debug)]
pub(crate) enum Shell {
    /// The user's shell, as a terminal emulator chooses it: the one `SHELL` names by an absolute path, else the one
    /// the user's account names, else `/bin/sh`; started as a login shell, as a terminal emulator starts it, so that
    /// it reads the user's own start-up files and sets up what they set up.
    Login,
    /// This program, with these arguments, started as it is.
    Given(Vec<OsString>),
}

/// What a shell is told of the terminal it runs in: the terminal the interface draws it with, Ghostty's, takes
/// xterm's sequences and draws every colour.
const TERMINAL: [(&str, &str); 2] = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")];

/// What a shell would otherwise take from the terminal the daemon was started in, if it was started in one, and would
/// then be wrong, by the program that sets it. A terminal, a multiplexer, or an editor's terminal sets these for the
/// programs it runs to find it by: its size, which programs take over the terminal's own, its colours, its
/// description, and which terminal it is, and how to reach it, which programs take to mean they run in it, and then
/// talk to it, through its socket or in its own sequences, or behave as it needs, as Bash turns its line editing off
/// in Emacs's shell. Each program's are named, or, where it sets them under a prefix of its own, given by that prefix
/// and a `*`, so that what it sets next is left out too; with them goes any of the user's own of that prefix, such as
/// one that says where the program's settings are, which the user's shell sets again as it starts if its start-up
/// files do. What belongs here is only what a program sets so, as each says in its documentation or its source, and
/// as GNOME Terminal leaves out for its own shells: nothing the user sets too, such as `TERMINFO`, `TERMINAL`, or
/// `EMACS`, though Emacs's term sets the first and the last, nor what says which daemon to reach, which the shell is
/// given, so that `lithium` run in it reaches the daemon that runs it. These are the programs known to set such
/// variables, not proof that none gets through: one not named here passes its own on, as nothing marks which of the
/// daemon's variables a terminal added.
const NOT_THIS_TERMINAL: [(&str, &[&str]); 26] = [
    ("shells, of the terminal's size", &["COLUMNS", "LINES"]),
    ("terminals that name themselves, as Apple's, iTerm2, WezTerm, Ghostty, and VS Code do", &["TERM_*"]),
    ("JetBrains' terminal", &["TERMINAL_*"]),
    ("X's terminals", &["WINDOWID"]),
    ("terminals that say their colours, rxvt, Konsole, and iTerm2", &["COLORFGBG"]),
    ("xterm", &["XTERM_*"]),
    ("rxvt, urxvt, and mlterm", &["RXVT_*", "URXVT_*", "MLTERM"]),
    ("terminals built on VTE", &["VTE_VERSION"]),
    ("GNOME Terminal", &["GNOME_TERMINAL_*"]),
    ("Konsole", &["KONSOLE_*", "SHELL_SESSION_ID", "FLATPAK_TTY_PROGRESS"]),
    ("iTerm2", &["ITERM_*", "ITERM2_*", "LC_TERMINAL", "LC_TERMINAL_VERSION"]),
    ("Windows Terminal", &["WT_SESSION", "WT_PROFILE_ID"]),
    ("kitty", &["KITTY_*"]),
    ("WezTerm", &["WEZTERM_*"]),
    ("Ghostty", &["GHOSTTY_*"]),
    ("Alacritty", &["ALACRITTY_*"]),
    ("foot, Contour, mintty, PuTTY, and Zutty", &["FOOT_*", "CONTOUR_*", "MINTTY_*", "PUTTY_*", "ZUTTY_*"]),
    ("VS Code's terminal", &["VSCODE_*"]),
    ("Warp", &["WARP_*"]),
    ("Midnight Commander's shell, and mosh", &["MC_*", "MOSH_*"]),
    ("the multiplexers tmux, GNU Screen, and Byobu", &["TMUX", "TMUX_PANE", "STY", "WINDOW", "TERMCAP", "BYOBU_*"]),
    ("the multiplexer Zellij", &["ZELLIJ", "ZELLIJ_*"]),
    ("Tilix, Terminator, Guake, and Terminology", &["TILIX_*", "TERMINATOR_*", "GUAKE_*", "TERMINOLOGY"]),
    ("Emacs's shell, term, and vterm", &["INSIDE_EMACS", "EMACS_VTERM_PATH"]),
    ("Vim's terminal and Neovim's", &["VIM_TERMINAL", "VIM_SERVERNAME", "NVIM"]),
    ("Zed's terminal", &["ZED_TERM"]),
];

/// Whether the variable `name` is one of [`NOT_THIS_TERMINAL`]'s.
fn of_another_terminal(name: &OsStr) -> bool {
    let name = name.as_bytes();
    let matches = |pattern: &&str| match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix.as_bytes()),
        None => name == pattern.as_bytes(),
    };
    NOT_THIS_TERMINAL.iter().any(|(_, names)| names.iter().any(matches))
}

impl Shell {
    /// The command that starts the shell in `folder`, with the environment [`environment`] makes of the daemon's.
    pub(crate) fn command(&self, folder: &Path) -> Command {
        let mut command = match self {
            Shell::Login => {
                let program = login_shell();
                let mut command = Command::new(&program);
                // A shell started with a name that begins with a dash is a login shell, by long convention.
                let mut login = OsString::from("-");
                login.push(program.file_name().unwrap_or(OsStr::new("sh")));
                command.arg0(login);
                command
            }
            Shell::Given(argv) => {
                let mut command = Command::new(&argv[0]);
                command.args(&argv[1..]);
                command
            }
        };
        command.current_dir(folder).env_clear().envs(environment(std::env::vars_os()));
        command
    }
}

/// The user's shell, as [`Shell::Login`] chooses it.
pub(crate) fn login_shell() -> PathBuf {
    chosen(std::env::var_os("SHELL"), account_shell)
}

/// The shell `SHELL` names, else the one `account` reads the user's account to name, else `/bin/sh`. A shell named by
/// no absolute path is passed over, as a value no terminal emulator could start reliably. The account is read only if
/// `SHELL` names no shell by an absolute path, since reading it may reach for the system's directory of users.
fn chosen(shell: Option<OsString>, account: impl FnOnce() -> Option<PathBuf>) -> PathBuf {
    let mut named = shell.map(PathBuf::from).into_iter().chain(std::iter::once_with(account).flatten());
    named.find(|shell| shell.is_absolute()).unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

/// The shell the account of the user the daemon runs as names, if it names one.
fn account_shell() -> Option<PathBuf> {
    // SAFETY: sysconf takes an integer and touches no memory.
    let suggested = unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) };
    let mut room = usize::try_from(suggested).unwrap_or(4096).max(1024);
    loop {
        let mut buffer = vec![0 as libc::c_char; room];
        // SAFETY: an all-zero passwd is a valid one, which getpwuid_r fills in.
        let mut record: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found = std::ptr::null_mut();
        // SAFETY: the record, buffer, and result live across the call, which writes at most `room` bytes into the
        // buffer; getuid touches no memory.
        let failed =
            unsafe { libc::getpwuid_r(libc::getuid(), &mut record, buffer.as_mut_ptr(), buffer.len(), &mut found) };
        if failed == libc::ERANGE && room < 1 << 20 {
            room *= 4;
            continue;
        }
        if failed != 0 || found.is_null() || record.pw_shell.is_null() {
            return None;
        }
        // SAFETY: getpwuid_r points pw_shell at a string in the buffer, which ends in a zero byte, while the buffer
        // lives.
        let shell = unsafe { CStr::from_ptr(record.pw_shell) };
        return Some(PathBuf::from(OsStr::from_bytes(shell.to_bytes())));
    }
}

/// The environment a terminal's shell starts with, made of the daemon's own, `daemon`: all of it, told of the
/// terminal it is in, and none of it about the terminal the daemon may have been started in.
pub(crate) fn environment(
    daemon: impl IntoIterator<Item = (OsString, OsString)>,
) -> impl Iterator<Item = (OsString, OsString)> {
    let set = |name: &OsStr| TERMINAL.iter().any(|(named, _)| name == *named);
    let kept = daemon.into_iter().filter(move |(name, _)| !set(name) && !of_another_terminal(name));
    kept.chain(TERMINAL.iter().map(|(name, value)| (name.into(), value.into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shell takes the daemon's environment as it is, which daemon to reach included, but for what says which
    /// terminal or multiplexer it is in, how large, and how to reach it, which is this terminal's.
    #[test]
    fn a_shell_is_told_of_its_terminal_and_not_of_the_one_the_daemon_was_started_in() {
        let daemon = [
            ("PATH", "/usr/bin:/bin"),
            ("HOME", "/home/someone"),
            ("TERM", "screen-256color"),
            ("TMUX", "/tmp/tmux-1000/default,1,0"),
            ("TMUX_PANE", "%1"),
            ("COLUMNS", "80"),
            ("LINES", "24"),
            ("TERM_PROGRAM", "tmux"),
            ("KITTY_LISTEN_ON", "unix:/tmp/kitty"),
            ("KITTY_SOME_LATER_NAME", "1"),
            ("WEZTERM_PANE", "3"),
            ("WEZTERM_UNIX_SOCKET", "/run/user/1000/wezterm/sock"),
            ("GHOSTTY_RESOURCES_DIR", "/usr/share/ghostty"),
            ("GHOSTTY_BIN_DIR", "/usr/bin"),
            ("ITERM_SESSION_ID", "w0t0p0:1"),
            ("ZELLIJ", "0"),
            ("ZELLIJ_SESSION_NAME", "work"),
            ("WT_SESSION", "0f3c"),
            ("GNOME_TERMINAL_SCREEN", "/org/gnome/Terminal/screen/1"),
            ("GNOME_TERMINAL_SERVICE", ":1.80"),
            ("TERM_SESSION_ID", "w0t0p0"),
            ("TERMINAL_EMULATOR", "JetBrains-JediTerm"),
            ("COLORFGBG", "15;0"),
            ("SHELL_SESSION_ID", "4f2a"),
            ("KONSOLE_DBUS_SESSION", "/Sessions/1"),
            ("XTERM_VERSION", "XTerm(390)"),
            ("VSCODE_IPC_HOOK_CLI", "/run/user/1000/vscode-ipc.sock"),
            ("TERMCAP", "SC|screen|VT 100/ANSI X3.64 virtual terminal"),
            ("INSIDE_EMACS", "30.1,comint"),
            ("EMACS_VTERM_PATH", "/home/someone/.emacs.d/elpa/vterm/"),
            ("NVIM", "/run/user/1000/nvim.4242.0"),
            ("VIM_TERMINAL", "901"),
            ("VIM_SERVERNAME", "VIM"),
            ("TILIX_ID", "4f0c9a2e"),
            ("TERMINATOR_UUID", "urn:uuid:4f0c9a2e"),
            ("TERMINATOR_DBUS_NAME", "net.tenshu.Terminator2"),
            ("GUAKE_TAB_UUID", "4f0c9a2e"),
            ("TERMINOLOGY", "1"),
            ("ZED_TERM", "true"),
            ("LANG", "en_GB.UTF-8"),
            ("EMACS", "emacs"),
            ("TERMINAL", "foot"),
            ("TERMINFO", "/home/someone/.local/share/terminfo"),
            ("LITHIUM_HOME", "/home/someone/.lithium"),
            ("LITHIUM_SOCKET", "/run/user/1000/lithium/lithiumd.sock"),
            ("KITTYCAT", "a name of the user's own"),
            ("COLORTERM", "24bit"),
        ];

        let given: Vec<(String, String)> = environment(daemon.map(|(name, value)| (name.into(), value.into())))
            .map(|(name, value)| (name.into_string().unwrap(), value.into_string().unwrap()))
            .collect();

        let given: Vec<(&str, &str)> = given.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
        assert_eq!(
            given,
            [
                ("PATH", "/usr/bin:/bin"),
                ("HOME", "/home/someone"),
                ("LANG", "en_GB.UTF-8"),
                ("EMACS", "emacs"),
                ("TERMINAL", "foot"),
                ("TERMINFO", "/home/someone/.local/share/terminfo"),
                ("LITHIUM_HOME", "/home/someone/.lithium"),
                ("LITHIUM_SOCKET", "/run/user/1000/lithium/lithiumd.sock"),
                ("KITTYCAT", "a name of the user's own"),
                ("TERM", "xterm-256color"),
                ("COLORTERM", "truecolor"),
            ]
        );
    }

    /// The shell is the one `SHELL` names, as terminal emulators choose it, else the account's, else `/bin/sh`, and
    /// a name that is not an absolute path is passed over.
    #[test]
    fn the_shell_is_shells_then_the_accounts_then_sh() {
        let account = || Some(PathBuf::from("/usr/bin/zsh"));
        let unread = || -> Option<PathBuf> { panic!("the account was read though SHELL named a shell") };
        assert_eq!(chosen(Some("/bin/bash".into()), unread), Path::new("/bin/bash"));
        assert_eq!(chosen(None, account), Path::new("/usr/bin/zsh"));
        assert_eq!(chosen(Some("bash".into()), account), Path::new("/usr/bin/zsh"));
        assert_eq!(chosen(Some("".into()), || Some("".into())), Path::new("/bin/sh"));
        assert_eq!(chosen(None, || None), Path::new("/bin/sh"));
    }

    /// The account's shell is read from the system's record of the user, which names one for every account.
    #[test]
    fn the_accounts_shell_is_read() {
        let shell = account_shell().expect("the account names no shell");

        assert!(shell.is_absolute(), "{}", shell.display());
    }
}
