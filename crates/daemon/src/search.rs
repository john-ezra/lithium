//! Of threads that match alike the newer comes first, not the one used lately or opened often: the daemon records no
//! opens, and has the times of a thread's messages only since it began to keep them.

use crate::thread::Thread;
use lithium_protocol::matching::{
    Field, MID_WORD, ThreadMatch, alphanumeric, cjk, find, fold_search_query, is_exact, marked, match_class, merged,
    own_boundary, places, score_thread, symbol, unwrap_query, word_start,
};
use lithium_protocol::{
    FoundMessage, FoundThread, Head, Item, ItemId, ItemKind, ItemState, Project, ProjectId, Thread as Snapshot,
    ThreadId, folded,
};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use tokio::sync::oneshot::{self, error::TryRecvError};

const THREAD_LIMIT: usize = 20;

const MESSAGE_LIMIT: usize = 10;

/// Reading stops here so that a common word costs no more as the history grows. A quoted phrase, whose candidates
/// mostly fail, reads more.
const MESSAGE_HITS: usize = 2_000;
const PHRASE_HITS: usize = 10_000;

const QUERY_MOST: usize = 200;

const SNIPPET_LENGTH: usize = 240;
const SNIPPET_LEAD: usize = 24;

/// A line break and its indentation.
const PHRASE_GAP: usize = 16;

/// About what a result row shows.
const NEAR_SPAN: usize = 60;

const MESSAGE_PREFIX: f64 = 0.8;
const PHRASE_BONUS: f64 = 0.25;
const NEAR_BONUS: f64 = 0.1;

struct Subject {
    id: ThreadId,
    title: String,
    branch: Option<String>,
    project: Option<String>,
}

impl Subject {
    fn score(&self, query: &str, typos: bool) -> Option<ThreadMatch> {
        score_thread(query, &self.title, self.branch.as_deref(), self.project.as_deref(), typos)
    }
}

/// A folded 3-gram (bit 63 clear) or CJK/Korean 2-gram (bit 63 set), packed losslessly as 21-bit Unicode scalars.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Gram(u64);

impl Gram {
    const BIGRAM_TAG: u64 = 1 << 63;

    #[inline]
    fn tri(a: char, b: char, c: char) -> Self {
        Self((u64::from(a as u32) << 42) | (u64::from(b as u32) << 21) | u64::from(c as u32))
    }

    #[inline]
    fn tri_ascii(a: u8, b: u8, c: u8) -> Self {
        Self((u64::from(a) << 42) | (u64::from(b) << 21) | u64::from(c))
    }

    #[inline]
    fn bi(a: char, b: char) -> Self {
        Self(Self::BIGRAM_TAG | (u64::from(a as u32) << 21) | u64::from(b as u32))
    }
}

#[inline]
fn is_cjk_or_korean(character: char) -> bool {
    cjk(character) || matches!(u32::from(character), 0xAC00..=0xD7AF)
}

fn searchable_message(thread: &Snapshot, item: &Item) -> bool {
    match item.kind {
        ItemKind::UserMessage => !thread.is_wake(item.id) && !item.requests_compaction(),
        ItemKind::AssistantText => item.state != ItemState::Open,
        _ => false,
    }
}

/// Sorted, deduplicated folded grams across every searchable message of `thread`.
pub(crate) fn grams_of(thread: &Snapshot) -> Vec<Gram> {
    let mut grams = Vec::new();
    let mut compact_at = 65_536usize;
    for item in &thread.items {
        if !searchable_message(thread, item) {
            continue;
        }
        push_text_grams(&item.text, &mut grams);
        if grams.len() >= compact_at {
            grams.sort_unstable();
            grams.dedup();
            compact_at = grams.len().saturating_mul(2).max(65_536);
        }
    }
    grams.sort_unstable();
    grams.dedup();
    grams.shrink_to_fit();
    grams
}

