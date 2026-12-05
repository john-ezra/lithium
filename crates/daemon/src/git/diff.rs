//! Read when the user asks and never kept. Runs nothing the user or the repository set up, writes nothing, and reaches
//! no remote. A submodule is told only by the commit it is at, so that nothing runs in it.

use super::{Git, PRINTED, Purpose, refused};
use crate::child::group::CapturedOutput;
use lithium_protocol::{Change, Contents, Cut, Diff, FileDiff, ItemId, Lines, Since};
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

/// Covers what Git prints of the files it tracks and what the daemon reads of those it does not, together, and caps
/// what is sent; a pull request's patch, which the same view shows, is read as far as this.
pub(crate) const LONGEST: usize = 4 * 1024 * 1024;

/// Caps both what is read of one file Git does not track and the change sent for any one file.
const LONGEST_FILE: usize = 256 * 1024;

const MOST_UNTRACKED: usize = 1000;

/// Room for [`MOST_UNTRACKED`] paths of a usual length.
const UNTRACKED_LISTED: usize = 256 * 1024;

/// Counted from when the diff has a place to run Git. Twice what one read of where a folder stands may take, for a read
/// that runs `git` several times and reads files besides.
pub(super) const DIFF_LIMIT: Duration = Duration::from_secs(10);

/// As much as Git looks at to tell whether a file is binary, by whether it holds a zero byte.
const SNIFFED: usize = 8000;

/// `limit` is what the user is told of; `at` may come sooner, from a limit that began earlier.
#[derive(Clone, Copy, Debug)]
pub(super) struct Deadline {
    pub(super) at: Instant,
    pub(super) limit: Duration,
}

impl Deadline {
    pub(super) fn after(limit: Duration) -> Self {
        Self { at: Instant::now() + limit, limit }
    }

    pub(super) fn within(self, most: Duration) -> Self {
        let sooner = Self::after(most);
        if sooner.at < self.at { sooner } else { self }
    }
}

impl Git {
    pub(crate) async fn diff(&self, folder: &Path, started_at: Option<&str>) -> Result<Diff, String> {
        let (since, tracked, listed, deadline) = {
            // Held only while a `git` runs, since reads of where a folder stands wait for the same places. The diff's
            // time counts from when it has one.
            let _running = self.reading.acquire().await.expect("the reads are never closed");
            let deadline = Deadline::after(self.diff_limit);
            let reader = Reader::new(self, folder, deadline).await?;
            let (commit, since) = reader.since(started_at).await?;
            let tracked = reader.tracked(&commit).await?;
            (since, tracked, reader.untracked().await?, deadline)
        };
        let (files, every_file) = tracked_files(&tracked.stdout, tracked.cut);
        let UntrackedPaths { top, paths, more } = listed;
        let listed = paths.len() as u64;
        let left = if tracked.cut { 0 } else { LONGEST - tracked.stdout.len() };
        let (untracked, long) = untracked_files(top, paths, left, deadline).await?;
        let files = one_per_path(files, untracked);
        let mut cut = Vec::new();
        if tracked.cut || long {
            cut.push(Cut::Long { bytes: LONGEST as u64, every_file });
        }
        if more {
            cut.push(Cut::Untracked { listed });
        }
        Ok(Diff { since, files: shown(files), cut })
    }

    /// Reads no untracked files: every file a checkpoint holds is one Git tracks there.
    pub(crate) async fn turn_diff(
        &self,
        folder: &Path,
        before: &str,
        after: &str,
        turn: ItemId,
    ) -> Result<Diff, String> {
        let tracked = {
            let _running = self.reading.acquire().await.expect("the reads are never closed");
            let reader = Reader::new(self, folder, Deadline::after(self.diff_limit)).await?;
            let (before, after) = (format!("{before}^{{commit}}"), format!("{after}^{{commit}}"));
            let tracked = reader.read(&diff_args(&[&before, &after]), LONGEST).await?;
            if tracked.status.code() != Some(0) && !tracked.cut {
                return Err(cannot(&said(&tracked), "tell what the turn changed"));
            }
            tracked
        };
        let (files, every_file) = tracked_files(&tracked.stdout, tracked.cut);
        let cut = if tracked.cut { vec![Cut::Long { bytes: LONGEST as u64, every_file }] } else { Vec::new() };
        Ok(Diff { since: Since::Turn(turn), files: shown(files.into_iter().map(|named| named.file).collect()), cut })
    }
}

