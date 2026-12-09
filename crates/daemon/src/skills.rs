//! A message names a skill as `$` and its name, as Codex reads one. Claude and Antigravity run a skill named as `/` and
//! its name, so their daemons write those it names that way.

use std::collections::HashSet;

/// Only the agent can say whether a name is one of its skills.
pub fn names_skills(text: &str) -> bool {
    !mentions(text).is_empty()
}

/// Where `text` names one of `skills`, as each `$` word's bytes.
pub fn named(text: &str, skills: &HashSet<String>) -> Vec<(usize, usize)> {
    mentions(text).into_iter().filter(|&(start, end)| skills.contains(&text[start + 1..end])).collect()
}

/// `text` with each of `named` written with `/` for its `$`.
pub fn slashed(text: &str, named: &[(usize, usize)]) -> String {
    let mut slashed = String::with_capacity(text.len());
    let mut from = 0;
    for &(start, end) in named {
        slashed.push_str(&text[from..start]);
        slashed.push('/');
        slashed.push_str(&text[start + 1..end]);
        from = end;
    }
    slashed.push_str(&text[from..]);
    slashed
}

fn mentions(text: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut words = text.char_indices().peekable();
    while let Some((start, character)) = words.next() {
        if character.is_whitespace() {
            continue;
        }
        let mut end = start + character.len_utf8();
        while let Some(&(index, next)) = words.peek() {
            if next.is_whitespace() {
                break;
            }
            end = index + next.len_utf8();
            words.next();
        }
        let Some(name) = text[start..end].strip_prefix('$') else { continue };
        let named = name.starts_with(|first: char| first.is_ascii_alphanumeric())
            && name.chars().all(|character| character.is_ascii_alphanumeric() || ":_-".contains(character))
            && name.chars().any(|character| character.is_ascii_alphabetic());
        if named && !is_amount(name) {
            found.push((start, end));
        }
    }
    found
}

fn is_amount(name: &str) -> bool {
    let rest = name.trim_start_matches(|character: char| character.is_ascii_digit() || character == '_');
    name.starts_with(|first: char| first.is_ascii_digit())
        && (rest.is_empty()
            || rest.len() == 1 && "kKmMbBtT".contains(rest)
            || rest.len() > 1
                && rest.starts_with(['e', 'E'])
                && rest[1..].chars().all(|character| character.is_ascii_digit()))
}
