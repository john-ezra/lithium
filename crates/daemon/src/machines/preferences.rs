use super::hub::Change;
use super::{Machines, MachinesAnswer, NOT_A_MEMBER, PublicKey, Roster, files, said};
pub(super) use lithium_protocol::preferences::Values;
use lithium_protocol::preferences::{Preference, PreferenceAction, PreferenceStatus, Profile};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Preferences {
    defaults: Values,
    pub(super) presets: BTreeMap<String, Values>,
    assigned: BTreeMap<PublicKey, String>,
    reported: BTreeMap<PublicKey, Report>,
}

/// A machine alone writes its overrides. Old connections can finish after newer ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Report {
    revision: u64,
    overrides: Values,
    confirmed: Option<Values>,
}

impl Preferences {
    pub(super) fn migrate(hub: PublicKey, values: BTreeMap<PublicKey, Values>) -> Result<Self, String> {
        let defaults = *values.get(&hub).ok_or("Missing the hub's preferences")?;
        let mut preferences = Self { defaults, ..Self::default() };
        for (member, local) in values {
            preferences.import(member, local)?;
        }
        Ok(preferences)
    }

    pub(super) fn import(&mut self, member: PublicKey, mut local: Values) -> Result<(), String> {
        for key in Preference::ALL {
            if local.get(key) == self.defaults.get(key) {
                local.set(key, None)?;
            }
        }
        self.reported.insert(member, Report { overrides: local, ..Report::default() });
        Ok(())
    }

    pub(super) fn preview(&self, key: PublicKey) -> String {
        let profile = self.profile(key, self.reported.get(&key).copied().unwrap_or_default());
        let values = profile.effective();
        Preference::ALL
            .into_iter()
            .filter_map(|key| Some(format!("{} {} ({})", key.name(), values.get(key)?, profile.source(key))))
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub(super) fn forget(&mut self, key: PublicKey) {
        self.reported.remove(&key);
        self.assigned.remove(&key);
    }

    fn profile(&self, key: PublicKey, report: Report) -> Profile {
        let preset = self.assigned.get(&key).and_then(|name| Some((name.clone(), *self.presets.get(name)?)));
        Profile {
            group: self.defaults.over(Values::initial()),
            preset,
            overrides: report.overrides,
            confirmed: report.confirmed,
        }
    }

    pub(super) fn publish(
        &mut self,
        target: PublicKey,
        action: PreferenceAction,
        member: impl Fn(PublicKey) -> bool,
    ) -> Result<(), String> {
        match action {
            PreferenceAction::Group { key, value } => self.defaults.set(key, Some(&value)),
            PreferenceAction::Preset { name, key, value } => {
                if name.trim().is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
                    return Err("Choose a short preset name without control characters".into());
                }
                if value.is_none() && !self.presets.contains_key(&name) {
                    return Err("No preset by that name".into());
                }
                self.presets.entry(name).or_default().set(key, value.as_deref())
            }
            PreferenceAction::Follow { name: Some(name) } => {
                if !self.presets.contains_key(&name) {
                    return Err("No preset by that name".into());
                }
                self.assigned.insert(target, name);
                Ok(())
            }
            PreferenceAction::Follow { name: None } => {
                self.assigned.remove(&target);
                Ok(())
            }
            PreferenceAction::Remove { name } => {
                // Recovery keeps assignments for machines that might rejoin. Only current members
                // can block removal, and a later preset of the same name must start unassigned.
                if self.assigned.iter().any(|(key, used)| *used == name && member(*key)) {
                    return Err("Detach the machines using this preset first".into());
                }
                self.presets.remove(&name).ok_or("No preset by that name")?;
                self.assigned.retain(|_, used| *used != name);
                Ok(())
            }
            PreferenceAction::Show | PreferenceAction::Local { .. } => {
                Err("Only a machine can set its overrides".into())
            }
        }
    }
}

const NO_GROUP: &str = "Create or join a group first. Local preferences are in Settings > General.";

