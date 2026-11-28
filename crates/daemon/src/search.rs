//! Finds the daemon's threads that match what the user types, as T3 Code's command palette finds them: each thread
//! by its title, the branch its folder is on, and its project's title, ranked by how well they match, and then the
//! threads whose messages match, each by the best of its messages, ranked the same way, leaving out those already
//! found by title. A thread an agent delegated a task to has no row of its own, and is not searched.
//!
//! Matching ignores case. A word of the query matches best whole, then at the start of a word, then joined to the
//! next word, then with one letter wrong, and inside a word only in a title and only from four letters; words in
//! double quotes match only together, as typed. Where T3 Code lifts a thread the user has used lately or opened
//! often, Null Code, which records no times of a thread's messages and no opens, takes the newer thread.

use nullcode_protocol::{
    FoundMessage, FoundThread, Head, Hint, HintField, ItemId, ItemKind, ItemState, Marked, Thread as Snapshot,
    ThreadId, folded,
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

const WHOLE_WORD: f64 = 1.0;
const WHOLE_NAME: f64 = 1.5;
const MID_WORD: f64 = 0.3;
const TYPO: f64 = 0.45;
const JOINED_WORDS: f64 = 0.6;
const MESSAGE_PREFIX: f64 = 0.8;
const PHRASE_BONUS: f64 = 0.25;
const NEAR_BONUS: f64 = 0.1;

/// Words a phrase-like query carries that a title may leave out.
const FILLER_WORDS: &[&str] = &["a", "an", "and", "for", "in", "of", "on", "the", "to", "with"];

/// The prefix of the branches the daemon names itself, which nearly every thread in a worktree has, and so tells
/// threads apart by nothing.
const DAEMON_BRANCHES: &str = "nullcode-";

/// What a thread is searched by besides its messages.
struct Subject {
    id: ThreadId,
    title: String,
    branch: Option<String>,
    project: Option<String>,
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
            ItemKind::UserMessage => thread.woken_by(item.id).next().is_none(),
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
            subjects.iter().filter_map(|subject| Some((subject, score_thread(&self.titles, subject, typos)?))).collect()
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
                .is_none_or(|subject| score_thread(&self.titles, subject, false).is_some())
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

fn alphanumeric(character: char) -> bool {
    character.is_alphanumeric()
}

/// Whether `character` is an emoji or another symbol, which can be searched for, and so starts a word.
fn symbol(character: char) -> bool {
    matches!(u32::from(character), 0x2190..=0x21FF | 0x2300..=0x23FF | 0x2460..=0x27BF | 0x2900..=0x2BFF | 0x1F000..=0x1FAFF)
}

/// Whether `character` is a Chinese or Japanese one, each of which starts a word, as such text has no spaces.
fn cjk(character: char) -> bool {
    matches!(u32::from(character), 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

/// Whether `character` starts a word after `previous` and `before_previous`: after anything but a letter or a digit,
/// at a change of case into a capital, at the last capital of an acronym before a lowercase letter, between a digit
/// and a letter, and at every Chinese or Japanese character; never after an apostrophe within a word.
fn word_start(before_previous: Option<char>, previous: Option<char>, character: char, next: Option<char>) -> bool {
    let after_apostrophe =
        previous.is_some_and(|previous| matches!(previous, '\'' | '’')) && before_previous.is_some_and(alphanumeric);
    if !(alphanumeric(character) || symbol(character)) || after_apostrophe {
        return false;
    }
    let Some(previous) = previous else { return true };
    !alphanumeric(previous)
        || (previous.is_lowercase() && character.is_uppercase())
        || (previous.is_uppercase() && character.is_uppercase() && next.is_some_and(char::is_lowercase))
        || previous.is_numeric() != character.is_numeric()
        || cjk(character)
}

/// Where `needle` is in `haystack`, from `from` on.
fn find(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&at| haystack[at..].starts_with(needle))
}

/// Every place `needle` is in `haystack`, overlapping ones included.
fn places<'a>(haystack: &'a [char], needle: &'a [char]) -> impl Iterator<Item = usize> + 'a {
    let mut from = 0;
    std::iter::from_fn(move || {
        let at = find(haystack, needle, from)?;
        from = at + 1;
        Some(at)
    })
}

/// A text folded, with where its words start.
struct Field {
    text: Vec<char>,
    starts: Vec<bool>,
}

impl Field {
    fn new(source: &str) -> Self {
        let characters: Vec<char> = source.chars().collect();
        let at = |index: Option<usize>| index.and_then(|index| characters.get(index).copied());
        let starts = (0..characters.len())
            .map(|index| {
                word_start(at(index.checked_sub(2)), at(index.checked_sub(1)), characters[index], at(Some(index + 1)))
            })
            .collect();
        Self { text: characters.into_iter().map(folded).collect(), starts }
    }

    fn starts_at(&self, index: usize) -> bool {
        self.starts.get(index).copied().unwrap_or(false)
    }

    /// Where the word at `index` ends: at the next word's start or at the first character that is neither a letter
    /// nor a digit.
    fn word_end(&self, index: usize) -> usize {
        let mut end = index + 1;
        while end < self.text.len() && !self.starts[end] && alphanumeric(self.text[end]) {
            end += 1;
        }
        end
    }

    /// Whether a match ending at `end` ends a word.
    fn ends_word(&self, end: usize) -> bool {
        end >= self.text.len() || self.starts[end] || !alphanumeric(self.text[end])
    }
}

/// How well a word of the query matched a field, and where, with the separate stretches of words typed together.
#[derive(Clone, Debug)]
struct TokenMatch {
    score: f64,
    start: usize,
    end: usize,
    letters: Option<Vec<(usize, usize)>>,
}

/// Whether `token` opens with punctuation, as ".ts" does, which brings its own boundary.
fn own_boundary(token: &[char]) -> bool {
    token.first().is_some_and(|&first| !alphanumeric(first) && !symbol(first))
}

/// How well `token` matches `field`: whole at a word's start, else at a word's start as the start of a longer word,
/// else, from four characters and where `mid_word` allows, inside a word; then, in the `primary` field, as words typed
/// together; then, with `typos`, from three characters and with a letter, as a word with one edit, its first letter
/// kept but where its first two are swapped.
fn match_token(field: &Field, token: &[char], typos: bool, primary: bool, mid_word: bool) -> Option<TokenMatch> {
    let mut best: Option<TokenMatch> = None;
    let brings_boundary = own_boundary(token);
    for index in places(&field.text, token) {
        if field.starts[index] || brings_boundary {
            let end = index + token.len();
            let mut run_end = end;
            while run_end < field.text.len() && alphanumeric(field.text[run_end]) {
                run_end += 1;
            }
            let score = match field.ends_word(end) {
                true => WHOLE_WORD,
                false => 0.7 + (0.2 * token.len() as f64) / (run_end - index) as f64,
            };
            if best.as_ref().is_none_or(|best| score > best.score) {
                best = Some(TokenMatch { score, start: index, end, letters: None });
            }
            if score == WHOLE_WORD {
                return best;
            }
        } else if mid_word && token.len() >= 4 && best.is_none() {
            best = Some(TokenMatch { score: MID_WORD, start: index, end: index + token.len(), letters: None });
        }
    }
    let weak = best.as_ref().is_none_or(|best| best.score <= MID_WORD);
    if weak
        && primary
        && let Some(joined) = joined_words(field, token)
    {
        return Some(joined);
    }
    if !weak || !typos || token.len() < 3 || !token.iter().any(|character| character.is_alphabetic()) {
        return best;
    }
    for index in (0..field.text.len()).filter(|&index| field.starts[index]) {
        let first = field.text[index];
        let kept =
            first == token[0] || (token.len() > 3 && first == token[1] && field.text.get(index + 1) == Some(&token[0]));
        if !kept {
            continue;
        }
        let mut run_end = index + 1;
        while run_end < field.text.len() && alphanumeric(field.text[run_end]) {
            run_end += 1;
        }
        let word = &field.text[index..run_end];
        // A short word forgives only a swap or one letter missing: any other edit of it matches too much.
        let short = token.len() <= 4;
        let lengths = match short {
            true => vec![token.len(), token.len() + 1],
            false => vec![token.len(), token.len() - 1, token.len() + 1],
        };
        for length in lengths.into_iter().filter(|&length| length <= word.len()) {
            if within_one_edit(token, &word[..length], short && length == token.len()) {
                return Some(TokenMatch { score: TYPO, start: index, end: index + length, letters: None });
            }
        }
    }
    best
}

/// Whether `left` and `right` are one substitution, insertion, deletion, or swap of neighbours apart; with
/// `swap_only`, one swap.
fn within_one_edit(left: &[char], right: &[char], swap_only: bool) -> bool {
    if left.len().abs_diff(right.len()) > usize::from(!swap_only) {
        return false;
    }
    let common = left.iter().zip(right).take_while(|(left, right)| left == right).count();
    let (left, right) = (&left[common..], &right[common..]);
    let rest = |part: &[char]| if part.is_empty() { 0 } else { 1 };
    let swapped =
        left.len() > 1 && right.len() > 1 && left[0] == right[1] && left[1] == right[0] && left[2..] == right[2..];
    if swap_only {
        return swapped;
    }
    let (left_tail, right_tail) = (&left[rest(left)..], &right[rest(right)..]);
    swapped || left == right || left_tail == right_tail || left_tail == right || left == right_tail
}

/// `token` as whole words typed together at word starts of `field`, as "vscode" for "VS Code". Short words followed by
/// a short prefix are noise inside a title, so they count only at its start, before three letters, or as a whole word.
fn joined_words(field: &Field, token: &[char]) -> Option<TokenMatch> {
    let first_start = field.starts.iter().position(|&starts| starts);
    for start in places(&field.text, &token[..1]) {
        if !field.starts[start] {
            continue;
        }
        let (mut runs, mut at, mut rest) = (Vec::new(), start, token);
        while !rest.is_empty() && at < field.text.len() {
            let end = field.word_end(at);
            if rest.len() <= end - at && field.text[at..].starts_with(rest) {
                runs.push((at, at + rest.len()));
                rest = &[];
            } else if rest.starts_with(&field.text[at..end]) {
                runs.push((at, end));
                rest = &rest[end - at..];
                at = end;
                while at < field.text.len() && !field.starts[at] {
                    at += 1;
                }
            } else {
                break;
            }
        }
        let Some(&(last_start, last_end)) = runs.last() else { continue };
        if !rest.is_empty() || runs.len() < 2 {
            continue;
        }
        let long = |&(start, end): &(usize, usize)| end - start >= 3;
        if last_end == field.word_end(last_start)
            || long(&(last_start, last_end))
            || Some(start) == first_start
            || runs[..runs.len() - 1].iter().all(long)
        {
            return Some(TokenMatch { score: JOINED_WORDS, start, end: last_end, letters: Some(runs) });
        }
    }
    None
}

/// A field of a thread, weighed against the others.
struct Weighted {
    field: Field,
    weight: f64,
    /// Where the thread lives, which helps a match without making it strong.
    context: bool,
    /// Whether a word may match inside a word here, as only a title allows.
    mid_word: bool,
    empty: bool,
}

impl Weighted {
    fn new(value: &str, weight: f64) -> Self {
        Self { field: Field::new(value), weight, context: false, mid_word: false, empty: value.is_empty() }
    }
}

/// How well a query matched a thread's fields.
#[derive(Debug)]
struct FieldsMatch {
    /// From about 0.3, inside a word, to 1.5, the whole title.
    quality: f64,
    /// Every word but optional filler, of three characters or more, matched whole at full weight.
    whole_words: bool,
    /// Every word matched at a word's start, without a typo.
    strong: bool,
    /// Where the first field matched.
    primary_ranges: Vec<(usize, usize)>,
}

/// A query between double quotes asks for its words together, as typed.
fn exact_phrase(query: &str) -> Option<&str> {
    (query.chars().count() > 2 && query.starts_with('"') && query.ends_with('"')).then(|| &query[1..query.len() - 1])
}

/// How well the folded `query` matches `fields`, the first of which is the name, or `None` if a word of it matches
/// none: each word's best weighted match, averaged, with a bonus where the name holds the whole query, or is it.
fn match_fields(query: &str, fields: &[Weighted], typos: bool) -> Option<FieldsMatch> {
    if query.is_empty() {
        return None;
    }
    if let Some(phrase) = exact_phrase(query) {
        return match_exact_phrase(phrase, fields);
    }
    let tokens: Vec<Vec<char>> =
        query.split(' ').filter(|token| !token.is_empty()).map(|t| t.chars().collect()).collect();
    if tokens.is_empty() {
        return None;
    }
    let filler = |token: &[char]| FILLER_WORDS.iter().any(|word| word.chars().eq(token.iter().copied()));
    let filler_optional = tokens.iter().any(|token| !filler(token));
    let (mut ranges, mut total, mut counted, mut not_whole, mut strong) = (Vec::new(), 0.0, 0usize, false, true);
    for token in &tokens {
        let (mut best, mut best_primary, mut at_word_start) = (0.0, None, false);
        for (index, weighted) in fields.iter().enumerate() {
            if weighted.empty || (best >= weighted.weight && index != 0 && at_word_start) {
                continue;
            }
            let primary = index == 0;
            let Some(matched) = match_token(&weighted.field, token, typos, primary, weighted.mid_word) else {
                continue;
            };
            if matched.score >= 0.7 && !weighted.context {
                at_word_start = true;
            }
            if matched.score * weighted.weight > best {
                best = matched.score * weighted.weight;
            }
            if primary {
                best_primary = Some(matched);
            }
        }
        if best == 0.0 {
            if filler_optional && filler(token) {
                continue;
            }
            return None;
        }
        strong &= at_word_start;
        if let Some(matched) = best_primary {
            ranges.extend(matched.letters.unwrap_or_else(|| vec![(matched.start, matched.end)]));
        }
        total += best;
        counted += 1;
        not_whole |= match filler(token) {
            true => !filler_optional,
            false => token.len() < 3 || best < WHOLE_WORD,
        };
    }
    let mut quality = total / counted as f64;
    if let Some(primary) = fields.first().filter(|primary| !primary.empty) {
        let query: Vec<char> = query.chars().collect();
        if primary.field.text == query {
            quality += WHOLE_NAME - WHOLE_WORD;
        } else if tokens.len() > 1 && find(&primary.field.text, &query, 0).is_some() {
            quality += 0.25;
        }
    }
    Some(FieldsMatch { quality, whole_words: !not_whole, strong, primary_ranges: merged(ranges) })
}

/// A quoted query: one field must hold its words together, as whole words.
fn match_exact_phrase(phrase: &str, fields: &[Weighted]) -> Option<FieldsMatch> {
    let words: Vec<Vec<char>> =
        phrase.split(' ').filter(|word| !word.is_empty()).map(|w| w.chars().collect()).collect();
    if words.is_empty() {
        return None;
    }
    let (mut best, mut primary_range) = (0.0f64, None);
    for (index, weighted) in fields.iter().enumerate().filter(|(_, weighted)| !weighted.empty) {
        let Some(range) = whole_phrase(&weighted.field, &words) else { continue };
        best = best.max(weighted.weight);
        if index == 0 {
            primary_range = Some(range);
        }
    }
    if best == 0.0 {
        return None;
    }
    let whole_name = primary_range.is_some_and(|(start, end)| start == 0 && end == fields[0].field.text.len());
    let bonus = match () {
        () if whole_name => WHOLE_NAME - WHOLE_WORD,
        () if primary_range.is_some() && words.len() > 1 => 0.25,
        () => 0.0,
    };
    let primary_ranges = primary_range.into_iter().collect();
    Some(FieldsMatch { quality: best + bonus, whole_words: best >= WHOLE_WORD, strong: true, primary_ranges })
}

/// Where `words` stand side by side in `field` as whole words, whatever whitespace is between them.
fn whole_phrase(field: &Field, words: &[Vec<char>]) -> Option<(usize, usize)> {
    let text = &field.text;
    let brings_boundary = own_boundary(&words[0]);
    'starts: for start in places(text, &words[0]) {
        if !field.starts[start] && !brings_boundary {
            continue;
        }
        let mut end = start + words[0].len();
        for word in &words[1..] {
            let mut next = end;
            while next < text.len() && text[next].is_whitespace() {
                next += 1;
            }
            if next == end || !text[next..].starts_with(word) {
                continue 'starts;
            }
            end = next + word.len();
        }
        if field.ends_word(end) {
            return Some((start, end));
        }
    }
    None
}

/// `ranges` sorted, with those that touch or overlap joined.
fn merged(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

fn marked(ranges: &[(usize, usize)]) -> Vec<Marked> {
    let at = |index: usize| u32::try_from(index).unwrap_or(u32::MAX);
    ranges.iter().map(|&(start, end)| Marked { start: at(start), end: at(end) }).collect()
}

/// `query` without the quotes and spaces around it, so that its words never start or end with a quote.
fn unwrap_query(query: &str) -> &str {
    query.trim_matches(|character: char| {
        matches!(character, '"' | '\'' | '`' | '“' | '”' | '‘' | '’') || character.is_whitespace()
    })
}

/// Whether double quotes around the whole of `query` ask for its words together.
fn is_exact(query: &str) -> bool {
    let trimmed = query.trim();
    let double = |character: Option<char>| matches!(character, Some('"' | '“' | '”'));
    trimmed.chars().count() > 2 && double(trimmed.chars().next()) && double(trimmed.chars().last())
}

/// The words of `query`, folded, one space between each.
fn fold_query_words(query: &str) -> String {
    let folded: String = unwrap_query(query).chars().map(folded).collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `query` folded, and its words in straight double quotes if it asks for them together; empty where nothing is left
/// to match.
fn fold_search_query(query: &str) -> String {
    let words = fold_query_words(query);
    if !words.is_empty() && is_exact(query) { format!("\"{words}\"") } else { words }
}

/// `branch` as it is searched: without the prefix of a branch the daemon named, which would match nearly every thread.
fn searchable_branch(branch: &str) -> &str {
    match branch.strip_prefix(DAEMON_BRANCHES) {
        Some(number) if !number.is_empty() && number.chars().all(|character| character.is_ascii_digit()) => number,
        _ => branch,
    }
}

/// The folded `query` as a thread's fields are matched against it: without the prefix of a branch the daemon named,
/// where a word of the query has it, so that it reaches the branch as it is searched.
fn thread_field_query(query: &str) -> String {
    let (phrase, words) = match exact_phrase(query) {
        Some(phrase) => (true, phrase),
        None => (false, query),
    };
    let words: Vec<&str> = words.split(' ').map(searchable_branch).collect();
    let stripped = words.join(" ");
    if phrase && !stripped.is_empty() { format!("\"{stripped}\"") } else { stripped }
}

/// How a thread matched.
struct ThreadMatch {
    quality: f64,
    whole_words: bool,
    strong: bool,
    hint: Option<Hint>,
}

/// How well `thread` matches the folded `query`, or `None` if it does not: its title counts fully, its branch less,
/// and its project least. A query of several words that its title shows no match of must be held by its branch or its
/// project, past the words the project holds, or the match is a coincidence and does not count.
fn score_thread(query: &str, subject: &Subject, typos: bool) -> Option<ThreadMatch> {
    let branch = subject.branch.as_deref().map(searchable_branch).unwrap_or_default();
    let project = subject.project.as_deref().unwrap_or_default();
    let fields = [
        Weighted { mid_word: true, ..Weighted::new(&subject.title, 1.0) },
        Weighted::new(branch, 0.6),
        Weighted { context: true, ..Weighted::new(project, 0.25) },
    ];
    let query = thread_field_query(query);
    let matched = match_fields(&query, &fields, typos)?;
    let hint = match matched.primary_ranges.is_empty() {
        true => {
            let hint = hint(&query, branch, project, typos);
            if hint.is_none() && query.contains(' ') {
                return None;
            }
            hint
        }
        false => None,
    };
    Some(ThreadMatch { quality: matched.quality, whole_words: matched.whole_words, strong: matched.strong, hint })
}

/// The field that says why a thread matched whose title shows no match: the first of its branch and its project that
/// holds the whole `query`, else, past the words its project holds, the first that holds the rest.
fn hint(query: &str, branch: &str, project: &str, typos: bool) -> Option<Hint> {
    let candidates = [(HintField::Branch, branch), (HintField::Project, project)];
    let holds = |text: &str, query: &str| {
        let field = [Weighted::new(text, 1.0)];
        match_fields(query, &field, typos).map(|matched| matched.primary_ranges)
    };
    let hint_for = |query: &str| {
        candidates.iter().filter(|(_, text)| !text.is_empty()).find_map(|&(field, text)| {
            let ranges = holds(text, query)?;
            Some(Hint { field, text: text.to_owned(), marks: marked(&ranges) })
        })
    };
    if let Some(whole) = hint_for(query) {
        return Some(whole);
    }
    let rest: Vec<&str> =
        query.split(' ').filter(|word| project.is_empty() || holds(project, word).is_none()).collect();
    let rest = rest.join(" ");
    (!rest.is_empty() && rest != query).then(|| hint_for(&rest)).flatten()
}

/// The class of a match's quality: the whole name, a whole word or a word's start, a typo or words joined, or inside a
/// word; matches rank by class before anything else, so typing on never reorders them by use.
fn match_class(quality: f64) -> u8 {
    match quality {
        quality if quality >= WHOLE_NAME => 3,
        quality if quality >= 0.7 => 2,
        quality if quality >= 0.4 => 1,
        _ => 0,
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
    use nullcode_protocol::{DelegatedFrom, Item, ProjectId};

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
        child.delegated_from =
            Some(DelegatedFrom { thread: ThreadId(1), task: 1, title: "Fix the sidebar overflow".to_owned() });
        let threads = [
            thread(1, Some("main"), &[(UserMessage, "Tidy the README"), (AssistantText, "The sidebar is fine.")]),
            thread(2, Some("sidebar-fixes"), &[(UserMessage, "Look at the layout")]),
            thread(3, None, &[(UserMessage, "Fix the sidebar overflow")]),
            thread(4, None, &[(UserMessage, "Why does it scroll?"), (AssistantText, "The **sidebar** wraps.")]),
            child,
        ];
        let mut searching = Searching::new("sidebar");
        for thread in threads.iter().rev() {
            searching.read(thread, Some("nullcode"));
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