fn push_text_grams(text: &str, grams: &mut Vec<Gram>) {
    if text.is_ascii() {
        let (mut b2, mut b1) = (0u8, 0u8);
        let mut run = 0u8;
        for &b in text.as_bytes() {
            // Matches char::is_whitespace for all ASCII bytes (HT..=CR and space).
            if b == b' ' || (0x09..=0x0D).contains(&b) {
                run = 0;
                continue;
            }
            let b = b.to_ascii_lowercase();
            if run >= 2 {
                grams.push(Gram::tri_ascii(b2, b1, b));
            } else {
                run += 1;
            }
            b2 = b1;
            b1 = b;
        }
        return;
    }
    let (mut p2, mut p1) = (None, None);
    for c in text.chars() {
        if c.is_whitespace() {
            (p2, p1) = (None, None);
            continue;
        }
        let c = folded(c);
        if let Some(a) = p1 {
            if is_cjk_or_korean(a) || is_cjk_or_korean(c) {
                grams.push(Gram::bi(a, c));
            }
            if let Some(b) = p2 {
                grams.push(Gram::tri(b, a, c));
            }
        }
        p2 = p1;
        p1 = Some(c);
    }
}

/// In-memory inverted index of folded trigrams and CJK/Korean 2-grams for rested threads.
/// Rebuilt on startup and updated when a thread sets its conversation aside, never written to disk.
#[derive(Clone, Default)]
pub(crate) struct SearchIndex(Arc<RwLock<IndexInner>>);

#[derive(Default)]
struct IndexInner {
    /// Incremented on each update so a search knows whether a resting thread was already indexed when its
    /// candidate set was computed.
    version: u64,
    /// Sorted ascending by `ThreadId.0`.
    postings: HashMap<Gram, Vec<ThreadId>>,
    /// Sorted unique grams per indexed thread, for diffing on re-rest and cleanup on deletion.
    by_thread: HashMap<ThreadId, Vec<Gram>>,
}

struct Candidates {
    version: u64,
    /// Sorted ascending by `ThreadId.0`.
    threads: Vec<ThreadId>,
}

impl Candidates {
    fn contains(&self, id: ThreadId) -> bool {
        self.threads.binary_search_by_key(&id.0, |thread| thread.0).is_ok()
    }
}

impl SearchIndex {
    /// Replaces `id`'s indexed grams with sorted, deduplicated `grams` and returns the new index version.
    pub(crate) fn update(&self, id: ThreadId, grams: Vec<Gram>) -> u64 {
        let mut inner = self.0.write().expect("the search index is consistent");
        let old = inner.by_thread.remove(&id);
        let postings = &mut inner.postings;
        match old.as_deref() {
            None | Some([]) => {
                for &gram in &grams {
                    insert_posting(postings, gram, id);
                }
            }
            Some(old) => {
                let (mut i, mut j) = (0, 0);
                while i < old.len() && j < grams.len() {
                    match old[i].cmp(&grams[j]) {
                        Ordering::Equal => {
                            i += 1;
                            j += 1;
                        }
                        Ordering::Less => {
                            remove_posting(postings, old[i], id);
                            i += 1;
                        }
                        Ordering::Greater => {
                            insert_posting(postings, grams[j], id);
                            j += 1;
                        }
                    }
                }
                for &gram in &old[i..] {
                    remove_posting(postings, gram, id);
                }
                for &gram in &grams[j..] {
                    insert_posting(postings, gram, id);
                }
            }
        }
        inner.by_thread.insert(id, grams);
        inner.version += 1;
        inner.version
    }

    pub(crate) fn remove(&self, id: ThreadId) {
        let mut inner = self.0.write().expect("the search index is consistent");
        if let Some(old) = inner.by_thread.remove(&id) {
            for gram in old {
                remove_posting(&mut inner.postings, gram, id);
            }
        }
    }

    fn query(&self, grams: &[Gram]) -> Candidates {
        let inner = self.0.read().expect("the search index is consistent");
        let version = inner.version;
        let mut lists: Vec<&[ThreadId]> = Vec::with_capacity(grams.len());
        for gram in grams {
            let Some(list) = inner.postings.get(gram).filter(|list| !list.is_empty()) else {
                return Candidates { version, threads: Vec::new() };
            };
            lists.push(list.as_slice());
        }
        if lists.is_empty() {
            return Candidates { version, threads: Vec::new() };
        }
        lists.sort_unstable_by_key(|list| list.len());
        let mut threads = lists[0].to_vec();
        for &list in &lists[1..] {
            if threads.is_empty() {
                break;
            }
            if list.len() > threads.len() * 8 {
                threads.retain(|id| list.binary_search_by_key(&id.0, |thread| thread.0).is_ok());
            } else {
                intersect_sorted(&mut threads, list);
            }
        }
        Candidates { version, threads }
    }

