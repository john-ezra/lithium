//! What has changed in a thread's folder: what differs in its repository now from the commit the folder was at when
//! the thread started, as the user's own `git` says, read when the user asks and never kept.
//!
//! It is read as where a folder stands is, running nothing the user or the repository set up, writing nothing, and
//! reaching no remote, and besides:
//!
//! - Nothing started: no `git` of a diff can start a program, whatever any setting says, and on Linux it can start no
//!   thread. This, and not what Git is told, is what keeps every program of the user's or the repository's from
//!   running as it compares. Each `git` starts with the limit on how many processes its user may have at none, set in
//!   its own process alone, as [`start_nothing`] sets it, which every process it starts would inherit. Git is told to
//!   do with one thread what it would start more for where a setting turns them off, [`SINGLE_THREADED`]. The limit
//!   binds only where the system does not exempt the process, so Git does not start, and the diff says the daemon
//!   cannot keep Git from starting programs, where the system says it is exempt, or cannot say, and where, though the
//!   daemon believes it binds, a try to start a process before Git starts is not refused. Nor does a `git` gain rights
//!   as it starts, as one installed to run as root would, which would exempt it, where the system can say so: on
//!   Linux. Where Git needs a thread that no setting turns off,
//!   as on Linux to list the files it does not track in a large repository whose settings tell names apart by case
//!   alone, it stops, and the diff is refused, saying so in the daemon's words and then Git's.
//! - No filter: each filter the settings name as the daemon lists them, before Git compares, is given no command and
//!   is not required, so Git compares a file as it is on the disk. A filter the settings name only after that has a
//!   command Git cannot start: Git compares that file as it is on the disk all the same, or, if they also make it
//!   required, stops, and the diff is refused. That is all a change of the settings between the listing and Git's
//!   reading of them can change.
//! - No program turns a file into text, no program of the user's shows the diff, and no file orders it.
//! - Every path is from the top of the repository, with the prefixes Git gives by default, and in the bytes Git has
//!   for it, whatever the user's settings for diffs.
//! - A submodule is told by the commit it is at, so that nothing is run in it; what changed in its own files is not.
//! - All but finding the top of the repository is read in the top as the daemon holds it open, opened once Git has
//!   named it: as a folder, through no link at its last part, and without waiting, should a pipe be there by then.
//!   Every other `git` starts in that open folder, told the repository is the one whose `.git` is there and looking
//!   for none above it, as [`HELD_REPOSITORY`] says, and the daemon reads the files Git does not track from it, so
//!   they are read from the very folder Git listed them in, whatever its path names by then. Before anything is read
//!   there, that repository must be the one Git found for the thread's folder, by its Git directory, or the diff is
//!   refused, as for a repository whose settings name another repository's folder as its work tree: so a linked
//!   worktree, whose `.git` names its Git directory within the main repository's, a folder below the top, and a
//!   `.git` that is a link have their diff, each named alike both ways.
//! - Of the files Git does not track, Git only lists those it does not ignore. The daemon reads each itself, reached
//!   from the top it holds through folders alone, never a link, and only if it is a file: a link is shown by where it
//!   points, as Git shows one, and a repository within, which Git names as a folder, is not read.
//! - It is bounded, in time, in what is read, and in what is sent. Git is ended once it has printed [`LONGEST`] or
//!   [`DIFF_LIMIT`] has passed. Of the files Git does not track, the daemon lists no more than [`MOST_UNTRACKED`] and
//!   reads no more than is left of [`LONGEST`], each read counted before it is made, as [`read_file`] makes them: no
//!   more of one than [`LONGEST_FILE`], and of a binary one no more than tells it is. Of what it sends, as the message
//!   writes it, no change of one file is longer than [`LONGEST_FILE`], and the files, their names and changes, all
//!   together no longer than [`LONGEST`], as [`sent`] holds them: the rest of the message is its commit and what cut
//!   it, a few hundred bytes.
//!
//! What the holding of the top leaves possible: the path Git names as the top may name another folder by the moment
//! the daemon opens it, as one moved into its place; the diff is then of that folder, all of it read in it, or refused
//! if it is not the top of a repository. And a file Git listed may change, or another be moved to its path, before the
//! daemon reads it, as any file may while it is read; what is read is then what is at that path below the top, never
//! anything outside it, and it may be a file Git ignores. The `.git` in the top, and what it names by path, a linked
//! worktree's folder of the repository's, and the stores of objects it borrows, are found anew by each `git`: another
//! put in its place between two of them is read by the next, which may be another repository's, as may one put in its
//! place between the first `git`, which names the repository it found for the thread's folder, and the next, which the
//! daemon has say which repository is in the top it holds, so that Git compares only what the first found.

use super::{Git, PRINTED, Purpose, refused};
use crate::child::group::Written;
use nullcode_protocol::{Change, Contents, Cut, Diff, FileDiff, Lines, Since};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// Of one diff, the most the daemon reads of what changed, what Git prints of the files it tracks and what it reads
/// itself of the files Git does not track together, and the most of the changes of its files it sends: far more than
/// anyone reads through, and little enough to send and to show at once.
const LONGEST: usize = 4 * 1024 * 1024;

/// Of one file, the most the daemon reads of it, of one Git does not track, and the most of its change it sends: about
/// five thousand lines of code, past which a change is not read in a terminal, and it would leave little of
/// [`LONGEST`] to the rest.
const LONGEST_FILE: usize = 256 * 1024;

/// The most files Git does not track that a diff lists, as many as anyone looks through, where a folder of what a
/// build makes, not yet ignored, could hold a hundred thousand.
const MOST_UNTRACKED: usize = 1000;

/// The most the daemon reads of Git's list of the files it does not track, which [`MOST_UNTRACKED`] paths of a usual
/// length are well within.
const UNTRACKED_LISTED: usize = 256 * 1024;

/// The longest reading a diff may take: twice what any one read of where a folder stands may, for a read that runs
/// `git` six times and reads files besides.
const DIFF_LIMIT: Duration = Duration::from_secs(10);

/// What is said, after what Git said, of a diff Git could not tell in a repository that may lack what a partial clone
/// has yet to fetch, which may or may not be why.
const MAY_LACK: &str = "; the repository is a partial clone, or borrows objects from one, so it may lack what the \
                        comparison needs, and the daemon fetches nothing for a diff";

/// How much of a file Git looks at, as the daemon does for one Git does not track, to tell whether it is binary: by
/// whether it holds a zero byte.
const SNIFFED: usize = 8000;

/// When a diff is ended, as a limit that began earlier, and that limit, which is what the user is told of.
#[derive(Clone, Copy, Debug)]
pub(super) struct Deadline {
    pub(super) at: Instant,
    pub(super) limit: Duration,
}

impl Deadline {
    fn after(limit: Duration) -> Self {
        Self { at: Instant::now() + limit, limit }
    }
}

/// How a `git` of a diff starts, as [`Purpose::Compare`] has each start: with the settings [`SINGLE_THREADED`] names,
/// in the top of the repository as the daemon holds it, once it does, and as [`start_nothing`] has it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Comparing {
    /// When it is ended.
    pub(super) deadline: Deadline,
    /// The top of the repository, held open, which it starts in, if the daemon holds it yet; else it starts in the
    /// folder it is run in.
    pub(super) within: Option<RawFd>,
    /// How it learns, before it starts, whether the limit on processes binds it.
    binding: Binding,
}

impl Comparing {
    /// Done in the child of the daemon that is to run the `git`, before it does: starts it in the top, if it is held,
    /// and then as [`start_nothing`] says. Nothing it does allocates, and every step but the try on macOS is a system
    /// call alone, or the C library's plain wrapper of one, which takes no lock, as a child of a program with threads
    /// may do before it starts another; that try is safe as [`try_a_start`] says.
    pub(super) fn set_up(self) -> io::Result<()> {
        // SAFETY: fchdir changes only the process's folder; the top is held open as long as the reader that runs the
        // `git`.
        if let Some(top) = self.within
            && unsafe { libc::fchdir(top) } != 0
        {
            return Err(io::Error::last_os_error());
        }
        start_nothing(self.binding)
    }
}

impl Git {
    /// What differs in the repository `folder` is in from the commit `started_at`, if the thread has one, or else
    /// from the commit the folder is at now: what is committed since, what is changed and not committed, and the
    /// files Git does not track and does not ignore. The error says, for the user, why that cannot be told, in Git's
    /// own words where Git refused.
    pub(crate) async fn diff(&self, folder: &Path, started_at: Option<&str>) -> Result<Diff, String> {
        self.diff_within(folder, started_at, DIFF_LIMIT).await
    }

    /// What [`Self::diff`] tells, within `limit` rather than [`DIFF_LIMIT`].
    async fn diff_within(&self, folder: &Path, started_at: Option<&str>, limit: Duration) -> Result<Diff, String> {
        let deadline = Deadline::after(limit);
        let (since, tracked, listed) = {
            // Held only while a `git` runs, as reads of where a folder stands wait for the same places; and waited for
            // only within the diff's limit.
            let Ok(running) = tokio::time::timeout_at(deadline.at, self.reading.acquire()).await else {
                return Err(format!(
                    "the daemon was busy running Git for other reads for all of the {} seconds a diff is given, so it \
                     did not begin this one",
                    limit.as_secs()
                ));
            };
            let _running = running.expect("the reads are never closed");
            let reader = Reader::new(self, folder, deadline).await?;
            let (commit, since) = reader.since(started_at).await?;
            let tracked = reader.tracked(&commit).await?;
            (since, tracked, reader.untracked().await?)
        };
        let (files, every_file) = tracked_files(&tracked.stdout, tracked.cut);
        let Listed { top, paths, more } = listed;
        let listed = paths.len() as u64;
        let left = if tracked.cut { 0 } else { LONGEST - tracked.stdout.len() };
        let (untracked, reached) = self.untracked_files(top, paths, left, deadline).await;
        let Sent { files, unread, unlisted } = sent(one_per_path(files, untracked));
        let mut cut = Vec::new();
        if tracked.cut || reached == Reached::Long || unread || unlisted {
            cut.push(Cut::Long { bytes: LONGEST as u64, every_file: every_file && !unlisted });
        }
        if more {
            cut.push(Cut::Untracked { listed });
        }
        match reached {
            Reached::Late => cut.push(Cut::Late { seconds: limit.as_secs() }),
            Reached::Failed => cut.push(Cut::Failed),
            Reached::All | Reached::Long => {}
        }
        Ok(Diff { since, files, cut })
    }