/// A pull request's patch as GitHub gives it, which is Git's with no listing before it, so each file's kind of change,
/// paths, and count of lines are read from its own section. A patch `cut` ends within its last section, and whatever
/// followed it is not listed.
pub(crate) fn pull_request_diff(patch: &[u8], cut: bool) -> Diff {
    let mut sections = sections(patch);
    // A section cut within its first line names no file for certain.
    let unread = cut.then(|| sections.pop()).flatten().filter(|section| section.contains(&b'\n'));
    let mut files: Vec<FileDiff> = sections.into_iter().filter_map(patched).collect();
    files.extend(unread.and_then(patched).map(|file| FileDiff { lines: None, contents: Contents::Unread, ..file }));
    let cut = if cut { vec![Cut::Long { bytes: LONGEST as u64, every_file: false }] } else { Vec::new() };
    Diff { since: Since::PullRequest, files: shown(files), cut }
}

/// A page of a pull request's files as GitHub lists them, which says of each what a patch leaves to be read from it.
pub(crate) fn pull_request_files(files: Vec<FileDiff>) -> Diff {
    Diff { since: Since::PullRequest, files: shown(files), cut: Vec::new() }
}

/// Its paths are read where Git writes them whole: the lines naming a rename or copy, then those that open the hunks,
/// then, for a file with neither, the line that heads it, which names the file twice.
fn patched(section: &[u8]) -> Option<FileDiff> {
    let mut lines = section.split(|byte| *byte == b'\n');
    let header = lines.next()?.strip_prefix(b"diff --git ")?;
    let (mut old, mut new) = headed(header).unzip();
    let (mut change, mut binary) = (Change::Modified, false);
    for line in lines.take_while(|line| !line.starts_with(b"@@")) {
        let after = |prefix: &[u8]| line.strip_prefix(prefix).map(unquoted);
        if line.starts_with(b"new file mode ") {
            change = Change::Added;
        } else if line.starts_with(b"deleted file mode ") {
            change = Change::Deleted;
        } else if let Some(path) = after(b"rename from ").or_else(|| after(b"copy from ")) {
            change = if line.starts_with(b"rename") { Change::Renamed } else { Change::Copied };
            old = Some(path);
        } else if let Some(path) = after(b"rename to ").or_else(|| after(b"copy to ")) {
            new = Some(path);
        } else if let Some(path) = line.strip_prefix(b"--- ").and_then(|path| opened(path, b"a/")) {
            old = Some(path);
        } else if let Some(path) = line.strip_prefix(b"+++ ").and_then(|path| opened(path, b"b/")) {
            new = Some(path);
        } else if line.starts_with(b"Binary files ") || line == b"GIT binary patch" {
            binary = true;
        }
    }
    let text = |path: Vec<u8>| String::from_utf8_lossy(&path).into_owned();
    let (path, from) = match change {
        Change::Deleted => (old.or(new)?, None),
        Change::Renamed | Change::Copied => (new?, old),
        _ => (new.or(old)?, None),
    };
    let (lines, contents) = match binary {
        true => (None, Contents::Binary),
        false => {
            let hunks = hunks(section);
            let counted = |mark: char| hunks.lines().filter(|line| line.starts_with(mark)).count() as u64;
            (Some(Lines { added: counted('+'), removed: counted('-') }), Contents::Hunks(hunks))
        }
    };
    Some(FileDiff { path: text(path), from: from.map(text), change, lines, contents })
}

/// The path a line opening the hunks names after its `prefix`, or `None` for `/dev/null`. Git ends the line with a tab
/// where the path holds a space.
fn opened(path: &[u8], prefix: &[u8]) -> Option<Vec<u8>> {
    let path = unquoted(path.strip_suffix(b"\t").unwrap_or(path));
    path.strip_prefix(prefix).map(<[u8]>::to_vec)
}

/// The paths `a/<path> b/<path>` of a file neither renamed nor copied, the same on both sides.
fn headed(header: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    if header.starts_with(b"\"") {
        let mut end = 1;
        while let Some(byte) = header.get(end) {
            match byte {
                b'\\' => end += 2,
                b'"' => break,
                _ => end += 1,
            }
        }
        end += 1;
        let old = unquoted(header.get(..end)?);
        let new = unquoted(header.get(end + 1..)?);
        return Some((old.strip_prefix(b"a/")?.to_vec(), new.strip_prefix(b"b/")?.to_vec()));
    }
    let half = header.len().checked_sub(1)? / 2;
    let (old, new) = (&header[..half], header.get(half + 1..)?);
    let (old, new) = (old.strip_prefix(b"a/")?, new.strip_prefix(b"b/")?);
    (header[half] == b' ' && old == new).then(|| (old.to_vec(), new.to_vec()))
}

