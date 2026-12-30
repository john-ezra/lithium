use std::io;
use std::process::Stdio;
use tokio::process::Command;

#[cfg(target_os = "linux")]
pub(super) async fn hold() -> io::Result<()> {
    // systemd 257 added interactive authorization and the switch to disable it together.
    static CAN_ASK: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
    let can_ask = CAN_ASK.get_or_try_init(inhibit_can_ask).await?;
    let mut command = Command::new("systemd-inhibit");
    if *can_ask {
        command.arg("--no-ask-password");
    }
    // Only this future holds the writing end. On release or a daemon crash, cat sees EOF and systemd-inhibit
    // reaps it and releases the request. Inhibiting idle would also suppress some desktops' screen locks.
    let (reader, _until_released) = io::pipe()?;
    let ended = command
        .args(["--what=sleep", "--mode=block", "--who=Lithium", "--why=Agents are working", "/bin/cat"])
        .stdin(reader)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    // Reap the helper even when this future is dropped before the helper exits.
    let status = tokio::spawn(ended).await??;
    Err(io::Error::other(format!("systemd-inhibit ended with {status}")))
}

#[cfg(target_os = "linux")]
async fn inhibit_can_ask() -> io::Result<bool> {
    let asked = Command::new("systemd-inhibit").arg("--help").stdin(Stdio::null()).output();
    let help = tokio::spawn(asked).await??;
    if !help.status.success() {
        return Err(io::Error::other(format!("systemd-inhibit --help ended with {}", help.status)));
    }
    Ok(String::from_utf8_lossy(&help.stdout).contains("--no-ask-password"))
}

#[cfg(target_os = "macos")]
pub(super) async fn hold() -> io::Result<()> {
    // Dropping this future ends caffeinate. It also watches the daemon in case the daemon crashes.
    let mut child = Command::new("caffeinate")
        .args(["-i", "-w"])
        .arg(std::process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let (_held, released) = tokio::sync::oneshot::channel::<()>();
    let status = tokio::spawn(async move {
        tokio::select! {
            status = child.wait() => return status,
            _ = released => child.start_kill()?,
        }
        child.wait().await
    })
    .await??;
    Err(io::Error::other(format!("caffeinate ended with {status}")))
}