    /// The files Git does not track at `paths`, below the top of their repository, held as `top`, as
    /// [`read_untracked`] reads them with no more than `left` of them, and how far it reached; or, should it not have
    /// finished by `deadline` or at all, each unread. They are read on a thread of their own, which waits for one of the places
    /// for that, but only once there is a file to read.
    async fn untracked_files(
        &self,
        top: OwnedFd,
        paths: Vec<Vec<u8>>,
        left: usize,
        deadline: Deadline,
    ) -> (Vec<Named>, Reached) {
        if paths.is_empty() {
            return (Vec::new(), Reached::All);
        }
        if left == 0 {
            return (each(&paths, Contents::Unread), Reached::Long);
        }
        let named = paths.clone();
        let place = Arc::clone(&self.reading_files).acquire_owned();
        let Ok(place) = tokio::time::timeout_at(deadline.at, place).await else {
            return (each(&named, Contents::Unread), Reached::Late);
        };
        let place = place.expect("the places are never closed");
        read_out(&named, detached(place, move |wanted| read_untracked(&top, paths, left, wanted)), deadline).await
    }
}

/// The files Git does not track at `named`, as the thread `reading` them, if it started, answers by `deadline`, and
/// how far it reached; or each unread, should it not have.
async fn read_out(
    named: &[Vec<u8>],
    reading: io::Result<tokio::sync::oneshot::Receiver<(Vec<Named>, bool)>>,
    deadline: Deadline,
) -> (Vec<Named>, Reached) {
    let Ok(reading) = reading else {
        return (each(named, Contents::Unread), Reached::Failed);
    };
    match tokio::time::timeout_at(deadline.at, reading).await {
        Ok(Ok((files, long))) => (files, if long { Reached::Long } else { Reached::All }),
        // The reading thread ended without an answer, as by a panic.
        Ok(Err(_)) => (each(named, Contents::Unread), Reached::Failed),
        Err(_) => (each(named, Contents::Unread), Reached::Late),
    }
}

/// `files` as the daemon sends them, each as a message writes it, which is what a link between machines carries, where
/// a quote takes two bytes and a control character up to six: each change no longer than [`LONGEST_FILE`], or else
/// too large to show, and all the files together, their names and changes, no longer than [`LONGEST`], each change
/// past that unread, and, where even a file's name and what is said of it pass that, it and every file after it left
/// out of the list.
fn sent(files: Vec<FileDiff>) -> Sent {
    let mut left = LONGEST;
    let mut sent = Sent { files: Vec::new(), unread: false, unlisted: false };
    for mut file in files {
        if let Contents::Hunks(hunks) = &file.contents {
            if nullcode_protocol::written(hunks) > LONGEST_FILE {
                file.contents = Contents::TooLarge;
            } else if sent.unread {
                file.contents = Contents::Unread;
            }
        }
        // And the comma before the next.
        let mut length = nullcode_protocol::written(&file) + 1;
        if length > left && matches!(file.contents, Contents::Hunks(_)) {
            sent.unread = true;
            file.contents = Contents::Unread;
            length = nullcode_protocol::written(&file) + 1;
        }
        if length > left {
            sent.unlisted = true;
            break;
        }
        left -= length;
        sent.files.push(file);
    }
    sent
}

/// The files of a diff as [`sent`] bounds them.
struct Sent {
    files: Vec<FileDiff>,
    /// Whether the bound left a change unread.
    unread: bool,
    /// Whether it left files out of the list.
    unlisted: bool,
}

/// The files of a diff, one for each path, the files Git tracks first: a file Git tracked at the commit and does not
/// now, kept on the disk, which Git tells as deleted and lists as one it does not track, is one file it does not
/// track, whose change takes away what the file held at the commit and adds what it holds now.
fn one_per_path(tracked: Vec<Named>, untracked: Vec<Named>) -> Vec<FileDiff> {
    let listed: HashSet<&[u8]> = untracked.iter().map(|named| &named.path[..]).collect();
    let mut deleted = HashMap::new();
    let mut files = Vec::new();
    for Named { path, file } in tracked {
        if file.change == Change::Deleted && listed.contains(&path[..]) {
            deleted.insert(path, file);
        } else {
            files.push(file);
        }
    }
    for Named { path, file } in untracked {
        files.push(match deleted.remove(&path) {
            Some(was) => untracked_since(was, file),
            None => file,
        });
    }
    files
}

/// `now`, a file Git does not track, as the change from the file Git tracked at the commit and tells as deleted,
/// `was`: what it held then taken away and what it holds now added, as Git shows a file that became another kind; or
/// as much of that as shows, binary, unread, or what else keeps either from showing.
fn untracked_since(was: FileDiff, now: FileDiff) -> FileDiff {
    let lines = was.lines.zip(now.lines).map(|(was, now)| Lines { added: now.added, removed: was.removed });
    let contents = match (was.contents, now.contents) {
        (Contents::Hunks(was), Contents::Hunks(now)) => Contents::Hunks(was + &now),
        (Contents::Hunks(_), now) => now,
        (was, _) => was,
    };
    FileDiff { lines, contents, ..now }
}

/// A file of a diff, and its path as Git has it, by which it is told from another whatever bytes the path holds.
struct Named {
    path: Vec<u8>,
    file: FileDiff,
}

/// How far a reading of the files Git does not track reached.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reached {
    /// Every file it was given.
    All,
    /// As far as it could within what was left of [`LONGEST`].
    Long,
    /// None, as it did not finish within the diff's limit.
    Late,
    /// None, as it could not start or ended without an answer.
    Failed,
}

/// Each file Git does not track at `paths` as a file added, with `contents`, but a repository within, which shows as
/// one.
fn each(paths: &[Vec<u8>], contents: Contents) -> Vec<Named> {
    let contents = |path: &[u8]| if path.ends_with(b"/") { Contents::Repository } else { contents.clone() };
    paths.iter().map(|path| untracked_file(path, None, contents(path))).collect()
}

/// The file Git does not track at `path`, as a file added with `lines` and `contents`.
fn untracked_file(path: &[u8], lines: Option<Lines>, contents: Contents) -> Named {
    let shown = String::from_utf8_lossy(path).into_owned();
    let file = FileDiff { path: shown, from: None, change: Change::Untracked, lines, contents };
    Named { path: path.to_vec(), file }
}

/// Runs `work` on a thread of its own, holding `place` until it ends, and gives what it returns, telling `work`
/// whether that is still awaited. The thread is not the runtime's, so work that does not end, as a read of a
/// filesystem that does not answer, neither keeps a stopping daemon from exiting, as the runtime waits for its own
/// threads, nor takes one of them; `place` bounds how many such threads there are.
fn detached<T: Send + 'static>(
    place: tokio::sync::OwnedSemaphorePermit,
    work: impl FnOnce(&dyn Fn() -> bool) -> T + Send + 'static,
) -> io::Result<tokio::sync::oneshot::Receiver<T>> {
    let (answer, answered) = tokio::sync::oneshot::channel();
    // Unnamed, as naming a thread writes to its file in `/proc`.
    std::thread::Builder::new().spawn(move || {
        let _place = place;
        let done = work(&|| !answer.is_closed());
        let _ = answer.send(done);
    })?;
    Ok(answered)
}

/// What reads one diff, in the top of a repository, with every `git` it runs started as `comparing` says.
struct Reader<'a> {
    git: &'a Git,
    top: Top,
    comparing: Comparing,
}

/// The files Git does not track and does not ignore, as Git listed them.
struct Listed {
    /// The top of their repository, as it is held, which Git listed them in.
    top: OwnedFd,
    /// Their paths from the top.
    paths: Vec<Vec<u8>>,
    /// Whether Git listed more than those.
    more: bool,
}

/// The top of a repository, held open, and its path as Git named it, which may name another folder by now.
struct Top {
    path: PathBuf,
    held: OwnedFd,
}

impl<'a> Reader<'a> {
    /// What reads a diff of the repository `folder` is in, in its top, which it finds and holds.
    async fn new(git: &'a Git, folder: &Path, deadline: Deadline) -> Result<Self, String> {
        Self::bound(git, folder, deadline, BINDING).await
    }

    /// What [`Self::new`] makes, with each `git` it runs learning by `binding` whether the limit on processes binds it.
    async fn bound(git: &'a Git, folder: &Path, deadline: Deadline, binding: Binding) -> Result<Self, String> {
        let comparing = Comparing { deadline, within: None, binding };
        let found = ["rev-parse", "--show-toplevel", "--absolute-git-dir"];
        let found = git.output(folder, Purpose::Compare(comparing), PRINTED, &[], found).await?;
        if found.status.code() != Some(0) || found.cut {
            return Err(refused(&said(&found), "Git finds no repository for the thread's folder"));
        }
        let printed = found.stdout.strip_suffix(b"\n").unwrap_or(&found.stdout);
        let [top, repository] = printed.split(|byte| *byte == b'\n').collect::<Vec<_>>()[..] else {
            return Err(BROKEN_PATH.to_owned());
        };
        let path = PathBuf::from(OsStr::from_bytes(top));
        let held = hold(&path).map_err(|error| format!("the daemon cannot open the top of the repository: {error}"))?;
        let comparing = Comparing { within: Some(held.as_raw_fd()), ..comparing };
        let reader = Self { git, top: Top { path, held }, comparing };
        reader.holds(repository).await?;
        Ok(reader)
    }

    /// Whether the repository whose `.git` is in the top as it is held is `found`, the one Git found for the thread's
    /// folder, by its Git directory as Git names it, from the system's own name for each folder on the way: else the
    /// diff is refused, as for a repository whose settings name another repository's folder as its work tree, which
    /// would have every other `git` read that other repository.
    async fn holds(&self, found: &[u8]) -> Result<(), String> {
        let held = self.read(&["rev-parse", "--absolute-git-dir"], PRINTED).await?;
        if held.status.code() != Some(0) || held.cut {
            return Err(refused(&said(&held), "Git finds no repository in the top of the thread's repository"));
        }
        match held.stdout.strip_suffix(b"\n") == Some(found) {
            true => Ok(()),
            false => Err(ELSEWHERE.to_owned()),
        }
    }

