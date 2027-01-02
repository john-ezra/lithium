//! Taking up a run that failed. The workflow as the project has it now is given what the run had finished, and goes on
//! from there as a run does after a restart. Whether it would is tried first, with nothing of it carried out, so that a
//! run that cannot go on is refused and left as it was.

use super::played::Played;
use super::record::{Begun, RecordedRun, Resumed};
use super::script::{Answer, Ending};
use crate::daemon::Daemon;
use crate::thread::Thread;
use lithium_protocol::{At, ItemId};

const CHANGED: &str = "The workflow no longer does what this run had already done, so the run cannot go on from where it \
                       failed. Send a message to start the workflow again from the top.";

const GONE: &str = "This project no longer has the workflow this thread runs, so the run cannot go on.";

/// Returns where it took effect, once the thread's file has it and its turn is open. The error is in words for the user.
pub(crate) async fn resume(daemon: &Daemon, thread: &Thread) -> Result<At, String> {
    let (turn, failed) = thread.failed_run().await?;
    let chosen = thread.selection().and_then(|held| held.model);
    let workflow = daemon.workflows().chosen(thread.project(), chosen.as_deref()).ok_or(GONE)?;
    let (task, values) = (failed.begun.task.clone(), failed.begun.values.clone());
    let begun = Begun { workflow: workflow.name, task, values, steps: workflow.steps, script: workflow.script };
    let (resumed, run) = taken_up(&failed, &begun, turn).await?;
    thread.resume_run(turn, resumed, run)
}

/// Where the script was at fault and is mended, it goes on from the same answers, and nothing is done again. Otherwise
/// what it failed on is asked for again, as is always a call that itself failed.
async fn taken_up(failed: &RecordedRun, begun: &Begun, turn: ItemId) -> Result<(Resumed, RecordedRun), String> {
    let mut played = Played::new(&failed.begun);
    played.start(&failed.begun, failed.answers.clone()).await.map_err(|_| CHANGED)?;
    let failed_at = match played.ended {
        Some(Ending::Failed { at, .. }) => at,
        _ => Vec::new(),
    };
    let mut answers = failed.answers.iter().filter(|answered| failed_at.contains(&answered.at));
    let refused = answers.any(|answered| matches!(answered.answer, Answer::Refused(_)));
    if !refused && let Ok(mended) = going_on(failed, begun, turn, Vec::new()).await {
        return Ok(mended);
    }
    going_on(failed, begun, turn, failed_at).await
}

async fn going_on(
    failed: &RecordedRun,
    begun: &Begun,
    turn: ItemId,
    again: Vec<Vec<u32>>,
) -> Result<(Resumed, RecordedRun), String> {
    let (resumed, mut run) = (Resumed { begun: begun.clone(), again }, failed.clone());
    run.resume(resumed.clone(), turn);
    let mut played = Played::new(begun);
    played.start(begun, run.answers.clone()).await.map_err(|_| CHANGED)?;
    match played.ended {
        Some(Ending::Failed { why, .. }) => Err(format!("The run would fail again at once: {why}")),
        _ => Ok((resumed, run)),
    }
}
