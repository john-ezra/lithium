//! A thread's checkpoints, as T3 Code makes and restores them: each is a commit of what the thread's folder holds,
//! kept by a ref of the daemon's own, which no branch, index, or file the user sees ever names.
//!
//! - A capture stages the folder in an index of the daemon's own, begun from the user's so that a file Git has seen
//!   unchanged is not read again, and keeps the stat times Git's check of a file changed within the same second needs.
//!   It stages every file in the folder Git tracks or does not ignore, and nothing outside the folder, where the
//!   commit holds what `HEAD` does. Its commit's parent is `HEAD`, and its author the daemon, never the user. It runs
//!   no hook, signs nothing, and writes its objects to the repository, where they are kept as long as the ref is.
//! - A restore puts the folder back as a checkpoint holds it: each file Git tracks or does not ignore is as the
//!   checkpoint has it, one the checkpoint lacks is removed, the index is put back at `HEAD` for the folder, and
//!   nothing outside the folder, and no file Git ignores as the restore begins, is touched, whatever ignore rules the
//!   checkpoint brings back. `HEAD` and every branch stay where they are.

use super::diff::Deadline;
use super::{Git, PRINTED, Purpose, Ran, STATUS_PRINTED, actions::Scratch};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// The longest each `git` of a checkpoint may take, as long as T3 Code gives each of its own.
const CHECKPOINT_LIMIT: Duration = Duration::from_secs(30);

/// Settings an index of the daemon's own is used with, as T3 Code uses its own: no fsmonitor, and none of what would
/// tie it to the user's, or hide a file's change from `git add -A`.
const INDEX_SETTINGS: [&str; 10] = [
    "-c",
    "sparse.expectFilesOutsideOfPatterns=false",
    "-c",
    "core.splitIndex=false",
    "-c",
    "splitIndex.sharedIndexExpire=never",
    "-c",
    "core.ignorestat=false",
    "-c",
    "core.safecrlf=false",
];

/// Settings that have what a checkpoint writes reach the disk before Git says it is written.
const DURABLE: [&str; 4] = ["-c", "core.fsync=objects,reference", "-c", "core.fsyncMethod=fsync"];

/// Who a checkpoint's commit says made it: the daemon, so that no commit of the daemon's names the user.
const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Null Code"),
    ("GIT_AUTHOR_EMAIL", "nullcode@localhost"),
    ("GIT_COMMITTER_NAME", "Null Code"),
    ("GIT_COMMITTER_EMAIL", "nullcode@localhost"),
];

/// How many times a restore cleans the folder, as T3 Code does: a file removed may be what ignored others.
const CLEANS: usize = 4;

