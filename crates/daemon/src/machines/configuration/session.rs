use super::{Configuration, instructions::Profiles, source};
use lithium_protocol::{CommandList, Skill};
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

#[derive(Default)]
pub(crate) struct Library {
    pub(crate) guidance: String,
    skills: Vec<Skill>,
}

impl Library {
    pub(crate) fn offer(self, mut list: CommandList) -> CommandList {
        if self.skills.is_empty() {
            return list;
        }
        match &mut list {
            CommandList::Listed { skills, .. } => {
                for skill in self.skills {
                    if !skills.iter().any(|native| native.name.eq_ignore_ascii_case(&skill.name)) {
                        skills.push(skill);
                    }
                }
                list
            }
            CommandList::Unavailable { .. } => CommandList::Listed { commands: vec![], skills: self.skills },
        }
    }
}

impl Configuration {
    pub(crate) fn library(&self, provider: &str) -> io::Result<Library> {
        let _guard = super::lock(&self.writing);
        let settings = self.read()?;
        let Some(excluded) = settings.providers.get(provider).filter(|_| settings.enabled.contains(provider)) else {
            return Ok(Library::default());
        };
        let Some(path) = &settings.source else { return Ok(Library::default()) };
        if !settings.unchanged().unwrap_or(false) {
            return Err(io::Error::other("The offline copy has changed. Resolve the conflict before using it."));
        }
        let published = self.published(&settings)?;
        let folder = source::inspect(path, self.home.path())?;
        let mut guidance = String::new();
        if let Some(name) = &settings.instructions {
            if !folder.documents.contains(name) {
                return Err(io::Error::other(format!("Could not find {name} in Agent configuration")));
            }
            let file = path.join(name);
            if !Profiles::local().discovers(provider, &file) {
                let text = read(&file, 128 * 1024)?;
                guidance = format!(
                    "User instructions from {}. Resolve relative references from {}.\n\n{text}\n",
                    published.join(name).display(),
                    published.display()
                );
            }
        }
        let mut skills = Vec::new();
        for name in &folder.skills {
            if excluded.contains(name) {
                continue;
            }
            let file = path.join("skills").join(name).join("SKILL.md");
            let skill = Skill { name: format!("lithium:{name}"), description: description(&file) };
            if skills.is_empty() {
                guidance.push_str("\nSkills available in this Lithium session. When the user names a skill with $lithium:name or the task matches its description, read its SKILL.md before acting. Use its directory for relative paths. Respect existing permissions.\n");
            }
            guidance.push_str(&format!(
                "\n- ${} ({}) {}",
                skill.name,
                published.join("skills").join(name).join("SKILL.md").display(),
                skill.description.as_deref().unwrap_or("")
            ));
            skills.push(skill);
        }
        Ok(Library { guidance, skills })
    }
}

fn read(path: &Path, limit: u64) -> io::Result<String> {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(io::Error::other(format!("{} must be a regular file of at most {limit} bytes", path.display())));
    }
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    Ok(text)
}

fn description(file: &Path) -> Option<String> {
    use std::io::{BufRead, BufReader};
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(file).ok()?;
    let mut lines = BufReader::new(file.take(16384)).lines();
    if lines.next()?.ok()?.trim() != "---" {
        return None;
    }
    let mut description = String::new();
    let mut in_description = false;
    for line in lines {
        let line = line.ok()?;
        if line.trim_end() == "---" {
            let text = description.trim().trim_matches(['\'', '"']);
            return (!text.is_empty()).then(|| text.chars().take(512).collect());
        }
        if let Some(value) = line.strip_prefix("description:") {
            in_description = true;
            description.push_str(value.trim().trim_matches(['|', '>', '-']));
        } else if in_description {
            if !line.starts_with(char::is_whitespace) {
                in_description = false;
                continue;
            }
            description.push(' ');
            description.push_str(line.trim());
        }
    }
    None
}
