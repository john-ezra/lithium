//! Launch options and the scope of a native provider preference. Only the machine that owns the account
//! knows whether a value is shared or overridden, and whether it can be changed.
//!
//! A variable's sensitive value is typed in a [`crate::review::secret::SecretInput`], which [`LaunchAsk::masked`] asks
//! for, and is told to the account's machine once, as it is saved. That machine never tells it back, so nothing here
//! or in an interface can show one.

use crate::data::{
    Account, AccountChange, AccountPreference, AccountVariable, PreferenceEdit, PreferenceSource as Source,
    ProviderSetting as Key, SecretValue,
};
use crate::keys::Hint;
use crate::models::provider_name;

/// What launch options ask to be typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchAsk {
    NewAccount,
    /// The name of a new preset of the provider.
    NewName,
    Rename,
    Arguments,
    /// The name of a new variable of the account, which has those of `taken`.
    NewVariable {
        taken: Vec<String>,
    },
    /// The value of the account's variable. `saved` while the account keeps a sensitive value of it, which typing
    /// nothing leaves as it is.
    Variable {
        name: String,
        sensitive: bool,
        saved: bool,
    },
    Preference {
        before: AccountPreference,
        provider: String,
    },
}

impl LaunchAsk {
    /// What Enter does with what is typed: a change to ask of the daemon, the next thing to ask, or nothing. The
    /// error says why it will not do.
    pub fn answer(&self, target: String, typed: String) -> Result<Option<Action>, String> {
        let change = match self {
            Self::NewAccount => AccountChange::AddProfile { provider: target, name: typed },
            Self::NewName => AccountChange::Add { provider: target, name: typed },
            Self::Rename => AccountChange::Rename { account: target, name: typed },
            Self::Arguments => AccountChange::SetArguments { account: target, arguments: typed },
            Self::NewVariable { taken } => {
                let name = typed.trim();
                if !AccountVariable::named(name) {
                    return Err(AccountVariable::NAMED.to_owned());
                }
                if taken.iter().any(|held| held == name) {
                    return Err(format!("There is already a variable named {name}. Choose it to change its value."));
                }
                // A new variable starts sensitive, so that a key is hidden unless the user says it need not be.
                let value = Self::Variable { name: name.to_owned(), sensitive: true, saved: false };
                return Ok(Some(Action::Ask(value, target, String::new())));
            }
            Self::Variable { sensitive: true, saved: true, .. } if typed.trim().is_empty() => return Ok(None),
            Self::Variable { name, sensitive, .. } => AccountChange::SetVariable {
                account: target,
                name: name.clone(),
                sensitive: *sensitive,
                value: SecretValue(typed),
            },
            Self::Preference { before, provider } => {
                let key = before.key;
                let trimmed = typed.trim();
                if !trimmed.is_empty() && !key.accepts(provider, trimmed) {
                    return Err(if key == Key::Effort {
                        format!("Choose {} or clear the field.", Key::efforts(provider).join(", "))
                    } else {
                        format!("Enter a valid {} identifier or clear the field.", key.label().to_lowercase())
                    });
                }
                let edit = if trimmed.is_empty() && !before.source.shared() {
                    PreferenceEdit::Inherit
                } else {
                    PreferenceEdit::Set((!trimmed.is_empty()).then(|| trimmed.to_owned()))
                };
                set(target, before, edit)
            }
        };
        Ok(Some(Action::Change(change)))
    }