impl Git {
    /// Keeps what `folder` holds now as the checkpoint `reference`, in place of any it held, within `within` if it
    /// is given, each `git` ended after [`CHECKPOINT_LIMIT`] at most. The error says why it was not kept, as of a
    /// folder in no repository.
    pub(crate) async fn capture(&self, folder: &Path, reference: &str, within: Option<Duration>) -> Result<(), String> {
        let deadline = within.map(Deadline::after);
        let at = |deadline: Option<Deadline>| {
            let each = Deadline::after(CHECKPOINT_LIMIT);
            Purpose::Checkpoint(deadline.map_or(each, |deadline| deadline.within(CHECKPOINT_LIMIT)))
        };
        let index = ["rev-parse", "--path-format=absolute", "--git-path", "index"];
        let index = self.run(folder, at(deadline), PRINTED, index).await?;
        let index = index.succeeded("Git finds no repository for the thread's folder")?.value().to_owned();
        let head = ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"];
        let head = self.run(folder, at(deadline), PRINTED, head).await?;
        let head = (head.code == Some(0)).then(|| head.value().to_owned());
        let scratch =
            Scratch::new().map_err(|error| format!("the daemon cannot make a folder to stage in: {error}"))?;
        let own = scratch.0.join("index");
        let given = [("GIT_INDEX_FILE", own.as_os_str())];
        let run = async |args: Vec<&str>, context: &str| -> Result<Ran, String> {
            let args: Vec<&str> = INDEX_SETTINGS.into_iter().chain(args).collect();
            let written = self.output_given(folder, at(deadline), PRINTED, args, &given).await?;
            super::actions::ran(written).succeeded(context)
        };
        if head.is_some() {
            let reused = match reusable(Path::new(&index), &own) {
                Some(stamp) => run(vec!["read-tree", "--reset", "HEAD"], "").await.is_ok() && stamped(&own, stamp),
                None => false,
            };
            if !reused {
                let _ = std::fs::remove_file(&own);
                run(vec!["read-tree", "HEAD"], "Git cannot read the commit the folder is at").await?;
            }
        }
        let adding = DURABLE.into_iter().chain(["add", "-A", "--", "."]).collect();
        run(adding, "Git cannot stage what the folder holds").await?;
        let tree =
            run(DURABLE.into_iter().chain(["write-tree"]).collect(), "Git cannot write the checkpoint's tree").await?;
        let tree = tree.value().to_owned();
        let message = format!("nullcode checkpoint ref={reference}");
        let mut committing: Vec<&str> = DURABLE.into_iter().chain(["commit-tree", "--no-gpg-sign", &tree]).collect();
        if let Some(head) = &head {
            committing.extend(["-p", head]);
        }
        committing.extend(["-m", &message]);
        let identity = IDENTITY.map(|(name, value)| (name, OsStr::new(value)));
        let committed = self.output_given(folder, at(deadline), PRINTED, committing, &identity).await?;
        let committed = super::actions::ran(committed).succeeded("Git cannot commit the checkpoint")?;
        let updating = DURABLE.into_iter().chain(["update-ref", reference, committed.value()]);
        self.run(folder, at(deadline), PRINTED, updating).await?.succeeded("Git cannot keep the checkpoint")?;
        Ok(())
    }

    /// Whether the checkpoint `reference` is kept in the repository `folder` is in.
    pub(crate) async fn has_checkpoint(&self, folder: &Path, reference: &str) -> bool {
        self.checkpoint_commit(folder, reference).await.is_some()
    }

    /// The commit the checkpoint `reference` is, by its full id, if it is kept.
    async fn checkpoint_commit(&self, folder: &Path, reference: &str) -> Option<String> {
        let at = format!("{reference}^{{commit}}");
        let at = ["rev-parse", "--verify", "--quiet", "--end-of-options", &at];
        let purpose = Purpose::Checkpoint(Deadline::after(CHECKPOINT_LIMIT));
        let found = self.run(folder, purpose, PRINTED, at).await.ok()?;
        (found.code == Some(0)).then(|| found.value().to_owned())
    }