/// The inverse of [`quoted`]; a path not in quotes is as written.
fn unquoted(path: &[u8]) -> Vec<u8> {
    let Some(inside) = path.strip_prefix(b"\"").and_then(|path| path.strip_suffix(b"\"")) else { return path.to_vec() };
    let mut plain = Vec::with_capacity(inside.len());
    let mut bytes = inside.iter().copied();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            plain.push(byte);
            continue;
        }
        plain.push(match bytes.next() {
            Some(b'a') => 0x07,
            Some(b'b') => 0x08,
            Some(b't') => b'\t',
            Some(b'n') => b'\n',
            Some(b'v') => 0x0b,
            Some(b'f') => 0x0c,
            Some(b'r') => b'\r',
            Some(digit @ b'0'..=b'7') => {
                let rest: Vec<u8> = bytes.by_ref().take(2).collect();
                let digits = [digit].into_iter().chain(rest);
                digits.fold(0u8, |value, digit| value.wrapping_mul(8).wrapping_add(digit.wrapping_sub(b'0')))
            }
            Some(other) => other,
            None => b'\\',
        });
    }
    plain
}

fn shown(mut files: Vec<FileDiff>) -> Vec<FileDiff> {
    for file in &mut files {
        if matches!(&file.contents, Contents::Hunks(hunks) if hunks.len() > LONGEST_FILE) {
            file.contents = Contents::TooLarge;
        }
    }
    files
}

async fn untracked_files(
    top: PathBuf,
    paths: Vec<Vec<u8>>,
    left: usize,
    deadline: Deadline,
) -> Result<(Vec<PathDiff>, bool), String> {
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

/// A file Git tracked at the commit and no longer does, still on the disk, Git both tells as deleted and lists as
/// untracked. It becomes one untracked file whose change takes away what it held at the commit and adds what it holds
/// now.
fn one_per_path(tracked: Vec<PathDiff>, untracked: Vec<PathDiff>) -> Vec<FileDiff> {
    let listed: HashSet<&[u8]> = untracked.iter().map(|named| &named.path[..]).collect();
    let mut deleted = HashMap::new();
    let mut files = Vec::new();
    for PathDiff { path, file } in tracked {
        if file.change == Change::Deleted && listed.contains(&path[..]) {
            deleted.insert(path, file);
        } else {
            files.push(file);
        }
    }
    for PathDiff { path, file } in untracked {
        files.push(match deleted.remove(&path) {
            Some(was) => untracked_since(was, file),
            None => file,
        });
    }
    files
}

fn untracked_since(was: FileDiff, now: FileDiff) -> FileDiff {
    let lines = was.lines.zip(now.lines).map(|(was, now)| Lines { added: now.added, removed: was.removed });
    let contents = match (was.contents, now.contents) {
        (Contents::Hunks(was), Contents::Hunks(now)) => Contents::Hunks(was + &now),
        (Contents::Hunks(_), now) => now,
        (was, _) => was,
    };
    FileDiff { lines, contents, ..now }
}

/// `path` is Git's own bytes, which tell files apart where the lossy text of the shown path may not.
struct PathDiff {
    path: Vec<u8>,
    file: FileDiff,
}

/// A path ending in a slash is a repository within, which Git lists as a folder.
fn each(paths: &[Vec<u8>], contents: Contents) -> Vec<PathDiff> {
    let contents = |path: &[u8]| if path.ends_with(b"/") { Contents::Repository } else { contents.clone() };
    paths.iter().map(|path| untracked_file(path, None, contents(path))).collect()
}

fn untracked_file(path: &[u8], lines: Option<Lines>, contents: Contents) -> PathDiff {
    let shown = String::from_utf8_lossy(path).into_owned();
    let file = FileDiff { path: shown, from: None, change: Change::Untracked, lines, contents };
    PathDiff { path: path.to_vec(), file }
}

struct Reader<'a> {
    git: &'a Git,
    top: PathBuf,
    deadline: Deadline,
}

struct UntrackedPaths {
    top: PathBuf,
    /// From the top.
    paths: Vec<Vec<u8>>,
    more: bool,
}

impl<'a> Reader<'a> {
    async fn new(git: &'a Git, folder: &Path, deadline: Deadline) -> Result<Self, String> {
        let found = git.output(folder, Purpose::Compare(deadline), PRINTED, ["rev-parse", "--show-toplevel"]).await?;
        if found.status.code() != Some(0) || found.cut {
            return Err(refused(&said(&found), "Git finds no repository for the thread's folder"));
        }
        let top = found.stdout.strip_suffix(b"\n").unwrap_or(&found.stdout);
        Ok(Self { git, top: PathBuf::from(OsStr::from_bytes(top)), deadline })
    }