    /// What Enter does, for the keys line. `blank` while nothing but spaces is typed.
    pub fn submit(&self, blank: bool) -> &'static str {
        match self {
            Self::Preference { before, .. } if before.source.shared() && blank => "reset",
            Self::Preference { .. } if blank => "inherit",
            Self::NewVariable { .. } => "next",
            Self::Variable { sensitive: true, saved: true, .. } if blank => "keep",
            _ => "save",
        }
    }

    /// Whether what is typed shows only as a mask, and so is typed in a [`crate::review::secret::SecretInput`] in
    /// place of a field.
    pub fn masked(&self) -> bool {
        matches!(self, Self::Variable { sensitive: true, .. })
    }

    /// What Tab does while a variable's value is typed, for the keys line.
    pub fn turns(&self) -> Option<&'static str> {
        match self {
            Self::Variable { sensitive: true, .. } => Some("make plain"),
            Self::Variable { sensitive: false, .. } => Some("make sensitive"),
            _ => None,
        }
    }

    /// Tab: the value typed turns sensitive as it stands, or plain. One turned plain starts empty, so that nothing
    /// typed masked ever shows, and a saved one has to be typed again. Says whether it is now sensitive.
    pub fn turn(&mut self) -> Option<bool> {
        let Self::Variable { sensitive, .. } = self else { return None };
        *sensitive = !*sensitive;
        Some(*sensitive)
    }

    pub fn question(&self, of: &str) -> String {
        match self {
            LaunchAsk::NewAccount => format!("Name for a separate {of} login: "),
            LaunchAsk::NewName => format!("Name of the new {of} preset: "),
            LaunchAsk::Rename => format!("New name for {of}: "),
            LaunchAsk::Arguments => format!("Launch arguments for {of}: "),
            LaunchAsk::NewVariable { .. } => format!("Name of the new variable for {of}: "),
            LaunchAsk::Variable { name, sensitive: true, saved: true } => {
                format!("New sensitive value of {name} for {of}: ")
            }
            LaunchAsk::Variable { name, sensitive: true, .. } => format!("Sensitive value of {name} for {of}: "),
            LaunchAsk::Variable { name, .. } => format!("Value of {name} for {of}: "),
            LaunchAsk::Preference { before, .. } => {
                let key = before.key;
                let scope = match before.source {
                    Source::Group | Source::Unpublished => "Group default",
                    Source::Shared => "Machine default",
                    _ => "Override",
                };
                format!("{scope} · {} for {of}: ", key.label())
            }
        }
    }
}

fn add_account(account: &Account) -> Option<String> {
    (account.is_first() && matches!(account.provider.as_str(), "claude" | "codex"))
        .then(|| format!("Add {} account", crate::models::provider_name(&account.provider)))
}

fn launch_label(account: &Account) -> String {
    if account.through.is_some() {
        format!("{} · {THROUGH}", account.name)
    } else if account.isolated {
        format!("{} · Separate login", account.name)
    } else if !account.is_first() {
        format!("{} · Shares default login", account.name)
    } else {
        account.name.clone()
    }
}

/// What is said of an entry that is a CLIProxyAPI connection's: it has no login, arguments or variables of its own,
/// and is named, switched and removed as its connection is, under Settings > Providers > CLIProxyAPI.
pub const THROUGH: &str = "Runs through CLIProxyAPI";

fn removal_question(account: &Account) -> String {
    let (provider, name) = (provider_name(&account.provider), &account.name);
    // Its threads go on by what is left of it until the daemon restarts, which is nothing they may start by once its
    // variables are gone.
    let threads = if account.variables.is_empty() {
        "Its threads will be unavailable after restart."
    } else {
        "Its variables are deleted, and its threads will be unavailable until it is added again."
    };
    if account.isolated {
        return format!("Remove {name} from {provider}? {threads} Its folder and sign-in stay on this machine.");
    }
    format!("Remove the {provider} preset {name}? {threads}")
}

/// The terminal keeps a row by account id, the desktop by the account's place in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row<I> {
    NewAccount(I),
    Account(I),
    Arguments(I),
    /// Under it, the account's variables. Enter adds one.
    Variables(I),
    /// The variable at this place among the account's.
    Variable(I, usize),
    Preferences(I),
    Preference(I, Key),
}

impl<I> Row<I> {
    pub fn account(&self) -> &I {
        match self {
            Self::Account(id)
            | Self::Arguments(id)
            | Self::Variables(id)
            | Self::Variable(id, _)
            | Self::NewAccount(id)
            | Self::Preferences(id)
            | Self::Preference(id, _) => id,
        }
    }

    /// How many steps the row is set in under its account's own row.
    pub fn depth(&self) -> u8 {
        match self {
            Self::Account(_) | Self::NewAccount(_) => 0,
            Self::Arguments(_) | Self::Variables(_) | Self::Preferences(_) => 1,
            Self::Variable(..) | Self::Preference(..) => 2,
        }
    }

    /// Whether `r` on the row renames its account. A connection's entry is named after its connection.
    pub fn renames(&self, account: &Account) -> bool {
        matches!(self, Self::Account(_)) && account.through.is_none()
    }

