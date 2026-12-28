//! Shared by the daemon, which finds threads by it, and the interface, which ranks its commands and projects by it.

use crate::{Hint, HintField, MarkedSpan, folded};
use std::borrow::Cow;

pub const WHOLE_WORD: f64 = 1.0;
pub const WHOLE_NAME: f64 = 1.5;
pub const MID_WORD: f64 = 0.3;
const TYPO: f64 = 0.45;
const JOINED_WORDS: f64 = 0.6;

/// A phrase-like query carries these, and a title may leave them out.
const FILLER_WORDS: &[&str] = &["a", "an", "and", "for", "in", "of", "on", "the", "to", "with"];

/// Nearly every thread in a worktree has it, so it tells threads apart by nothing.
const DAEMON_BRANCHES: &str = "lithium-";

/// `KEYWORD_QUALITY` caps the group of a match only in keywords, so that hidden terms never lift a group above one
/// whose names match. `KEYWORD_QUERY_LEAST` is the fewest meaningful characters of a query that matches a keyword by
/// its start.
const KEYWORD_QUALITY: f64 = 0.65;
const KEYWORD_QUERY_LEAST: usize = 4;

const ASCII_STACK: usize = 256;
const TOKEN_STACK: usize = 16;
const TERM_STACK: usize = 16;
const JOINED_RUN_STACK: usize = 8;

#[inline]
pub fn alphanumeric(character: char) -> bool {
    character.is_ascii_alphanumeric() || (!character.is_ascii() && character.is_alphanumeric())
}

/// Can be searched for, so it starts a word.
pub fn symbol(character: char) -> bool {
    matches!(u32::from(character), 0x2190..=0x21FF | 0x2300..=0x23FF | 0x2460..=0x27BF | 0x2900..=0x2BFF | 0x1F000..=0x1FAFF)
}

