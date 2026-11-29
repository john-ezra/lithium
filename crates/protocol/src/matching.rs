//! How a query matches what is searched by name, as T3 Code's command palette matches it, on both ends: the daemon
//! finds threads by it, and the interface ranks its commands and projects, and the groups of what it lists, by it.
//!
//! Matching ignores case. A word of the query matches best whole, then at the start of a word, then joined to the
//! next word, then with one letter wrong, and inside a word only in a thread's title and only from four letters;
//! words in double quotes match only together, as typed.

use crate::{Hint, HintField, Marked, folded};

pub const WHOLE_WORD: f64 = 1.0;
pub const WHOLE_NAME: f64 = 1.5;
pub const MID_WORD: f64 = 0.3;
const TYPO: f64 = 0.45;
const JOINED_WORDS: f64 = 0.6;

/// Words a phrase-like query carries that a title may leave out.
const FILLER_WORDS: &[&str] = &["a", "an", "and", "for", "in", "of", "on", "the", "to", "with"];

/// The prefix of the branches the daemon names itself, which nearly every thread in a worktree has, and so tells
/// threads apart by nothing.
const DAEMON_BRANCHES: &str = "nullcode-";

/// The quality below which a match only in keywords holds its group, so that hidden terms never lift a group above
/// one whose names match; and the fewest meaningful characters of a query that matches a keyword by its start.
const KEYWORD_QUALITY: f64 = 0.65;
const KEYWORD_QUERY_LEAST: usize = 4;

pub fn alphanumeric(character: char) -> bool {
    character.is_alphanumeric()
}

/// Whether `character` is an emoji or another symbol, which can be searched for, and so starts a word.
pub fn symbol(character: char) -> bool {
    matches!(u32::from(character), 0x2190..=0x21FF | 0x2300..=0x23FF | 0x2460..=0x27BF | 0x2900..=0x2BFF | 0x1F000..=0x1FAFF)
}