    /// The commit to tell what changed from, by its full id, and as the diff says it: `started_at`, if the thread
    /// has one, or else the one the folder is at now.
    async fn since(&self, started_at: Option<&str>) -> Result<(String, Since), String> {
        const GONE: &str = "the commit the thread started at is no longer in the repository, so there is nothing to tell what changed from";
        let asked = match started_at {
            // A commit kept in a thread's file is read only as one, never as an option or another name.
            Some(commit) if commit.is_empty() || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
                return Err(GONE.to_owned());
            }
            Some(commit) => format!("{commit}^{{commit}}"),
            None => "HEAD^{commit}".to_owned(),
        };
        let at = self.read(&["rev-parse", "--verify", "--quiet", &asked], PRINTED).await?;
        let commit = match at.status.code() {
            Some(0) if !at.cut => String::from_utf8_lossy(&at.stdout).trim_end().to_owned(),
            Some(1) if started_at.is_some() => return Err(GONE.to_owned()),
            Some(1) => {
                return Err("the repository has no commit yet, so there is nothing to tell what changed from".into());
            }
            _ => return Err(cannot(&said(&at), "tell which commit to tell what changed from")),
        };
        let short = self.read(&["rev-parse", "--short", &commit], PRINTED).await?;
        if short.status.code() != Some(0) || short.cut {
            return Err(cannot(&said(&short), "tell which commit to tell what changed from"));
        }
        let short = String::from_utf8_lossy(&short.stdout).trim_end().to_owned();
        Ok((commit, if started_at.is_some() { Since::Started(short) } else { Since::Now(short) }))
    }

    /// What Git prints of what differs from `commit` in the files it tracks, as [`diff_args`] has it, with each filter
    /// the settings name as it starts given no command.
    async fn tracked(&self, commit: &str) -> Result<Written, String> {
        let filters = self.filters().await?;
        self.compared(commit, &filters).await
    }

    /// What Git prints of what differs from `commit` in the files it tracks, as [`diff_args`] has it, with each of
    /// `filters` given no command.
    async fn compared(&self, commit: &str, filters: &BTreeSet<Vec<u8>>) -> Result<Written, String> {
        let unset = unset_filters(filters);
        let settings: Vec<(&OsStr, &OsStr)> =
            unset.iter().map(|(name, value)| (OsStr::from_bytes(name), OsStr::new(value))).collect();
        let tracked = self.output(LONGEST, &settings, &diff_args(commit)).await?;
        if tracked.status.code() != Some(0) && !tracked.cut {
            let said = said(&tracked);
            // Git's words alone do not tell a missing object a clone was promised from one that is lost.
            let partial = !wanted_to_start(&said) && self.is_partial().await;
            return Err(cannot(&said, "tell what changed") + if partial { MAY_LACK } else { "" });
        }
        Ok(tracked)
    }

    /// Whether the repository may lack what a partial clone has yet to fetch, as [`promised`] tells.
    async fn is_partial(&self) -> bool {
        let printed = |written: Written| {
            let printed = String::from_utf8_lossy(&written.stdout);
            let value = printed.strip_suffix('\n').unwrap_or(&printed).to_owned();
            (written.status.code() == Some(0) && !written.cut).then_some(value)
        };
        let own = self.read(&OWN_OBJECTS, PRINTED).await.ok().and_then(printed);
        let counted = self.read(&COUNTED_OBJECTS, PRINTED).await.ok().and_then(printed);
        promised(own.as_deref(), counted.as_deref())
    }

    /// The names of the filters the settings name.
    async fn filters(&self) -> Result<BTreeSet<Vec<u8>>, String> {
        let listing = ["config", "-z", "--name-only", "--get-regexp", r"^filter\."];
        let listed = self.read(&listing, PRINTED).await?;
        // Git says 1 where no setting is named so.
        if !matches!(listed.status.code(), Some(0 | 1)) || listed.cut {
            return Err(cannot(&said(&listed), "read the repository's settings"));
        }
        Ok(filter_names(&listed.stdout))
    }

    /// The first [`MOST_UNTRACKED`] files Git does not track and does not ignore, the last the reader runs Git for.
    async fn untracked(self) -> Result<Listed, String> {
        let listing = ["ls-files", "-z", "--others", "--exclude-standard", "--full-name"];
        let listed = self.read(&listing, UNTRACKED_LISTED).await?;
        if listed.status.code() != Some(0) && !listed.cut {
            return Err(cannot(&said(&listed), "list the files it does not track"));
        }
        let mut paths: Vec<Vec<u8>> = listed.stdout.split(|byte| *byte == 0).map(<[u8]>::to_vec).collect();
        // What follows the last NUL is the start of a path Git was ended in the middle of, or nothing.
        paths.pop();
        let more = listed.cut || paths.len() > MOST_UNTRACKED;
        paths.truncate(MOST_UNTRACKED);
        Ok(Listed { top: self.top.held, paths, more })
    }

    /// Runs `git` with `args` in the top, to read, keeping no more than `printed` of what it prints.
    async fn read(&self, args: &[&str], printed: usize) -> Result<Written, String> {
        self.output(printed, &[], args).await
    }

    /// Runs `git` with `args` in the top, given `settings`, keeping no more than `printed` of what it prints. It starts
    /// there, rather than being told of it, as Git also looks at the folder it was started in; and at the top Git looks
    /// no further, so never goes by its path.
    async fn output(&self, printed: usize, settings: &[(&OsStr, &OsStr)], args: &[&str]) -> Result<Written, String> {
        self.git.output(&self.top.path, Purpose::Compare(self.comparing), printed, settings, args).await
    }
}

/// The settings that have Git do with one thread what it would start more for where a setting turns them off: compare
/// the files of a large index, and read an index written so that threads can.
pub(super) const SINGLE_THREADED: [&str; 2] = ["core.preloadIndex=false", "index.threads=1"];

/// What a diff says where the repository whose `.git` is in the top Git named is not the one Git found for the thread's
/// folder.
const ELSEWHERE: &str = "the thread's repository keeps its files in a folder other than its own, which its settings \
                         name as its work tree, so the daemon does not compare what changed there";

/// What a diff says where Git named the repository by a path with a line break in it, which the daemon cannot tell
/// from the line after it.
const BROKEN_PATH: &str =
    "the repository's folder has a line break in its path, which the daemon cannot read apart from what Git says next";

/// What each `git` of a diff started in the top the daemon holds is given in its environment, in place of looking for
/// a repository upward from there: the repository is the one whose `.git` is in that top, a folder or a file naming
/// one as a linked worktree's does, and the top is its work tree, whatever its settings say of one. Without it, Git
/// would find the repository around the top, should the top's own `.git` go away; with it, Git refuses.
pub(super) const HELD_REPOSITORY: [(&str, &str); 2] = [("GIT_DIR", ".git"), ("GIT_WORK_TREE", ".")];

/// How a child learns whether the limit on processes binds it: whether the system says it is `exempt`, and what came of
/// its `tries` to start a process. [`BINDING`], but in a test.
#[derive(Clone, Copy, Debug)]
pub(super) struct Binding {
    exempt: fn() -> bool,
    tries: Try,
}

/// How a child of the daemon learns whether the limit on processes binds it.
const BINDING: Binding = Binding { exempt: exempt_from_the_limit, tries: try_a_start };

/// How a child tries to start a process: [`try_a_start`], but in a test.
type Try = fn() -> io::Result<Tried>;

/// What came of a try to start a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tried {
    /// The system refused it, as a process may start no more.
    Refused,
    /// It started, and ended at once.
    Started,
}

/// The error with which a `git` of a diff does not start, where the limit on its user's processes does not bind it:
/// one no other step of starting a program gives.
pub(super) const UNBOUND: i32 = libc::ENOTRECOVERABLE;

/// What a diff says where [`UNBOUND`] keeps its `git` from starting.
pub(super) const UNBOUND_SAID: &str =
    "the daemon cannot keep Git from starting programs where it runs, so it does not compare what changed";

/// Done in the child of the daemon that is to run a diff's `git`, before it does: gives up gaining rights as it starts
/// a program, as [`gain_no_rights`] says; stops with [`UNBOUND`] where `binding` says the system exempts it from the
/// limit on how many processes its user may have; sets that limit, for it and all it starts, to none, so that Git can
/// start no program, and on Linux, where a thread counts as one, no thread; then tries to start a process, which must
/// be refused, or else the limit does not bind here after all, and the error is [`UNBOUND`] too.
fn start_nothing(binding: Binding) -> io::Result<()> {
    gain_no_rights()?;
    if (binding.exempt)() {
        return Err(io::Error::from_raw_os_error(UNBOUND));
    }
    let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: setrlimit reads the limit it is given.
    if unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &none) } != 0 {
        return Err(io::Error::last_os_error());
    }
    match (binding.tries)()? {
        Tried::Refused => Ok(()),
        Tried::Started => Err(io::Error::from_raw_os_error(UNBOUND)),
    }
}

/// Has this process and every program it starts, and every one they start, never run with more rights than it has,
/// as a program installed to run as root or with capabilities would, which would exempt Git from the limit. On Linux
/// alone: macOS has nothing like it, though it exempts a process by its real user, which such a program does not
/// change by starting.
fn gain_no_rights() -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let (on, none): (libc::c_ulong, libc::c_ulong) = (1, 0);
        // SAFETY: prctl sets a flag of this process's own, given each argument as wide as the call takes it.
        if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, on, none, none, none) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Whether the system exempts this process from the limit on its user's processes, or may: as Linux exempts root, by
/// its real user, and a process that holds `CAP_SYS_RESOURCE` or `CAP_SYS_ADMIN`, and macOS a real user of root. Root
/// by its effective user is taken as exempt too, as is any root, in a user namespace or not: refusing more than needed
/// is the safe side.
fn exempt_from_the_limit() -> bool {
    // SAFETY: each only reads which user the process runs as.
    let root = unsafe { libc::getuid() == 0 || libc::geteuid() == 0 };
    root || may_hold_an_exempting_capability()
}

