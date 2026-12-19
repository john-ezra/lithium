use std::path::{Path, PathBuf};
use tokio::process::Command;

/// Where nothing else names a shell.
pub(super) const LAST_RESORT: &str = "cmd.exe";

/// PowerShell reads the user's profile however started.
pub(super) fn login<'a>(command: &'a mut Command, _: &Path) -> &'a mut Command {
    command
}

/// cmd reads its command as written, and every other shell takes it as one argument.
pub(crate) fn runs<'a>(command: &'a mut Command, shell: &Path, script: &str) -> &'a mut Command {
    if shell.file_stem().is_some_and(|shell| shell.eq_ignore_ascii_case("cmd")) {
        command.args(["/d", "/c"]).raw_arg(script)
    } else {
        command.arg("-c").arg(script)
    }
}

/// Windows names no shell for an account: PowerShell 7 is taken where installed, else the Windows PowerShell every
/// Windows has, else `COMSPEC`.
pub(super) fn account_shell() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let found = |name| std::env::split_paths(&path).find_map(|folder| lithium_protocol::program_in(&folder, name));
    found("pwsh").or_else(|| found("powershell")).or_else(|| std::env::var_os("COMSPEC").map(PathBuf::from))
}
