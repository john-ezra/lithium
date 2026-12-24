//! The keys view: the keys of where it was asked for, then every command's, by where it works, each with what it does,
//! filtered by what is typed.

use crate::keys::{BoundKey, COMMANDS, CommandEntry, CommandPlace, Hint, Host, Keys};

/// What the keys view writes for a command no key runs.
pub const UNASSIGNED: &str = "unassigned";

/// A key and what it does, as the keys view lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyEntry {
    pub does: String,
    pub key: Option<String>,
    /// The `when` of the rule that binds it, said as where it works, or empty.
    pub place: String,
    /// What else finds it: the command's hint, name and keywords.
    pub words: Vec<&'static str>,
}

impl KeyEntry {
    /// `query` must already be in lower case.
    fn matches(&self, query: &str) -> bool {
        let found = |text: &str| text.to_lowercase().contains(query);
        let key = self.key.as_deref().unwrap_or(UNASSIGNED);
        found(&self.does) || found(key) || found(&self.place) || self.words.iter().any(|word| found(word))
    }
}

/// A heading and the keys under it.
pub type KeySection = (&'static str, Vec<KeyEntry>);

/// Where the keys view was asked for: what to call it, and the keys it had of its own, which no command names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeysOrigin {
    pub heading: &'static str,
    /// Including those the keys line had no room for.
    pub own: Vec<Hint>,
}

/// What the keys view calls the keys of the part of the window that had them, where that part does not name itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Here {
    Page,
    List,
    Details,
    Review,
    /// A dialog, or a pane, that says nothing more of itself.
    Bare,
}

impl Here {
    pub fn heading(self) -> &'static str {
        match self {
            Here::Page => "Here, on the page",
            Here::List => "Here, in the projects list",
            Here::Details => "Here, in the details",
            Here::Review => "Here, in review",
            Here::Bare => "Here",
        }
    }
}

const PLACES: [(CommandPlace, &str); 4] = [
    (CommandPlace::Anywhere, "Anywhere but the terminal"),
    (CommandPlace::Page, "On a thread's page"),
    (CommandPlace::PageOrList, "On the page and in the list"),
    (CommandPlace::List, "In the projects list"),
];

pub fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// The keys of where the view was asked for, then every command's, by where it works, each command under every key
/// bound to it, as `bindings` binds them now.
pub fn listed(from: &KeysOrigin, bindings: &Keys) -> Vec<KeySection> {
    let listed = |entry: &'static CommandEntry| {
        let row = move |bound: Option<BoundKey>| {
            let (key, when) = bound.map(|bound| (bound.key, bound.when)).unzip();
            KeyEntry {
                does: entry.title.to_owned(),
                key,
                place: when.flatten().map(|when| format!("when {when}")).unwrap_or_default(),
                words: [entry.hint, entry.name].into_iter().chain(entry.keywords.iter().copied()).collect(),
            }
        };
        // Every key bound to it, even one that runs something else where that works now.
        let bounds = bindings.bounds(entry.command, |_| false);
        match bounds.is_empty() {
            true => vec![row(None)],
            false => bounds.into_iter().map(|bound| row(Some(bound))).collect(),
        }
    };
    let own = from.own.iter().map(|hint| KeyEntry {
        does: capitalized(hint.does),
        key: Some(hint.key.to_string()),
        place: String::new(),
        words: Vec::new(),
    });
    let mut sections = vec![(from.heading, own.collect())];
    let (navigation, other): (Vec<_>, Vec<_>) = COMMANDS
        .iter()
        .filter(|entry| entry.supported(bindings.host()))
        .partition(|entry| entry.name.starts_with("navigation."));
    sections.push(("Navigation", navigation.into_iter().flat_map(listed).collect()));
    for (place, heading) in PLACES {
        let heading = match (bindings.host(), place) {
            (Host::Terminal, CommandPlace::Anywhere) => "General",
            (Host::Terminal, CommandPlace::PageOrList) => "Workspace",
            (Host::Terminal, CommandPlace::List) => "Archive",
            _ => heading,
        };
        let commands = other.iter().copied().filter(|entry| {
            let mut group = entry.place_in(bindings.host());
            if bindings.host() == Host::Terminal && entry.command.counterpart().is_some() {
                if group == CommandPlace::List {
                    return false;
                }
                group = CommandPlace::PageOrList;
            }
            group == place
        });
        sections.push((heading, commands.flat_map(listed).collect()));
    }
    sections
}

/// The place of each key that matches what is typed, by its section, each section kept though none of it matches.
pub(super) fn matching(listed: &[KeySection], typed: &str) -> Vec<(&'static str, Vec<(usize, usize)>)> {
    let query = typed.trim().to_lowercase();
    let sections = listed.iter().enumerate().map(|(section, (heading, keys))| {
        let matching = keys.iter().enumerate().filter(|(_, key)| key.matches(&query));
        (*heading, matching.map(|(at, _)| (section, at)).collect())
    });
    sections.collect()
}
