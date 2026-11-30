//! A thread's checkpoints, one of its folder as each turn ends, as T3 Code keeps them: the checkpoint numbered `n` is
//! of the folder once the thread's first `n` turns had ended, `0` before any. As each turn ends, its own is made; and
//! before a turn that does not follow one ended so, as a thread's first turn, the first since the daemon started, or
//! the first after a rewind, the one it starts from is made if it is missing, within [`BASELINE_WITHIN`], and let go
//! of again if the turn then does not begin, as when the user stops the thread meanwhile. A turn's changes are what
//! differs from the checkpoint before it to its own; and the folder may be put back as the checkpoint
//! before a turn holds it, as the user rewinds the conversation to before it. A thread deleted lets go of them all.
//! What Git does of each is [`crate::git`]'s to say.

use crate::git::Git;
use lithium_protocol::{Diff, ItemId, SendId, ThreadId};
use std::path::Path;
use std::time::Duration;

/// The longest the checkpoint a turn starts from may take to make before the turn starts without it, as long as T3 Code
/// gives it.
const BASELINE_WITHIN: Duration = Duration::from_secs(5);

/// Where every thread's checkpoints are kept in its repository, each thread's under a name of its own.
const REFERENCES: &str = "refs/lithium/checkpoints";

/// The checkpoints of one thread, in the repository its folder is in.
#[derive(Clone)]
pub(crate) struct Checkpoints {
    git: Git,
    /// The thread's own name among the checkpoints of every thread of the repository, which may be any daemon's: what
    /// named the start that made it, or, for a thread kept before starts were named, its id.
    name: String,
}

impl Checkpoints {
    /// The checkpoints of the thread `id`, which `started_by` named the start of, if its file says, made with `git`.
    pub(crate) fn of(git: Git, id: ThreadId, started_by: Option<SendId>) -> Self {
        let name = started_by.map_or_else(|| format!("thread-{}", id.0), |started_by| started_by.to_string());
        Self { git, name }
    }

    /// The ref of the checkpoint numbered `n`.
    fn reference(&self, n: usize) -> String {
        format!("{REFERENCES}/{}/{n}", self.name)
    }

    /// The ref of what the folder held as a rewind began, which is put back should the rewind fail.
    fn rewinding(&self) -> String {
        format!("{REFERENCES}/{}/rewinding", self.name)
    }

    /// Makes the checkpoint numbered `n`, which the next turn starts from, of `folder`, if it is missing, and says
    /// whether it made it.
    pub(crate) async fn before_turn(&self, folder: &Path, n: usize) -> bool {
        let reference = self.reference(n);
        // A turn whose checkpoint could not be made shows no changes of its own, as in T3 Code.
        !self.git.has_checkpoint(folder, &reference).await
            && self.git.capture(folder, &reference, Some(BASELINE_WITHIN)).await.is_ok()
    }

    /// Lets go of the checkpoint numbered `n` that [`Self::before_turn`] made for a turn that then did not begin, so
    /// that the turn that does begin starts from `folder` as it is then: kept, it would have a rewind of that turn
    /// take away what the user changed in the folder meanwhile.
    pub(crate) async fn unused(&self, folder: &Path, n: usize) {
        self.git.forget_checkpoints(folder, &[self.reference(n)]).await;
    }

    /// Makes the checkpoint numbered `n` of `folder`, as the turn that makes it `n` ends.
    pub(crate) async fn after_turn(&self, folder: &Path, n: usize) {
        let _ = self.git.capture(folder, &self.reference(n), None).await;
    }

    /// What the turn numbered `n`, from 1, which the item `turn` opened, changed in `folder`. The error says, for the
    /// user, why that cannot be told.
    pub(crate) async fn diff(&self, folder: &Path, n: usize, turn: ItemId) -> Result<Diff, String> {
        let (before, after) = (self.reference(n - 1), self.reference(n));
        for reference in [&before, &after] {
            if !self.git.has_checkpoint(folder, reference).await {
                return Err("the daemon has no checkpoint of the folder to tell this turn's changes by".to_owned());
            }
        }
        self.git.turn_diff(folder, &before, &after, turn).await
    }

    /// Whether the checkpoint numbered `n` is kept, which a rewind to before turn `n + 1` puts the folder back as.
    pub(crate) async fn has(&self, folder: &Path, n: usize) -> bool {
        self.git.has_checkpoint(folder, &self.reference(n)).await
    }

    /// Puts `folder` back as the checkpoint numbered `n` holds it, first keeping what it holds now, which
    /// [`Self::undo_restore`] puts back; unless an earlier restore that could not be undone left what the folder held
    /// before it, which, as in T3 Code, is the one copy of that and is kept as it is. The error says why it could not,
    /// and whether the folder is as it was.
    pub(crate) async fn restore(&self, folder: &Path, n: usize) -> Result<(), String> {
        let rewinding = self.rewinding();
        if !self.git.has_checkpoint(folder, &rewinding).await {
            self.git.capture(folder, &rewinding, None).await?;
        }
        if let Err(why) = self.git.restore(folder, &self.reference(n)).await {
            return Err(match self.undo_restore(folder).await {
                Ok(()) => why,
                Err(undoing) => format!("{why}; {undoing}"),
            });
        }
        Ok(())
    }

    /// Puts `folder` back as it was before the last [`Self::restore`], and lets go of what that kept of it. The error
    /// says, for the user, that Git could not, and where what the folder held is kept, which is kept until a restore
    /// is undone or a rewind is done.
    pub(crate) async fn undo_restore(&self, folder: &Path) -> Result<(), String> {
        let rewinding = self.rewinding();
        if let Err(why) = self.git.restore(folder, &rewinding).await {
            return Err(format!(
                "putting the folder back as it was failed too, so it may be partly reverted ({why}); what it held is \
                 kept in its repository as {rewinding}"
            ));
        }
        self.git.forget_checkpoints(folder, &[rewinding]).await;
        Ok(())
    }

    /// Lets go of the checkpoints a rewind to before turn `kept + 1` leaves behind: those after the `kept` turns that
    /// stay, up to `turns`, as many as there were, and, where it `restored` the folder, what the folder held as the
    /// rewind began.
    pub(crate) async fn rewound(&self, folder: &Path, kept: usize, turns: usize, restored: bool) {
        let mut left: Vec<String> = (kept + 1..=turns).map(|n| self.reference(n)).collect();
        left.extend(restored.then(|| self.rewinding()));
        self.git.forget_checkpoints(folder, &left).await;
    }

    /// Lets go of every checkpoint of the thread, as it is deleted, in the repository of the first of `places` that is
    /// in one.
    pub(crate) async fn forget_all(&self, places: &[&Path]) {
        self.git.forget_all_checkpoints(places, &format!("{REFERENCES}/{}/", self.name)).await;
    }
}
