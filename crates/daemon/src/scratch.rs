//! The project that holds the threads without a project is an ordinary project, known only by having the scratch folder
//! as its own. Where Lithium's home is inside a Git work tree there are none: a thread's folder there would be part of
//! that repository, and show its branch and its changes as its own.

use crate::git::{Git, WorkTree};
use crate::projects::{Projects, resolve_folder};
use lithium_protocol::{Home, Project, SendId};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

pub(crate) const TITLE: &str = "No project";

pub(crate) struct Scratch {
    home: Home,
    /// `None` until Git has said: asked the first time it is needed, and kept from then on.
    inside: tokio::sync::Mutex<Option<Option<String>>>,
}

impl Scratch {
    pub(crate) fn new(home: Home) -> Self {
        Self { home, inside: tokio::sync::Mutex::default() }
    }

    /// Named with every link resolved as far as it is there, as a project's folder is. Nothing is made.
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
                // With no Git installed, nothing shows a thread's folder as part of the repository around it.
                WorkTree::Outside | WorkTree::Unread => Some(None),
                // No answer, as from a Git that overran its limit, is asked for again the next time.
                WorkTree::Unsaid => return Err(unavailable()),
            };
        }
        if let Some(Some(top)) = &*inside {
            let home = home.display();
            return Err(format!(
                "threads without a project are off because Lithium's home {home} is inside the Git repository \
                 {top}. If that repository was made by mistake, move {top}/.git out of the way; otherwise point \
                 LITHIUM_HOME at a folder outside it. Then restart the daemon."
            ));
        }
        resolved(&self.home.scratch()).into_os_string().into_string().map_err(|_| unavailable())
    }

    /// The project of the threads without one, its folder made where it is not there, with the list's number that
    /// holds it.
    pub(crate) async fn project(&self, git: &Git, projects: &Arc<Projects>) -> Result<(Project, u64), String> {
        let folder = self.folder(git).await?;
        let projects = projects.clone();
        let found = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&folder)
                .map_err(|error| format!("cannot make the folder for threads without a project: {error}"))?;
            let found = projects.of_folder_titled(&resolve_folder(&folder)?, TITLE);
            found.map_err(|error| format!("the daemon cannot keep the project: {error}"))
        });
        found.await.unwrap_or_else(|_| Err("the daemon failed in making the project".to_owned()))
    }
}

pub(crate) fn holds(scratch: &str, folder: &str) -> bool {
    let real = |path: &Path| lithium_protocol::canonical(path).unwrap_or_else(|_| path.to_owned());
    Path::new(folder).parent().is_some_and(|above| real(above) == real(Path::new(scratch)))
}

/// Links are resolved in as much of it as is there, and the rest is kept as written.
fn resolved(path: &Path) -> PathBuf {
    let there = path.ancestors().find_map(|above| Some((lithium_protocol::canonical(above).ok()?, above)));
    let Some((mut resolved, above)) = there else { return path.to_owned() };
    // Pushed a name at a time, since joining nothing would end the path in a slash.
    resolved.extend(path.strip_prefix(above).expect("an ancestor of the path"));
    resolved
}

/// A name is taken by making its folder, so no two threads take one. `at` is in seconds since the Unix epoch.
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

fn day(at: i64) -> io::Result<String> {
    let at = jiff::Timestamp::from_second(at).map_err(io::Error::other)?;
    Ok(at.strftime("%Y-%m-%d").to_string())
}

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

/// For the Latin letters that Unicode's decomposition leaves whole, or splits with a mark that is not a combining one.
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