/// Whether this process may hold a capability that exempts it from the limit on processes, by its permitted ones, which
/// hold every one it has in effect or could take up; and so where they cannot be read, since not knowing that the limit
/// binds is not knowing that it does.
#[cfg(target_os = "linux")]
fn may_hold_an_exempting_capability() -> bool {
    #[repr(C)]
    struct Header {
        version: u32,
        pid: libc::c_int,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Data {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }
    // The third version of the call, of 64 capabilities in two words, and the numbers of the two that exempt.
    const VERSION: u32 = 0x2008_0522;
    const SYS_ADMIN: u32 = 21;
    const SYS_RESOURCE: u32 = 24;
    let mut header = Header { version: VERSION, pid: 0 };
    let mut data = [Data { effective: 0, permitted: 0, inheritable: 0 }; 2];
    // SAFETY: capget reads the header, of this process by its id of 0, and writes the two words it has room for.
    if unsafe { libc::syscall(libc::SYS_capget, &mut header, data.as_mut_ptr()) } != 0 {
        return true;
    }
    data[0].permitted & (1 << SYS_ADMIN | 1 << SYS_RESOURCE) != 0
}

/// None, as macOS exempts by user alone.
#[cfg(not(target_os = "linux"))]
fn may_hold_an_exempting_capability() -> bool {
    false
}

/// Tries to start a process, which, if it starts, exits at once doing nothing, and is reaped. Any failure but the
/// system's refusal for want of a process is the error.
fn try_a_start() -> io::Result<Tried> {
    // By the system call alone on Linux, so that no handler the C library runs at a fork takes a lock.
    #[cfg(target_os = "linux")]
    let started = {
        // The flags, then no new stack, no places for the thread ids, and no thread storage, each as wide as the call
        // takes it.
        let (flags, none) = (libc::c_long::from(libc::SIGCHLD), std::ptr::null_mut::<libc::c_void>());
        // SAFETY: the new process has a copy of this one's memory and only exits.
        unsafe { libc::syscall(libc::SYS_clone, flags, none, none, none, none) }
    };
    // By the C library's fork elsewhere, which runs the handlers the system's libraries set for a fork, and they take
    // locks. That is safe in this child: it has one thread, and was itself made by the C library's fork, whose handlers
    // left each of those locks free in it, so no lock a handler takes is held by a thread that is not there.
    #[cfg(not(target_os = "linux"))]
    // SAFETY: the new process only exits.
    let started = libc::c_long::from(unsafe { libc::fork() });
    match started {
        // SAFETY: _exit ends the process at once, running nothing.
        0 => unsafe { libc::_exit(0) },
        -1 => match io::Error::last_os_error() {
            refused if refused.raw_os_error() == Some(libc::EAGAIN) => Ok(Tried::Refused),
            error => Err(error),
        },
        child => {
            let child = child as libc::pid_t;
            // SAFETY: waitpid writes no status where it is given none.
            while unsafe { libc::waitpid(child, std::ptr::null_mut(), 0) } == -1
                && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
            {}
            Ok(Tried::Started)
        }
    }
}

/// What the system says, in the words Git is made to quote it in, of a thread or a process it refuses for want of
/// one, which Git says after what it could not start.
const REFUSED_A_START: &str = "Resource temporarily unavailable";

/// Whether a `git` that failed with `stderr` wanted a thread or a process, which [`start_nothing`] keeps it from.
fn wanted_to_start(stderr: &str) -> bool {
    stderr.contains(REFUSED_A_START)
}

/// Why a `git` of a diff that failed with `stderr` could not do what it was run to, `doing`, for the user, as
/// [`refused`] says it: for want of a thread or a process, the daemon's own words for that, else that Git cannot.
fn cannot(stderr: &str, doing: &str) -> String {
    let context = match wanted_to_start(stderr) {
        true => format!(
            "the daemon lets Git start no thread and no program while it compares, and this repository's settings \
             make Git need one to {doing}"
        ),
        false => format!("Git cannot {doing}"),
    };
    refused(stderr, &context)
}

/// What a `git` said of its failures, as text.
fn said(written: &Written) -> Cow<'_, str> {
    String::from_utf8_lossy(&written.stderr)
}

/// What `git` is given to print where the repository keeps its objects.
const OWN_OBJECTS: [&str; 4] = ["rev-parse", "--path-format=absolute", "--git-path", "objects"];

/// What `git` is given to print, among other counts, where the stores of objects a repository borrows from are.
const COUNTED_OBJECTS: [&str; 4] = ["-c", "core.quotePath=false", "count-objects", "-v"];

/// Whether a repository may lack what a partial clone has yet to fetch: whether its own store of objects, at `own`,
/// as [`OWN_OBJECTS`] prints it, or a store it borrows from, as [`COUNTED_OBJECTS`] prints them in `counted`, holds
/// objects a remote promised the rest of, as Git marks a partial clone's. A store whose name Git quotes, for a quote,
/// a backslash, or a control character in it, is passed over.
fn promised(own: Option<&str>, counted: Option<&str>) -> bool {
    let borrowed = counted.into_iter().flat_map(str::lines).filter_map(|line| line.strip_prefix("alternate: "));
    let mut stores = own.into_iter().chain(borrowed.filter(|store| !store.starts_with('"')));
    stores.any(|store| {
        std::fs::read_dir(Path::new(store).join("pack"))
            .is_ok_and(|packs| packs.flatten().any(|pack| pack.file_name().as_encoded_bytes().ends_with(b".promisor")))
    })
}

/// The folder at `path`, opened as a folder, through no link at its last part, and without waiting, as for a pipe.
fn hold(path: &Path) -> io::Result<OwnedFd> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // SAFETY: the path is a C string.
    let opened = unsafe { libc::open(path.as_ptr(), flags) };
    if opened < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: open returned a descriptor no one else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(opened) })
}

/// What `git` is given to tell what differs from `commit`, in the order [`tracked_files`] reads: each file's kind
/// of change and paths, then its count of lines, then a NUL, then its patch.
fn diff_args(commit: &str) -> Vec<&str> {
    vec![
        "-c",
        "core.quotePath=false",
        // No pager for a diff, which Git would otherwise look for by asking whether its output is a terminal.
        "-c",
        "pager.diff=false",
        "diff",
        "--raw",
        "--numstat",
        "-z",
        "--patch",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "-O/dev/null",
        "--no-relative",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--find-renames",
        "--submodule=short",
        "--ignore-submodules=dirty",
        commit,
        "--",
    ]
}

/// The names of the filters whose settings `git config -z --name-only` listed as `listed`, which may hold any
/// character.
fn filter_names(listed: &[u8]) -> BTreeSet<Vec<u8>> {
    listed
        .split(|byte| *byte == 0)
        .filter_map(|name| name.strip_prefix(b"filter."))
        .filter_map(|rest| rest.iter().rposition(|byte| *byte == b'.').map(|dot| rest[..dot].to_vec()))
        .collect()
}

/// The settings that take away the command of each of `filters`, and make none required, which Git would otherwise
/// stop at for want of a command.
fn unset_filters(filters: &BTreeSet<Vec<u8>>) -> Vec<(Vec<u8>, &'static str)> {
    let mut unset = Vec::new();
    for filter in filters {
        for (key, value) in [("clean", ""), ("smudge", ""), ("process", ""), ("required", "false")] {
            unset.push(([b"filter.", &filter[..], b".", key.as_bytes()].concat(), value));
        }
    }
    unset
}

/// One file in what Git printed, as it is read.
struct Tracked<'a> {
    change: Change,
    path: &'a [u8],
    from: Option<&'a [u8]>,
    lines: Option<Lines>,
    /// The line that heads its patch, as Git writes it.
    header: Vec<u8>,
    /// Its patch, which Git writes in two for a file that became another kind.
    sections: Vec<&'a [u8]>,
}

/// The files Git tracks that `printed` says differ, as [`diff_args`] has it print them, and whether every one is
/// listed, which it is once Git has printed the NUL that comes before the patches. If `cut`, Git was ended before it
/// printed all, so a file is shown only if Git went on to the patch of a later one: the last whose patch it began, and
/// each after it, are [`Contents::Unread`].
fn tracked_files(printed: &[u8], cut: bool) -> (Vec<Named>, bool) {
    let mut fields = Fields { printed, at: 0 };
    let mut files: Vec<Tracked> = Vec::new();
    while printed.get(fields.at) == Some(&b':') {
        let (Some(status), Some(first)) = (fields.next(), fields.next()) else { break };
        let letter = status.rsplit(|byte| *byte == b' ').next().and_then(|letter| letter.first()).copied();
        let change = match letter {
            Some(b'A') => Change::Added,
            Some(b'D') => Change::Deleted,
            Some(b'R') => Change::Renamed,
            Some(b'C') => Change::Copied,
            Some(b'T') => Change::TypeChanged,
            Some(b'U') => Change::Unmerged,
            _ => Change::Modified,
        };
        let (path, from) = match change {
            Change::Renamed | Change::Copied => match fields.next() {
                Some(second) => (second, Some(first)),
                None => break,
            },
            _ => (first, None),
        };
        let header = [b"diff --git ", &quoted(b"a/", from.unwrap_or(path))[..], b" ", &quoted(b"b/", path)].concat();
        files.push(Tracked { change, path, from, lines: None, header, sections: Vec::new() });
    }
    for file in files.iter_mut() {
        let Some(counted) = fields.next() else { break };
        let mut counts = counted.splitn(3, |byte| *byte == b'\t');
        let mut count = || std::str::from_utf8(counts.next()?).ok()?.parse().ok();
        file.lines = count().zip(count()).map(|(added, removed)| Lines { added, removed });
        // A file Git takes as renamed or copied has its paths in fields of their own.
        if counted.ends_with(b"\t") && file.from.is_some() {
            fields.next();
            fields.next();
        }
    }
    let (patch, every_file) = match fields.next() {
        Some([]) => (&printed[fields.at..], true),
        _ => (&[][..], !cut),
    };

    let mut at = 0;
    for section in sections(patch) {
        let header = section.split(|byte| *byte == b'\n').next().unwrap_or_default();
        let Some(found) = files[at..].iter().position(|file| file.header == header) else { continue };
        at += found;
        files[at].sections.push(section);
    }
    let reached = match cut {
        false => files.len(),
        true => files.iter().rposition(|file| !file.sections.is_empty()).unwrap_or(0),
    };
    let files = files.into_iter().enumerate().map(|(number, file)| {
        let contents = if number >= reached {
            Contents::Unread
        } else if file.lines.is_none() {
            Contents::Binary
        } else {
            Contents::Hunks(file.sections.iter().map(|section| hunks(section)).collect())
        };
        let text = |path: &[u8]| String::from_utf8_lossy(path).into_owned();
        let shown = FileDiff {
            path: text(file.path),
            from: file.from.map(text),
            change: file.change,
            lines: file.lines,
            contents,
        };
        Named { path: file.path.to_vec(), file: shown }
    });
    (files.collect(), every_file)
}

/// The NUL-ended fields of what Git printed, from `at`.
struct Fields<'a> {
    printed: &'a [u8],
    at: usize,
}

impl<'a> Fields<'a> {
    /// The next field, or `None` if what Git printed ends before its NUL.
    fn next(&mut self) -> Option<&'a [u8]> {
        let rest = &self.printed[self.at..];
        let end = rest.iter().position(|byte| *byte == 0)?;
        self.at += end + 1;
        Some(&rest[..end])
    }
}

/// `patch` cut into the patches of each file, each from the line that heads it.
fn sections(patch: &[u8]) -> Vec<&[u8]> {
    const HEADER: &[u8] = b"diff --git ";
    let mut starts: Vec<usize> = patch
        .windows(HEADER.len() + 1)
        .enumerate()
        .filter(|(_, window)| window[0] == b'\n' && &window[1..] == HEADER)
        .map(|(at, _)| at + 1)
        .collect();
    if patch.starts_with(HEADER) {
        starts.insert(0, 0);
    }
    let ends = starts.iter().skip(1).copied().chain([patch.len()]);
    starts.iter().zip(ends).map(|(start, end)| &patch[*start..end]).collect()
}

/// The hunks of one file's patch `section`, from its first `@@` line to the last line a hunk can hold.
fn hunks(section: &[u8]) -> String {
    let mut kept = Vec::new();
    let mut within = false;
    for line in section.split_inclusive(|byte| *byte == b'\n') {
        within |= line.starts_with(b"@@");
        if !within {
            continue;
        }
        // An empty context line, as Git writes one where the user's settings ask it to, is still one.
        if !matches!(line.first(), Some(b' ' | b'+' | b'-' | b'\\' | b'@' | b'\n')) {
            break;
        }
        kept.extend_from_slice(line);
    }
    String::from_utf8_lossy(&kept).into_owned()
}