    /// What `d` on the row asks the daemon to remove, and the question that confirms it first.
    pub fn removal(&self, account: &Account) -> Option<(AccountChange, String)> {
        let id = account.id.clone();
        match self {
            Self::Account(_) if !account.is_first() && account.through.is_none() => {
                Some((AccountChange::Remove { account: id }, removal_question(account)))
            }
            Self::Variable(_, at) => {
                let variable = account.variables.get(*at)?;
                let saved = if variable.sensitive { " Its saved value is deleted." } else { "" };
                let question = format!("Remove the variable {} from {}?{saved}", variable.name, account.name);
                Some((AccountChange::RemoveVariable { account: id, name: variable.name.clone() }, question))
            }
            _ => None,
        }
    }

    pub fn hints(&self, account: &Account) -> Vec<Hint> {
        let mut keys = Vec::new();
        match self {
            Self::Account(_) => {
                if account.arguments.is_some() {
                    keys.push(Hint::own("a", "add preset"));
                }
                if self.renames(account) {
                    keys.push(Hint::own("r", "rename"));
                }
                if self.removal(account).is_some() {
                    keys.push(Hint::own("d", "remove"));
                }
            }
            Self::NewAccount(_) => keys.push(Hint::own("enter", "add")),
            Self::Arguments(_) => keys.push(Hint::own("enter", "edit")),
            Self::Variables(_) => keys.push(Hint::own("enter", "add")),
            Self::Variable(..) => keys.extend([Hint::own("enter", "edit"), Hint::own("d", "remove")]),
            Self::Preferences(_) => keys.push(Hint::own("enter", "toggle")),
            Self::Preference(_, key) => {
                if let Some(pref) = editable(account, *key) {
                    let action = match pref.key {
                        Key::Attribution if pref.value.is_none() => "turn off",
                        Key::Attribution => "use built-in",
                        _ => "edit",
                    };
                    keys.push(Hint::own("enter", action));
                    if pref.source == Source::Override {
                        keys.push(Hint::own("r", "inherit"));
                    }
                }
            }
        }
        keys
    }
}

pub struct Line<I> {
    pub row: Row<I>,
    pub name: String,
    pub said: String,
}

pub enum Action {
    Ask(LaunchAsk, String, String),
    Change(AccountChange),
}

#[derive(Default)]
pub struct Options {
    expanded: Option<String>,
}

impl Options {
    pub fn lines<I: Clone>(&self, account: &Account, id: I) -> Vec<Line<I>> {
        let mut lines = Vec::new();
        if let Some(name) = add_account(account) {
            lines.push(Line { row: Row::NewAccount(id.clone()), name, said: String::new() });
        }
        lines.push(Line { row: Row::Account(id.clone()), name: launch_label(account), said: String::new() });
        if let Some(arguments) = &account.arguments {
            let said = if arguments.is_empty() { "none".to_owned() } else { arguments.clone() };
            lines.push(Line { row: Row::Arguments(id.clone()), name: "Launch arguments".into(), said });
            let said = match account.variables.len() {
                0 => "none".to_owned(),
                count => count.to_string(),
            };
            lines.push(Line { row: Row::Variables(id.clone()), name: "Variables".into(), said });
            lines.extend(account.variables.iter().enumerate().map(|(at, variable)| Line {
                row: Row::Variable(id.clone(), at),
                name: variable.name.clone(),
                said: match &variable.value {
                    _ if variable.sensitive => "Sensitive · saved".to_owned(),
                    Some(value) if !value.is_empty() => value.clone(),
                    _ => "(empty)".to_owned(),
                },
            }));
        }
        if (account.is_first() || account.isolated) && !account.preferences.is_empty() {
            let open = self.expanded.as_ref() == Some(&account.id);
            let name = if account.is_first() { "Shared defaults" } else { "Preferences" };
            let said = if open { "Hide" } else { "Show" };
            lines.push(Line { row: Row::Preferences(id.clone()), name: name.into(), said: said.into() });
            if open {
                lines.extend(account.preferences.iter().map(|pref| Line {
                    row: Row::Preference(id.clone(), pref.key),
                    name: pref.key.label().to_owned(),
                    said: describe(account, pref),
                }));
            }
        }
        lines
    }