    /// Fallback for a thread indexed after [`Self::query`] ran, or never indexed at all.
    fn may_match(&self, id: ThreadId, grams: &[Gram]) -> bool {
        let inner = self.0.read().expect("the search index is consistent");
        let Some(thread_grams) = inner.by_thread.get(&id) else { return true };
        grams.iter().all(|gram| thread_grams.binary_search(gram).is_ok())
    }

    #[cfg(test)]
    pub(crate) fn contains_thread(&self, id: ThreadId) -> bool {
        let inner = self.0.read().expect("the search index is consistent");
        inner.by_thread.contains_key(&id) || inner.postings.values().any(|list| list.contains(&id))
    }
}

fn insert_posting(postings: &mut HashMap<Gram, Vec<ThreadId>>, gram: Gram, id: ThreadId) {
    let list = postings.entry(gram).or_default();
    match list.last() {
        Some(last) if last.0 < id.0 => list.push(id),
        _ => {
            if let Err(pos) = list.binary_search_by_key(&id.0, |thread| thread.0) {
                list.insert(pos, id);
            }
        }
    }
}

fn remove_posting(postings: &mut HashMap<Gram, Vec<ThreadId>>, gram: Gram, id: ThreadId) {
    let empty = match postings.get_mut(&gram) {
        Some(list) => {
            if let Ok(pos) = list.binary_search_by_key(&id.0, |thread| thread.0) {
                list.remove(pos);
            }
            list.is_empty()
        }
        None => false,
    };
    if empty {
        postings.remove(&gram);
    }
}

fn intersect_sorted(left: &mut Vec<ThreadId>, right: &[ThreadId]) {
    let (mut read, mut write, mut other) = (0, 0, 0);
    while read < left.len() && other < right.len() {
        match left[read].0.cmp(&right[other].0) {
            Ordering::Equal => {
                left[write] = left[read];
                write += 1;
                read += 1;
                other += 1;
            }
            Ordering::Less => read += 1,
            Ordering::Greater => other += 1,
        }
    }
    left.truncate(write);
}

#[derive(Debug, Default)]
pub(crate) struct SearchResults {
    pub threads: Vec<FoundThread>,
    pub messages: Vec<FoundMessage>,
}

pub(crate) struct ThreadSearch {
    titles: String,
    /// `None` where the query has no word long enough to search messages for.
    matcher: Option<Matcher>,
    query: String,
    subjects: Vec<Subject>,
    hits_left: usize,
    best: HashMap<ThreadId, Hit>,
    folded_buf: Vec<char>,
}

struct Hit {
    item: ItemId,
    user: bool,
    quality: f64,
    offset: usize,
    text: Vec<char>,
    count: usize,
}

/// Off the runtime's threads, newest thread first. A conversation set aside is read back only for a thread whose
/// indexed grams match the query (or that has yet to be indexed). `None` once the sender of `overtaken` has gone,
/// which stops it between two threads.
pub(crate) fn search(
    mut threads: Vec<Arc<Thread>>,
    projects: Vec<Project>,
    index: SearchIndex,
    query: String,
    mut overtaken: oneshot::Receiver<std::convert::Infallible>,
) -> impl Future<Output = Option<SearchResults>> + Send + 'static {
    threads.sort_unstable_by_key(|thread| std::cmp::Reverse(thread.id().0));
    let titles: HashMap<ProjectId, String> = projects.into_iter().map(|project| (project.id, project.title)).collect();
    async move {
        let searched = tokio::task::spawn_blocking(move || {
            let mut searching = ThreadSearch::new(&query);
            let query_grams = searching.query_grams();
            let candidates = query_grams.as_deref().map(|grams| index.query(grams));
            for thread in &threads {
                if overtaken.try_recv() == Err(TryRecvError::Closed) {
                    return None;
                }
                let need_wake = thread.inspect_for_search(|held, resting, index_version| {
                    if !ThreadSearch::searches(held) {
                        return false;
                    }
                    searching.read_subject(held, titles.get(&held.project).map(String::as_str));
                    if !searching.wants_messages() {
                        return false;
                    }
                    if !resting {
                        searching.read_messages(held);
                        return false;
                    }
                    match (&candidates, index_version) {
                        (Some(candidates), Some(version)) if version <= candidates.version => {
                            candidates.contains(held.id)
                        }
                        _ => true,
                    }
                });
                if need_wake == Some(true) {
                    let matched = match &query_grams {
                        Some(grams) if !candidates.as_ref().is_some_and(|c| c.contains(thread.id())) => {
                            index.may_match(thread.id(), grams)
                        }
                        _ => true,
                    };
                    if matched {
                        thread.read(|held| {
                            if ThreadSearch::searches(held) {
                                searching.read_messages(held);
                            }
                        });
                    }
                }
            }
            Some(searching.found())
        });
        searched.await.unwrap_or_else(|_| Some(SearchResults::default()))
    }
}

