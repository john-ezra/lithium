//! Finds the daemon's threads that match what the user types, as T3 Code's command palette finds them: each thread
//! by its title, the branch its folder is on, and its project's title, ranked by how well they match, and then the
//! threads whose messages match, each by the best of its messages, ranked the same way, leaving out those already
//! found by title. A thread an agent delegated a task to has no row of its own, and is not searched.
//!
//! Titles, branches, and projects match as [`lithium_protocol::matching`] says. Where T3 Code lifts a thread the user
//! has used lately or opened often, Lithium, which records no opens, and the times of a thread's messages only since
//! it began to keep them, takes the newer thread.

use lithium_protocol::matching::{
    Field, MID_WORD, ThreadMatch, alphanumeric, cjk, find, fold_search_query, is_exact, marked, match_class, merged,
    own_boundary, places, score_thread, symbol, unwrap_query, word_start,
};
use lithium_protocol::{
    FoundMessage, FoundThread, Head, ItemId, ItemKind, ItemState, Thread as Snapshot, ThreadId, folded,
};
use std::cmp::Ordering;
use std::collections::HashMap;

/// The most threads found by title, as T3 Code's palette lists.
const THREAD_LIMIT: usize = 20;

/// The most threads found by their messages, as T3 Code's palette lists under "In messages".
const MESSAGE_LIMIT: usize = 10;

/// The most matching messages read for a query, newest first, as T3 Code stops so that a common word costs no more
/// as the history grows; a quoted phrase, whose candidates mostly fail, reads more.
const MESSAGE_HITS: usize = 2_000;
const PHRASE_HITS: usize = 10_000;

/// The most of a query searched for, as T3 Code searches a pasted wall of text by its start.
const QUERY_MOST: usize = 200;

/// The most characters of a snippet, and how far before the match it may start.
const SNIPPET_LENGTH: usize = 240;
const SNIPPET_LEAD: usize = 24;

/// The most whitespace between two words of a quoted query in a message: a line break and its indentation.
const PHRASE_GAP: usize = 16;

/// The widest stretch of a message in which its words count as near each other, about what a result row shows.
const NEAR_SPAN: usize = 60;

const MESSAGE_PREFIX: f64 = 0.8;
const PHRASE_BONUS: f64 = 0.25;
const NEAR_BONUS: f64 = 0.1;

/// What a thread is searched by besides its messages.
struct Subject {
    id: ThreadId,
    title: String,
    branch: Option<String>,
    project: Option<String>,
}

impl Subject {
    /// How well the thread matches the folded `query`, as [`score_thread`] says.
    fn score(&self, query: &str, typos: bool) -> Option<ThreadMatch> {
        score_thread(query, &self.title, self.branch.as_deref(), self.project.as_deref(), typos)
    }
}

/// What a search found: the threads by title, best first, and then the threads by their messages, best first.
#[derive(Debug, Default)]
pub(crate) struct Found {
    pub threads: Vec<FoundThread>,
    pub messages: Vec<FoundMessage>,
}

/// A search under way: the query, and the best message of each thread read so far.
pub(crate) struct Searching {
    /// The query as titles are matched against it, folded.
    titles: String,
    /// What messages are matched by, or `None` where the query has no word long enough to search messages for.
    matcher: Option<Matcher>,
    query: String,
    /// The threads read so far.
    subjects: Vec<Subject>,
    /// The matching messages still to read before the search stops reading more.
    hits_left: usize,
    best: HashMap<ThreadId, Hit>,
}

/// A thread's best message so far, and how many of its messages match as well.
struct Hit {
    item: ItemId,
    user: bool,
    quality: f64,
    offset: usize,
    text: Vec<char>,
    count: usize,
}

impl Searching {
    pub(crate) fn new(query: &str) -> Self {
        let query: String = query.trim().chars().take(QUERY_MOST).collect();
        let query = query.trim().to_owned();
        let matcher = Matcher::new(&query);
        let hits_left = match &matcher {
            Some(matcher) if matcher.exact && matcher.words.len() > 1 => PHRASE_HITS,
            _ => MESSAGE_HITS,
        };
        let titles = fold_search_query(&query);
        Self { titles, matcher, query, subjects: Vec::new(), hits_left, best: HashMap::new() }
    }

