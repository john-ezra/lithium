use std::ffi::{CStr, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use tokio::process::Command;

#[derive(Clone, Debug)]
pub(crate) enum Shell {
    /// Started as a login shell so that it reads the user's own start-up files.
    Login,
    Given(Vec<OsString>),
}

/// The interface draws with Ghostty's terminal, which takes xterm's sequences and every colour.
const TERMINAL: [(&str, &str); 2] = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")];

/// Variables a terminal, multiplexer, or editor sets for the programs it runs, which would be wrong in this terminal.
/// Only what a program sets for itself, as its documentation or source says, belongs here: not what the user sets too,
/// such as `TERMINFO`, `TERMINAL`, or `EMACS`, nor which daemon to reach, so that `lithium` run in the shell reaches
/// the daemon that runs it. A `*` entry also drops the user's own variables of that prefix.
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

fn of_another_terminal(name: &OsStr) -> bool {
    let name = name.as_bytes();
    let matches = |pattern: &&str| match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix.as_bytes()),
        None => name == pattern.as_bytes(),
    };
    NOT_THIS_TERMINAL.iter().any(|(_, names)| names.iter().any(matches))
}

impl Shell {
    pub(crate) fn command(&self, folder: &Path) -> Command {
        let mut command = match self {
            Shell::Login => {
                let program = login_shell();
                let mut command = Command::new(&program);
                // A name that begins with a dash makes a login shell, by convention.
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

pub(crate) fn login_shell() -> PathBuf {
    chosen(std::env::var_os("SHELL"), account_shell)
}

/// A `SHELL` that is not an absolute path is passed over. The account is read only when needed, since reading it may
/// reach the system's directory of users.
fn chosen(shell: Option<OsString>, account: impl FnOnce() -> Option<PathBuf>) -> PathBuf {
    let mut named = shell.map(PathBuf::from).into_iter().chain(std::iter::once_with(account).flatten());
    named.find(|shell| shell.is_absolute()).unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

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

    #[test]
    fn the_accounts_shell_is_read() {
        let shell = account_shell().expect("the account names no shell");

        assert!(shell.is_absolute(), "{}", shell.display());
    }
}