impl ThreadSearch {
    pub(crate) fn new(query: &str) -> Self {
        let query: String = query.trim().chars().take(QUERY_MOST).collect();
        let query = query.trim().to_owned();
        let matcher = Matcher::new(&query);
        let hits_left = match &matcher {
            Some(matcher) if matcher.exact && matcher.words.len() > 1 => PHRASE_HITS,
            _ => MESSAGE_HITS,
        };
        let titles = fold_search_query(&query);
        Self { titles, matcher, query, subjects: Vec::new(), hits_left, best: HashMap::new(), folded_buf: Vec::new() }
    }

    fn wants_messages(&self) -> bool {
        self.matcher.is_some() && self.hits_left > 0
    }

    fn query_grams(&self) -> Option<Vec<Gram>> {
        let matcher = self.matcher.as_ref()?;
        let mut grams = Vec::new();
        for token in &matcher.tokens {
            let chars = &token.chars;
            if chars.len() >= 3 {
                for window in chars.windows(3) {
                    grams.push(Gram::tri(window[0], window[1], window[2]));
                }
            } else if chars.len() == 2 && (is_cjk_or_korean(chars[0]) || is_cjk_or_korean(chars[1])) {
                grams.push(Gram::bi(chars[0], chars[1]));
            }
        }
        grams.sort_unstable();
        grams.dedup();
        (!grams.is_empty()).then_some(grams)
    }

    fn searches(thread: &Snapshot) -> bool {
        thread.delegated_from.is_none() && thread.place.archived.is_none()
    }

    fn read_subject(&mut self, thread: &Snapshot, project: Option<&str>) {
        let branch = match &thread.head {
            Some(Head::Branch(branch)) => Some(branch.clone()),
            _ => None,
        };
        let title = thread.title().into_owned();
        self.subjects.push(Subject { id: thread.id, title, branch, project: project.map(str::to_owned) });
    }

    fn read_messages(&mut self, thread: &Snapshot) {
        let Some(matcher) = &self.matcher else { return };
        let messages = thread.items.iter().rev().filter(|item| searchable_message(thread, item));
        for item in messages {
            if self.hits_left == 0 {
                return;
            }
            if !matcher.contains_all(&item.text, &mut self.folded_buf) {
                continue;
            }
            self.hits_left -= 1;
            let text = as_read(&item.text);
            let Some((quality, offset)) = matcher.grade(&text) else { continue };
            let user = item.kind == ItemKind::UserMessage;
            match self.best.get_mut(&thread.id) {
                Some(best) => {
                    let count = match quality.partial_cmp(&best.quality) {
                        Some(Ordering::Greater) => 1,
                        Some(Ordering::Equal) => best.count + 1,
                        _ => best.count,
                    };
                    // Newest first, so a later one is older: it wins only by quality, or by being the user's.
                    let better = quality > best.quality || (quality == best.quality && user && !best.user);
                    if better {
                        *best = Hit { item: item.id, user, quality, offset, text, count };
                    } else {
                        best.count = count;
                    }
                }
                None => drop(self.best.insert(thread.id, Hit { item: item.id, user, quality, offset, text, count: 1 })),
            }
        }
    }

    /// Threads must be given newest first.
    #[cfg(test)]
    pub(crate) fn read(&mut self, thread: &Snapshot, project: Option<&str>) {
        if !Self::searches(thread) {
            return;
        }
        self.read_subject(thread, project);
        self.read_messages(thread);
    }

