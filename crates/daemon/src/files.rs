use crate::git::Git;
use lithium_protocol::FileEntry;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;

const MOST_INDEXED: usize = 25_000;

/// Holds [`MOST_INDEXED`] paths of a usual length.
const LISTING_READ: usize = 4 * 1024 * 1024;

const MOST_FOUND: usize = 80;

const CACHE_CAPACITY: usize = 8;

const CACHE_TTL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
struct FolderStamp {
    folder: Option<SystemTime>,
    git_index: Option<SystemTime>,
}

impl FolderStamp {
    fn read(folder: &Path, git_index: Option<&Path>) -> Self {
        let modified = |path: &Path| std::fs::metadata(path).ok().and_then(|meta| meta.modified().ok());
        Self { folder: modified(folder), git_index: git_index.and_then(modified) }
    }
}

/// Walks up from `folder` to find the repository's `.git` directory or linked worktree `gitdir:` pointer and returns
/// its `index` path.
fn resolve_git_index(folder: &Path) -> Option<PathBuf> {
    for ancestor in folder.ancestors() {
        let dot_git = ancestor.join(".git");
        let Ok(meta) = std::fs::metadata(&dot_git) else { continue };
        if meta.is_dir() {
            return Some(dot_git.join("index"));
        }
        if meta.is_file() {
            let text = std::fs::read_to_string(&dot_git).ok()?;
            let gitdir = text.lines().next()?.strip_prefix("gitdir:")?.trim();
            if gitdir.is_empty() {
                return None;
            }
            let gitdir = Path::new(gitdir);
            let resolved = if gitdir.is_absolute() { gitdir.to_path_buf() } else { ancestor.join(gitdir) };
            return Some(resolved.join("index"));
        }
        return None;
    }
    None
}

struct IndexedEntry {
    path: String,
    /// Only allocated when `path` contains characters that change under `to_lowercase()`.
    lower: Option<String>,
    name_start: usize,
    depth: u32,
    folder: bool,
}

impl IndexedEntry {
    fn new(path: String, folder: bool) -> Self {
        let lower = if path.bytes().all(|byte| byte.is_ascii() && !byte.is_ascii_uppercase()) {
            None
        } else {
            Some(path.to_lowercase())
        };
        let lowered = lower.as_deref().unwrap_or(&path);
        let name_start = lowered.rfind('/').map_or(0, |slash| slash + 1);
        let depth = u32::try_from(lowered.bytes().filter(|&byte| byte == b'/').count()).unwrap_or(u32::MAX);
        Self { path, lower, name_start, depth, folder }
    }

    fn lowered(&self) -> &str {
        self.lower.as_deref().unwrap_or(&self.path)
    }
}

struct FileIndex {
    entries: Vec<IndexedEntry>,
}

impl FileIndex {
    fn from_files(files: Vec<String>) -> Self {
        let mut seen_files: HashSet<String> = HashSet::with_capacity(files.len().min(MOST_INDEXED));
        for file in files.into_iter().take(MOST_INDEXED) {
            seen_files.insert(file);
        }
        let mut seen_folders: HashSet<String> = HashSet::new();
        for file in &seen_files {
            let mut path = file.as_str();
            while let Some((parent, _)) = path.rsplit_once('/') {
                if seen_folders.contains(parent) {
                    break;
                }
                seen_folders.insert(parent.to_owned());
                path = parent;
            }
        }
        let mut entries = Vec::with_capacity(seen_folders.len() + seen_files.len());
        for folder in seen_folders {
            entries.push(IndexedEntry::new(folder, true));
        }
        for file in seen_files {
            entries.push(IndexedEntry::new(file, false));
        }
        Self { entries }
    }
}

struct CachedIndex {
    index: Arc<FileIndex>,
    git_index: Option<PathBuf>,
    stamp: FolderStamp,
    built_at: Instant,
    last_used: Instant,
}

#[derive(Default)]
struct CacheState {
    generation: u64,
    entries: HashMap<PathBuf, CachedIndex>,
    in_flight: HashMap<PathBuf, watch::Receiver<Option<Arc<FileIndex>>>>,
}

struct ClearInFlight {
    state: Arc<Mutex<CacheState>>,
    folder: Option<PathBuf>,
}

impl Drop for ClearInFlight {
    fn drop(&mut self) {
        if let Some(folder) = self.folder.take()
            && let Ok(mut state) = self.state.lock()
        {
            state.in_flight.remove(&folder);
        }
    }
}

