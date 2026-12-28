//! Launch options and the scope of a native provider preference. Only the machine that owns the account
//! knows whether a value is shared or overridden, and whether it can be changed.

use crate::data::{
    Account, AccountChange, AccountPreference, PreferenceEdit, PreferenceSource as Source, ProviderSetting as Key,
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
    Preference {
        before: AccountPreference,
        provider: String,
    },
}

impl LaunchAsk {
    pub fn change(&self, target: String, typed: String) -> Result<AccountChange, String> {
        Ok(match self {
            Self::NewAccount => AccountChange::AddProfile { provider: target, name: typed },
            Self::NewName => AccountChange::Add { provider: target, name: typed },
            Self::Rename => AccountChange::Rename { account: target, name: typed },
            Self::Arguments => AccountChange::SetArguments { account: target, arguments: typed },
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
        })
    }

    /// What Enter does, for the keys line. `blank` while nothing but spaces is typed.
    pub fn submit(&self, blank: bool) -> &'static str {
        match self {
            Self::Preference { before, .. } if before.source.shared() && blank => "reset",
            Self::Preference { .. } if blank => "inherit",
            _ => "save",
        }
    }

    pub fn question(&self, of: &str) -> String {
        match self {
            LaunchAsk::NewAccount => format!("Name for a separate {of} login: "),
            LaunchAsk::NewName => format!("Name of the new {of} preset: "),
            LaunchAsk::Rename => format!("New name for {of}: "),
            LaunchAsk::Arguments => format!("Launch arguments for {of}: "),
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

/// What is said of an entry that is a proxy connection's: it has no login or arguments of its own, and is named,
/// switched and removed as its connection is, under Proxies in the machine’s settings.
pub const THROUGH: &str = "Runs through a proxy";

fn removal_question(account: &Account) -> String {
    let (provider, name) = (provider_name(&account.provider), &account.name);
    if account.isolated {
        return format!(
            "Remove {name} from {provider}? Its folder and sign-in stay on this machine. Its threads stay readable. \
             To continue a thread, choose another agent."
        );
    }
    format!("Remove the {provider} preset {name}? Its threads will be unavailable after restart.")
}

/// The terminal keeps a row by account id, the desktop by the account's place in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row<I> {
    NewAccount(I),
    Account(I),
    Arguments(I),
    Preferences(I),
    Preference(I, Key),
}

impl<I> Row<I> {
    pub fn account(&self) -> &I {
        match self {
            Self::Account(id)
            | Self::Arguments(id)
            | Self::NewAccount(id)
            | Self::Preferences(id)
            | Self::Preference(id, _) => id,
        }
    }

    /// How many steps the row is set in under its account's own row.
    pub fn depth(&self) -> u8 {
        match self {
            Self::Account(_) | Self::NewAccount(_) => 0,
            Self::Arguments(_) | Self::Preferences(_) => 1,
            Self::Preference(..) => 2,
        }
    }

    /// Whether `r` on the row renames its account. A connection's entry is named after its connection.
    pub fn renames(&self, account: &Account) -> bool {
        matches!(self, Self::Account(_)) && account.through.is_none()
    }

    /// What `d` on the row asks the daemon to remove, and the question that confirms it first.
    pub fn removal(&self, account: &Account) -> Option<(AccountChange, String)> {
        (matches!(self, Self::Account(_)) && !account.is_first() && account.through.is_none())
            .then(|| (AccountChange::Remove { account: account.id.clone() }, removal_question(account)))
    }

    pub fn hints(&self, account: &Account) -> Vec<Hint> {
        let mut keys = Vec::new();
        match self {
            Self::Account(_) => {
                if account.arguments.is_some() {
                    keys.push(Hint::control("a", "add preset"));
                }
                if self.renames(account) {
                    keys.push(Hint::control("r", "rename"));
                }
                if self.removal(account).is_some() {
                    keys.push(Hint::control("d", "remove"));
                }
            }
            Self::NewAccount(_) => keys.push(Hint::own("enter", "add")),
            Self::Arguments(_) => keys.push(Hint::own("enter", "edit")),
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
                        keys.push(Hint::control("r", "inherit"));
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
            through: None,
            pooled: None,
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
            assert_eq!(
                ask.change(target, "haiku".into()).unwrap(),
                AccountChange::SetPreference {
                    account: "claude".into(),
                    before: account.preferences[0].clone(),
                    edit: PreferenceEdit::Set(Some("haiku".into())),
                }
            );
        }
    }
}