/// Each starts a word, as such text has no spaces.
pub fn cjk(character: char) -> bool {
    matches!(u32::from(character), 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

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

/// Equivalent to [`word_start`] on ASCII bytes, where `0` acts as `None` (NUL is non-alphanumeric and non-cased).
#[inline]
fn ascii_word_start(before_prev: u8, prev: u8, byte: u8, next: u8) -> bool {
    let after_apostrophe = prev == b'\'' && before_prev.is_ascii_alphanumeric();
    byte.is_ascii_alphanumeric()
        && !after_apostrophe
        && (!prev.is_ascii_alphanumeric()
            || (prev.is_ascii_lowercase() && byte.is_ascii_uppercase())
            || (prev.is_ascii_uppercase() && byte.is_ascii_uppercase() && next.is_ascii_lowercase())
            || (prev.is_ascii_digit() != byte.is_ascii_digit()))
}

#[inline]
fn ascii_starts_at(raw: &[u8], index: usize) -> bool {
    let Some(&byte) = raw.get(index) else { return false };
    let before_prev = if index >= 2 { raw[index - 2] } else { 0 };
    let prev = if index >= 1 { raw[index - 1] } else { 0 };
    let next = if index + 1 < raw.len() { raw[index + 1] } else { 0 };
    ascii_word_start(before_prev, prev, byte, next)
}

fn find_slice<T: Copy + Eq>(haystack: &[T], needle: &[T], from: usize) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    let end = haystack.len().checked_sub(needle.len())?;
    if from > end {
        return None;
    }
    let mut at = from;
    while at <= end {
        let offset = haystack[at..=end].iter().position(|&unit| unit == first)?;
        at += offset;
        if haystack[at + 1..].starts_with(rest) {
            return Some(at);
        }
        at += 1;
    }
    None
}

pub fn find(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    find_slice(haystack, needle, from)
}

pub fn places<'a>(haystack: &'a [char], needle: &'a [char]) -> impl Iterator<Item = usize> + 'a {
    let mut from = 0;
    std::iter::from_fn(move || {
        let at = find(haystack, needle, from)?;
        from = at + 1;
        Some(at)
    })
}

pub struct Field {
    pub text: Vec<char>,
    starts: Vec<bool>,
}

impl Field {
    pub fn new(source: &str) -> Self {
        if source.is_ascii() {
            let bytes = source.as_bytes();
            let text: Vec<char> = bytes.iter().map(|&byte| char::from(byte.to_ascii_lowercase())).collect();
            let mut starts = vec![false; bytes.len()];
            let mut before_prev = 0u8;
            let mut prev = 0u8;
            let last = bytes.len().saturating_sub(1);
            for (index, &byte) in bytes.iter().enumerate() {
                let next = if index < last { bytes[index + 1] } else { 0 };
                starts[index] = ascii_word_start(before_prev, prev, byte, next);
                before_prev = prev;
                prev = byte;
            }
            return Self { text, starts };
        }
        let mut characters: Vec<char> = source.chars().collect();
        let at = |index: Option<usize>| index.and_then(|index| characters.get(index).copied());
        let starts = (0..characters.len())
            .map(|index| {
                word_start(at(index.checked_sub(2)), at(index.checked_sub(1)), characters[index], at(Some(index + 1)))
            })
            .collect();
        for character in &mut characters {
            *character = folded(*character);
        }
        Self { text: characters, starts }
    }

    pub fn starts_at(&self, index: usize) -> bool {
        self.starts.get(index).copied().unwrap_or(false)
    }
}

trait Unit: Copy + Eq {
    const SPACE: Self;
    fn is_alnum(self) -> bool;
    fn is_alpha(self) -> bool;
    fn is_sym(self) -> bool;
    fn is_space(self) -> bool;
    fn eq_ascii(slice: &[Self], ascii: &str) -> bool;
    fn with_units<R>(text: &str, f: impl FnOnce(&[Self]) -> R) -> R;
}

impl Unit for u8 {
    const SPACE: Self = b' ';

    #[inline]
    fn is_alnum(self) -> bool {
        self.is_ascii_alphanumeric()
    }

    #[inline]
    fn is_alpha(self) -> bool {
        self.is_ascii_alphabetic()
    }

    #[inline]
    fn is_sym(self) -> bool {
        false
    }

    #[inline]
    fn is_space(self) -> bool {
        // Matches `char::is_whitespace` on ASCII, including vertical tab (0x0B).
        self == b' ' || (0x09..=0x0D).contains(&self)
    }

    #[inline]
    fn eq_ascii(slice: &[Self], ascii: &str) -> bool {
        slice == ascii.as_bytes()
    }

    #[inline]
    fn with_units<R>(text: &str, f: impl FnOnce(&[Self]) -> R) -> R {
        debug_assert!(text.is_ascii());
        f(text.as_bytes())
    }
}

impl Unit for char {
    const SPACE: Self = ' ';

    #[inline]
    fn is_alnum(self) -> bool {
        alphanumeric(self)
    }

    #[inline]
    fn is_alpha(self) -> bool {
        self.is_alphabetic()
    }

    #[inline]
    fn is_sym(self) -> bool {
        symbol(self)
    }

    #[inline]
    fn is_space(self) -> bool {
        self.is_whitespace()
    }

    #[inline]
    fn eq_ascii(slice: &[Self], ascii: &str) -> bool {
        slice.len() == ascii.len() && ascii.bytes().zip(slice.iter()).all(|(a, &b)| char::from(a) == b)
    }

    fn with_units<R>(text: &str, f: impl FnOnce(&[Self]) -> R) -> R {
        let chars: Vec<char> = text.chars().collect();
        f(&chars)
    }
}

trait SearchField {
    type Unit: Unit;

    fn text(&self) -> &[Self::Unit];
    fn starts_at(&self, index: usize) -> bool;

    #[inline]
    fn is_empty(&self) -> bool {
        self.text().is_empty()
    }

    #[inline]
    fn word_end(&self, index: usize) -> usize {
        let text = self.text();
        let mut end = index + 1;
        while end < text.len() && !self.starts_at(end) && text[end].is_alnum() {
            end += 1;
        }
        end
    }

    #[inline]
    fn ends_word(&self, end: usize) -> bool {
        let text = self.text();
        end >= text.len() || self.starts_at(end) || !text[end].is_alnum()
    }
}

impl SearchField for Field {
    type Unit = char;

    #[inline]
    fn text(&self) -> &[char] {
        &self.text
    }

    #[inline]
    fn starts_at(&self, index: usize) -> bool {
        Field::starts_at(self, index)
    }
}

impl<F: SearchField> SearchField for &F {
    type Unit = F::Unit;

    #[inline]
    fn text(&self) -> &[Self::Unit] {
        (*self).text()
    }

    #[inline]
    fn starts_at(&self, index: usize) -> bool {
        (*self).starts_at(index)
    }
}

enum SmallBuf<T: Copy, const N: usize> {
    Stack([T; N], usize),
    Heap(Vec<T>),
}

impl<T: Copy, const N: usize> SmallBuf<T, N> {
    fn new(default: T) -> Self {
        Self::Stack([default; N], 0)
    }

    fn push(&mut self, value: T) {
        match self {
            Self::Stack(array, len) if *len < N => {
                array[*len] = value;
                *len += 1;
            }
            Self::Stack(array, len) => {
                let mut vec = Vec::with_capacity(N * 2);
                vec.extend_from_slice(&array[..*len]);
                vec.push(value);
                *self = Self::Heap(vec);
            }
            Self::Heap(vec) => vec.push(value),
        }
    }

    fn as_slice(&self) -> &[T] {
        match self {
            Self::Stack(array, len) => &array[..*len],
            Self::Heap(vec) => vec,
        }
    }

    fn into_vec(self) -> Vec<T> {
        match self {
            Self::Stack(array, len) => array[..len].to_vec(),
            Self::Heap(vec) => vec,
        }
    }
}

#[derive(Clone, Debug)]
struct TokenMatch {
    score: f64,
    start: usize,
    end: usize,
    letters: Option<Vec<(usize, usize)>>,
}

/// As ".ts" does, which brings its own word boundary.
pub fn own_boundary(token: &[char]) -> bool {
    own_boundary_unit(token)
}

#[inline]
fn own_boundary_unit<U: Unit>(token: &[U]) -> bool {
    token.first().is_some_and(|&first| !first.is_alnum() && !first.is_sym())
}

fn match_token<F: SearchField>(
    field: &F,
    token: &[F::Unit],
    typos: bool,
    primary: bool,
    mid_word: bool,
    need_ranges: bool,
) -> Option<TokenMatch> {
    let text = field.text();
    let mut best: Option<TokenMatch> = None;
    let brings_boundary = own_boundary_unit(token);
    let mut from = 0;
    while let Some(index) = find_slice(text, token, from) {
        from = index + 1;
        if field.starts_at(index) || brings_boundary {
            let end = index + token.len();
            if field.ends_word(end) {
                return Some(TokenMatch { score: WHOLE_WORD, start: index, end, letters: None });
            }
            let mut run_end = end;
            while run_end < text.len() && text[run_end].is_alnum() {
                run_end += 1;
            }
            let score = 0.7 + (0.2 * token.len() as f64) / (run_end - index) as f64;
            if best.as_ref().is_none_or(|best| score > best.score) {
                best = Some(TokenMatch { score, start: index, end, letters: None });
            }
        } else if mid_word && token.len() >= 4 && best.is_none() {
            best = Some(TokenMatch { score: MID_WORD, start: index, end: index + token.len(), letters: None });
        }
    }
    let weak = best.as_ref().is_none_or(|best| best.score <= MID_WORD);
    if weak
        && primary
        && let Some(joined) = joined_words(field, token, need_ranges)
    {
        return Some(joined);
    }
    if !weak || !typos || token.len() < 3 || !token.iter().any(|unit| unit.is_alpha()) {
        return best;
    }
    // A short word forgives only a swap or one letter missing: any other edit of it matches too much.
    let short = token.len() <= 4;
    let (lengths, count) = if short {
        ([token.len(), token.len() + 1, 0], 2)
    } else {
        ([token.len(), token.len() - 1, token.len() + 1], 3)
    };
    let max_word = token.len() + 1;
    let first_tok = token[0];
    let second_tok = token[1];
    for (index, &first) in text.iter().enumerate() {
        let kept =
            first == first_tok || (token.len() > 3 && first == second_tok && text.get(index + 1) == Some(&first_tok));
        if !kept || !field.starts_at(index) {
            continue;
        }
        let mut run_end = index + 1;
        let limit = text.len().min(index.saturating_add(max_word));
        while run_end < limit && text[run_end].is_alnum() {
            run_end += 1;
        }
        let word = &text[index..run_end];
        for &length in &lengths[..count] {
            if length <= word.len() && within_one_edit(token, &word[..length], short && length == token.len()) {
                return Some(TokenMatch { score: TYPO, start: index, end: index + length, letters: None });
            }
        }
    }
    best
}

/// One substitution, insertion, deletion, or swap of neighbours; with `swap_only`, one swap.
fn within_one_edit<U: Copy + Eq>(left: &[U], right: &[U], swap_only: bool) -> bool {
    if left.len().abs_diff(right.len()) > usize::from(!swap_only) {
        return false;
    }
    let common = left.iter().zip(right).take_while(|(left, right)| left == right).count();
    let (left, right) = (&left[common..], &right[common..]);
    let rest = |part: &[U]| usize::from(!part.is_empty());
    let swapped =
        left.len() > 1 && right.len() > 1 && left[0] == right[1] && left[1] == right[0] && left[2..] == right[2..];
    if swap_only {
        return swapped;
    }
    let (left_tail, right_tail) = (&left[rest(left)..], &right[rest(right)..]);
    swapped || left == right || left_tail == right_tail || left_tail == right || left == right_tail
}

/// As "vscode" for "VS Code". Short words followed by a short prefix are noise inside a title, so they count only at
/// its start, before three letters, or as a whole word.
fn joined_words<F: SearchField>(field: &F, token: &[F::Unit], need_ranges: bool) -> Option<TokenMatch> {
    if token.len() < 2 {
        return None;
    }
    let text = field.text();
    let first = token[0];
    let mut from = 0;
    while let Some(offset) = text[from..].iter().position(|&unit| unit == first) {
        let start = from + offset;
        from = start + 1;
        if !field.starts_at(start) {
            continue;
        }
        let mut runs = SmallBuf::<(usize, usize), JOINED_RUN_STACK>::new((0, 0));
        let (mut at, mut rest) = (start, token);
        while !rest.is_empty() && at < text.len() {
            let end = field.word_end(at);
            if rest.len() <= end - at && text[at..].starts_with(rest) {
                runs.push((at, at + rest.len()));
                rest = &[];
            } else if rest.starts_with(&text[at..end]) {
                runs.push((at, end));
                rest = &rest[end - at..];
                at = end;
                while at < text.len() && !field.starts_at(at) {
                    at += 1;
                }
            } else {
                break;
            }
        }
        let slice = runs.as_slice();
        let Some(&(last_start, last_end)) = slice.last() else { continue };
        if !rest.is_empty() || slice.len() < 2 {
            continue;
        }
        let long = |&(start, end): &(usize, usize)| end - start >= 3;
        if last_end == field.word_end(last_start)
            || long(&(last_start, last_end))
            || slice[..slice.len() - 1].iter().all(long)
            || !(0..start).any(|index| field.starts_at(index))
        {
            let letters = need_ranges.then(|| runs.into_vec());
            return Some(TokenMatch { score: JOINED_WORDS, start, end: last_end, letters });
        }
    }
    None
}

#[derive(Clone, Copy)]
struct FieldPolicy {
    weight: f64,
    /// Helps a match without making it strong.
    context: bool,
    mid_word: bool,
    whole_words: bool,
    /// The user does not see a keyword, so could not tell why a loose match of it was listed.
    keyword: bool,
}

impl FieldPolicy {
    const fn new(weight: f64) -> Self {
        Self { weight, context: false, mid_word: false, whole_words: false, keyword: false }
    }

    fn apply<F>(self, field: F) -> Weighted<F> {
        Weighted { field, policy: self }
    }
}

#[derive(Clone, Copy)]
struct Weighted<F> {
    field: F,
    policy: FieldPolicy,
}

impl<F> Weighted<F> {
    fn new(field: F, weight: f64) -> Self {
        FieldPolicy::new(weight).apply(field)
    }
}

#[derive(Debug)]
struct FieldsMatch {
    /// From about 0.3, inside a word, to 1.5, the whole title.
    quality: f64,
    /// Every word but optional filler, of three characters or more, matched whole at full weight.
    whole_words: bool,
    /// Every word matched at a word's start, without a typo.
    strong: bool,
    primary_matched: bool,
    primary_ranges: Vec<(usize, usize)>,
}

#[inline]
fn exact_phrase(query: &str) -> Option<&str> {
    (query.len() > 2 && query.starts_with('"') && query.ends_with('"')).then(|| &query[1..query.len() - 1])
}

fn split_tokens<U: Copy + Eq>(text: &[U], space: U) -> SmallBuf<&[U], TOKEN_STACK> {
    let mut tokens = SmallBuf::new(&[][..]);
    for token in text.split(|&unit| unit == space).filter(|token| !token.is_empty()) {
        tokens.push(token);
    }
    tokens
}

/// The first of `fields` is the name.
fn match_fields<F: SearchField>(
    query: &str,
    fields: &[Weighted<F>],
    typos: bool,
    need_ranges: bool,
) -> Option<FieldsMatch> {
    if query.is_empty() {
        return None;
    }
    if let Some(phrase) = exact_phrase(query) {
        return F::Unit::with_units(phrase, |units| {
            let words = split_tokens(units, F::Unit::SPACE);
            match_exact_phrase(words.as_slice(), fields, need_ranges)
        });
    }
    F::Unit::with_units(query, |units| {
        let tokens = split_tokens(units, F::Unit::SPACE);
        match_tokens(units, tokens.as_slice(), fields, typos, need_ranges)
    })
}

fn is_filler<U: Unit>(token: &[U]) -> bool {
    FILLER_WORDS.iter().any(|word| U::eq_ascii(token, word))
}

fn match_tokens<F: SearchField>(
    full_query: &[F::Unit],
    tokens: &[&[F::Unit]],
    fields: &[Weighted<F>],
    typos: bool,
    need_ranges: bool,
) -> Option<FieldsMatch> {
    if tokens.is_empty() {
        return None;
    }
    let filler_optional = tokens.iter().any(|token| !is_filler(token));
    let (mut ranges, mut primary_matched, mut total, mut counted, mut not_whole, mut strong) =
        (Vec::new(), false, 0.0, 0usize, false, true);
    for &token in tokens {
        let (mut best, mut best_primary, mut at_word_start) = (0.0, None, false);
        for (index, weighted) in fields.iter().enumerate() {
            let policy = weighted.policy;
            if weighted.field.is_empty() || (best >= policy.weight && index != 0 && at_word_start) {
                continue;
            }
            let primary = index == 0;
            let typos = typos && !policy.keyword;
            let least = match () {
                () if policy.whole_words => WHOLE_WORD,
                () if policy.keyword => 0.7,
                () => 0.0,
            };
            let Some(matched) =
                match_token(&weighted.field, token, typos, primary, policy.mid_word, need_ranges && primary)
            else {
                continue;
            };
            if matched.score < least {
                continue;
            }
            if matched.score >= 0.7 && !policy.context {
                at_word_start = true;
            }
            if matched.score * policy.weight > best {
                best = matched.score * policy.weight;
            }
            if primary {
                best_primary = Some(matched);
            }
        }
        if best == 0.0 {
            if filler_optional && is_filler(token) {
                continue;
            }
            return None;
        }
        strong &= at_word_start;
        if let Some(matched) = best_primary {
            primary_matched = true;
            if need_ranges {
                match matched.letters {
                    Some(letters) => ranges.extend(letters),
                    None => ranges.push((matched.start, matched.end)),
                }
            }
        }
        total += best;
        counted += 1;
        not_whole |= match is_filler(token) {
            true => !filler_optional,
            false => token.len() < 3 || best < WHOLE_WORD,
        };
    }
    let mut quality = total / counted as f64;
    if let Some(primary) = fields.first().filter(|primary| !primary.field.is_empty()) {
        if primary.field.text() == full_query {
            quality += WHOLE_NAME - WHOLE_WORD;
        } else if tokens.len() > 1 && find_slice(primary.field.text(), full_query, 0).is_some() {
            quality += 0.25;
        }
    }
    let primary_ranges = if need_ranges { merged(ranges) } else { Vec::new() };
    Some(FieldsMatch { quality, whole_words: !not_whole, strong, primary_matched, primary_ranges })
}

fn match_exact_phrase<F: SearchField>(
    words: &[&[F::Unit]],
    fields: &[Weighted<F>],
    need_ranges: bool,
) -> Option<FieldsMatch> {
    if words.is_empty() {
        return None;
    }
    let (mut best, mut primary_range) = (0.0f64, None);
    for (index, weighted) in fields.iter().enumerate().filter(|(_, weighted)| !weighted.field.is_empty()) {
        let Some(range) = whole_phrase(&weighted.field, words) else { continue };
        best = best.max(weighted.policy.weight);
        if index == 0 {
            primary_range = Some(range);
        }
    }
    if best == 0.0 {
        return None;
    }
    let whole_name = primary_range.is_some_and(|(start, end)| start == 0 && end == fields[0].field.text().len());
    let bonus = match () {
        () if whole_name => WHOLE_NAME - WHOLE_WORD,
        () if primary_range.is_some() && words.len() > 1 => 0.25,
        () => 0.0,
    };
    let primary_ranges = if need_ranges { primary_range.into_iter().collect() } else { Vec::new() };
    Some(FieldsMatch {
        quality: best + bonus,
        whole_words: best >= WHOLE_WORD,
        strong: true,
        primary_matched: primary_range.is_some(),
        primary_ranges,
    })
}

fn whole_phrase<F: SearchField>(field: &F, words: &[&[F::Unit]]) -> Option<(usize, usize)> {
    let text = field.text();
    let brings_boundary = own_boundary_unit(words[0]);
    let mut from = 0;
    'starts: while let Some(start) = find_slice(text, words[0], from) {
        from = start + 1;
        if !field.starts_at(start) && !brings_boundary {
            continue;
        }
        let mut end = start + words[0].len();
        for &word in &words[1..] {
            let mut next = end;
            while next < text.len() && text[next].is_space() {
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

pub fn merged(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_unstable();
    let mut write = 0;
    for read in 1..ranges.len() {
        let (start, end) = ranges[read];
        if start <= ranges[write].1 {
            ranges[write].1 = ranges[write].1.max(end);
        } else {
            write += 1;
            ranges[write] = (start, end);
        }
    }
    ranges.truncate(write + 1);
    ranges
}

pub fn marked(ranges: &[(usize, usize)]) -> Vec<MarkedSpan> {
    let at = |index: usize| u32::try_from(index).unwrap_or(u32::MAX);
    ranges.iter().map(|&(start, end)| MarkedSpan { start: at(start), end: at(end) }).collect()
}

/// So that its words never start or end with a quote.
pub fn unwrap_query(query: &str) -> &str {
    query.trim_matches(|character: char| {
        matches!(character, '"' | '\'' | '`' | '“' | '”' | '‘' | '’') || character.is_whitespace()
    })
}

pub fn is_exact(query: &str) -> bool {
    let trimmed = query.trim();
    let double = |character: char| matches!(character, '"' | '“' | '”');
    match (trimmed.chars().next(), trimmed.chars().next_back()) {
        (Some(first), Some(last)) => {
            double(first) && double(last) && trimmed.len() > first.len_utf8() + last.len_utf8()
        }
        _ => false,
    }
}

fn fold_query_words(query: &str) -> String {
    let folded: String = unwrap_query(query).chars().map(folded).collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn fold_search_query(query: &str) -> String {
    let words = fold_query_words(query);
    if !words.is_empty() && is_exact(query) { format!("\"{words}\"") } else { words }
}

fn searchable_branch(branch: &str) -> &str {
    match branch.strip_prefix(DAEMON_BRANCHES) {
        Some(number) if !number.is_empty() && number.chars().all(|character| character.is_ascii_digit()) => number,
        _ => branch,
    }
}

/// So that a word naming a daemon's branch reaches the branch as it is searched.
fn thread_field_query(query: &str) -> Cow<'_, str> {
    let (phrase, words) = match exact_phrase(query) {
        Some(phrase) => (true, phrase),
        None => (false, query),
    };
    if !words.contains(DAEMON_BRANCHES) || words.split(' ').all(|word| searchable_branch(word).len() == word.len()) {
        return Cow::Borrowed(query);
    }
    let mut stripped = String::with_capacity(query.len());
    if phrase {
        stripped.push('"');
    }
    for (index, word) in words.split(' ').enumerate() {
        if index > 0 {
            stripped.push(' ');
        }
        stripped.push_str(searchable_branch(word));
    }
    if phrase {
        stripped.push('"');
    }
    Cow::Owned(stripped)
}

pub struct ThreadMatch {
    pub quality: f64,
    pub whole_words: bool,
    pub strong: bool,
    pub hint: Option<Hint>,
}

const THREAD_POLICIES: [FieldPolicy; 3] = [
    FieldPolicy { mid_word: true, ..FieldPolicy::new(1.0) },
    FieldPolicy::new(0.6),
    FieldPolicy { context: true, ..FieldPolicy::new(0.25) },
];

/// A query of several words that the title shows no match of must be held by the branch or the project, past the words
/// the project holds, or the match is a coincidence and does not count.
pub fn score_thread(
    query: &str,
    title: &str,
    branch: Option<&str>,
    project: Option<&str>,
    typos: bool,
) -> Option<ThreadMatch> {
    if query.is_empty() {
        return None;
    }
    let branch = branch.map(searchable_branch).unwrap_or_default();
    let project = project.unwrap_or_default();
    let query = thread_field_query(query);
    if query.is_ascii() && title.is_ascii() && branch.is_ascii() && project.is_ascii() {
        return with_ascii_weighted::<3, _>(
            &[title, branch, project],
            |index| THREAD_POLICIES[index],
            |fields| finish_thread(&query, fields, branch, project, typos),
        );
    }
    let fields = [
        THREAD_POLICIES[0].apply(Field::new(title)),
        THREAD_POLICIES[1].apply(Field::new(branch)),
        THREAD_POLICIES[2].apply(Field::new(project)),
    ];
    finish_thread(&query, &fields, branch, project, typos)
}

fn finish_thread<F: SearchField>(
    query: &str,
    fields: &[Weighted<F>],
    branch: &str,
    project: &str,
    typos: bool,
) -> Option<ThreadMatch> {
    let matched = match_fields(query, fields, typos, false)?;
    let hint = if !matched.primary_matched {
        let found = hint(query, (branch, &fields[1].field), (project, &fields[2].field), typos);
        if found.is_none() && query.contains(' ') {
            return None;
        }
        found
    } else {
        None
    };
    Some(ThreadMatch { quality: matched.quality, whole_words: matched.whole_words, strong: matched.strong, hint })
}

fn hint<F: SearchField>(query: &str, branch: (&str, &F), project: (&str, &F), typos: bool) -> Option<Hint> {
    let candidates = [(HintField::Branch, branch.0, branch.1), (HintField::Project, project.0, project.1)];
    let holds = |field: &F, query: &str, need_ranges: bool| {
        let single = [Weighted::new(field, 1.0)];
        match_fields(query, &single, typos, need_ranges).map(|matched| matched.primary_ranges)
    };
    let hint_for = |query: &str| {
        candidates.iter().filter(|(_, text, _)| !text.is_empty()).find_map(|&(kind, text, field)| {
            let ranges = holds(field, query, true)?;
            Some(Hint { field: kind, text: text.to_owned(), marks: marked(&ranges) })
        })
    };
    if let Some(whole) = hint_for(query) {
        return Some(whole);
    }
    if project.0.is_empty() || !query.contains(' ') {
        return None;
    }
    let mut rest = String::new();
    let mut first = true;
    for word in query.split(' ') {
        if holds(project.1, word, false).is_none() {
            if !first {
                rest.push(' ');
            }
            rest.push_str(word);
            first = false;
        }
    }
    (!rest.is_empty() && rest != query).then(|| hint_for(&rest)).flatten()
}

/// Matches rank by class before anything else, so typing on never reorders them by use.
pub fn match_class(quality: f64) -> u8 {
    match quality {
        quality if quality >= WHOLE_NAME => 3,
        quality if quality >= 0.7 => 2,
        quality if quality >= 0.4 => 1,
        _ => 0,
    }
}

pub struct TermsMatch {
    pub quality: f64,
    /// Lower where only a keyword matched.
    pub group_quality: f64,
    pub strong: bool,
    /// In the name's characters.
    pub ranges: Vec<(usize, usize)>,
}

fn is_short_keyword_query(query: &str) -> bool {
    let words = exact_phrase(query).unwrap_or(query);
    let ascii = words.is_ascii();
    let (mut chars, mut count) = (0usize, 0usize);
    for word in words.split(' ') {
        if !FILLER_WORDS.contains(&word) {
            chars += if ascii { word.len() } else { word.chars().count() };
            count += 1;
        }
    }
    let meaningful = if count == 0 { 0 } else { chars + count - 1 };
    let effective = if meaningful == 0 { if ascii { words.len() } else { words.chars().count() } } else { meaningful };
    effective < KEYWORD_QUERY_LEAST
}

#[derive(Clone, Copy)]
struct AsciiField<'a> {
    raw: &'a [u8],
    folded: &'a [u8],
}

impl AsciiField<'_> {
    const EMPTY: Self = Self { raw: &[], folded: &[] };
}

impl SearchField for AsciiField<'_> {
    type Unit = u8;

    #[inline]
    fn text(&self) -> &[u8] {
        self.folded
    }

    #[inline]
    fn starts_at(&self, index: usize) -> bool {
        ascii_starts_at(self.raw, index)
    }
}

#[inline]
fn has_ascii_upper(source: &str) -> bool {
    source.bytes().any(|byte| byte.is_ascii_uppercase())
}

fn with_ascii_weighted<const STACK: usize, R>(
    sources: &[&str],
    policy: impl Fn(usize) -> FieldPolicy,
    f: impl for<'a> FnOnce(&[Weighted<AsciiField<'a>>]) -> R,
) -> R {
    let mut spans = SmallBuf::<Option<(usize, usize)>, STACK>::new(None);
    let mut needed = 0usize;
    for &source in sources {
        if has_ascii_upper(source) {
            spans.push(Some((needed, needed + source.len())));
            needed += source.len();
        } else {
            spans.push(None);
        }
    }
    let spans = spans.as_slice();
    let mut stack_buf = [0u8; ASCII_STACK];
    let mut heap_buf = Vec::new();
    let folded: &[u8] = if needed == 0 {
        &[]
    } else {
        let dst = if needed <= ASCII_STACK {
            &mut stack_buf[..needed]
        } else {
            heap_buf.resize(needed, 0);
            &mut heap_buf
        };
        for (&source, &span) in sources.iter().zip(spans) {
            if let Some((start, end)) = span {
                for (slot, &byte) in dst[start..end].iter_mut().zip(source.as_bytes()) {
                    *slot = byte.to_ascii_lowercase();
                }
            }
        }
        dst
    };
    let mut fields = SmallBuf::<Weighted<AsciiField<'_>>, STACK>::new(Weighted::new(AsciiField::EMPTY, 0.0));
    for (index, (&source, &span)) in sources.iter().zip(spans).enumerate() {
        let raw = source.as_bytes();
        let field = AsciiField { raw, folded: span.map_or(raw, |(start, end)| &folded[start..end]) };
        fields.push(policy(index).apply(field));
    }
    f(fields.as_slice())
}

