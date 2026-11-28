//! What has changed in a thread's folder: what differs in its repository now from the commit the folder was at when
//! the thread started, as the user's own `git` says, read when the user asks and never kept.
//!
//! It is read as where a folder stands is, running nothing the user or the repository set up, writing nothing, and
//! reaching no remote, and besides:
//!
//! - No program turns a file into text, no program of the user's shows the diff, and no file orders it.
//! - Every path is from the top of the repository, with the prefixes Git gives by default, and in the bytes Git has
//!   for it, whatever the user's settings for diffs.
//! - A submodule is told by the commit it is at, so that nothing is run in it; what changed in its own files is not.
//! - All but finding the top of the repository is read in the top, by its path, as Git named it.
//! - Of the files Git does not track, Git only lists those it does not ignore. The daemon reads each itself, by its
//!   path below the top, and only if it is a file: a link is shown by where it points, as Git shows one, and a
//!   repository within, which Git names as a folder, is not read.
//! - It is bounded, in time, in what is read, and in what is sent. Git is ended once it has printed [`LONGEST`] or
//!   [`DIFF_LIMIT`] has passed. Of the files Git does not track, the daemon lists no more than [`MOST_UNTRACKED`] and
//!   reads no more than is left of [`LONGEST`], as [`read_file`] reads them: no more of one than [`LONGEST_FILE`], and of a binary one no more than tells it is. Of what it sends, as the message
//!   writes it, no change of one file is longer than [`LONGEST_FILE`], and the files, their names and changes, all
//!   together no longer than [`LONGEST`], as [`sent`] holds them: the rest of the message is its commit and what cut
//!   it, a few hundred bytes.

use super::{Git, PRINTED, Purpose, refused};
use crate::child::group::Written;
use nullcode_protocol::{Change, Contents, Cut, Diff, FileDiff, Lines, Since};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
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
pub(super) const DIFF_LIMIT: Duration = Duration::from_secs(10);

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

impl Git {
    /// What differs in the repository `folder` is in from the commit `started_at`, if the thread has one, or else
    /// from the commit the folder is at now: what is committed since, what is changed and not committed, and the
    /// files Git does not track and does not ignore. The error says, for the user, why that cannot be told, in Git's
    /// own words where Git refused.
    pub(crate) async fn diff(&self, folder: &Path, started_at: Option<&str>) -> Result<Diff, String> {
        let limit = self.diff_limit;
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
        let (untracked, long) = untracked_files(top, paths, left, deadline).await?;
        let Sent { files, unread, unlisted } = sent(one_per_path(files, untracked));
        let mut cut = Vec::new();
        if tracked.cut || long || unread || unlisted {
            cut.push(Cut::Long { bytes: LONGEST as u64, every_file: every_file && !unlisted });
        }
        if more {
            cut.push(Cut::Untracked { listed });
        }
        Ok(Diff { since, files, cut })
    }
}

