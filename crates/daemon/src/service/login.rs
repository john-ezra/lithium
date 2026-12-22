//! A service manager gives its service none of the login shell's environment, so a daemon it starts lacks the `PATH` by
//! which a terminal finds the user's tools. Lithium's own settings are not asked for: the service holds them.

use crate::terminal::login_shell;
use std::ffi::OsString;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// `__MISE_DIFF` must go with `PATH`, or a wrapper that runs a tool through `mise x` can find itself again for ever.
/// `XDG_RUNTIME_DIR` and `TMPDIR` place the socket where the service sets no `LITHIUM_SOCKET`, so that the daemon and
/// an interface in a terminal meet at the one socket.
const TAKEN: [&str; 4] = ["PATH", "__MISE_DIFF", "XDG_RUNTIME_DIR", "TMPDIR"];

/// Printed before each value and after the last, so that whatever the shell's start-up files print is told from the
/// values.
const MARK: &str = "__LITHIUM_LOGIN_ENVIRONMENT__";

/// Long enough for a start-up that is slow only while the machine starts up.
const WITHIN: Duration = Duration::from_secs(20);

/// Must be called before the daemon starts any thread.
pub fn take_login_environment() {
    let Some(values) = asked(&login_shell()) else {
        eprintln!(
            "lithiumd: could not read the environment the login shell sets up, so it runs in the one it was given"
        );
        return;
    };
    for (name, value) in TAKEN.into_iter().zip(values) {
        let Some(mut value) = value else { continue };
        // A daemon launched by an app already has that app's socket location.
        if super::on_open() && matches!(name, "XDG_RUNTIME_DIR" | "TMPDIR") {
            continue;
        }
        if name == "PATH"
            && let Some(own) = std::env::var_os("PATH")
            && let Ok(joined) = std::env::join_paths(merged(&value, &own))
        {
            value = joined;
        }
        // SAFETY: the daemon has started no thread yet, so nothing reads the environment while it changes.
        unsafe { std::env::set_var(name, value) };
    }
}

fn merged(first: &OsString, then: &OsString) -> Vec<std::path::PathBuf> {
    let mut folders = Vec::new();
    // The agents' own installers make this folder, which many shells name only if it is there as they start.
    let installed = lithium_protocol::home().map(|home| home.join(".local/bin"));
    for folder in std::env::split_paths(first).chain(std::env::split_paths(then)).chain(installed) {
        if !folder.as_os_str().is_empty() && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// Started interactive and as a login shell, as a terminal starts it.
fn asked(shell: &Path) -> Option<Vec<Option<OsString>>> {
    // A trap on DEBUG, as one that puts each command in a terminal's title, would print among the values.
    let mut script = String::from("trap - DEBUG 2>/dev/null; ");
    for name in TAKEN {
        script.push_str(&format!("printf '%s' {MARK}; printenv {name}; "));
    }
    script.push_str(&format!("printf '%s' {MARK}"));
    let mut command = Command::new(shell);
    command.args(["-i", "-l", "-c", &script]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    // A session of its own keeps an interactive shell off any terminal the daemon was started in, whose job control
    // would otherwise stop it, and makes its group the one to end should it not end in time.
    // SAFETY: the closure runs in the forked child, and setsid is safe to call there.
    unsafe {
        command.pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    let mut shell = command.spawn().ok()?;
    let deadline = Instant::now() + WITHIN;
    let printed = shell.stdout.take().map(|stdout| read_until_marked(stdout, deadline)).unwrap_or_default();
    while shell.try_wait().ok()?.is_none() {
        if Instant::now() >= deadline {
            let group = libc::pid_t::try_from(shell.id()).ok()?;
            // SAFETY: killpg takes two integers and touches no memory; the group is the shell's own, led by the
            // shell, which has not been reaped.
            unsafe { libc::killpg(group, libc::SIGKILL) };
            let _ = shell.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    values(&printed)
}

/// What the shell starts may hold its output open after the shell has gone, so the end of it is not waited for.
fn read_until_marked(mut stdout: ChildStdout, deadline: Instant) -> Vec<u8> {
    let marks = TAKEN.len() + 1;
    let mut printed = Vec::new();
    let mut read = [0; 4096];
    while count(&printed, MARK.as_bytes()) < marks {
        let left = deadline.saturating_duration_since(Instant::now());
        let mut ready = libc::pollfd { fd: stdout.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let wait = libc::c_int::try_from(left.as_millis()).unwrap_or(libc::c_int::MAX);
        // SAFETY: poll reads and writes the one pollfd it is given, which lives across the call.
        match unsafe { libc::poll(&mut ready, 1, wait) } {
            0 => break,
            -1 if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => continue,
            -1 => break,
            _ => {}
        }
        match stdout.read(&mut read) {
            Ok(0) => break,
            Ok(length) => printed.extend_from_slice(&read[..length]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    printed
}

fn count(text: &[u8], mark: &[u8]) -> usize {
    text.windows(mark.len()).filter(|window| *window == mark).count()
}

/// Each `None` where it was unset or empty.
fn values(printed: &[u8]) -> Option<Vec<Option<OsString>>> {
    let mut parts = Vec::new();
    let mut rest = printed;
    while let Some(at) = rest.windows(MARK.len()).position(|window| window == MARK.as_bytes()) {
        parts.push(&rest[..at]);
        rest = &rest[at + MARK.len()..];
    }
    parts.push(rest);
    // Before the first mark is what the start-up files printed, and after the last what the shell printed as it ended.
    let first = parts.len().checked_sub(TAKEN.len() + 1).filter(|first| *first > 0)?;
    let value = |part: &&[u8]| {
        let value = part.strip_suffix(b"\n").unwrap_or(part);
        (!value.is_empty()).then(|| OsString::from_vec(value.to_vec()))
    };
    Some(parts[first..parts.len() - 1].iter().map(value).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_can_be_installed_after_the_daemon_starts() {
        let installed = lithium_protocol::home().unwrap().join(".local/bin");
        let [login, own] = ["/usr/bin:/bin", "/bin:/opt/own"].map(OsString::from);
        let expected = [Path::new("/usr/bin"), Path::new("/bin"), Path::new("/opt/own"), &installed];
        assert_eq!(merged(&login, &own), expected);
        let named = std::env::join_paths([&installed, Path::new("/bin")]).unwrap();
        assert_eq!(merged(&named, &own), [&installed, Path::new("/bin"), Path::new("/opt/own")]);
    }
}