/// Bounded, singleflight cache of folder listings shared across `@` autocomplete keystrokes. Validates entries against
/// the folder's root mtime and the repository's resolved `.git/index` mtime (including linked worktrees and repo
/// subdirectories), invalidates explicitly on Git mutations, and bounds stale untracked subdirectory changes by a short
/// TTL.
#[derive(Default)]
pub(crate) struct Cache {
    state: Arc<Mutex<CacheState>>,
}

impl Cache {
    pub(crate) fn invalidate(&self, folder: &Path) {
        let mut state = self.state.lock().expect("file index cache is consistent");
        state.generation = state.generation.wrapping_add(1);
        state.entries.retain(|cached, _| !cached.starts_with(folder) && !folder.starts_with(cached));
    }

    async fn get_or_build(&self, git: &Git, folder: &Path) -> Arc<FileIndex> {
        let candidate = {
            let state = self.state.lock().expect("file index cache is consistent");
            let now = Instant::now();
            state
                .entries
                .get(folder)
                .filter(|cached| now.saturating_duration_since(cached.built_at) < CACHE_TTL)
                .map(|cached| (cached.index.clone(), cached.git_index.clone(), cached.stamp))
        };
        if let Some((index, git_index, expected)) = candidate
            && FolderStamp::read(folder, git_index.as_deref()) == expected
        {
            if let Some(cached) = self.state.lock().expect("file index cache is consistent").entries.get_mut(folder) {
                cached.last_used = Instant::now();
            }
            return index;
        }
        let mut rx = {
            let mut state = self.state.lock().expect("file index cache is consistent");
            if let Some(running) = state.in_flight.get(folder) {
                running.clone()
            } else {
                let (tx, rx) = watch::channel(None);
                let start_generation = state.generation;
                state.in_flight.insert(folder.to_path_buf(), rx.clone());
                let state_arc = Arc::clone(&self.state);
                let git_owned = git.clone();
                let folder_owned = folder.to_path_buf();
                // Run in its own task so an overtaken keystroke does not abort the shared listing build.
                tokio::spawn(async move {
                    let mut clear = ClearInFlight { state: Arc::clone(&state_arc), folder: Some(folder_owned.clone()) };
                    let git_index = resolve_git_index(&folder_owned);
                    let stamp = FolderStamp::read(&folder_owned, git_index.as_deref());
                    let index = Arc::new(build_index(&git_owned, &folder_owned).await);
                    {
                        let mut state = state_arc.lock().expect("file index cache is consistent");
                        if let Some(key) = clear.folder.take() {
                            state.in_flight.remove(&key);
                        }
                        if state.generation == start_generation {
                            let built_at = Instant::now();
                            state
                                .entries
                                .retain(|_, entry| built_at.saturating_duration_since(entry.built_at) < CACHE_TTL);
                            if !state.entries.contains_key(&folder_owned)
                                && state.entries.len() >= CACHE_CAPACITY
                                && let Some(oldest) = state
                                    .entries
                                    .iter()
                                    .min_by_key(|(_, entry)| entry.last_used)
                                    .map(|(key, _)| key.clone())
                            {
                                state.entries.remove(&oldest);
                            }
                            state.entries.insert(
                                folder_owned,
                                CachedIndex { index: index.clone(), git_index, stamp, built_at, last_used: built_at },
                            );
                        }
                    }
                    let _ = tx.send(Some(index));
                });
                rx
            }
        };
        match rx.wait_for(Option::is_some).await {
            Ok(guard) => guard.clone().expect("wait_for guarantees Some"),
            Err(_) => Arc::new(FileIndex { entries: Vec::new() }),
        }
    }
}

async fn build_index(git: &Git, folder: &Path) -> FileIndex {
    match git.unignored(folder, LISTING_READ).await {
        Some(files) => tokio::task::spawn_blocking(move || FileIndex::from_files(files))
            .await
            .unwrap_or(FileIndex { entries: Vec::new() }),
        None => {
            let folder = folder.to_owned();
            tokio::task::spawn_blocking(move || FileIndex::from_files(walked(&folder)))
                .await
                .unwrap_or(FileIndex { entries: Vec::new() })
        }
    }
}