    /// Puts `folder` back as the checkpoint `reference` holds it, as T3 Code does, which this module says. The error
    /// says why it could not, when the index is put back at `HEAD` for the folder and the files are as far as Git got.
    pub(crate) async fn restore(&self, folder: &Path, reference: &str) -> Result<(), String> {
        let Some(commit) = self.checkpoint_commit(folder, reference).await else {
            return Err("the checkpoint is no longer in the repository".to_owned());
        };
        let run = async |args: Vec<&str>| {
            let purpose = Purpose::Checkpoint(Deadline::after(CHECKPOINT_LIMIT));
            self.run(folder, purpose, STATUS_PRINTED, args).await
        };
        // Restoring away the last file Git tracks may remove the folder itself.
        let remade = || {
            std::fs::create_dir_all(folder)
                .map_err(|error| format!("the daemon could not make the thread's folder again: {error}"))
        };
        let put_back_index = async || {
            remade()?;
            run(vec!["reset", "--quiet", "--", "."]).await?.succeeded("Git cannot put the index back")?;
            Ok::<(), String>(())
        };
        // A file Git ignores now holds what no checkpoint does, as `.env` may, so neither a copy of it the checkpoint
        // holds from before it was ignored nor the ignore rules the checkpoint brings back may take that away.
        let listing = ["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "--full-name", "-z"];
        let purpose = Purpose::Checkpoint(Deadline::after(CHECKPOINT_LIMIT));
        let listed = self.output(folder, purpose, STATUS_PRINTED, listing.into_iter().chain(["--", "."])).await?;
        if listed.cut || listed.status.code() != Some(0) {
            return Err(super::actions::ran(listed).refused("Git cannot list the files it ignores"));
        }
        let ignored: Vec<&[u8]> = listed.stdout.split(|byte| *byte == 0).filter(|path| !path.is_empty()).collect();
        let cleaning = |how: &str| {
            let kept = ignored.iter().flat_map(|path| [OsString::from("-e"), anchored(path)]);
            ["clean", how].map(OsString::from).into_iter().chain(kept).chain(["--", "."].map(OsString::from))
        };
        let clean = async |how: &str| {
            let purpose = Purpose::Checkpoint(Deadline::after(CHECKPOINT_LIMIT));
            self.run(folder, purpose, STATUS_PRINTED, cleaning(how)).await
        };
        let with_tree = format!("--with-tree={commit}");
        let listing = ["ls-files", "--cached", &with_tree, "-z", "--", "."];
        let purpose = Purpose::Checkpoint(Deadline::after(CHECKPOINT_LIMIT));
        // Whether it lists anything is all that is read of it.
        let tracked = self.output(folder, purpose, 1, listing).await?;
        if tracked.status.code() != Some(0) && !tracked.cut {
            return Err(super::actions::ran(tracked).refused("Git cannot list what the checkpoint holds"));
        }
        if !tracked.stdout.is_empty() {
            let restoring = ["restore", "--source", &commit, "--worktree", "--staged", "--ignore-skip-worktree-bits"];
            let restoring = restoring.into_iter().chain(["--", "."]).map(OsString::from);
            let restoring = restoring.chain(ignored.iter().map(|path| excluded(path)));
            let purpose = Purpose::Checkpoint(Deadline::after(CHECKPOINT_LIMIT));
            let restored = self.run(folder, purpose, STATUS_PRINTED, restoring).await;
            if let Err(why) = restored.and_then(|ran| ran.succeeded("Git cannot restore the checkpoint")) {
                put_back_index().await?;
                return Err(why);
            }
        }
        let mut cleaned = None;
        for _ in 0..CLEANS {
            remade()?;
            let ran = clean("-fd").await?;
            let again = ran.code == Some(0) && removed(&ran.stdout, "Removing ");
            cleaned = Some(ran);
            if !again {
                break;
            }
        }
        let cleaned = cleaned.expect("the folder is cleaned at least once");
        if cleaned.code == Some(0) && removed(&cleaned.stdout, "Removing ") {
            remade()?;
            let left = clean("-dn").await?;
            if removed(&left.stdout, "Would remove ") {
                put_back_index().await?;
                return Err("Could not clean the checkpoint workspace: untracked files remain.".to_owned());
            }
        }
        // Git may remove every file of the folder, then fail to remove the folder itself.
        let emptied = || std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_none());
        if cleaned.code != Some(0) && !(cleaned.stderr.trim().starts_with("warning: failed to remove ./") && emptied())
        {
            put_back_index().await?;
            return Err(cleaned.refused("Could not clean the checkpoint workspace"));
        }
        put_back_index().await
    }

    /// Takes the checkpoints `references` out of the repository `folder` is in, as far as Git can.
    pub(crate) async fn forget_checkpoints(&self, folder: &Path, references: &[String]) {
        for reference in references {
            let purpose = Purpose::Checkpoint(Deadline::after(CHECKPOINT_LIMIT));
            let _ = self.run(folder, purpose, PRINTED, ["update-ref", "-d", reference]).await;
        }
    }

    /// Deletes every checkpoint under `prefix`, a thread's, as T3 Code does as the thread is deleted: in the repository
    /// of the first of `places` that Git can list refs in, the refs under `prefix` whose last part names a checkpoint,
    /// a turn's number or a rewind's, each by its own name, never what it points to. A place that is gone or in no
    /// repository, and a ref already gone, are passed over.
    pub(crate) async fn forget_all_checkpoints(&self, places: &[&Path], prefix: &str) {
        let purpose = || Purpose::Checkpoint(Deadline::after(CHECKPOINT_LIMIT));
        let named = |name: &str| name == "rewinding" || (!name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()));
        for place in places {
            let listing = ["for-each-ref", "--format=%(refname)", prefix];
            let Ok(Ran { code: Some(0), stdout, .. }) = self.run(place, purpose(), STATUS_PRINTED, listing).await
            else {
                continue;
            };
            let deleting: String = stdout
                .lines()
                .filter(|reference| reference.strip_prefix(prefix).is_some_and(named))
                .map(|reference| format!("delete {reference}\0\0"))
                .collect();
            if deleting.is_empty() {
                return;
            }
            let Ok(scratch) = Scratch::new() else { return };
            let file = scratch.0.join("deleting");
            let Ok(input) = std::fs::write(&file, deleting).and_then(|()| std::fs::File::open(&file)) else { return };
            let deletion = ["update-ref", "--no-deref", "-z", "--stdin"];
            let _ = self.output_fed(place, purpose(), PRINTED, deletion, &[], Some(input)).await;
            return;
        }
    }
}

