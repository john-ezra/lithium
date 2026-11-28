//! Finds the files and folders under a thread's folder whose paths match what the user types after `@` in the
//! message box, as T3 Code's composer finds them: everything Git does not ignore there, each folder of it too, ranked
//! by how well its name, and then its path, match, and at most [`MOST_FOUND`] of them.

use crate::git::Git;
use nullcode_protocol::FileEntry;
use std::collections::BTreeSet;
use std::path::Path;

/// The most files a search looks among, as T3 Code indexes at most so many of a workspace.
const MOST_INDEXED: usize = 25_000;

/// The most bytes of Git's listing read, which holds [`MOST_INDEXED`] paths of a usual length.
const LISTING_READ: usize = 4 * 1024 * 1024;

/// The most entries a search returns, as T3 Code's composer asks for.
const MOST_FOUND: usize = 80;

/// The entries under `folder` that match `query`, best first, and whether more matched than are returned. In a
/// repository, what Git does not ignore is looked among; in a folder in none, everything but Git's own folders.
pub(crate) async fn find(git: &Git, folder: &Path, query: &str) -> (Vec<FileEntry>, bool) {
    let files = match git.unignored(folder, LISTING_READ).await {
        Some(files) => files,
        None => {
            let folder = folder.to_owned();
            tokio::task::spawn_blocking(move || walked(&folder)).await.unwrap_or_default()
        }
    };
    ranked(files, query)
}

/// The files under `folder`, as far as [`MOST_INDEXED`] of them, by their paths from it, not following links and
/// leaving out each `.git`.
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

/// The entries `files` and their folders make that match `query`, best first, at most [`MOST_FOUND`] of them, and
/// whether more matched.
fn ranked(files: Vec<String>, query: &str) -> (Vec<FileEntry>, bool) {
    let files: BTreeSet<String> = files.into_iter().take(MOST_INDEXED).collect();
    let mut folders = BTreeSet::new();
    for file in &files {
        let mut path = file.as_str();
        while let Some((parent, _)) = path.rsplit_once('/') {
            if !folders.insert(parent.to_owned()) {
                break;
            }
            path = parent;
        }
    }
    let entries = folders.into_iter().map(|path| (path, true)).chain(files.into_iter().map(|path| (path, false)));
    let query = query.trim().trim_start_matches(['@', '.', '/']).to_lowercase();
    let mut matched: Vec<(u32, String, bool)> =
        entries.filter_map(|(path, folder)| Some((score(&path.to_lowercase(), &query)?, path, folder))).collect();
    matched.sort_by(|(left, left_path, _), (right, right_path, _)| left.cmp(right).then(left_path.cmp(right_path)));
    let truncated = matched.len() > MOST_FOUND;
    let found = matched.into_iter().take(MOST_FOUND).map(|(_, path, folder)| FileEntry { path, folder }).collect();
    (found, truncated)
}

/// How well `path`, lowercased, matches `query`, lowercased, lower being better; or `None` if it does not. Its name
/// matching counts before its path does, and each matches best whole, then at its start, then at a word's start,
/// then anywhere, and last with the query's characters in order but apart. An empty query matches every path,
/// shallower first.
fn score(path: &str, query: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(u32::try_from(path.matches('/').count()).unwrap_or(u32::MAX));
    }
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    [matching(name, query, 0), matching(path, query, 1)].into_iter().flatten().min()
}

/// How well `value` matches `query`, as [`score`] says, from `base`, which tells a name's match from a path's.
fn matching(value: &str, query: &str, base: u32) -> Option<u32> {
    let longer = u32::try_from(value.len().saturating_sub(query.len()).min(64)).unwrap_or(64);
    let at = |index: usize| u32::try_from(index).unwrap_or(u32::MAX / 4).saturating_mul(2);
    if value == query {
        return Some(base);
    }
    if value.starts_with(query) {
        return Some(base + 2 + longer);
    }
    let boundary = ['/', '-', '_', '.', ' ']
        .iter()
        .filter_map(|mark| value.find(&format!("{mark}{query}")).map(|index| index + 1))
        .min();
    if let Some(index) = boundary {
        return Some((base + 4 + longer).saturating_add(at(index)));
    }
    if let Some(index) = value.find(query) {
        return Some((base + 6 + longer).saturating_add(at(index)));
    }
    apart(value, query).map(|apart| (100 + base * 10).saturating_add(apart))
}

/// How far apart `query`'s characters are in `value`, in order, or `None` if they are not all there.
fn apart(value: &str, query: &str) -> Option<u32> {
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