/// `prefix` and `path` as Git writes them in the line that heads a file's patch with `core.quotePath` off: as they
/// are, unless the path holds a control character, a quote, or a backslash, and then quoted, with each of those
/// escaped as C escapes it.
fn quoted(prefix: &[u8], path: &[u8]) -> Vec<u8> {
    let plain = |byte: &u8| *byte >= 0x20 && *byte != b'"' && *byte != b'\\' && *byte != 0x7f;
    if path.iter().all(plain) {
        return [prefix, path].concat();
    }
    let mut quoted = vec![b'"'];
    quoted.extend_from_slice(prefix);
    for byte in path {
        match byte {
            0x07 => quoted.extend_from_slice(b"\\a"),
            0x08 => quoted.extend_from_slice(b"\\b"),
            b'\t' => quoted.extend_from_slice(b"\\t"),
            b'\n' => quoted.extend_from_slice(b"\\n"),
            0x0b => quoted.extend_from_slice(b"\\v"),
            0x0c => quoted.extend_from_slice(b"\\f"),
            b'\r' => quoted.extend_from_slice(b"\\r"),
            b'"' => quoted.extend_from_slice(b"\\\""),
            b'\\' => quoted.extend_from_slice(b"\\\\"),
            byte if plain(byte) => quoted.push(*byte),
            byte => quoted.extend_from_slice(format!("\\{byte:03o}").as_bytes()),
        }
    }
    quoted.push(b'"');
    quoted
}

/// Each file Git does not track at `paths`, from the top of the repository, held as `top`, as a file added, reading
/// no more of them than `left`, and whether that cut what was read. A file that is gone, or is no longer a file or a
/// link, is left out. It stops at the next file once `wanted` says the reading is no longer, as for a diff answered
/// or given up on, what it read by then being for no one.
fn read_untracked(top: &OwnedFd, paths: Vec<Vec<u8>>, left: usize, wanted: &dyn Fn() -> bool) -> (Vec<Named>, bool) {
    let mut allowance = Allowance(left);
    let mut long = false;
    let mut files = Vec::new();
    for path in paths {
        if !wanted() {
            break;
        }
        let untracked = |lines, contents| untracked_file(&path, lines, contents);
        if path.ends_with(b"/") {
            files.push(untracked(None, Contents::Repository));
            continue;
        }
        if long {
            files.push(untracked(None, Contents::Unread));
            continue;
        }
        let read = match read_at(top, &path, &mut allowance) {
            Ok(Some(held)) => Ok(held),
            Ok(None) => continue,
            Err(error) if gone(&error) => continue,
            Err(error) => Err(error),
        };
        let file = match read {
            Ok(Held::Text(text)) => {
                let (hunks, added) = added_hunks(&text);
                untracked(Some(Lines { added, removed: 0 }), Contents::Hunks(hunks))
            }
            Ok(Held::Binary) => untracked(None, Contents::Binary),
            Ok(Held::TooLarge) => untracked(None, Contents::TooLarge),
            Ok(Held::Over) => {
                long = true;
                untracked(None, Contents::Unread)
            }
            Err(_) => untracked(None, Contents::Unreadable),
        };
        files.push(file);
    }
    (files, long)
}

/// What a file Git does not track holds, as read.
enum Held {
    /// Its text; or a link's, where it points.
    Text(Vec<u8>),
    Binary,
    /// Longer than [`LONGEST_FILE`] as it was opened.
    TooLarge,
    /// Longer than is left of what the daemon reads of a diff.
    Over,
}

/// What is left of [`LONGEST`] for the daemon to read of the files Git does not track.
struct Allowance(usize);

impl Allowance {
    /// Whether `bytes` more may be read, which are then counted as read.
    fn spend(&mut self, bytes: usize) -> bool {
        let spent = bytes <= self.0;
        if spent {
            self.0 -= bytes;
        }
        spent
    }
}

/// What `file` holds, as long as it was when it was opened, if that is no longer than [`LONGEST_FILE`]: read only as
/// far as [`SNIFFED`] first, which tells if it is binary, and then, if not, the rest, each read only if `allowance`
/// holds it.
fn read_file(file: File, allowance: &mut Allowance) -> io::Result<Held> {
    let length = file.metadata()?.len();
    if length > LONGEST_FILE as u64 {
        return Ok(Held::TooLarge);
    }
    let length = length as usize;
    let sniffed = length.min(SNIFFED);
    if !allowance.spend(sniffed) {
        return Ok(Held::Over);
    }
    let mut text = Vec::with_capacity(sniffed);
    (&file).take(sniffed as u64).read_to_end(&mut text)?;
    if text.contains(&0) {
        return Ok(Held::Binary);
    }
    if !allowance.spend(length - sniffed) {
        return Ok(Held::Over);
    }
    text.reserve_exact(length - sniffed);
    (&file).take((length - sniffed) as u64).read_to_end(&mut text)?;
    Ok(Held::Text(text))
}

/// The hunk of a file added that holds `text`, as Git writes it, and how many lines it adds.
fn added_hunks(text: &[u8]) -> (String, u64) {
    if text.is_empty() {
        return (String::new(), 0);
    }
    let lines: Vec<&[u8]> = text.strip_suffix(b"\n").unwrap_or(text).split(|byte| *byte == b'\n').collect();
    let added = lines.len() as u64;
    let mut hunk = match added {
        1 => b"@@ -0,0 +1 @@\n".to_vec(),
        added => format!("@@ -0,0 +1,{added} @@\n").into_bytes(),
    };
    for line in lines {
        hunk.push(b'+');
        hunk.extend_from_slice(line);
        hunk.push(b'\n');
    }
    if !text.ends_with(b"\n") {
        hunk.extend_from_slice(b"\\ No newline at end of file\n");
    }
    (String::from_utf8_lossy(&hunk).into_owned(), added)
}

/// Whether `error` says a path is gone, or has a link or other than a folder in the place of a folder in it.
fn gone(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP))
}