    pub(crate) fn found(mut self) -> SearchResults {
        if self.titles.is_empty() {
            return SearchResults::default();
        }
        self.subjects.sort_by_key(|subject| std::cmp::Reverse(subject.id.0));
        let subjects = &self.subjects;
        let score = |typos: bool| -> Vec<(&Subject, ThreadMatch)> {
            subjects.iter().filter_map(|subject| Some((subject, subject.score(&self.titles, typos)?))).collect()
        };
        let mut ranked = score(false);
        // A thread found by its title is listed there, however far down.
        let exact_titled: HashSet<ThreadId> = ranked.iter().map(|(subject, _)| subject.id).collect();
        // Typos only where nothing matched at a word's start: beside real matches they are noise.
        if !ranked.iter().any(|(_, matched)| matched.strong) {
            ranked = score(true);
        }
        let class_order = |matched: &ThreadMatch| {
            let class = match_class(matched.quality);
            (class.min(2), class, matched.whole_words)
        };
        // Stable, and the subjects are newest first, so the newer of two that match alike comes first.
        ranked.sort_by(|(_, left), (_, right)| {
            class_order(right).cmp(&class_order(left)).then(right.quality.total_cmp(&left.quality))
        });
        let threads: Vec<FoundThread> = ranked
            .into_iter()
            .take(THREAD_LIMIT)
            .map(|(subject, matched)| FoundThread { thread: subject.id, hint: matched.hint })
            .collect();
        let Some(matcher) = &self.matcher else { return SearchResults { threads, messages: Vec::new() } };
        let mut hits: Vec<(ThreadId, Hit)> =
            self.best.into_iter().filter(|(id, _)| !exact_titled.contains(id)).collect();
        hits.sort_by(|(left_id, left), (right_id, right)| {
            let word = |hit: &Hit| hit.quality >= MESSAGE_PREFIX;
            let weight = |hit: &Hit| 1.0 + (1.0 + hit.count as f64).log2();
            word(right)
                .cmp(&word(left))
                .then(right.quality.total_cmp(&left.quality))
                .then(weight(right).total_cmp(&weight(left)))
                .then(right_id.0.cmp(&left_id.0))
        });
        let messages = hits
            .into_iter()
            .take(MESSAGE_LIMIT)
            .map(|(thread, hit)| {
                let snippet = snippet(&hit.text, hit.offset);
                let marks = token_ranges(&snippet, matcher);
                let find = find_for(&snippet, &self.query, matcher);
                FoundMessage { thread, item: hit.item, user: hit.user, snippet, marks: marked(&marks), find }
            })
            .collect();
        SearchResults { threads, messages }
    }
}

struct MessageToken {
    chars: Vec<char>,
    /// Lowercase ASCII bytes when every character in `chars` is ASCII, for zero-allocation message filtering.
    ascii: Option<Vec<u8>>,
    must_start_word: bool,
    /// Long enough to grade a match, rather than only narrow it.
    grades: bool,
}

/// Every word of three characters or more, or of two Chinese, Japanese, or Korean ones, must be in a message; shorter
/// words narrow the matches without grading them.
struct Matcher {
    tokens: Vec<MessageToken>,
    words: Vec<Vec<char>>,
    exact: bool,
    long: usize,
}

impl Matcher {
    fn new(query: &str) -> Option<Self> {
        let words: Vec<Vec<char>> = unwrap_query(query)
            .split_whitespace()
            .map(|word| word.chars().map(folded).collect::<Vec<char>>())
            .collect();
        let searchable = |word: &[char]| {
            word.len() >= 3 || (word.len() == 2 && word.iter().any(|&character| is_cjk_or_korean(character)))
        };
        let long = words.iter().filter(|word| searchable(word)).count();
        if long == 0 {
            return None;
        }
        let (long_words, short_words): (Vec<&Vec<char>>, Vec<&Vec<char>>) =
            words.iter().partition(|word| searchable(word));
        let tokens = long_words
            .into_iter()
            .map(|word| (word, true))
            .chain(short_words.into_iter().map(|word| (word, false)))
            .map(|(word, grades)| MessageToken {
                ascii: word.iter().all(char::is_ascii).then(|| word.iter().map(|&c| c as u8).collect()),
                chars: word.clone(),
                must_start_word: word.len() < 4,
                grades,
            })
            .collect();
        Some(Self { tokens, words, exact: is_exact(query), long })
    }