/// The ignore rule that matches `path`, a path from the top of the repository as `git ls-files` prints it, and nothing
/// else: anchored there, with every character a rule reads as a pattern taken as itself.
fn anchored(path: &[u8]) -> OsString {
    let mut rule = vec![b'/'];
    for byte in path {
        if matches!(byte, b'\\' | b'*' | b'?' | b'[') {
            rule.push(b'\\');
        }
        rule.push(*byte);
    }
    OsString::from_vec(rule)
}

/// The pathspec that leaves out `path`, a path from the top of the repository as `git ls-files` prints it, with every
/// character in it taken as itself.
fn excluded(path: &[u8]) -> OsString {
    OsString::from_vec([b":(top,literal,exclude)".as_slice(), path].concat())
}

/// Whether `printed`, what a `git clean` printed, has a line that begins with `mark`.
fn removed(printed: &str, mark: &str) -> bool {
    printed.lines().any(|line| line.starts_with(mark))
}

/// Copies the user's index at `index` to `own`, if it has one with a time to keep, and says the time to give the copy:
/// a whole second before the index's own, so that Git still reads a file changed in the same second as changed.
fn reusable(index: &Path, own: &Path) -> Option<SystemTime> {
    let modified = std::fs::metadata(index).and_then(|metadata| metadata.modified()).ok()?;
    let millis = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_millis().checked_sub(1)?;
    let seconds = u64::try_from(millis / 1000).ok().filter(|seconds| *seconds > 0)?;
    std::fs::copy(index, own).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
}