    /// Enter on a row, or `r` on an override. Capture the scope on opening the field so a later change
    /// to native settings cannot turn an account edit into a group-wide one.
    pub fn choose<I>(&mut self, row: &Row<I>, account: &Account, inherit: bool) -> Option<Action> {
        let id = account.id.clone();
        match row {
            Row::Account(_) => None,
            Row::NewAccount(_) => Some(Action::Ask(LaunchAsk::NewAccount, account.provider.clone(), String::new())),
            Row::Arguments(_) => Some(Action::Ask(LaunchAsk::Arguments, id, account.arguments.clone()?)),
            Row::Variables(_) => {
                let taken = account.variables.iter().map(|variable| variable.name.clone()).collect();
                Some(Action::Ask(LaunchAsk::NewVariable { taken }, id, String::new()))
            }
            Row::Variable(_, at) => {
                let AccountVariable { name, sensitive, value } = account.variables.get(*at)?.clone();
                let ask = LaunchAsk::Variable { name, sensitive, saved: sensitive };
                Some(Action::Ask(ask, id, value.unwrap_or_default()))
            }
            Row::Preferences(_) => {
                self.expanded = (self.expanded.as_ref() != Some(&id)).then_some(id);
                None
            }
            Row::Preference(_, key) => {
                if self.expanded.as_ref() != Some(&id) {
                    return None;
                }
                let pref = editable(account, *key)?;
                if inherit {
                    return (pref.source == Source::Override)
                        .then(|| Action::Change(set(id, pref, PreferenceEdit::Inherit)));
                }
                if *key == Key::Attribution {
                    let value = pref.value.is_none().then(|| "off".to_owned());
                    return Some(Action::Change(set(id, pref, PreferenceEdit::Set(value))));
                }
                let ask = LaunchAsk::Preference { before: pref.clone(), provider: account.provider.clone() };
                Some(Action::Ask(ask, id, pref.value.clone().unwrap_or_default()))
            }
        }
    }
}

fn editable(account: &Account, key: Key) -> Option<&AccountPreference> {
    account
        .preferences
        .iter()
        .find(|pref| pref.key == key && !matches!(pref.source, Source::LocalOnly | Source::Unavailable))
}

fn set(account: String, before: &AccountPreference, edit: PreferenceEdit) -> AccountChange {
    AccountChange::SetPreference { account, before: before.clone(), edit }
}

fn describe(account: &Account, pref: &AccountPreference) -> String {
    let source = match pref.source {
        Source::LocalOnly => return "Local only · Edit in the provider’s settings".into(),
        Source::Unavailable => return "Unavailable · Could not read settings".into(),
        Source::Unpublished => "Machine default · Edit for group",
        Source::Group => "Group default",
        Source::Shared => "Machine default",
        Source::Inherited => "Inherited",
        Source::Override if account.is_first() => "Machine override",
        Source::Override => "Account override",
    };
    let value = pref.value.as_deref().unwrap_or("Built-in default");
    if pref.source == Source::Override {
        let default = pref.default.as_deref().unwrap_or("built-in");
        format!("{source} · {value} (default {default})")
    } else {
        format!("{source} · {value}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_accounts_model_only_changes_the_group_when_editing_the_group_default() {
        let mut account = Account {
            id: "claude".into(),
            provider: "claude".into(),
            name: "Claude".into(),
            enabled: true,
            isolated: false,
            preferences: vec![AccountPreference {
                key: Key::Model,
                value: Some("sonnet".into()),
                default: Some("opus".into()),
                source: Source::Override,
            }],
            missing_programs: vec![],
            arguments: None,
            variables: Vec::new(),
            through: None,
            limits: crate::data::Limits::NotYetKnown,
        };
        let mut options = Options::default();
        options.choose(&Row::Preferences(0), &account, false);
        for source in [Source::Override, Source::Group, Source::Unpublished] {
            account.preferences[0].source = source;
            let Some(Action::Ask(ask, target, _)) = options.choose(&Row::Preference(0, Key::Model), &account, false)
            else {
                panic!("the model must be editable")
            };
            let Ok(Some(Action::Change(change))) = ask.answer(target, "haiku".into()) else {
                panic!("the model typed must be a change")
            };
            assert_eq!(
                change,
                AccountChange::SetPreference {
                    account: "claude".into(),
                    before: account.preferences[0].clone(),
                    edit: PreferenceEdit::Set(Some("haiku".into())),
                }
            );
        }
    }
}