impl Roster {
    fn reported_preferences(&self, own: PublicKey, target: PublicKey) -> Report {
        let saved =
            self.authority.as_ref().and_then(|a| a.preferences.reported.get(&target)).copied().unwrap_or_default();
        self.local_preferences.filter(|local| own == target && local.revision > saved.revision).unwrap_or(saved)
    }

    pub(super) fn preference_profile(&self, own: PublicKey, target: PublicKey) -> Option<Profile> {
        let preferences = &self.authority.as_ref()?.preferences;
        Some(preferences.profile(target, self.reported_preferences(own, target)))
    }

    fn override_preference(&mut self, own: PublicKey, key: Preference, value: Option<String>) -> Result<(), String> {
        self.group_id().ok_or(NO_GROUP)?;
        let mut report = self.reported_preferences(own, own);
        report.overrides.set(key, value.as_deref())?;
        report.revision += 1;
        self.local_preferences = Some(report);
        Ok(())
    }

    pub(super) fn confirm_preferences(&mut self, own: PublicKey) {
        let Some(profile) = self.preference_profile(own, own) else {
            self.local_preferences = None;
            return;
        };
        let mut report = self.reported_preferences(own, own);
        let current = Some(profile.effective());
        if report.confirmed != current {
            report.confirmed = current;
            report.revision += 1;
        }
        self.local_preferences = Some(report);
        self.accept_preferences(own, own, report);
    }

    pub(super) fn accept_preferences(&mut self, own: PublicKey, from: PublicKey, report: Report) {
        if self.hub() != Some(own) || (own != from && !self.enabled(from)) {
            return;
        }
        let older = self.authority.as_ref().and_then(|a| a.preferences.reported.get(&from));
        if older.is_none_or(|held| held.revision < report.revision)
            && let Ok(authority) = self.authority_mut(own)
        {
            authority.preferences.reported.insert(from, report);
        }
    }
}

impl Machines {
    pub(super) fn local_preferences(&self) -> Result<Values, String> {
        if let Some(key) = files::read_key(&self.directory).map_err(said)?.map(|key| key.public())
            && let Some(profile) = self.roster()?.preference_profile(key, key)
        {
            return Ok(profile.effective());
        }
        // Deserialize only the three display flags. Pane contents and recent paths stay here.
        let state = self.directory.parent().expect("machines is inside userdata");
        let mut values = match std::fs::read(state.join("interface.json")) {
            Ok(bytes) => serde_json::from_slice::<Values>(&bytes).map_err(|_| "Cannot read interface preferences")?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Values::default(),
            Err(_) => return Err("Cannot read interface preferences".into()),
        };
        match std::fs::read_to_string(state.join("tool-calls")) {
            Ok(word) => values.set(Preference::ToolCalls, Some(word.trim()))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err("Cannot read the tool call preference".into()),
        }
        Ok(values.over(Values::initial()))
    }

    pub(super) async fn preferences(
        &self,
        machine: Option<String>,
        action: PreferenceAction,
    ) -> Result<MachinesAnswer, String> {
        let roster = self.roster()?;
        roster.hub().ok_or(NO_GROUP)?;
        let own = self.key()?.public();
        let target = match machine {
            Some(name) if matches!(action, PreferenceAction::Show | PreferenceAction::Follow { .. }) => {
                roster.member(&name).ok_or(NOT_A_MEMBER)?.0.key
            }
            Some(_) => return Err("Only viewing preferences and assigning presets take a machine name".into()),
            None => own,
        };
        match action {
            PreferenceAction::Show => {}
            PreferenceAction::Local { key, value } => {
                self.change(|roster| roster.override_preference(own, key, value))?;
            }
            action => {
                self.administer(Change::Preferences { target, action }).await?;
            }
        }
        let roster = self.roster()?;
        let profile = roster.preference_profile(own, target).ok_or(NO_GROUP)?;
        let presets = roster.authority.as_ref().ok_or(NO_GROUP)?.preferences.presets.clone();
        Ok(MachinesAnswer::Preferences { status: Box::new(PreferenceStatus { profile, presets }) })
    }
}
