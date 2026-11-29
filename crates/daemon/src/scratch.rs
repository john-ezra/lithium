//! The threads without a project, as T3 Code has them: each works in a folder of its own, made as the thread starts,
//! in the scratch folder, which is `scratch` in Lithium's home. The project that holds them is an ordinary project,
//! known by having the scratch folder as its own, with no mark besides, and made the first time it is asked for.
//!
//! Where Lithium's home is inside a Git work tree there are none, as T3 Code has it: a thread's folder there would
//! be part of that repository, and show its branch and its changes as its own.

use crate::git::{Git, WorkTree};
use lithium_protocol::{Home, SendId};
use std::io;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// What the project that holds the threads without a project is titled as it is made, as T3 Code titles its own.
pub(crate) const TITLE: &str = "No project";

/// Where the threads without a project are kept, and whether this daemon offers them.
pub(crate) struct Scratch {
    /// Lithium's home, which the store has made.
    home: Home,
    /// The top of the Git work tree the home is inside, or that it is inside none, once Git has said: asked the
    /// first time it is needed, and kept from then on, as T3 Code keeps it until it is restarted.
    inside: tokio::sync::Mutex<Option<Option<String>>>,
}

impl Scratch {
    pub(crate) fn new(home: Home) -> Self {
        Self { home, inside: tokio::sync::Mutex::default() }
    }

    /// The scratch folder, named with every link resolved as far as it is there, as a project's folder is; or why this
    /// daemon offers no threads without a project, in words for the user. Nothing is made.
    pub(crate) async fn folder(&self, git: &Git) -> Result<String, String> {
        let unavailable = || "threads without a project are not available from this daemon".to_owned();
        let home = self.home.path();
        let mut inside = self.inside.lock().await;
        if inside.is_none() {
            *inside = match git.work_tree(home).await {
                WorkTree::Inside(top) => {
                    eprintln!("lithiumd: threads without a project are off, as its home is inside a Git repository");
                    Some(Some(top))
                }
                WorkTree::Outside => Some(None),
                // No answer, as from a Git that overran its limit, is asked for again the next time.
                WorkTree::Unsaid => return Err(unavailable()),
            };
        }
        if let Some(Some(top)) = &*inside {
            let home = home.display();
            return Err(format!(
                "threads without a project are off because Lithium's home {home} is inside the Git repository \
                 {top}. If that repository was made by mistake, move {top}/.git out of the way; otherwise point \
                 LITHIUM_HOME at a folder outside it. Then restart lithiumd."
            ));
        }
        resolved(&self.home.scratch()).into_os_string().into_string().map_err(|_| unavailable())
    }
}

/// Whether `folder` is a thread's own in the scratch folder `scratch`: the folder above it is that one, with every
/// link of both resolved where it can be, as T3 Code tells it.
pub(crate) fn holds(scratch: &str, folder: &str) -> bool {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    Path::new(folder).parent().is_some_and(|above| real(above) == real(Path::new(scratch)))
}

/// `path`, absolute, with every link resolved in as much of it as is there, the rest as written.
fn resolved(path: &Path) -> PathBuf {
    let there = path.ancestors().find_map(|above| Some((std::fs::canonicalize(above).ok()?, above)));
    let Some((mut resolved, above)) = there else { return path.to_owned() };
    // Pushed a name at a time, since joining nothing would end the path in a slash.
    resolved.extend(path.strip_prefix(above).expect("an ancestor of the path"));
    resolved
}

/// Makes a thread a folder of its own in the scratch folder `root`, which is there, and names it, as T3 Code names
/// its own: by the day `at`, in seconds since the Unix epoch, as UTC has it, the opening words of `text`, the
/// thread's first message, and the last eight digits of `start`, which names the thread's start. A name is taken by
/// making its folder, so no two threads take one: where a folder of the name is there already, the whole of `start`
/// takes the place of its end, and after that eight digits of a new identifier are added, until a name is free.
pub(crate) fn claim(root: &Path, at: i64, text: &str, start: SendId) -> io::Result<PathBuf> {
    let (day, words, start) = (day(at)?, words(text), start.to_string());
    let named = |id: &str| {
        let parts = [day.as_str(), words.as_str(), id];
        root.join(parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-"))
    };
    let whole = named(&start);
    let mut folder = named(&start[start.len() - 8..]);
    for attempt in 1.. {
        match std::fs::create_dir(&folder) {
            Ok(()) => break,
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            Err(_) if attempt == 1 => folder = whole.clone(),
            Err(_) => {
                let mut name = whole.clone().into_os_string();
                name.push(format!("-{}", &SendId::new()?.to_string()[..8]));
                folder = name.into();
            }
        }
    }
    Ok(folder)
}

/// The day of `at`, seconds since the Unix epoch, in UTC, as `2026-11-22`.
fn day(at: i64) -> io::Result<String> {
    let at = jiff::Timestamp::from_second(at).map_err(io::Error::other)?;
    Ok(at.strftime("%Y-%m-%d").to_string())
}

/// The words of `text` a folder is named by, as T3 Code takes them: its Latin letters without their accents, in lower
/// case, its first five runs of `a` to `z` and digits joined by `-`, cut to 48 characters and ending in no `-`, or
/// nothing where it has none, as a message in another script.
fn words(text: &str) -> String {
    let plain: String = text
        .chars()
        .flat_map(|letter| fold(letter).map_or_else(|| vec![letter], |folded| folded.chars().collect()))
        .nfkd()
        .filter(|mark| !('\u{300}'..='\u{36f}').contains(mark))
        .collect();
    let plain = plain.to_lowercase();
    let words: Vec<&str> = plain
        .split(|letter: char| !letter.is_ascii_lowercase() && !letter.is_ascii_digit())
        .filter(|word| !word.is_empty())
        .take(5)
        .collect();
    let mut joined = words.join("-");
    joined.truncate(48);
    joined.trim_end_matches('-').to_owned()
}

/// The ASCII letters for a Latin letter that Unicode's decomposition leaves whole, or splits with a mark that is
/// not a combining one, as T3 Code's table has them.
fn fold(letter: char) -> Option<&'static str> {
    Some(match letter {
        'Ŀ' | 'Ł' => "L",
        'ŀ' | 'ł' => "l",
        'ŉ' | 'ŋ' => "n",
        'Đ' | 'Ð' => "D",
        'đ' | 'ð' => "d",
        'ß' => "ss",
        'ẞ' => "SS",
        'Ø' => "O",
        'ø' => "o",
        'Æ' => "AE",
        'æ' => "ae",
        'Œ' => "OE",
        'œ' => "oe",
        'Þ' => "TH",
        'þ' => "th",
        'Ħ' => "H",
        'ħ' => "h",
        'ı' => "i",
        'ĸ' => "q",
        'Ŋ' => "N",
        'Ŧ' => "T",
        'ŧ' => "t",
        _ => return None,
    })
}
