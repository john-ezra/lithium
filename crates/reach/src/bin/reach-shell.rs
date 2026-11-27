//! `reach-shell` stands in for the user's login shell in the check's conversation, as the shell the daemon starts in
//! a thread's terminal, so that the check sees what the daemon does to run a terminal with no shell of the user's,
//! and none of the files a shell reads as it starts. It writes its prompt, and answers each line typed with what it
//! heard and its prompt again, as [`nullcode_reach::shell_stand_in`] words them, until it hears `exit`, its input
//! ends, or its terminal hangs up, which ends it as a hangup ends a shell.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    use nullcode_reach::shell_stand_in::{EXIT, HEARD, PROMPT};
    use std::io::{BufRead, Write};

    let mut output = std::io::stdout().lock();
    let mut said = write!(output, "{PROMPT}").and_then(|()| output.flush());
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line == EXIT {
            break;
        }
        said = said.and_then(|()| write!(output, "{HEARD}{line}\n{PROMPT}")).and_then(|()| output.flush());
    }
    match said {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("reach-shell: only Linux has an observer for this to be watched by");
    ExitCode::FAILURE
}