/// Gives the index at `own` the time `stamp`, and says whether it could.
fn stamped(own: &Path, stamp: SystemTime) -> bool {
    std::fs::File::options().write(true).open(own).and_then(|file| file.set_modified(stamp)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::git;
    use crate::store::tests::TestDirectory;
    use nullcode_protocol::{Change, ItemId, Since};

    /// A repository in `directory` whose thread works in its folder `work`, with a file there and one outside it
    /// committed, and Git ignoring `*.log`; and the thread's folder.
    fn repository(directory: &TestDirectory) -> (PathBuf, PathBuf) {
        std::fs::create_dir_all(directory.0.join("work")).unwrap();
        let top = std::fs::canonicalize(&directory.0).unwrap();
        git(&top, &["init", "--quiet", "--initial-branch=main"]);
        for (path, text) in [("outside.txt", "outside\n"), ("work/kept.txt", "kept\n"), (".gitignore", "*.log\n")] {
            std::fs::write(top.join(path), text).unwrap();
        }
        git(&top, &["add", "."]);
        git(&top, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-q", "-m", "First"]);
        (top.clone(), top.join("work"))
    }

    fn read(path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    /// Putting a folder back as a checkpoint held it changes only what the checkpoint held, as T3 Code's restore
    /// does: the folder's files Git tracks or does not ignore are as they were, a file made since is gone, and what
    /// is outside the folder, what Git ignores, the commit, and the user's staging outside the folder stay as they
    /// are; and making the checkpoint changed nothing the user sees.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_restore_puts_back_only_the_folders_files_the_checkpoint_held() {
        let directory = TestDirectory::new();
        let (top, work) = repository(&directory);
        let git_runs = Git::with_settings("/dev/null");
        std::fs::write(work.join("kept.txt"), "turn one\n").unwrap();
        std::fs::write(work.join("new.txt"), "new\n").unwrap();
        std::fs::write(top.join("outside.txt"), "staged\n").unwrap();
        git(&top, &["add", "outside.txt"]);
        let status = git(&top, &["status", "--porcelain"]);
        let reference = "refs/nullcode/checkpoints/test/1";
        git_runs.capture(&work, reference, None).await.unwrap();
        assert_eq!(git(&top, &["status", "--porcelain"]), status, "making the checkpoint changed what Git shows");

        std::fs::write(work.join("kept.txt"), "later\n").unwrap();
        std::fs::remove_file(work.join("new.txt")).unwrap();
        std::fs::write(work.join("extra.txt"), "extra\n").unwrap();
        std::fs::write(work.join("build.log"), "ignored\n").unwrap();
        std::fs::write(top.join("outside.txt"), "outside, later\n").unwrap();
        git(&top, &["add", "work/kept.txt"]);
        let head = git(&top, &["rev-parse", "HEAD"]);
        git_runs.restore(&work, reference).await.unwrap();

        assert_eq!(read(&work.join("kept.txt")).as_deref(), Some("turn one\n"));
        assert_eq!(read(&work.join("new.txt")).as_deref(), Some("new\n"));
        assert_eq!(read(&work.join("extra.txt")), None, "a file the checkpoint lacked was left");
        assert_eq!(read(&work.join("build.log")).as_deref(), Some("ignored\n"), "a file Git ignores was touched");
        assert_eq!(read(&top.join("outside.txt")).as_deref(), Some("outside, later\n"), "a file outside was touched");
        assert_eq!(git(&top, &["rev-parse", "HEAD"]), head);
        let status = git(&top, &["status", "--porcelain"]);
        assert_eq!(status, "MM outside.txt\n M work/kept.txt\n?? work/new.txt", "the index is not as it should be");
    }

    /// A file Git ignores as a restore begins is left, though the checkpoint holds a copy of it from before it was
    /// ignored and the ignore rules the checkpoint brings back do not ignore it: a `.env` kept out of Git since holds
    /// values no checkpoint does, so nothing could bring them back.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_restore_leaves_what_git_ignored_as_it_began_whatever_rules_it_brings_back() {
        let directory = TestDirectory::new();
        let (_, work) = repository(&directory);
        let git_runs = Git::with_settings("/dev/null");
        std::fs::write(work.join(".gitignore"), "*.tmp\n").unwrap();
        std::fs::write(work.join(".env"), "KEY=checkpoint\n").unwrap();
        let reference = "refs/nullcode/checkpoints/test/0";
        git_runs.capture(&work, reference, None).await.unwrap();
        std::fs::write(work.join(".gitignore"), "*.tmp\n.env\n").unwrap();
        std::fs::write(work.join(".env"), "KEY=kept\n").unwrap();

        git_runs.restore(&work, reference).await.unwrap();

        assert_eq!(read(&work.join(".gitignore")).as_deref(), Some("*.tmp\n"));
        assert_eq!(read(&work.join(".env")).as_deref(), Some("KEY=kept\n"), "a file Git ignored was changed");
    }

    /// A turn's changes are what its own checkpoint holds that the one before it does not, never what an earlier
    /// turn changed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turns_changes_are_only_its_own() {
        let directory = TestDirectory::new();
        let (_, work) = repository(&directory);
        let git_runs = Git::with_settings("/dev/null");
        let reference = |n: usize| format!("refs/nullcode/checkpoints/test/{n}");
        git_runs.capture(&work, &reference(0), None).await.unwrap();
        std::fs::write(work.join("kept.txt"), "turn one\n").unwrap();
        git_runs.capture(&work, &reference(1), None).await.unwrap();
        std::fs::write(work.join("second.txt"), "turn two\n").unwrap();
        git_runs.capture(&work, &reference(2), None).await.unwrap();

        let diff = git_runs.turn_diff(&work, &reference(1), &reference(2), ItemId(5)).await.unwrap();

        assert_eq!(diff.since, Since::Turn(ItemId(5)));
        let files: Vec<(&str, Change)> = diff.files.iter().map(|file| (file.path.as_str(), file.change)).collect();
        assert_eq!(files, [("work/second.txt", Change::Added)]);
    }
}
