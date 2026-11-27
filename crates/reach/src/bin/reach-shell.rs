//! `reach-shell` stands in for the user's login shell in the check's conversation, as the shell the daemon starts in
//! a thread's terminal, so that the check sees what the daemon does to run a terminal with no shell of the user's,
//! and none of the files a shell reads as it starts. It writes its prompt, and answers each line typed with what it
//! heard and its prompt again, as [`nullcode_reach::shell_stand_in`] words them, until it hears `exit`, its input
//! ends, or its terminal hangs up, which ends it as a hangup ends a shell.
//!
//! As it starts, it starts a job in a process group of its own, in its session, as a shell starts each job, which
//! ignores the hangup and waits to be killed, as a job run with `nohup` does. So the daemon, ending the terminal, has
//! a group to end in the session that the shell does not lead, which a child of the shell's leads.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    use nullcode_reach::shell_stand_in::{EXIT, HEARD, PROMPT};
    use std::io::{BufRead, Write};

    // The job waits on a pipe that it alone holds both ends of, and so that nothing ever ends: a read that a signal
    // interrupts is taken up again as it was, as a sleep is not.
    let mut pipe = [0; 2];
    // SAFETY: pipe writes two descriptors into the array, which lives across the call.
    if unsafe { libc::pipe(pipe.as_mut_ptr()) } == -1 {
        return ExitCode::FAILURE;
    }
    // SAFETY: the stand-in has started no thread, so the child is a copy of a process with one; it calls only setpgid,
    // signal, and read, which are safe to call in a child of a fork, and never returns.
    match unsafe { libc::fork() } {
        0 => unsafe {
            libc::setpgid(0, 0);
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            let mut byte = 0u8;
            loop {
                libc::read(pipe[0], (&raw mut byte).cast(), 1);
            }
        },
        -1 => return ExitCode::FAILURE,
        _ => {}
    }
    // SAFETY: close takes the descriptors this made, which nothing else holds in this process.
    pipe.iter().for_each(|&end| {
        let _ = unsafe { libc::close(end) };
    });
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