/// What is at `path` below the folder `top`, reached through folders alone, never through a link, so that nothing
/// outside `top` is found, whatever is put in its place as it is looked for: a file as [`read_file`] reads it, or a
/// link as [`read_link`] does, each read only within `allowance`; or nothing for anything else, as a folder or a
/// device. Nothing on the way is waited on, should a pipe be put in a folder's place or the file's: Linux and macOS
/// each refuse a pipe opened as a folder before opening it, and the no-wait flag holds that whatever a system does.
fn read_at(top: &OwnedFd, path: &[u8], allowance: &mut Allowance) -> io::Result<Option<Held>> {
    let mut names: Vec<&[u8]> = path.split(|byte| *byte == b'/').collect();
    let last = names.pop().expect("a split has a part");
    let mut folder: Option<OwnedFd> = None;
    for name in names {
        let within = folder.as_ref().unwrap_or(top);
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        folder = Some(open_at(within, name, flags)?);
    }
    let within = folder.as_ref().unwrap_or(top);
    let name = CString::new(last).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: an all-zero `stat` is a valid one, which fstatat fills.
    let mut found: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: the folder is open, the name is a C string, and `found` is a `stat` fstatat may write.
    if unsafe { libc::fstatat(within.as_raw_fd(), name.as_ptr(), &mut found, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(io::Error::last_os_error());
    }
    match found.st_mode & libc::S_IFMT {
        libc::S_IFLNK => {
            let length = usize::try_from(found.st_size).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            read_link(within, &name, length, allowance).map(Some)
        }
        // Checked again once open, as another may be put at its path meanwhile.
        libc::S_IFREG => {
            let file = File::from(open_at(within, last, libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK)?);
            if file.metadata()?.is_file() { read_file(file, allowance).map(Some) } else { Ok(None) }
        }
        _ => Ok(None),
    }
}

/// Where the link `name` in the open folder `within` points, `length` bytes as it was found, read only if `allowance`
/// holds them. A link put in its place that points further is not read, as what it says was not counted.
fn read_link(within: &OwnedFd, name: &CStr, length: usize, allowance: &mut Allowance) -> io::Result<Held> {
    if !allowance.spend(length) {
        return Ok(Held::Over);
    }
    // One more than it is told of, so that a longer one shows by filling it.
    let mut to = vec![0u8; length + 1];
    // SAFETY: the folder is open, the name is a C string, and `to` has the room readlinkat is told of.
    let read = unsafe { libc::readlinkat(within.as_raw_fd(), name.as_ptr(), to.as_mut_ptr().cast(), to.len()) };
    let read = usize::try_from(read).map_err(|_| io::Error::last_os_error())?;
    if read > length {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    to.truncate(read);
    Ok(Held::Text(to))
}

/// `name` in the open folder `within`, opened with `flags`.
fn open_at(within: &OwnedFd, name: &[u8], flags: libc::c_int) -> io::Result<OwnedFd> {
    let name = CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: the folder is open and the name is a C string.
    let opened = unsafe { libc::openat(within.as_raw_fd(), name.as_ptr(), flags | libc::O_CLOEXEC) };
    if opened < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a descriptor no one else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(opened) })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::git::READS_AT_ONCE;
    use crate::git::tests::git as run_git;
    use crate::store::tests::TestDirectory;

    /// How a diff's `git` starts before the daemon holds the top of its repository.
    pub(in crate::git) fn comparing() -> Comparing {
        Comparing { deadline: Deadline::after(DIFF_LIMIT), within: None, binding: BINDING }
    }

    /// `named`, the files of a diff as they are read, as they are shown, with whether they were cut.
    fn shown((named, cut): (Vec<Named>, bool)) -> (Vec<FileDiff>, bool) {
        (named.into_iter().map(|named| named.file).collect(), cut)
    }

    /// A repository at `top`, whose one commit holds `README.md`.
    fn repository(top: &Path) {
        std::fs::create_dir_all(top).unwrap();
        run_git(top, &["init", "--quiet", "--initial-branch=main"]);
        std::fs::write(top.join("README.md"), "A project\n").unwrap();
        run_git(top, &["add", "."]);
        run_git(
            top,
            &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--quiet", "-m", "First"],
        );
    }

    /// Once the daemon holds the top of a repository inside another, at the same commit, each `git` of the diff reads
    /// the repository at the top it holds and looks for no other: with the inner one's own metadata moved away, the
    /// diff is refused, and never told from the repository around it.
    #[tokio::test]
    async fn a_diff_reads_only_the_repository_at_the_top_it_holds() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let outer = std::fs::canonicalize(&directory.0).unwrap().join("outer");
        repository(&outer);
        let inner = outer.join("inner");
        run_git(&outer, &["clone", "--quiet", outer.to_str().unwrap(), inner.to_str().unwrap()]);
        std::fs::write(inner.join("README.md"), "A project, changed within\n").unwrap();
        let git = Git::with_settings("/dev/null");

        let reader = Reader::new(&git, &inner, Deadline::after(DIFF_LIMIT)).await.unwrap();
        std::fs::rename(inner.join(".git"), directory.0.join("aside")).unwrap();
        let since = reader.since(None).await;

        let said = "Git cannot tell which commit to tell what changed from: not a git repository: '.git'";
        assert_eq!(since.err().as_deref(), Some(said));
    }

    /// A repository whose settings name another repository's folder as its work tree has no diff, whether or not the
    /// other shares the commit the thread started at: the diff is refused, saying why, and never told of the other.
    #[tokio::test]
    async fn a_repository_whose_work_tree_is_another_repositorys_folder_has_no_diff() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let base = std::fs::canonicalize(&directory.0).unwrap();
        let thread = base.join("thread");
        repository(&thread);
        let shared = run_git(&thread, &["rev-parse", "HEAD"]);
        let (sharing, apart) = (base.join("sharing"), base.join("apart"));
        run_git(&base, &["clone", "--quiet", thread.to_str().unwrap(), sharing.to_str().unwrap()]);
        repository(&apart);
        for other in [&sharing, &apart] {
            std::fs::write(other.join("README.md"), "Another repository's change\n").unwrap();
        }
        let git = Git::with_settings("/dev/null");

        let mut said = Vec::new();
        for (other, started_at) in [(&sharing, Some(shared.trim())), (&apart, None)] {
            run_git(&thread, &["config", "core.worktree", other.to_str().unwrap()]);
            said.push(git.diff(&thread, started_at).await.err());
        }

        for said in said {
            assert_eq!(said.as_deref(), Some(ELSEWHERE));
        }
    }

    /// A folder below the top, a linked worktree, whose Git directory is within the main repository's, and a
    /// repository whose `.git` is a link each have their diff, each repository named alike from the thread's folder
    /// and from its top.
    #[tokio::test]
    async fn a_folder_below_the_top_a_linked_worktree_and_a_git_that_is_a_link_have_their_diff() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let base = std::fs::canonicalize(&directory.0).unwrap();
        let (main, linked, linking) = (base.join("main"), base.join("linked"), base.join("linking"));
        repository(&main);
        std::fs::create_dir(main.join("below")).unwrap();
        run_git(&main, &["worktree", "add", "--quiet", "-b", "other", linked.to_str().unwrap()]);
        repository(&linking);
        std::fs::rename(linking.join(".git"), base.join("elsewhere.git")).unwrap();
        std::os::unix::fs::symlink(base.join("elsewhere.git"), linking.join(".git")).unwrap();
        for top in [&main, &linked, &linking] {
            std::fs::write(top.join("README.md"), "A project, changed\n").unwrap();
        }
        let git = Git::with_settings("/dev/null");

        for folder in [main.join("below"), linked, linking] {
            let diff = git.diff(&folder, None).await.unwrap_or_else(|error| panic!("{}: {error}", folder.display()));
            let changed: Vec<_> = diff.files.iter().map(|file| file.path.as_str()).collect();
            assert_eq!(changed, ["README.md"], "{}", folder.display());
        }
    }

    /// A diff whose time has run out before its next `git` begins, as between two of them or as it is given a place to
    /// run one only once its time is up, says so, and never that the daemon ended a `git` it did not start.
    #[tokio::test]
    async fn a_diff_whose_time_ran_out_before_a_git_began_says_so() {
        let directory = TestDirectory::new();
        let top = holding(&directory, 0);
        let git = Git::with_settings("/dev/null");
        let mut reader = Reader::new(&git, &top, Deadline::after(DIFF_LIMIT)).await.unwrap();

        reader.comparing.deadline = Deadline { at: Instant::now(), limit: DIFF_LIMIT };
        let since = reader.since(None).await;

        let said = "the 10 seconds a diff is given ran out before the daemon could run Git for it";
        assert_eq!(since.err().as_deref(), Some(said));
    }

    /// The folder Git lists the files it does not track in is the one the daemon reads them from, though another is
    /// put in its place as the daemon reads.
    #[tokio::test]
    async fn the_files_git_does_not_track_are_read_from_the_folder_git_listed_them_in() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let top = std::fs::canonicalize(&directory.0).unwrap().join("project");
        repository(&top);
        std::fs::write(top.join("new.txt"), "listed\n").unwrap();
        let git = Git::with_settings("/dev/null");

        let reader = Reader::new(&git, &top, Deadline::after(DIFF_LIMIT)).await.unwrap();
        std::fs::rename(&top, directory.0.join("aside")).unwrap();
        std::fs::create_dir(&top).unwrap();
        std::fs::write(top.join("another.txt"), "put in its place\n").unwrap();
        run_git(&top, &["init", "--quiet"]);
        let listed = reader.untracked().await.unwrap();
        let (files, _) = shown(read_untracked(&listed.top, listed.paths, LONGEST, &|| true));

        let read: Vec<_> = files.iter().map(|file| (file.path.as_str(), &file.contents)).collect();
        assert_eq!(read, [("new.txt", &Contents::Hunks("@@ -0,0 +1 @@\n+listed\n".to_owned()))]);
    }

    /// A diff with no files Git does not track to read waits for no place to read them, while every place is held.
    #[tokio::test]
    async fn a_diff_with_no_files_git_does_not_track_waits_for_no_place_to_read_them() {
        let directory = TestDirectory::new();
        repository(&directory.0);
        std::fs::write(directory.0.join("README.md"), "A project, changed\n").unwrap();
        let git = Git::with_settings("/dev/null");
        let _held = Arc::clone(&git.reading_files).acquire_many_owned(READS_AT_ONCE as u32).await.unwrap();

        let diff = tokio::time::timeout(Duration::from_secs(5), git.diff(&directory.0, None)).await;

        let diff = diff.expect("the diff waited").unwrap();
        let changed: Vec<_> = diff.files.iter().map(|file| (file.path.as_str(), file.change)).collect();
        assert_eq!(changed, [("README.md", Change::Modified)]);
    }

    /// A diff that waits for a place to read the files Git does not track holds no place to run Git meanwhile, which
    /// reads of where a folder stands wait for. With one place left, a read of where the folder stands begun while the
    /// diff's `git` runs, as the test knows by answering the attributes it reads from a pipe, ends while the diff waits,
    /// and only then is the diff given a place to read the files: it reads them, within its limit. Were the place held
    /// as it waited, the read would wait for the diff's limit, and the diff would show the files unread.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_diff_waiting_to_read_files_holds_no_place_to_run_git() {
        use std::os::unix::fs::OpenOptionsExt;
        let directory = TestDirectory::new();
        repository(&directory.0);
        std::fs::write(directory.0.join("README.md"), "A project, changed\n").unwrap();
        std::fs::write(directory.0.join("new.txt"), "new\n").unwrap();
        let attributes = CString::new(directory.0.join(".gitattributes").as_os_str().as_bytes()).unwrap();
        // SAFETY: the path is a C string.
        assert_eq!(unsafe { libc::mkfifo(attributes.as_ptr(), 0o600) }, 0);
        let git = Arc::new(Git::with_settings("/dev/null"));
        let files = Arc::clone(&git.reading_files).acquire_many_owned(READS_AT_ONCE as u32).await.unwrap();
        let _all_but_one = Arc::clone(&git.reading).acquire_many_owned(READS_AT_ONCE as u32 - 1).await.unwrap();
        let (comparing, compared) = tokio::sync::oneshot::channel();
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // Answers each opening of the pipe with nothing, the first telling the test a `git` of the diff is running.
        let answering = std::thread::spawn({
            let (pipe, done) = (directory.0.join(".gitattributes"), Arc::clone(&done));
            move || {
                let mut comparing = Some(comparing);
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    match std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(&pipe) {
                        Ok(_) => drop(comparing.take().map(|comparing| comparing.send(()))),
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            }
        });

        let diff = tokio::spawn({
            let (git, folder) = (Arc::clone(&git), directory.0.clone());
            async move { git.diff(&folder, None).await }
        });
        compared.await.expect("Git never read the attributes");
        git.head(&directory.0).await.expect("the folder stands on a branch");
        let waited = !diff.is_finished();
        drop(files);
        let diff = diff.await.unwrap();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        answering.join().unwrap();

        assert!(waited, "the diff ended before the read of where the folder stands");
        let diff = diff.unwrap();
        let files: Vec<_> = diff.files.iter().map(|file| (file.path.as_str(), &file.contents)).collect();
        let added = Contents::Hunks("@@ -0,0 +1 @@\n+new\n".to_owned());
        let changed = Contents::Hunks("@@ -1 +1 @@\n-A project\n+A project, changed\n".to_owned());
        assert_eq!(files, [("README.md", &changed), ("new.txt", &added)]);
        assert_eq!(diff.cut, []);
    }

    /// A diff that waits for a place to run Git waits only within its limit, and is refused at it, saying the daemon
    /// was busy running Git for other reads, not that it ended Git, which it never started.
    #[tokio::test]
    async fn a_diff_with_no_place_to_run_git_by_its_limit_is_refused_saying_why() {
        let directory = TestDirectory::new();
        repository(&directory.0);
        let git = Git::with_settings("/dev/null");
        let _all = Arc::clone(&git.reading).acquire_many_owned(READS_AT_ONCE as u32).await.unwrap();

        let diff =
            tokio::time::timeout(Duration::from_secs(5), git.diff_within(&directory.0, None, Duration::from_secs(2)));
        let refused = diff.await.expect("the diff waited past its limit");

        let said = "the daemon was busy running Git for other reads for all of the 2 seconds a diff is given, so it did \
                    not begin this one";
        assert_eq!(refused.err().as_deref(), Some(said));
    }

    /// A diff that waits past its limit for a place to read the files Git does not track still shows what Git told
    /// of the files Git tracks, the others unread, and says so.
    #[tokio::test]
    async fn a_diff_with_no_place_to_read_files_by_its_limit_shows_what_git_told() {
        let directory = TestDirectory::new();
        repository(&directory.0);
        std::fs::write(directory.0.join("README.md"), "A project, changed\n").unwrap();
        std::fs::write(directory.0.join("new.txt"), "new\n").unwrap();
        let git = Git::with_settings("/dev/null");
        let _files = Arc::clone(&git.reading_files).acquire_many_owned(READS_AT_ONCE as u32).await.unwrap();

        let diff = git.diff_within(&directory.0, None, Duration::from_secs(5)).await.unwrap();

        let files: Vec<_> = diff.files.iter().map(|file| (file.path.as_str(), file.change, &file.contents)).collect();
        let changed = Contents::Hunks("@@ -1 +1 @@\n-A project\n+A project, changed\n".to_owned());
        assert_eq!(
            files,
            [("README.md", Change::Modified, &changed), ("new.txt", Change::Untracked, &Contents::Unread)]
        );
        assert_eq!(diff.cut, [Cut::Late { seconds: 5 }]);
    }

    /// A reading of the files Git does not track that cannot start, or that ends without an answer, as by a panic,
    /// leaves each unread, and says it failed, rather than that each was read and could not be.
    #[tokio::test]
    async fn a_reading_that_fails_leaves_each_file_unread_and_says_so() {
        let paths = vec![b"new.txt".to_vec(), b"within/".to_vec()];
        let added = |path: &str, contents| FileDiff {
            path: path.into(),
            from: None,
            change: Change::Untracked,
            lines: None,
            contents,
        };
        let unread = [added("new.txt", Contents::Unread), added("within/", Contents::Repository)];
        let deadline = Deadline::after(Duration::from_secs(10));
        let place = Arc::new(tokio::sync::Semaphore::new(1)).acquire_owned().await.unwrap();
        // Unwound without the panic hook, which would print it among the tests' output.
        let panicked = detached(place, |_| std::panic::resume_unwind(Box::new(())));
        let not_started = Err(io::Error::from(io::ErrorKind::WouldBlock));

        for reading in [panicked, not_started] {
            let (files, reached) = read_out(&paths, reading, deadline).await;
            let files: Vec<FileDiff> = files.into_iter().map(|named| named.file).collect();
            assert_eq!(files, unread);
            assert!(reached == Reached::Failed);
        }
    }

    /// A repository at `top` whose one commit holds `README.md`, which is changed since, and whose settings name a filter
    /// for every file, `mark`, whose command would make the file `mark` beside it.
    fn marked(top: &Path) -> PathBuf {
        repository(top);
        let mark = top.parent().unwrap().join("mark");
        run_git(top, &["config", "filter.mark.clean", &format!("touch '{}'; cat", mark.display())]);
        std::fs::write(top.join(".gitattributes"), "* filter=mark\n").unwrap();
        std::fs::write(top.join("README.md"), "A project, changed\n").unwrap();
        mark
    }

    /// A filter the settings name that the listing of filters did not see, and so gives a command, is never run: Git
    /// compares the file as it is on the disk.
    #[tokio::test]
    async fn a_filter_the_listing_did_not_see_never_runs() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let top = std::fs::canonicalize(&directory.0).unwrap().join("project");
        let mark = marked(&top);
        let git = Git::with_settings("/dev/null");

        let reader = Reader::new(&git, &top, Deadline::after(DIFF_LIMIT)).await.unwrap();
        let (commit, _) = reader.since(None).await.unwrap();
        let compared = reader.compared(&commit, &BTreeSet::new()).await.unwrap();

        let (files, _) = shown(tracked_files(&compared.stdout, compared.cut));
        let changed: Vec<_> = files.iter().map(|file| (file.path.as_str(), &file.contents)).collect();
        let hunks = Contents::Hunks("@@ -1 +1 @@\n-A project\n+A project, changed\n".to_owned());
        assert_eq!(changed, [("README.md", &hunks)]);
        assert!(!mark.exists(), "the filter ran");
    }

    /// A repository in a folder of the test's own whose one commit holds `README.md` and `files` more files, and the
    /// folder, which is the repository's top.
    fn holding(directory: &TestDirectory, files: usize) -> PathBuf {
        std::fs::create_dir_all(&directory.0).unwrap();
        let top = std::fs::canonicalize(&directory.0).unwrap().join("project");
        std::fs::create_dir_all(top.join("many")).unwrap();
        for file in 0..files {
            std::fs::write(top.join(format!("many/{file}")), format!("{file}\n")).unwrap();
        }
        repository(&top);
        top
    }

    /// Git compares with a thread for each part of a large index, and reads the index with threads where it is written
    /// so that it can be and the settings ask: neither, since Git can start no thread, keeps it from telling what
    /// changed.
    #[tokio::test]
    async fn a_diff_is_told_though_git_would_compare_or_read_the_index_with_threads() {
        let large = TestDirectory::new();
        let large = (holding(&large, 2000), large);
        let threaded = TestDirectory::new();
        let threaded = (holding(&threaded, 0), threaded);
        run_git(&threaded.0, &["config", "index.threads", "4"]);
        run_git(&threaded.0, &["-c", "index.recordEndOfIndexEntries=true", "update-index", "--force-write-index"]);
        let git = Git::with_settings("/dev/null");

        for (top, _) in [large, threaded] {
            std::fs::write(top.join("README.md"), "A project, changed\n").unwrap();
            let diff = git.diff(&top, None).await.unwrap();
            let changed: Vec<&str> = diff.files.iter().map(|file| file.path.as_str()).collect();
            assert_eq!(changed, ["README.md"], "in {}", top.display());
        }
    }

    /// A repository whose settings say its files' names are told apart by case alone, as on a filesystem that does
    /// not, has Git on Linux list the files it does not track, past a few thousand in the index, with threads no setting
    /// turns off: the diff is refused, saying why, and never shown without them.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_diff_git_needs_a_thread_for_is_refused_saying_why() {
        let directory = TestDirectory::new();
        let top = holding(&directory, 4100);
        run_git(&top, &["config", "core.ignorecase", "true"]);
        std::fs::write(top.join("new.txt"), "new\n").unwrap();
        let git = Git::with_settings("/dev/null");

        let reason = git.diff(&top, None).await.unwrap_err();

        let said = "the daemon lets Git start no thread and no program while it compares, and this repository's \
                    settings make Git need one to list the files it does not track: unable to create lazy_dir thread: \
                    Resource temporarily unavailable";
        assert_eq!(reason, said);
    }

    /// The limit on processes is set in each `git`'s own process alone: the daemon's is as it was.
    #[tokio::test]
    async fn a_diff_leaves_the_daemons_own_limit_on_processes_as_it_was() {
        let limit = || {
            let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            // SAFETY: getrlimit writes the limit where it is given.
            assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NPROC, &mut limit) }, 0);
            (limit.rlim_cur, limit.rlim_max)
        };
        let directory = TestDirectory::new();
        let top = holding(&directory, 0);
        let before = limit();

        Git::with_settings("/dev/null").diff(&top, None).await.unwrap();

        assert_eq!(limit(), before);
        assert_ne!(before, (0, 0));
    }

    /// No `git` of a diff runs where the system says the limit on processes does not bind it, though a try to start a
    /// process is refused, as by a control group at its own limit, nor where the daemon believes it binds and the try
    /// is not refused; where it believes it binds and the try is refused, Git runs. A refusal says why in the daemon's
    /// own words. Nothing this test can run as is exempt or unbound, so both are stood in for.
    #[tokio::test]
    async fn git_runs_only_where_the_system_says_the_limit_binds_and_a_try_to_start_is_refused() {
        let directory = TestDirectory::new();
        let top = holding(&directory, 0);
        let git = Git::with_settings("/dev/null");
        let reader = |exempt, tries| Reader::bound(&git, &top, Deadline::after(DIFF_LIMIT), Binding { exempt, tries });
        let refused = || Ok(Tried::Refused);

        let exempt = reader(|| true, refused).await;
        let bound = reader(|| false, refused).await;
        let unbound = reader(|| false, || Ok(Tried::Started)).await;

        assert_eq!(exempt.err().as_deref(), Some(UNBOUND_SAID));
        assert!(bound.is_ok(), "{:?}", bound.err());
        assert_eq!(unbound.err().as_deref(), Some(UNBOUND_SAID));
    }

    /// A `git` of a diff starts unable to gain rights as it starts a program, as is every program it could start, which
    /// inherits that; on Linux, which can say so. A program that reads its own status stands in for Git, which can
    /// start none to read it. Where the test itself runs unable to gain rights, that tells nothing, and it says so.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_diffs_git_starts_unable_to_gain_rights() {
        let none: libc::c_ulong = 0;
        // SAFETY: prctl only reads a flag of this process's own, given each argument as wide as the call takes it.
        if unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, none, none, none, none) } == 1 {
            eprintln!("not told: this test runs unable to gain rights already, so what it starts would be too");
            return;
        }
        let binding = Binding { exempt: || false, tries: || Ok(Tried::Refused) };
        let comparing = Comparing { binding, ..comparing() };
        let mut reading = std::process::Command::new("cat");
        reading.arg("/proc/self/status");
        // SAFETY: the set-up is as for a `git` of a diff.
        unsafe { std::os::unix::process::CommandExt::pre_exec(&mut reading, move || comparing.set_up()) };

        let status = String::from_utf8(reading.output().unwrap().stdout).unwrap();

        assert!(status.lines().any(|line| line.split_whitespace().eq(["NoNewPrivs:", "1"])), "{status}");
    }

    /// A top is held only as a folder: a link put at its path is not followed, and a pipe is not waited on.
    #[test]
    fn a_top_is_held_only_as_a_folder_and_never_through_a_link_or_waited_on() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(directory.0.join("folder")).unwrap();
        std::os::unix::fs::symlink(directory.0.join("folder"), directory.0.join("link")).unwrap();
        let pipe = CString::new(directory.0.join("pipe").as_os_str().as_bytes()).unwrap();
        // SAFETY: the path is a C string.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);

        let held = |name: &str| hold(&directory.0.join(name)).map(drop).map_err(|error| error.raw_os_error());

        assert_eq!(held("folder"), Ok(()));
        // Linux says a link is not a folder, as the system checks that first; macOS that it is a link.
        assert!(matches!(held("link"), Err(Some(libc::ENOTDIR | libc::ELOOP))), "{:?}", held("link"));
        assert_eq!(held("pipe"), Err(Some(libc::ENOTDIR)));
    }

    /// A reading of the files Git does not track that is no longer awaited, as one whose diff a newer request ended,
    /// stops at the next file: given up on once it has begun the first, it reads none after that.
    #[tokio::test]
    async fn a_reading_no_longer_awaited_stops_at_the_next_file() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        for name in ["a", "b", "c"] {
            std::fs::write(directory.0.join(name), "text\n").unwrap();
        }
        let top = hold(&directory.0).unwrap();
        let place = Arc::new(tokio::sync::Semaphore::new(1)).acquire_owned().await.unwrap();
        let (begun, beginning) = std::sync::mpsc::channel();
        let (given_up, giving_up) = std::sync::mpsc::channel::<()>();
        let (read, reading) = std::sync::mpsc::channel();

        let answer = detached(place, move |wanted| {
            let asked = std::cell::Cell::new(0);
            let paths = ["a", "b", "c"].map(|name| name.as_bytes().to_vec()).to_vec();
            let (files, _) = read_untracked(&top, paths, LONGEST, &|| {
                asked.set(asked.get() + 1);
                // Before the second file, once the test has given up; and asked before the test is told the first
                // has begun, so that it is still awaited then.
                if asked.get() == 2 {
                    giving_up.recv().unwrap();
                }
                let awaited = wanted();
                if asked.get() == 1 {
                    begun.send(()).unwrap();
                }
                awaited
            });
            read.send(files.len()).unwrap();
        });
        beginning.recv().unwrap();
        drop(answer);
        given_up.send(()).unwrap();

        assert_eq!(reading.recv_timeout(Duration::from_secs(5)), Ok(1));
    }

    /// A file below a pipe put in a folder's place is left out at once, never waited on.
    #[test]
    fn a_file_below_a_pipe_in_a_folders_place_is_left_out_unwaited() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let pipe = CString::new(directory.0.join("folder").as_os_str().as_bytes()).unwrap();
        // SAFETY: the path is a C string.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        let top = hold(&directory.0).unwrap();
        let (read, reading) = std::sync::mpsc::channel();

        std::thread::spawn(move || {
            read.send(read_untracked(&top, vec![b"folder/file".to_vec()], LONGEST, &|| true).0.len())
        });

        assert_eq!(reading.recv_timeout(Duration::from_secs(5)), Ok(0));
    }

    /// Each read is counted before it is made, so one past what is left is never made: told of a link longer than is
    /// left, or of a file whose first part is, the daemon has no answer of the system's to read it, as it has none for
    /// a link that is not one or a file opened only to write, and says only that it is past what is left.
    #[test]
    fn a_read_past_what_is_left_is_never_made() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        std::fs::write(directory.0.join("not a link"), "text\n").unwrap();
        let top = hold(&directory.0).unwrap();
        let unreadable = std::fs::OpenOptions::new().write(true).open(directory.0.join("not a link")).unwrap();

        let link = read_link(&top, c"not a link", 10, &mut Allowance(9));
        let file = read_file(unreadable, &mut Allowance(4));

        assert!(matches!(link, Ok(Held::Over)), "the link was read: {:?}", link.err());
        assert!(matches!(file, Ok(Held::Over)), "the file was read: {:?}", file.err());
    }

    /// A link shows where it points only within what is left of what is read: with less left than how far it points,
    /// it is not shown and the reading stops there; with as much, it shows as Git shows a link added.
    #[test]
    fn a_link_shows_where_it_points_only_within_what_is_left() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let target = "somewhere/else.txt";
        std::os::unix::fs::symlink(target, directory.0.join("link")).unwrap();
        let top = hold(&directory.0).unwrap();
        let read = |left| shown(read_untracked(&top, vec![b"link".to_vec()], left, &|| true));

        let (short, long) = read(target.len() - 1);
        assert!(long);
        assert_eq!(short[0].contents, Contents::Unread);
        let (whole, long) = read(target.len());
        assert!(!long);
        let shown = format!("@@ -0,0 +1 @@\n+{target}\n\\ No newline at end of file\n");
        assert_eq!(whole[0].contents, Contents::Hunks(shown));
    }

    /// What Git printed for a file that became a link, whose patch it writes in two, and another file changed.
    const PRINTED: &[u8] = b":100644 100644 df967b9 0000000 M\0m.txt\0:100644 120000 587be6b 0000000 T\0t.txt\0\
        1\t1\tm.txt\0\
        1\t1\tt.txt\0\0\
        diff --git a/m.txt b/m.txt\nindex df967b9..870f6c7 100644\n--- a/m.txt\n+++ b/m.txt\n@@ -1 +1 @@\n-base\n+mine\n\
        diff --git a/t.txt b/t.txt\ndeleted file mode 100644\nindex 587be6b..0000000\n--- a/t.txt\n+++ /dev/null\n\
        @@ -1 +0,0 @@\n-x\n\
        diff --git a/t.txt b/t.txt\nnew file mode 120000\nindex 0000000..1de5659\n--- /dev/null\n+++ b/t.txt\n\
        @@ -0,0 +1 @@\n+target\n\\ No newline at end of file\n";

    /// A reading that does not end, as one of a filesystem that does not answer, holds its place until it ends, and
    /// holds neither a runtime that is shutting down, as the daemon's does as it stops, nor any of its threads.
    #[test]
    fn a_reading_that_does_not_end_holds_its_place_and_not_a_runtime_that_stops() {
        let (release, released) = std::sync::mpsc::channel::<()>();
        let places = Arc::new(tokio::sync::Semaphore::new(1));
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let held = runtime.block_on(async {
            let place = Arc::clone(&places).acquire_owned().await.unwrap();
            let _answer = detached(place, move |_| released.recv()).unwrap();
            let another = Arc::clone(&places).acquire_owned();
            tokio::time::timeout(Duration::from_millis(100), another).await.is_err()
        });
        let (stopped, stopping) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(runtime);
            stopped.send(()).unwrap();
        });
        let stopped_at_once = stopping.recv_timeout(Duration::from_secs(2)).is_ok();
        release.send(()).unwrap();
        let given_back = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            places.available_permits() == 1
        });

        assert!(held, "another took the place of a reading that had not ended");
        assert!(stopped_at_once, "the runtime waited, as it stopped, for a reading that had not ended");
        assert!(given_back, "the place was not given back once the reading ended");
    }

    #[test]
    fn a_file_that_became_another_kind_shows_both_halves_of_its_patch() {
        let (files, every_file) = shown(tracked_files(PRINTED, false));

        assert!(every_file);
        assert_eq!(files[0].contents, Contents::Hunks("@@ -1 +1 @@\n-base\n+mine\n".to_owned()));
        let both = "@@ -1 +0,0 @@\n-x\n@@ -0,0 +1 @@\n+target\n\\ No newline at end of file\n";
        assert_eq!((files[1].change, &files[1].contents), (Change::TypeChanged, &Contents::Hunks(both.to_owned())));
    }

    /// Files, each with its change, as the message would write them, but for the commas between them.
    fn each_written(files: &[FileDiff]) -> usize {
        files.iter().map(nullcode_protocol::written).sum()
    }

    /// `count` files named `named` with a number after it, each changed by `each` quotes.
    fn of_quotes(count: usize, named: &str, each: usize) -> Vec<FileDiff> {
        let file = |number| FileDiff {
            path: format!("{named}{number}"),
            from: None,
            change: Change::Modified,
            lines: None,
            contents: Contents::Hunks("\"".repeat(each)),
        };
        (0..count).map(file).collect()
    }

    /// What the daemon sends of the changes is bounded as the message writes them, where a quote takes two bytes:
    /// sixteen files of 240 KiB of quotes each, within every bound as text, are each too large to show as written; and
    /// of twenty of 120 KiB each, those past where what is written of them would pass the bound of all of them are
    /// unread, and every file is listed.
    #[test]
    fn the_changes_sent_are_bounded_as_the_message_writes_them() {
        let large = sent(of_quotes(16, "quotes/", 240 * 1024));
        let many = sent(of_quotes(20, "quotes/", 120 * 1024));

        assert!(large.files.iter().all(|file| file.contents == Contents::TooLarge));
        let shown = many.files.iter().filter(|file| matches!(file.contents, Contents::Hunks(_))).count();
        assert!(many.unread && !many.unlisted && many.files.len() == 20);
        assert!(each_written(&many.files) + many.files.len() <= LONGEST, "{} written", each_written(&many.files));
        assert_eq!(shown, LONGEST / (240 * 1024));
    }

    /// Names are bounded with the changes, as the message writes them, where a control character takes six bytes:
    /// files named in thousands of them each, each changing a line, pass the bound by their names alone, and those
    /// past it are left out of the list, which says so.
    #[test]
    fn the_names_sent_are_bounded_with_the_changes_as_the_message_writes_them() {
        let named = "\u{1}".repeat(4000);
        let files = sent(of_quotes(1000, &named, 1));

        assert!(files.unlisted && !files.files.is_empty() && files.files.len() < 1000, "{} listed", files.files.len());
        assert!(each_written(&files.files) + files.files.len() <= LONGEST, "{} written", each_written(&files.files));
    }

    /// Git ended within its patches has every file listed, those it finished shown, and the rest unread; ended
    /// within its list, it has only the files it named whole, none shown, and says not every file is listed.
    #[test]
    fn a_diff_git_was_ended_in_shows_only_what_git_finished() {
        let within_patch = PRINTED.len() - 10;
        let (files, every_file) = shown(tracked_files(&PRINTED[..within_patch], true));
        assert!(every_file);
        let contents: Vec<_> = files.iter().map(|file| matches!(file.contents, Contents::Hunks(_))).collect();
        assert_eq!(contents, [true, false]);
        assert_eq!(files[1].contents, Contents::Unread);

        let within_list = PRINTED.iter().position(|byte| *byte == b'T').unwrap();
        let (files, every_file) = shown(tracked_files(&PRINTED[..within_list], true));
        assert!(!every_file);
        let listed: Vec<_> = files.iter().map(|file| (file.path.as_str(), &file.contents, file.lines)).collect();
        assert_eq!(listed, [("m.txt", &Contents::Unread, None)]);
    }

    /// Git ended within the line that heads the second half of the patch of a file that became another kind has the
    /// file unread, not shown by its first half as though whole.
    #[test]
    fn a_file_whose_second_half_git_was_ended_in_the_head_of_is_unread() {
        let second = PRINTED.windows(10).rposition(|window| window == b"diff --git").unwrap();

        for within in [second + 4, second + 15] {
            let (files, _) = shown(tracked_files(&PRINTED[..within], true));
            assert!(matches!(files[0].contents, Contents::Hunks(_)));
            assert_eq!(files[1].contents, Contents::Unread, "ended at {within}");
        }
    }

    /// A name is written as Git writes it at the head of a patch with `core.quotePath` off, so that it is found there.
    #[test]
    fn a_name_is_quoted_as_git_quotes_it() {
        assert_eq!(quoted(b"a/", b"plain name.txt"), b"a/plain name.txt");
        assert_eq!(quoted(b"a/", "caf\u{e9}".as_bytes()), "a/caf\u{e9}".as_bytes());
        assert_eq!(quoted(b"b/", b"we\"ird\tna\\me\x01\x7f"), b"\"b/we\\\"ird\\tna\\\\me\\001\\177\"");
    }

    /// Each filter the settings name loses its commands and is required no more, whatever its name holds.
    #[test]
    fn every_filter_named_is_given_no_command() {
        let names = b"filter.lfs.clean\0filter.lfs.smudge\0filter.a.b=c.process\0filter.lfs.required\0";

        let unset: Vec<(String, &str)> = unset_filters(&filter_names(names))
            .into_iter()
            .map(|(key, value)| (String::from_utf8(key).unwrap(), value))
            .collect();

        let expected: Vec<(String, &str)> = ["a.b=c", "lfs"]
            .into_iter()
            .flat_map(|name| {
                [("clean", ""), ("smudge", ""), ("process", ""), ("required", "false")]
                    .map(|(key, value)| (format!("filter.{name}.{key}"), value))
            })
            .collect();
        assert_eq!(unset, expected);
    }
}