/// The files Git does not track at `paths`, below the top of their repository, `top`, as [`read_untracked`] reads them with no more than `left` of them, and whether that cut what was read. The error says, for the user, that
/// they could not be read by `deadline`, as on a filesystem that does not answer.
async fn untracked_files(
    top: PathBuf,
    paths: Vec<Vec<u8>>,
    left: usize,
    deadline: Deadline,
) -> Result<(Vec<Named>, bool), String> {
    if left == 0 {
        return Ok((each(&paths, Contents::Unread), !paths.is_empty()));
    }
    let reading = tokio::task::spawn_blocking(move || read_untracked(&top, paths, left));
    match tokio::time::timeout_at(deadline.at, reading).await {
        Ok(Ok(read)) => Ok(read),
        Ok(Err(failed)) => std::panic::resume_unwind(failed.into_panic()),
        Err(_) => Err(format!(
            "the daemon could not read the files Git does not track within the {} seconds a diff is given",
            deadline.limit.as_secs()
        )),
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

/// What reads one diff, in the top of a repository, by its path, with every `git` it runs ended at `deadline`.
struct Reader<'a> {
    git: &'a Git,
    top: PathBuf,
    deadline: Deadline,
}

/// The files Git does not track and does not ignore, as Git listed them.
struct Listed {
    /// The top of their repository, as Git named it.
    top: PathBuf,
    /// Their paths from the top.
    paths: Vec<Vec<u8>>,
    /// Whether Git listed more than those.
    more: bool,
}

impl<'a> Reader<'a> {
    /// What reads a diff of the repository `folder` is in, in its top, which it finds.
    async fn new(git: &'a Git, folder: &Path, deadline: Deadline) -> Result<Self, String> {
        let found = git.output(folder, Purpose::Compare(deadline), PRINTED, ["rev-parse", "--show-toplevel"]).await?;
        if found.status.code() != Some(0) || found.cut {
            return Err(refused(&said(&found), "Git finds no repository for the thread's folder"));
        }
        let top = found.stdout.strip_suffix(b"\n").unwrap_or(&found.stdout);
        Ok(Self { git, top: PathBuf::from(OsStr::from_bytes(top)), deadline })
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

    /// What Git prints of what differs from `commit` in the files it tracks, as [`diff_args`] has it.
    async fn tracked(&self, commit: &str) -> Result<Written, String> {
        let tracked = self.read(&diff_args(commit), LONGEST).await?;
        if tracked.status.code() != Some(0) && !tracked.cut {
            let said = said(&tracked);
            // Git's words alone do not tell a missing object a clone was promised from one that is lost.
            let partial = self.is_partial().await;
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
        Ok(Listed { top: self.top, paths, more })
    }

    /// Runs `git` with `args` in the top, to read, keeping no more than `printed` of what it prints.
    async fn read(&self, args: &[&str], printed: usize) -> Result<Written, String> {
        self.git.output(&self.top, Purpose::Compare(self.deadline), printed, args).await
    }
}

/// Why a `git` of a diff that failed with `stderr` could not do what it was run to, `doing`, for the user, as
/// [`refused`] says it.
fn cannot(stderr: &str, doing: &str) -> String {
    refused(stderr, &format!("Git cannot {doing}"))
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

/// Each file Git does not track at `paths`, from the top of the repository, `top`, as a file added, reading no more of
/// them than `left`, and whether that cut what was read. A file that is gone, or is no longer a file or a link, is left
/// out.
fn read_untracked(top: &Path, paths: Vec<Vec<u8>>, left: usize) -> (Vec<Named>, bool) {
    let mut allowance = Allowance(left);
    let mut long = false;
    let mut files = Vec::new();
    for path in paths {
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

/// Whether `error` says a path is gone, or has other than a folder in the place of a folder in it.
fn gone(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
}

/// What is at `path` below the folder `top`: a file as [`read_file`] reads it, or a link by where it points, as Git
/// shows one, each read only within `allowance`; or nothing for anything else, as a folder or a device.
fn read_at(top: &Path, path: &[u8], allowance: &mut Allowance) -> io::Result<Option<Held>> {
    let at = top.join(OsStr::from_bytes(path));
    let found = std::fs::symlink_metadata(&at)?;
    if found.is_symlink() {
        let to = std::fs::read_link(&at)?.into_os_string().into_vec();
        return Ok(Some(if allowance.spend(to.len()) { Held::Text(to) } else { Held::Over }));
    }
    if !found.is_file() {
        return Ok(None);
    }
    // Not waited on, should a pipe be put at its path meanwhile, and checked again once open.
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&at)?;
    if file.metadata()?.is_file() { read_file(file, allowance).map(Some) } else { Ok(None) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::READS_AT_ONCE;
    use crate::git::tests::{HUNG, git as run_git};
    use crate::store::tests::TestDirectory;

    /// A `git` for a test of what a diff tells rather than of its limit, which no slow machine reaches.
    fn patient() -> Git {
        Git::with_settings("/dev/null").with_limit(HUNG)
    }

    /// A reader of the repository `folder` is in, given as long as `git` gives a diff.
    async fn reader<'a>(git: &'a Git, folder: &Path) -> Result<Reader<'a>, String> {
        Reader::new(git, folder, Deadline::after(git.diff_limit)).await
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

    /// A diff whose time has run out before its next `git` begins, as between two of them or as it is given a place to
    /// run one only once its time is up, says so, and never that the daemon ended a `git` it did not start.
    #[tokio::test]
    async fn a_diff_whose_time_ran_out_before_a_git_began_says_so() {
        let directory = TestDirectory::new();
        let top = holding(&directory, 0);
        let git = patient();
        let mut reader = reader(&git, &top).await.unwrap();

        reader.deadline = Deadline { at: Instant::now(), limit: DIFF_LIMIT };
        let since = reader.since(None).await;

        let said = "the 10 seconds a diff is given ran out before the daemon could run Git for it";
        assert_eq!(since.err().as_deref(), Some(said));
    }

    /// A diff that waits for a place to run Git waits only within its limit, and is refused at it, saying the daemon
    /// was busy running Git for other reads, not that it ended Git, which it never started.
    #[tokio::test]
    async fn a_diff_with_no_place_to_run_git_by_its_limit_is_refused_saying_why() {
        let directory = TestDirectory::new();
        repository(&directory.0);
        let git = Git::with_settings("/dev/null").with_limit(Duration::from_secs(2));
        let _all = std::sync::Arc::clone(&git.reading).acquire_many_owned(READS_AT_ONCE as u32).await.unwrap();

        let diff = tokio::time::timeout(Duration::from_secs(5), git.diff(&directory.0, None));
        let refused = diff.await.expect("the diff waited past its limit");

        let said = "the daemon was busy running Git for other reads for all of the 2 seconds a diff is given, so it did \
                    not begin this one";
        assert_eq!(refused.err().as_deref(), Some(said));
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

    /// What Git printed for a file that became a link, whose patch it writes in two, and another file changed.
    const PRINTED: &[u8] = b":100644 100644 df967b9 0000000 M\0m.txt\0:100644 120000 587be6b 0000000 T\0t.txt\0\
        1\t1\tm.txt\0\
        1\t1\tt.txt\0\0\
        diff --git a/m.txt b/m.txt\nindex df967b9..870f6c7 100644\n--- a/m.txt\n+++ b/m.txt\n@@ -1 +1 @@\n-base\n+mine\n\
        diff --git a/t.txt b/t.txt\ndeleted file mode 100644\nindex 587be6b..0000000\n--- a/t.txt\n+++ /dev/null\n\
        @@ -1 +0,0 @@\n-x\n\
        diff --git a/t.txt b/t.txt\nnew file mode 120000\nindex 0000000..1de5659\n--- /dev/null\n+++ b/t.txt\n\
        @@ -0,0 +1 @@\n+target\n\\ No newline at end of file\n";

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
}