/// Keywords count less, and against a short query only whole, so that a common prefix does not list most of them.
pub fn score_search_terms(query: &str, terms: &[&str], typos: bool) -> Option<TermsMatch> {
    if query.is_empty() || terms.is_empty() {
        return None;
    }
    let short = is_short_keyword_query(query);
    let keyword_weight = if short { 0.8 } else { 0.6 };
    let policy = |index: usize| match index {
        0 => FieldPolicy::new(1.0),
        _ => FieldPolicy { whole_words: short, keyword: true, ..FieldPolicy::new(keyword_weight) },
    };
    if query.is_ascii() && terms.iter().all(|term| term.is_ascii()) {
        return with_ascii_weighted::<TERM_STACK, _>(terms, policy, |fields| finish_terms(query, fields, typos));
    }
    let fields: Vec<_> = terms.iter().enumerate().map(|(index, term)| policy(index).apply(Field::new(term))).collect();
    finish_terms(query, &fields, typos)
}

fn finish_terms<F: SearchField>(query: &str, fields: &[Weighted<F>], typos: bool) -> Option<TermsMatch> {
    let matched = match_fields(query, fields, typos, true)?;
    let group_quality = match matched.primary_matched {
        false => matched.quality.min(KEYWORD_QUALITY),
        true => matched.quality,
    };
    Some(TermsMatch { quality: matched.quality, group_quality, strong: matched.strong, ranges: matched.primary_ranges })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_field_and_matching_agree_with_unicode_path() {
        for byte in 0u8..=127 {
            let ch = char::from(byte);
            assert_eq!(folded(ch), ch.to_lowercase().next().unwrap(), "folded({byte})");
        }

        let samples = [
            "",
            "a",
            "A",
            "1",
            "'",
            "don't stop",
            "'quoted' text",
            " 'quoted'",
            "a''b 1's",
            "camelCase HTTPServer IOError IO",
            "v2ray HTTP2Client 2026-12-28",
            "VS Code .ts file\x0Bnext\0after",
            "Fix the sidebar overflow when resizing panel",
        ];
        for sample in samples {
            let ascii = Field::new(sample);
            let with_unicode = Field::new(&format!("{sample} é"));
            let chars: Vec<char> = sample.chars().collect();
            let at = |index: Option<usize>| index.and_then(|index| chars.get(index).copied());
            let expected_text: Vec<char> = chars.iter().map(|ch| ch.to_lowercase().next().unwrap()).collect();
            assert_eq!(ascii.text, expected_text, "Field::new text mismatch for {sample:?}");
            assert_eq!(
                &with_unicode.text[..chars.len()],
                expected_text.as_slice(),
                "Unicode text mismatch for {sample:?}"
            );
            for (index, &ch) in chars.iter().enumerate() {
                let expected = word_start(at(index.checked_sub(2)), at(index.checked_sub(1)), ch, at(Some(index + 1)));
                assert_eq!(ascii.starts_at(index), expected, "Field::starts_at({sample:?}, {index})");
                assert_eq!(with_unicode.starts_at(index), expected, "Unicode starts_at({sample:?}, {index})");
            }
            assert!(!ascii.starts_at(chars.len()));
        }

        // Compare public `score_thread` on ASCII inputs against a non-matching non-ASCII sibling field
        // that routes through the Unicode `Field` path while leaving the match result unchanged.
        let long_title = "HTTPServer ".repeat(35) + "SidebarOverflow";
        let thread_cases = [
            ("sidebar overflow", "Fix the sidebar overflow", (Some("main"), None), (Some("main"), Some("é"))),
            ("vscode", "Open in VS Code editor", (None, None), (None, Some("é"))),
            (".ts", "Rename index.ts module", (None, None), (None, Some("é"))),
            ("\"foo bar\"", "Run foo\x0Bbar now", (None, None), (None, Some("é"))),
            (
                "base64 lithium",
                "Unrelated title",
                (Some("feat/base64-codec"), Some("Lithium")),
                (Some("feat/base64-codec"), Some("Lithium é")),
            ),
            ("lithium", "Unrelated title", (Some("main"), Some("Lithium")), (Some("main é"), Some("Lithium"))),
            ("lithium-42", "Unrelated title", (Some("lithium-42"), None), (Some("lithium-42"), Some("é"))),
            ("\"lithium-42\"", "Unrelated title", (Some("lithium-42"), None), (Some("lithium-42"), Some("é"))),
            ("sidebra ovreflow", "Fix sidebar overflow", (Some("main"), None), (Some("main"), Some("é"))),
            ("fx", "Fix bug", (None, None), (None, Some("é"))),
            ("sdebar", "Fix sidebar", (None, None), (None, Some("é"))),
            (
                "sidebaroverflow",
                long_title.as_str(),
                (Some("fix/long-branch"), None),
                (Some("fix/long-branch"), Some("é")),
            ),
            (
                "w1 w2 w3 w4 w5 w6 w7 w8 w9 w10 w11 w12 w13 w14 w15 w16 w17",
                "w1 w2 w3 w4 w5 w6 w7 w8 w9 w10 w11 w12 w13 w14 w15 w16 w17",
                (None, None),
                (None, Some("é")),
            ),
        ];
        for (query, title, (branch, project), (uni_branch, uni_project)) in thread_cases {
            for typos in [false, true] {
                let ascii = score_thread(query, title, branch, project, typos);
                let unicode = score_thread(query, title, uni_branch, uni_project, typos);
                match (ascii, unicode) {
                    (Some(a), Some(b)) => {
                        assert_eq!(a.quality.to_bits(), b.quality.to_bits(), "quality: {query:?} / {title:?}");
                        assert_eq!(a.whole_words, b.whole_words, "whole_words: {query:?} / {title:?}");
                        assert_eq!(a.strong, b.strong, "strong: {query:?} / {title:?}");
                        assert_eq!(a.hint, b.hint, "hint: {query:?} / {title:?}");
                    }
                    (None, None) => {}
                    _ => panic!("thread parity mismatch for query={query:?}, title={title:?}, typos={typos}"),
                }
            }
        }
        let branch_hint = score_thread("lithium-42", "Unrelated title", Some("lithium-42"), None, false).unwrap().hint;
        assert_eq!(
            branch_hint,
            Some(Hint {
                field: HintField::Branch,
                text: "42".to_owned(),
                marks: vec![MarkedSpan { start: 0, end: 2 }]
            })
        );

        // Compare public `score_search_terms` across >16 terms, short-query filler counting, phrases, and typos.
        let many_terms: Vec<&str> = (0..20)
            .map(|i| match i {
                0 => "Toggle Sidebar",
                19 => "navigation",
                _ => "other",
            })
            .collect();
        let mut unicode_terms = many_terms.clone();
        unicode_terms.push("é");
        for &(query, typos) in &[
            ("sidebar", false),
            ("nav", false),
            ("the nav", false),
            ("navi", false),
            ("navigation", false),
            ("the a", false),
            ("toggel", true),
            ("\"toggle sidebar\"", false),
        ] {
            let ascii = score_search_terms(query, &many_terms, typos);
            let unicode = score_search_terms(query, &unicode_terms, typos);
            match (ascii, unicode) {
                (Some(a), Some(b)) => {
                    assert_eq!(a.quality.to_bits(), b.quality.to_bits(), "terms quality: {query:?}");
                    assert_eq!(a.group_quality.to_bits(), b.group_quality.to_bits(), "terms group: {query:?}");
                    assert_eq!(a.strong, b.strong, "terms strong: {query:?}");
                    assert_eq!(a.ranges, b.ranges, "terms ranges: {query:?}");
                }
                (None, None) => {}
                _ => panic!("terms parity mismatch for query={query:?}, typos={typos}"),
            }
        }
        // Short queries (< 4 meaningful chars after filler stripping) require whole-word keyword matches.
        assert!(score_search_terms("nav", &many_terms, false).is_none());
        assert!(score_search_terms("the nav", &many_terms, false).is_none());
        let kw_prefix = score_search_terms("navi", &many_terms, false).unwrap();
        assert!(kw_prefix.ranges.is_empty());
    }
}
