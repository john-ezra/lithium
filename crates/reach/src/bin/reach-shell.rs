//! `reach-shell` stands in for the user's login shell in a thread's terminal during the check's conversation, so that
//! the check sees what the daemon does to run a terminal, and none of the files a shell reads as it starts.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    use lithium_reach::shell_stand_in::{EXIT, HEARD, PROMPT};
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