    fn contains_all(&self, text: &str, folded_buf: &mut Vec<char>) -> bool {
        if text.is_ascii() {
            let haystack = text.as_bytes();
            return self
                .tokens
                .iter()
                .all(|token| token.ascii.as_deref().is_some_and(|needle| contains_ascii_lower(haystack, needle)));
        }
        folded_buf.clear();
        folded_buf.extend(text.chars().map(folded));
        self.tokens.iter().all(|token| find(folded_buf, &token.chars, 0).is_some())
    }

    /// `None` if a word is missing, or a short one is only inside words.
    fn grade(&self, text: &[char]) -> Option<(f64, usize)> {
        let folded: Vec<char> = text.iter().copied().map(folded).collect();
        let (mut quality, mut positions) = (1.0f64, Vec::new());
        for token in &self.tokens {
            let (at, found) = find_message_token(text, &folded, &token.chars, self.tokens.len() == 1)?;
            if found == MID_WORD && token.must_start_word {
                return None;
            }
            if token.grades {
                quality = quality.min(found);
            }
            positions.push(at);
        }
        if let Some(together) = together(text, &folded, &self.words, self.exact) {
            return Some((quality + PHRASE_BONUS, together.0));
        }
        if self.exact && (self.words.len() > 1 || quality < 1.0) {
            return None;
        }
        let (start, length) = shortest_span(&positions);
        let near = self.long > 1 && length <= NEAR_SPAN;
        Some((if near { quality + NEAR_BONUS } else { quality }, start))
    }
}

fn contains_ascii_lower(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let Some((&first, rest)) = needle_lower.split_first() else {
        return false;
    };
    if needle_lower.len() > haystack.len() {
        return false;
    }
    let first_upper = first.to_ascii_uppercase();
    let end = haystack.len() - needle_lower.len();
    for i in 0..=end {
        let b = haystack[i];
        if (b == first || b == first_upper)
            && haystack[i + 1..i + 1 + rest.len()].iter().zip(rest).all(|(&h, &n)| h.to_ascii_lowercase() == n)
        {
            return true;
        }
    }
    false
}

/// True also where the token there opens with punctuation of its own.
fn starts_word_at(text: &[char], index: usize) -> bool {
    let character = text[index];
    if !alphanumeric(character) && !symbol(character) {
        return true;
    }
    let at = |index: Option<usize>| index.and_then(|index| text.get(index).copied());
    word_start(at(index.checked_sub(2)), at(index.checked_sub(1)), character, at(Some(index + 1)))
}

fn ends_word_at(text: &[char], end: usize) -> bool {
    end >= text.len() || !alphanumeric(text[end]) || starts_word_at(text, end)
}

/// A commit's id or part of a UUID.
fn hex_id(run: &[char]) -> bool {
    run.len() >= 7 && run.iter().all(char::is_ascii_hexdigit) && run.iter().any(char::is_ascii_digit)
}

/// Never inside a hex id past its start, though a pasted id's start counts.
fn find_message_token(text: &[char], folded: &[char], token: &[char], first_only: bool) -> Option<(Vec<usize>, f64)> {
    let (mut quality, mut at) = (0.0f64, Vec::new());
    let mut run = (0usize, 0usize, false);
    for index in places(folded, token) {
        if index + token.len() > run.1 || run.1 == 0 {
            let mut start = index;
            while start > 0 && alphanumeric(text[start - 1]) {
                start -= 1;
            }
            let mut end = index + token.len();
            while end < text.len() && alphanumeric(text[end]) {
                end += 1;
            }
            run = (start, end, hex_id(&text[start..end]));
        }
        if run.2 && run.0 < index {
            continue;
        }
        let found = match () {
            () if !starts_word_at(text, index) => MID_WORD,
            () if ends_word_at(text, index + token.len()) => 1.0,
            () => MESSAGE_PREFIX,
        };
        if found > quality {
            quality = found;
            at = vec![index];
            if first_only && quality == 1.0 {
                break;
            }
        } else if !first_only && found == quality {
            at.push(index);
        }
    }
    (!at.is_empty()).then_some((at, quality))
}