    /// The commit's full id, and the commit as the diff names it.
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

    async fn tracked(&self, commit: &str) -> Result<CapturedOutput, String> {
        let tracked = self.read(&diff_args(&[commit]), LONGEST).await?;
        if tracked.status.code() != Some(0) && !tracked.cut {
            return Err(cannot(&said(&tracked), "tell what changed"));
        }
        Ok(tracked)
    }

    async fn untracked(self) -> Result<UntrackedPaths, String> {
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
        Ok(UntrackedPaths { top: self.top, paths, more })
    }

    async fn read(&self, args: &[&str], printed: usize) -> Result<CapturedOutput, String> {
        self.git.output(&self.top, Purpose::Compare(self.deadline), printed, args).await
    }
}

fn cannot(stderr: &str, doing: &str) -> String {
    refused(stderr, &format!("Git cannot {doing}"))
}

fn said(written: &CapturedOutput) -> Cow<'_, str> {
    String::from_utf8_lossy(&written.stderr)
}

/// In the order [`tracked_files`] reads: each file's kind of change and paths, then its count of lines, then a NUL,
/// then the patches.
fn diff_args<'a>(commits: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![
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
    ];
    args.extend(commits);
    args.push("--");
    args
}

struct Tracked<'a> {
    change: Change,
    path: &'a [u8],
    from: Option<&'a [u8]>,
    lines: Option<Lines>,
    /// As Git writes it, to find the file's patch by.
    header: Vec<u8>,
    /// Git writes it in two for a file that became another kind.
    sections: Vec<&'a [u8]>,
}

/// Every file is listed once Git has printed the NUL that comes before the patches. If `cut`, a file is shown only if
/// Git went on to the patch of a later one: the last whose patch it began, and each after it, are [`Contents::Unread`].
fn tracked_files(printed: &[u8], cut: bool) -> (Vec<PathDiff>, bool) {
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
        PathDiff { path: file.path.to_vec(), file: shown }
    });
    (files.collect(), every_file)
}

struct Fields<'a> {
    printed: &'a [u8],
    at: usize,
}

impl<'a> Fields<'a> {
    /// `None` if what Git printed ends before the field's NUL.
    fn next(&mut self) -> Option<&'a [u8]> {
        let rest = &self.printed[self.at..];
        let end = rest.iter().position(|byte| *byte == 0)?;
        self.at += end + 1;
        Some(&rest[..end])
    }
}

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

/// As Git writes them in the line that heads a file's patch with `core.quotePath` off.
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

fn read_untracked(top: &Path, paths: Vec<Vec<u8>>, left: usize) -> (Vec<PathDiff>, bool) {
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
            Ok(UntrackedContents::Text(text)) => {
                let (hunks, added) = added_hunks(&text);
                untracked(Some(Lines { added, removed: 0 }), Contents::Hunks(hunks))
            }
            Ok(UntrackedContents::Binary) => untracked(None, Contents::Binary),
            Ok(UntrackedContents::TooLarge) => untracked(None, Contents::TooLarge),
            Ok(UntrackedContents::Over) => {
                long = true;
                untracked(None, Contents::Unread)
            }
            Err(_) => untracked(None, Contents::Unreadable),
        };
        files.push(file);
    }
    (files, long)
}

enum UntrackedContents {
    /// A link's is where it points.
    Text(Vec<u8>),
    Binary,
    /// Longer than [`LONGEST_FILE`] as it was opened.
    TooLarge,
    /// Longer than is left of the [`Allowance`].
    Over,
}

/// What is left of [`LONGEST`] for the files Git does not track.
struct Allowance(usize);

impl Allowance {
    fn spend(&mut self, bytes: usize) -> bool {
        let spent = bytes <= self.0;
        if spent {
            self.0 -= bytes;
        }
        spent
    }
}

fn read_file(file: File, allowance: &mut Allowance) -> io::Result<UntrackedContents> {
    let length = file.metadata()?.len();
    if length > LONGEST_FILE as u64 {
        return Ok(UntrackedContents::TooLarge);
    }
    let length = length as usize;
    let sniffed = length.min(SNIFFED);
    if !allowance.spend(sniffed) {
        return Ok(UntrackedContents::Over);
    }
    let mut text = Vec::with_capacity(sniffed);
    (&file).take(sniffed as u64).read_to_end(&mut text)?;
    if text.contains(&0) {
        return Ok(UntrackedContents::Binary);
    }
    if !allowance.spend(length - sniffed) {
        return Ok(UntrackedContents::Over);
    }
    text.reserve_exact(length - sniffed);
    (&file).take((length - sniffed) as u64).read_to_end(&mut text)?;
    Ok(UntrackedContents::Text(text))
}