/// Nothing for a relative path, which names no folder for the user.
pub(crate) async fn find(git: &Git, folder: &Path, query: &str) -> (Vec<FileEntry>, bool) {
    if !folder.is_absolute() {
        return (Vec::new(), false);
    }
    let index = git.file_index().get_or_build(git, folder).await;
    ranked(&index, query)
}

/// Follows no links.
fn walked(folder: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut folders = vec![(folder.to_owned(), String::new())];
    while let Some((at, path)) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else { continue };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            let Ok(kind) = entry.file_type() else { continue };
            let path = if path.is_empty() { name.clone() } else { format!("{path}/{name}") };
            if kind.is_dir() {
                if name != ".git" {
                    folders.push((entry.path(), path));
                }
            } else if files.len() < MOST_INDEXED {
                files.push(path);
            } else {
                return files;
            }
        }
    }
    files
}

fn ranked(index: &FileIndex, query: &str) -> (Vec<FileEntry>, bool) {
    let entries = &index.entries;
    let query = query.trim().trim_start_matches(['@', '.', '/']).to_lowercase();
    let has_slash = query.contains('/');
    let mut matched: Vec<(u32, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(idx, entry)| Some((score_entry(entry, &query, has_slash)?, idx)))
        .collect();
    let order = |&(left_score, left_idx): &(u32, usize), &(right_score, right_idx): &(u32, usize)| {
        let (left, right) = (&entries[left_idx], &entries[right_idx]);
        left_score
            .cmp(&right_score)
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| right.folder.cmp(&left.folder))
    };
    let truncated = matched.len() > MOST_FOUND;
    if truncated {
        matched.select_nth_unstable_by(MOST_FOUND, order);
        matched.truncate(MOST_FOUND);
    }
    matched.sort_unstable_by(order);
    let found = matched
        .into_iter()
        .map(|(_, idx)| {
            let entry = &entries[idx];
            FileEntry { path: entry.path.clone(), folder: entry.folder }
        })
        .collect();
    (found, truncated)
}