fn together(text: &[char], folded: &[char], words: &[Vec<char>], exact: bool) -> Option<(usize, usize)> {
    if words.len() < 2 {
        return None;
    }
    'starts: for start in places(folded, &words[0]) {
        if !exact && start > 0 && alphanumeric(folded[start - 1]) {
            continue;
        }
        let mut end = start + words[0].len();
        for word in &words[1..] {
            let mut next = end;
            while next < folded.len() && folded[next].is_whitespace() && (!exact || next - end < PHRASE_GAP) {
                next += 1;
            }
            if next == end || !folded[next..].starts_with(word) {
                continue 'starts;
            }
            end = next + word.len();
        }
        let whole = match exact {
            true => starts_word_at(text, start) && ends_word_at(text, end),
            false => end >= folded.len() || !alphanumeric(folded[end]),
        };
        if whole {
            return Some((start, end));
        }
    }
    None
}

fn shortest_span(places: &[Vec<usize>]) -> (usize, usize) {
    let mut hits: Vec<(usize, usize)> =
        places.iter().enumerate().flat_map(|(word, at)| at.iter().map(move |&index| (index, word))).collect();
    hits.sort_unstable();
    let mut counts = vec![0usize; places.len()];
    let (mut covered, mut left) = (0, 0);
    let mut best = (hits.first().map_or(0, |hit| hit.0), usize::MAX);
    for &(index, word) in &hits {
        counts[word] += 1;
        if counts[word] == 1 {
            covered += 1;
        }
        while covered == places.len() {
            let (first, first_word) = hits[left];
            if index - first < best.1 {
                best = (first, index - first);
            }
            counts[first_word] -= 1;
            if counts[first_word] == 0 {
                covered -= 1;
            }
            left += 1;
        }
    }
    best
}

/// Each Markdown link reads as its words, since the address does not show.
fn as_read(text: &str) -> Vec<char> {
    let characters: Vec<char> = text.chars().collect();
    let mut read = Vec::with_capacity(characters.len());
    let mut index = 0;
    while index < characters.len() {
        let open = if characters[index] == '!' && characters.get(index + 1) == Some(&'[') { index + 1 } else { index };
        if characters[open] == '['
            && let Some(close) =
                characters[open + 1..].iter().position(|&c| c == ']' || c == '\n').map(|at| open + 1 + at)
            && characters[close] == ']'
            && characters.get(close + 1) == Some(&'(')
            && let Some(end) =
                characters[close + 2..].iter().position(|&c| c == ')' || c.is_whitespace()).map(|at| close + 2 + at)
            && characters[end] == ')'
        {
            read.extend_from_slice(&characters[open + 1..close]);
            index = end + 1;
            continue;
        }
        read.push(characters[index]);
        index += 1;
    }
    read
}

/// Emphasis and code marks are taken out, as they do not show.
fn snippet(text: &[char], start: usize) -> String {
    let mut from = start.saturating_sub(SNIPPET_LEAD);
    if from > 0
        && let Some(space) = text[from..start].iter().position(|character| character.is_whitespace())
    {
        from += space + 1;
    }
    let raw_end = text.len().min(from + SNIPPET_LENGTH * 2);
    let raw: String = text[from..raw_end].iter().collect();
    let unmarked = raw.replace("**", "").replace('`', "");
    let shown: Vec<char> = unmarked.split_whitespace().collect::<Vec<_>>().join(" ").chars().collect();
    let end = shown.len().min(SNIPPET_LENGTH - 2);
    let cut = end < shown.len() || raw_end < text.len();
    let shown: String = shown[..end].iter().collect();
    format!("{}{shown}{}", if from > 0 { "…" } else { "" }, if cut { "…" } else { "" })
}

fn token_ranges(snippet: &str, matcher: &Matcher) -> Vec<(usize, usize)> {
    let field = Field::new(snippet);
    let original: Vec<char> = snippet.chars().collect();
    if matcher.exact && matcher.words.len() > 1 {
        let mut ranges = Vec::new();
        let mut from = 0;
        while let Some((start, end)) = together(&original[from..], &field.text[from..], &matcher.words, true) {
            ranges.push((from + start, from + end));
            from += end;
        }
        return ranges;
    }
    let mut ranges = Vec::new();
    for token in matcher.tokens.iter().filter(|token| token.grades) {
        let mut from = 0;
        while let Some(index) = find(&field.text, &token.chars, from) {
            let skipped = match matcher.exact {
                true => !starts_word_at(&original, index) || !ends_word_at(&original, index + token.chars.len()),
                false => token.must_start_word && !own_boundary(&token.chars) && !field.starts_at(index),
            };
            if skipped {
                from = index + 1;
                continue;
            }
            ranges.push((index, index + token.chars.len()));
            from = index + token.chars.len();
        }
    }
    merged(ranges)
}