/// Whether `character` is a Chinese or Japanese one, each of which starts a word, as such text has no spaces.
pub fn cjk(character: char) -> bool {
    matches!(u32::from(character), 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

/// Whether `character` starts a word after `previous` and `before_previous`: after anything but a letter or a digit,
/// at a change of case into a capital, at the last capital of an acronym before a lowercase letter, between a digit
/// and a letter, and at every Chinese or Japanese character; never after an apostrophe within a word.
pub fn word_start(before_previous: Option<char>, previous: Option<char>, character: char, next: Option<char>) -> bool {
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
pub fn find(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&at| haystack[at..].starts_with(needle))
}

/// Every place `needle` is in `haystack`, overlapping ones included.
pub fn places<'a>(haystack: &'a [char], needle: &'a [char]) -> impl Iterator<Item = usize> + 'a {
    let mut from = 0;
    std::iter::from_fn(move || {
        let at = find(haystack, needle, from)?;
        from = at + 1;
        Some(at)
    })
}

/// A text folded, with where its words start.
pub struct Field {
    pub text: Vec<char>,
    starts: Vec<bool>,
}

impl Field {
    pub fn new(source: &str) -> Self {
        let characters: Vec<char> = source.chars().collect();
        let at = |index: Option<usize>| index.and_then(|index| characters.get(index).copied());
        let starts = (0..characters.len())
            .map(|index| {
                word_start(at(index.checked_sub(2)), at(index.checked_sub(1)), characters[index], at(Some(index + 1)))
            })
            .collect();
        Self { text: characters.into_iter().map(folded).collect(), starts }
    }

    pub fn starts_at(&self, index: usize) -> bool {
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
pub fn own_boundary(token: &[char]) -> bool {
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

/// A field of what is searched, weighed against the others.
struct Weighted {
    field: Field,
    weight: f64,
    /// Where a thread lives, which helps a match without making it strong.
    context: bool,
    /// Whether a word may match inside a word here, as only a thread's title allows.
    mid_word: bool,
    /// Whether only a whole word counts here, as for a short query against a keyword.
    whole_words: bool,
    /// Whether only a match at a word's start counts here, without typos, as for a keyword, which the user does not
    /// see and so could not tell why a loose match of it was listed.
    keyword: bool,
    empty: bool,
}

impl Weighted {
    fn new(value: &str, weight: f64) -> Self {
        let empty = value.is_empty();
        Self {
            field: Field::new(value),
            weight,
            context: false,
            mid_word: false,
            whole_words: false,
            keyword: false,
            empty,
        }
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
            let typos = typos && !weighted.keyword;
            let least = match () {
                () if weighted.whole_words => WHOLE_WORD,
                () if weighted.keyword => 0.7,
                () => 0.0,
            };
            let Some(matched) = match_token(&weighted.field, token, typos, primary, weighted.mid_word) else {
                continue;
            };
            if matched.score < least {
                continue;
            }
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
pub fn merged(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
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

pub fn marked(ranges: &[(usize, usize)]) -> Vec<Marked> {
    let at = |index: usize| u32::try_from(index).unwrap_or(u32::MAX);
    ranges.iter().map(|&(start, end)| Marked { start: at(start), end: at(end) }).collect()
}

/// `query` without the quotes and spaces around it, so that its words never start or end with a quote.
pub fn unwrap_query(query: &str) -> &str {
    query.trim_matches(|character: char| {
        matches!(character, '"' | '\'' | '`' | '“' | '”' | '‘' | '’') || character.is_whitespace()
    })
}

/// Whether double quotes around the whole of `query` ask for its words together.
pub fn is_exact(query: &str) -> bool {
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
pub fn fold_search_query(query: &str) -> String {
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
pub struct ThreadMatch {
    pub quality: f64,
    pub whole_words: bool,
    pub strong: bool,
    pub hint: Option<Hint>,
}

/// How well the thread titled `title`, on `branch`, of the project titled `project`, matches the folded `query`, or
/// `None` if it does not: its title counts fully, its branch less, and its project least. A query of several words
/// that its title shows no match of must be held by its branch or its project, past the words the project holds, or
/// the match is a coincidence and does not count.
pub fn score_thread(
    query: &str,
    title: &str,
    branch: Option<&str>,
    project: Option<&str>,
    typos: bool,
) -> Option<ThreadMatch> {
    let branch = branch.map(searchable_branch).unwrap_or_default();
    let project = project.unwrap_or_default();
    let fields = [
        Weighted { mid_word: true, ..Weighted::new(title, 1.0) },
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
pub fn match_class(quality: f64) -> u8 {
    match quality {
        quality if quality >= WHOLE_NAME => 3,
        quality if quality >= 0.7 => 2,
        quality if quality >= 0.4 => 1,
        _ => 0,
    }
}

/// How a name and its keywords matched a query.
pub struct TermsMatch {
    pub quality: f64,
    /// The quality its group ranks by, which is lower where only a keyword matched.
    pub group_quality: f64,
    pub strong: bool,
    /// Where the name matched, in its characters.
    pub ranges: Vec<(usize, usize)>,
}

/// How well `terms`, a name and then its keywords, match the folded `query`, as T3 Code scores its commands: keywords
/// count less, and against a short query only whole, so that a common prefix does not list most of them; and a match
/// only in keywords ranks its group no higher than a weak match of a name.
pub fn score_search_terms(query: &str, terms: &[&str], typos: bool) -> Option<TermsMatch> {
    let words = exact_phrase(query).unwrap_or(query);
    let meaningful: Vec<&str> = words.split(' ').filter(|word| !FILLER_WORDS.contains(word)).collect();
    let meaningful = meaningful.join(" ");
    let short = if meaningful.is_empty() { words } else { &meaningful }.chars().count() < KEYWORD_QUERY_LEAST;
    let fields: Vec<Weighted> = terms
        .iter()
        .enumerate()
        .map(|(index, term)| match index {
            0 => Weighted::new(term, 1.0),
            _ => Weighted { whole_words: short, keyword: true, ..Weighted::new(term, if short { 0.8 } else { 0.6 }) },
        })
        .collect();
    let matched = match_fields(query, &fields, typos)?;
    let group_quality = match matched.primary_ranges.is_empty() {
        true => matched.quality.min(KEYWORD_QUALITY),
        false => matched.quality,
    };
    Some(TermsMatch { quality: matched.quality, group_quality, strong: matched.strong, ranges: matched.primary_ranges })
}