    /// Reads `thread`, of the project titled `project`, unless it is archived or an agent delegated a task to it, as
    /// T3 Code searches neither: its title and branch,
    /// and its messages, newest first, as far as the search reads, the user's and the agent's finished replies, as
    /// they read, a link as its words. The search reads newest threads first wherever it is given them in that order.
    pub(crate) fn read(&mut self, thread: &Snapshot, project: Option<&str>) {
        if thread.delegated_from.is_some() || thread.place.archived.is_some() {
            return;
        }
        let branch = match &thread.head {
            Some(Head::Branch(branch)) => Some(branch.clone()),
            _ => None,
        };
        let title = thread.title().into_owned();
        self.subjects.push(Subject { id: thread.id, title, branch, project: project.map(str::to_owned) });
        let Some(matcher) = &self.matcher else { return };
        let messages = thread.items.iter().rev().filter(|item| match item.kind {
            ItemKind::UserMessage => !thread.is_wake(item.id),
            ItemKind::AssistantText => item.state != ItemState::Open,
            _ => false,
        });
        for item in messages {
            if self.hits_left == 0 {
                return;
            }
            let folded: Vec<char> = item.text.chars().map(folded).collect();
            if !matcher.tokens.iter().all(|token| find(&folded, &token.chars, 0).is_some()) {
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

    /// What was found among the threads read.
    pub(crate) fn found(mut self) -> Found {
        if self.titles.is_empty() {
            return Found::default();
        }
        self.subjects.sort_by_key(|subject| std::cmp::Reverse(subject.id.0));
        let subjects = &self.subjects;
        let score = |typos: bool| -> Vec<(&Subject, ThreadMatch)> {
            subjects.iter().filter_map(|subject| Some((subject, subject.score(&self.titles, typos)?))).collect()
        };
        let mut ranked = score(false);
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
        let Some(matcher) = &self.matcher else { return Found { threads, messages: Vec::new() } };
        // A thread found by its title is listed there, however far down.
        let by_title = |id: ThreadId| {
            subjects
                .iter()
                .find(|subject| subject.id == id)
                .is_none_or(|subject| subject.score(&self.titles, false).is_some())
        };
        let mut hits: Vec<(ThreadId, Hit)> = self.best.into_iter().filter(|(id, _)| !by_title(*id)).collect();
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
        Found { threads, messages }
    }
}

/// A word of a query as messages are searched for it.
struct MessageToken {
    chars: Vec<char>,
    /// Too short to be found inside a word.
    must_start_word: bool,
    /// Long enough to be searched for, and so to grade a match, rather than only narrow it.
    grades: bool,
}

/// What messages are matched by: every word of the query of three characters or more, or two Chinese, Japanese, or
/// Korean ones, must be in a message, and the shorter words narrow the matches without grading them.
struct Matcher {
    tokens: Vec<MessageToken>,
    /// Every word, in the order typed.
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
            let korean = |character: &char| matches!(u32::from(*character), 0xAC00..=0xD7AF);
            word.len() >= 3 || (word.len() == 2 && word.iter().any(|character| cjk(*character) || korean(character)))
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
            .map(|(word, grades)| MessageToken { chars: word.clone(), must_start_word: word.len() < 4, grades })
            .collect();
        Some(Self { tokens, words, exact: is_exact(query), long })
    }

    /// How well `text` matches, and where a snippet should start to show it, or `None` if a word is missing, or a
    /// short one only inside words: 1 where every word is whole, 0.8 where one only starts a word, 0.3 where one is
    /// only inside words, and more where the words stand together as typed, or near each other.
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

/// Whether the word at `index` of `text` starts there, or the token there opens with punctuation of its own.
fn starts_word_at(text: &[char], index: usize) -> bool {
    let character = text[index];
    if !alphanumeric(character) && !symbol(character) {
        return true;
    }
    let at = |index: Option<usize>| index.and_then(|index| text.get(index).copied());
    word_start(at(index.checked_sub(2)), at(index.checked_sub(1)), character, at(Some(index + 1)))
}

/// Whether a word of `text` ends just before `end`.
fn ends_word_at(text: &[char], end: usize) -> bool {
    end >= text.len() || !alphanumeric(text[end]) || starts_word_at(text, end)
}

/// Whether `run` is a commit's id or part of a UUID: seven or more hexadecimal digits, with a digit among them.
fn hex_id(run: &[char]) -> bool {
    run.len() >= 7 && run.iter().all(char::is_ascii_hexdigit) && run.iter().any(char::is_ascii_digit)
}

/// Where `token` best stands in `folded`, the fold of `text`: the places it is a whole word, else where it starts
/// one, else inside a word, and how well; never past the start of a hex id, though a pasted id's start counts. With
/// `first_only`, the first whole word ends the search.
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

/// Where the `words` first stand together in `folded`, as typed, whatever whitespace is between them: as whole words,
/// or for an `exact` query with at most [`PHRASE_GAP`] of whitespace between them, starting and ending words as single
/// words do; `None` for a single word.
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

/// The shortest stretch holding one place of each word, by its start and length, from each word's places.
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

/// `text` as a message reads: each Markdown link as its words, since the address does not show.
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

/// Up to [`SNIPPET_LENGTH`] characters of `text`, starting a few words before the match at `start`, its emphasis and
/// code marks taken out, as they do not show, its whitespace made single spaces, with an ellipsis where it was cut.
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

/// Where `snippet` holds a word `matcher` searches for, each that is too short to be found inside a word only where
/// it starts one, or, for a quoted query, only where its words stand together.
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

/// What to find in the thread to come to the match `snippet` shows, as the snippet writes it: the quoted query's
/// words as they stand together in it, or the query's words together, or else the longest word of it, whole where it
/// is whole.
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
    use lithium_protocol::{DelegatedFrom, HintField, Item, Marked, ProjectId};

    fn thread(id: u64, branch: Option<&str>, messages: &[(ItemKind, &str)]) -> Snapshot {
        let mut thread = Snapshot::new(ThreadId(id), "test", "/somewhere");
        thread.project = ProjectId(1);
        thread.head = branch.map(|branch| Head::Branch(branch.to_owned()));
        thread.items = messages
            .iter()
            .enumerate()
            .map(|(at, (kind, text))| Item {
                id: ItemId(at as u64 + 1),
                kind: *kind,
                text: (*text).to_owned(),
                attachments: Vec::new(),
                state: ItemState::Complete,
                request: None,
                questions: None,
                send_id: None,
                started: None,
                ended: None,
                input: None,
            })
            .collect();
        thread
    }

    /// A query finds threads by title, best first, then by branch, saying so, and then, under them, the threads
    /// whose messages match that its title search did not find, each by its best message; a thread an agent was
    /// delegated a task in is not searched.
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
        let mut searching = Searching::new("sidebar");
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
        assert_eq!(found.messages[0].marks, [Marked { start: 4, end: 11 }]);
        assert_eq!(found.messages[0].find, "sidebar");
    }
}