fn find_for(snippet: &str, query: &str, matcher: &Matcher) -> String {
    let original: Vec<char> = snippet.chars().collect();
    let folded: Vec<char> = original.iter().copied().map(folded).collect();
    let text = |(start, end): (usize, usize)| original[start..end].iter().collect::<String>();
    if matcher.exact
        && let Some(&range) = token_ranges(snippet, matcher).first()
    {
        return text(range);
    }
    if let Some(range) = together(&original, &folded, &matcher.words, false) {
        return text(range);
    }
    let longest = matcher.tokens.iter().filter(|token| token.grades).max_by_key(|token| token.chars.len());
    let Some(longest) = longest else { return query.to_owned() };
    let places: Vec<usize> = places(&folded, &longest.chars).collect();
    let whole = places.iter().find(|&&at| !original.get(at + longest.chars.len()).is_some_and(|c| alphanumeric(*c)));
    match whole.or(places.first()) {
        Some(&at) => text((at, at + longest.chars.len())),
        None => longest.chars.iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{DelegatedFrom, HintField, Item, MarkedSpan, ProjectId};

    fn thread(id: u64, branch: Option<&str>, messages: &[(ItemKind, &str)]) -> Snapshot {
        let mut thread = Snapshot::new(ThreadId(id), "test", "/somewhere");
        thread.project = ProjectId(1);
        thread.head = branch.map(|branch| Head::Branch(branch.to_owned()));
        thread.items = messages
            .iter()
            .enumerate()
            .map(|(at, (kind, text))| Item {
                switch: None,
                id: ItemId(at as u64 + 1),
                kind: *kind,
                text: (*text).to_owned(),
                attachments: Vec::new(),
                state: ItemState::Complete,
                request: None,
                questions: None,
                todos: Vec::new(),
                send_id: None,
                scheduled_task: None,
                started: None,
                ended: None,
                input: None,
            })
            .collect();
        thread
    }

    #[test]
    fn threads_are_found_by_title_and_branch_and_then_by_the_text_of_their_messages() {
        use ItemKind::{AssistantText, UserMessage};
        let mut child = thread(5, None, &[(UserMessage, "Fix the sidebar overflow")]);
        child.delegated_from = Some(DelegatedFrom {
            thread: ThreadId(1),
            task: 1,
            title: "Fix the sidebar overflow".to_owned(),
            native: false,
        });
        let threads = [
            thread(1, Some("main"), &[(UserMessage, "Tidy the README"), (AssistantText, "The sidebar is fine.")]),
            thread(2, Some("sidebar-fixes"), &[(UserMessage, "Look at the layout")]),
            thread(3, None, &[(UserMessage, "Fix the sidebar overflow")]),
            thread(4, None, &[(UserMessage, "Why does it scroll?"), (AssistantText, "The **sidebar** wraps.")]),
            child,
        ];
        let mut searching = ThreadSearch::new("sidebar");
        for thread in threads.iter().rev() {
            searching.read(thread, Some("lithium"));
        }
        let found = searching.found();

        let by_title: Vec<(u64, Option<HintField>)> =
            found.threads.iter().map(|found| (found.thread.0, found.hint.as_ref().map(|hint| hint.field))).collect();
        assert_eq!(by_title, [(3, None), (2, Some(HintField::Branch))], "{found:?}");
        let by_message: Vec<(u64, u64, &str)> =
            found.messages.iter().map(|found| (found.thread.0, found.item.0, found.snippet.as_str())).collect();
        assert_eq!(by_message, [(4, 2, "The sidebar wraps."), (1, 2, "The sidebar is fine.")], "{found:?}");
        assert_eq!(found.messages[0].marks, [MarkedSpan { start: 4, end: 11 }]);
        assert_eq!(found.messages[0].find, "sidebar");
    }
}
