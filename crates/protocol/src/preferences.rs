//! Only these four display choices travel with the group. A sparse layer inherits every omitted choice.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolCalls {
    #[default]
    ShowAll,
    HideSuccessful,
    HideAll,
    Zen,
}

impl ToolCalls {
    pub const ALL: [Self; 4] = [Self::ShowAll, Self::HideSuccessful, Self::HideAll, Self::Zen];

    pub fn word(self) -> &'static str {
        match self {
            Self::ShowAll => "show-all",
            Self::HideSuccessful => "hide-successful",
            Self::HideAll => "hide-all",
            Self::Zen => "zen",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Preference {
    ToolCalls,
    LoadedSkills,
    ThreadWidth,
    Projects,
}

impl Preference {
    pub const ALL: [Self; 4] = [Self::ToolCalls, Self::LoadedSkills, Self::ThreadWidth, Self::Projects];

    pub fn name(self) -> &'static str {
        match self {
            Self::ToolCalls => "tool-calls",
            Self::LoadedSkills => "loaded-skills",
            Self::ThreadWidth => "thread-width",
            Self::Projects => "projects",
        }
    }
}

impl FromStr for Preference {
    type Err = String;

    fn from_str(word: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|key| key.name() == word)
            .ok_or_else(|| format!("Choose one of {}", Self::ALL.map(Self::name).join(", ")))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Values {
    pub tool_calls: Option<ToolCalls>,
    pub loaded_skills: Option<bool>,
    pub readable_line_length: Option<bool>,
    pub every_project: Option<bool>,
}

impl Values {
    pub fn initial() -> Self {
        Self {
            tool_calls: Some(ToolCalls::ShowAll),
            loaded_skills: Some(true),
            readable_line_length: Some(true),
            every_project: Some(false),
        }
    }

    pub fn over(self, lower: Self) -> Self {
        Self {
            tool_calls: self.tool_calls.or(lower.tool_calls),
            loaded_skills: self.loaded_skills.or(lower.loaded_skills),
            readable_line_length: self.readable_line_length.or(lower.readable_line_length),
            every_project: self.every_project.or(lower.every_project),
        }
    }

    pub fn get(&self, key: Preference) -> Option<&'static str> {
        match key {
            Preference::ToolCalls => self.tool_calls.map(ToolCalls::word),
            Preference::LoadedSkills => self.loaded_skills.map(|show| if show { "show" } else { "hide" }),
            Preference::ThreadWidth => self.readable_line_length.map(|narrow| if narrow { "readable" } else { "full" }),
            Preference::Projects => self.every_project.map(|every| if every { "all" } else { "active" }),
        }
    }

    pub fn set(&mut self, key: Preference, value: Option<&str>) -> Result<(), String> {
        let boolean = |yes: &str, no: &str| match value {
            None => Ok(None),
            Some(word) if word == yes => Ok(Some(true)),
            Some(word) if word == no => Ok(Some(false)),
            _ => Err(format!("{} takes {yes} or {no}", key.name())),
        };
        match key {
            Preference::ToolCalls => {
                self.tool_calls = value
                    .map(|word| {
                        ToolCalls::ALL.into_iter().find(|v| v.word() == word).ok_or_else(|| {
                            format!("tool-calls takes one of {}", ToolCalls::ALL.map(ToolCalls::word).join(", "))
                        })
                    })
                    .transpose()?;
            }
            Preference::LoadedSkills => self.loaded_skills = boolean("show", "hide")?,
            Preference::ThreadWidth => self.readable_line_length = boolean("readable", "full")?,
            Preference::Projects => self.every_project = boolean("all", "active")?,
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreferenceAction {
    Show,
    Local { key: Preference, value: Option<String> },
    Group { key: Preference, value: String },
    Preset { name: String, key: Preference, value: Option<String> },
    Follow { name: Option<String> },
    Remove { name: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub group: Values,
    pub preset: Option<(String, Values)>,
    pub overrides: Values,
    /// Last effective values confirmed by this member. They may predate a group or preset change.
    pub confirmed: Option<Values>,
}

impl Profile {
    pub fn source(&self, key: Preference) -> String {
        if self.overrides.get(key).is_some() {
            return "Machine override".into();
        }
        if let Some((name, preset)) = &self.preset
            && preset.get(key).is_some()
        {
            return format!("Preset {name}");
        }
        "Group".into()
    }

    pub fn effective(&self) -> Values {
        let preset = self.preset.as_ref().map(|(_, values)| *values).unwrap_or_default();
        self.overrides.over(preset.over(self.group))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreferenceStatus {
    pub profile: Profile,
    pub presets: BTreeMap<String, Values>,
}
