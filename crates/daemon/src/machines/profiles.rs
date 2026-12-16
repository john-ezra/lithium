use std::env;
use std::io;
use std::path::PathBuf;

pub(super) struct Profiles {
    pub home: PathBuf,
    pub codex: PathBuf,
    pub claude: PathBuf,
}

impl Profiles {
    fn at(home: PathBuf) -> Self {
        let profile = |key, name| env::var_os(key).map(PathBuf::from).unwrap_or_else(|| home.join(name));
        Self { codex: profile("CODEX_HOME", ".codex"), claude: profile("CLAUDE_CONFIG_DIR", ".claude"), home }
    }

    // Instruction paths can be checked independently. A relative override blocks only its own harness.
    pub fn for_instructions() -> Self {
        Self::at(env::var_os("HOME").map(PathBuf::from).unwrap_or_default())
    }

    // Skill discovery compares shared search paths, so it needs every profile.
    pub fn for_skills() -> io::Result<Self> {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| io::Error::other("HOME is not set"))?
            .canonicalize()?;
        let profiles = Self::at(home);
        for (path, key) in [(&profiles.codex, "CODEX_HOME"), (&profiles.claude, "CLAUDE_CONFIG_DIR")] {
            if !path.is_absolute() {
                return Err(io::Error::other(format!("Use an absolute path for {key}.")));
            }
        }
        Ok(profiles)
    }
}