/// Lower is better. A name's match ranks before its path's, and each ranks whole, then at its start, then at a word's
/// start, then anywhere, then with the query's characters in order but apart. An empty query ranks shallower paths
/// first.
fn score_entry(entry: &IndexedEntry, query: &str, has_slash: bool) -> Option<u32> {
    if query.is_empty() {
        return Some(entry.depth);
    }
    let path = entry.lowered();
    if has_slash {
        return (entry.name_start > 0).then(|| matching(path, query, 1)).flatten();
    }
    let name = &path[entry.name_start..];
    let name_score = matching(name, query, 0);
    if name_score == Some(0) || entry.name_start == 0 {
        return name_score;
    }
    match (name_score, matching(path, query, 1)) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// `base` tells a name's match from a path's.
fn matching(value: &str, query: &str, base: u32) -> Option<u32> {
    let longer = u32::try_from(value.len().saturating_sub(query.len()).min(64)).unwrap_or(64);
    let at = |index: usize| u32::try_from(index).unwrap_or(u32::MAX / 4).saturating_mul(2);
    if value == query {
        return Some(base);
    }
    if value.starts_with(query) {
        return Some(base + 2 + longer);
    }
    let bytes = value.as_bytes();
    if let Some(first) = value.find(query) {
        // `first > 0` because `starts_with` was handled above.
        if is_boundary(bytes[first - 1]) {
            return Some((base + 4 + longer).saturating_add(at(first)));
        }
        let mut offset = first + next_char_len(value, first);
        while let Some(rel) = value[offset..].find(query) {
            let index = offset + rel;
            if is_boundary(bytes[index - 1]) {
                return Some((base + 4 + longer).saturating_add(at(index)));
            }
            offset = index + next_char_len(value, index);
        }
        return Some((base + 6 + longer).saturating_add(at(first)));
    }
    apart(value, query).map(|apart| (100 + base * 10).saturating_add(apart))
}

#[inline]
fn is_boundary(byte: u8) -> bool {
    matches!(byte, b'/' | b'-' | b'_' | b'.' | b' ')
}

#[inline]
fn next_char_len(value: &str, index: usize) -> usize {
    if value.as_bytes()[index].is_ascii() { 1 } else { value[index..].chars().next().map_or(1, char::len_utf8) }
}

fn apart(value: &str, query: &str) -> Option<u32> {
    if value.is_ascii() && query.is_ascii() {
        let (v, q) = (value.as_bytes(), query.as_bytes());
        if v.len() < q.len() {
            return None;
        }
        let mut qi = 0usize;
        let (mut first, mut last, mut gaps) = (None, 0usize, 0usize);
        for (index, &byte) in v.iter().enumerate() {
            if byte != q[qi] {
                continue;
            }
            match first {
                Some(_) => gaps += index - last - 1,
                None => first = Some(index),
            }
            last = index;
            qi += 1;
            if qi == q.len() {
                return u32::try_from(first.unwrap_or(index) * 2 + gaps * 3).ok();
            }
        }
        return None;
    }
    let mut wanted = query.chars().peekable();
    let (mut first, mut last, mut gaps) = (None, 0usize, 0usize);
    for (index, character) in value.chars().enumerate() {
        if wanted.peek() != Some(&character) {
            continue;
        }
        wanted.next();
        match first {
            Some(_) => gaps += index - last - 1,
            None => first = Some(index),
        }
        last = index;
        if wanted.peek().is_none() {
            return u32::try_from(first.unwrap_or(index) * 2 + gaps * 3).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::git;
    use crate::store::tests::TestDirectory;

    #[test]
    fn ranking_handles_overlapping_boundaries_unicode_case_and_top_80_truncation() {
        let mut files: Vec<String> = (0..100).map(|i| format!("dir/file_{i:03}.rs")).collect();
        files.extend([
            "xa-a-a.txt".to_owned(),
            "xxa-a-x.txt".to_owned(),
            "\u{0130}/Über.txt".to_owned(),
            "README.md".to_owned(),
        ]);
        let index = FileIndex::from_files(files);

        // Overlapping boundary match in "xa-a-a.txt" (index 3 after '-') must outrank non-boundary "xxa-a-x.txt".
        let (found, truncated) = ranked(&index, "a-a");
        assert!(!truncated);
        assert_eq!(found[0].path, "xa-a-a.txt");
        assert_eq!(found[1].path, "xxa-a-x.txt");

        // Lowercasing `İ` expands from 2 to 3 UTF-8 bytes (`i\u{307}`); `name_start` must align to the lowered path.
        let (found, _) = ranked(&index, "über");
        assert_eq!(found.first().map(|entry| entry.path.as_str()), Some("\u{0130}/Über.txt"));

        // More than 80 matches must return the exact lowest-scoring / lexicographically first 80 with truncated=true.
        let (found, truncated) = ranked(&index, "dir/file_");
        assert!(truncated);
        assert_eq!(found.len(), MOST_FOUND);
        let expected: Vec<String> = (0..MOST_FOUND).map(|i| format!("dir/file_{i:03}.rs")).collect();
        let actual: Vec<String> = found.into_iter().map(|entry| entry.path).collect();
        assert_eq!(actual, expected);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cache_resolves_linked_worktree_subdirectories_and_refreshes_on_git_mutation() {
        let directory = TestDirectory::new();
        let root = directory.beside("worktree-cache");
        let main_repo = root.join("main");
        std::fs::create_dir_all(main_repo.join("sub")).unwrap();
        let root = lithium_protocol::canonical(root).unwrap();
        let (main_repo, worktree) = (root.join("main"), root.join("wt"));
        git(&main_repo, &["init", "--quiet", "--initial-branch=main"]);
        git(&main_repo, &["config", "user.name", "Test"]);
        git(&main_repo, &["config", "user.email", "test@example.com"]);
        std::fs::write(main_repo.join("sub/first.txt"), "one\n").unwrap();
        git(&main_repo, &["add", "."]);
        git(&main_repo, &["commit", "--quiet", "-m", "First"]);
        git(&main_repo, &["worktree", "add", "--quiet", "-b", "wt", worktree.to_str().unwrap()]);
        let sub = worktree.join("sub");

        let resolved = resolve_git_index(&sub).expect("linked worktree subdir should resolve git index");
        assert!(resolved.is_file(), "expected existing worktree index file at {}", resolved.display());

        let git_runs = Git::with_settings("/dev/null");
        let (before, _) = find(&git_runs, &sub, "second").await;
        assert!(before.is_empty());

        std::fs::write(sub.join("second.txt"), "two\n").unwrap();
        git_runs.commit_changes(&sub, "Add second", "", None).await.unwrap();
        let (after, _) = find(&git_runs, &sub, "second").await;
        assert_eq!(after.iter().map(|entry| entry.path.as_str()).collect::<Vec<_>>(), ["second.txt"]);
    }
}