/// As Git writes the hunk of a file added.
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

fn gone(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
}

/// A link is read as where it points, as Git shows one.
fn read_at(top: &Path, path: &[u8], allowance: &mut Allowance) -> io::Result<Option<UntrackedContents>> {
    let at = top.join(OsStr::from_bytes(path));
    let found = std::fs::symlink_metadata(&at)?;
    if found.is_symlink() {
        let to = std::fs::read_link(&at)?.into_os_string().into_vec();
        return Ok(Some(if allowance.spend(to.len()) { UntrackedContents::Text(to) } else { UntrackedContents::Over }));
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

    fn shown((named, cut): (Vec<PathDiff>, bool)) -> (Vec<FileDiff>, bool) {
        (named.into_iter().map(|named| named.file).collect(), cut)
    }

    /// A file that became a link, whose patch Git writes in two, and another file changed.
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

    #[test]
    fn a_file_whose_second_half_git_was_ended_in_the_head_of_is_unread() {
        let second = PRINTED.windows(10).rposition(|window| window == b"diff --git").unwrap();

        for within in [second + 4, second + 15] {
            let (files, _) = shown(tracked_files(&PRINTED[..within], true));
            assert!(matches!(files[0].contents, Contents::Hunks(_)));
            assert_eq!(files[1].contents, Contents::Unread, "ended at {within}");
        }
    }

    /// As GitHub gives a pull request's: a file renamed with a line changed, a binary file added, a file deleted, a file
    /// whose quoted name only the line heading it gives, and a file the patch was cut within.
    const PULL_REQUEST: &[u8] = b"diff --git a/old.rs b/new.rs\nsimilarity index 90%\nrename from old.rs\n\
        rename to new.rs\nindex 1111111..2222222 100644\n--- a/old.rs\n+++ b/new.rs\n@@ -1,2 +1,2 @@\n kept\n-was\n+is\n\
        diff --git a/logo.png b/logo.png\nnew file mode 100644\nindex 0000000..3333333\n\
        Binary files /dev/null and b/logo.png differ\n\
        diff --git a/gone.txt b/gone.txt\ndeleted file mode 100644\nindex 4444444..0000000\n--- a/gone.txt\n\
        +++ /dev/null\n@@ -1 +0,0 @@\n-bye\n\
        diff --git \"a/caf\\303\\251 menu.txt\" \"b/caf\\303\\251 menu.txt\"\nold mode 100644\nnew mode 100755\n\
        diff --git a/last.rs b/last.rs\nindex 5555555..6666666 100644\n--- a/last.rs\n+++ b/last.rs\n\
        @@ -1,3 +1,3 @@\n one\n-two\n+tw";

    #[test]
    fn a_pull_requests_patch_shows_each_files_change_and_a_file_it_was_cut_within_as_unread() {
        let diff = pull_request_diff(PULL_REQUEST, true);

        let read = |file: &FileDiff| match &file.contents {
            Contents::Hunks(_) => "hunks",
            Contents::Binary => "binary",
            Contents::Unread => "unread",
            _ => "other",
        };
        let listed: Vec<_> = diff
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.from.as_deref(), file.change, file.lines, read(file)))
            .collect();
        let lines = |added, removed| Some(Lines { added, removed });
        assert_eq!(
            listed,
            [
                ("new.rs", Some("old.rs"), Change::Renamed, lines(1, 1), "hunks"),
                ("logo.png", None, Change::Added, None, "binary"),
                ("gone.txt", None, Change::Deleted, lines(0, 1), "hunks"),
                ("caf\u{e9} menu.txt", None, Change::Modified, lines(0, 0), "hunks"),
                ("last.rs", None, Change::Modified, None, "unread"),
            ]
        );
        assert_eq!(diff.cut, [Cut::Long { bytes: LONGEST as u64, every_file: false }]);
    }

    #[test]
    fn a_name_is_quoted_as_git_quotes_it() {
        assert_eq!(quoted(b"a/", b"plain name.txt"), b"a/plain name.txt");
        assert_eq!(quoted(b"a/", "caf\u{e9}".as_bytes()), "a/caf\u{e9}".as_bytes());
        assert_eq!(quoted(b"b/", b"we\"ird\tna\\me\x01\x7f"), b"\"b/we\\\"ird\\tna\\\\me\\001\\177\"");
    }
}
