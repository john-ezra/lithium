//! Checkpoint `n` is of the folder once the thread's first `n` turns had ended, `0` before any.

use crate::git::Git;
use lithium_protocol::{Diff, ItemId, SendId, ThreadId};
use std::path::Path;
use std::time::Duration;

const BASELINE_WITHIN: Duration = Duration::from_secs(5);

const REFERENCES: &str = "refs/lithium/checkpoints";

#[derive(Clone)]
pub(crate) struct Checkpoints {
    git: Git,
    /// Unique among the threads of every daemon that shares the repository. A thread kept before starts were named goes
    /// by its id.
    name: String,
}

impl Checkpoints {
    pub(crate) fn of(git: Git, id: ThreadId, started_by: Option<SendId>) -> Self {
        let name = started_by.map_or_else(|| format!("thread-{}", id.0), |started_by| started_by.to_string());
        Self { git, name }
    }

    fn reference(&self, n: usize) -> String {
        format!("{REFERENCES}/{}/{n}", self.name)
    }

    /// What the folder held as a rewind began, put back should the rewind fail.
    fn rewinding(&self) -> String {
        format!("{REFERENCES}/{}/rewinding", self.name)
    }

    pub(crate) async fn before_turn(&self, folder: &Path, n: usize) {
        let reference = self.reference(n);
        if !self.git.has_checkpoint(folder, &reference).await {
            // A turn whose checkpoint could not be made shows no changes of its own.
            let _ = self.git.capture(folder, &reference, Some(BASELINE_WITHIN)).await;
        }
    }

    pub(crate) async fn after_turn(&self, folder: &Path, n: usize) {
        let _ = self.git.capture(folder, &self.reference(n), None).await;
    }

    /// Since the commit the folder was at when the thread started, or else the one it is at now; given a turn, with its
    /// number counted from 1 once it has ended, what that turn changed. The error is for the user.
    pub(crate) fn changes(
        &self,
        folder: String,
        started_at: Option<String>,
        turn: Option<(ItemId, Option<usize>)>,
    ) -> impl Future<Output = Result<Diff, String>> + Send + 'static {
        let checkpoints = self.clone();
        async move {
            let folder = Path::new(&folder);
            match turn {
                Some((turn, Some(n))) => checkpoints.diff(folder, n, turn).await,
                Some(_) => Err("that turn has not ended, or is no longer in the conversation".to_owned()),
                None => checkpoints.git.diff(folder, started_at.as_deref()).await,
            }
        }
    }

    /// `n` counts from 1. The error is for the user.
    async fn diff(&self, folder: &Path, n: usize, turn: ItemId) -> Result<Diff, String> {
        let (before, after) = (self.reference(n - 1), self.reference(n));
        for reference in [&before, &after] {
            if !self.git.has_checkpoint(folder, reference).await {
                return Err("the daemon has no checkpoint of the folder to tell this turn's changes by".to_owned());
            }
        }
        self.git.turn_diff(folder, &before, &after, turn).await
    }

    pub(crate) async fn has(&self, folder: &Path, n: usize) -> bool {
        self.git.has_checkpoint(folder, &self.reference(n)).await
    }

    /// A `rewinding` left by an earlier restore that could not be undone is the only copy of what the folder held
    /// before it, so it is not replaced.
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

    /// `turns` is how many there were before the rewind.
    pub(crate) async fn rewound(&self, folder: &Path, kept: usize, turns: usize, restored: bool) {
        let mut left: Vec<String> = (kept + 1..=turns).map(|n| self.reference(n)).collect();
        left.extend(restored.then(|| self.rewinding()));
        self.git.forget_checkpoints(folder, &left).await;
    }

    pub(crate) async fn forget_all(&self, places: &[&Path]) {
        self.git.forget_all_checkpoints(places, &format!("{REFERENCES}/{}/", self.name)).await;
    }
}
