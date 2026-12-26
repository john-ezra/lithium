use super::{package::declared_name, scan};
use lithium_protocol::configuration::Harness;
use std::env;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(in crate::machines) struct Profiles {
    pub home: PathBuf,
    pub codex: PathBuf,
    pub claude: PathBuf,
}

impl Profiles {
    pub fn current() -> io::Result<Self> {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| io::Error::other("HOME is not set"))?
            .canonicalize()?;
        let profile = |key: &str, default: &str| {
            let path = env::var_os(key).map(PathBuf::from).unwrap_or_else(|| home.join(default));
            if !path.is_absolute() {
                return Err(io::Error::other(format!("Use an absolute path for {key}.")));
            }
            Ok(path)
        };
        Ok(Self { codex: profile("CODEX_HOME", ".codex")?, claude: profile("CLAUDE_CONFIG_DIR", ".claude")?, home })
    }

    pub fn skill_directory(&self, harness: Harness) -> PathBuf {
        match harness {
            Harness::Codex => self.codex.join("skills"),
            Harness::Claude => self.claude.join("skills"),
            Harness::Antigravity => self.home.join(".gemini/config/skills"),
        }
    }

    pub fn discover(&self, harness: Harness) -> Discovery {
        let index = Discovery {
            harness,
            destination: self.skill_directory(harness),
            other_roots: Vec::new(),
            entries: Vec::new(),
            hidden: Vec::new(),
            manifest_error: None,
        };
        scan(&self.home, &self.codex, &self.claude, Some(index)).discovery.unwrap()
    }
}

// Registration needs search paths and native names, never the supporting files used by import comparison.
pub(in crate::machines) struct Discovery {
    pub harness: Harness,
    pub destination: PathBuf,
    pub other_roots: Vec<PathBuf>,
    pub entries: Vec<Entry>,
    pub hidden: Vec<String>,
    pub manifest_error: Option<String>,
}

pub(in crate::machines) struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub root: PathBuf,
}

impl Discovery {
    pub(super) fn location(&mut self, provider: &str, path: &Path) -> bool {
        if self.harness.id() == provider {
            true
        } else {
            self.other_roots.push(path.to_owned());
            false
        }
    }

    pub(super) fn register(&mut self, root: &Path, path: &Path, named: &Path) -> io::Result<()> {
        let (declared, _) = header(root)?;
        let name = declared.unwrap_or_else(|| named.file_name().unwrap_or_default().to_string_lossy().into_owned());
        self.entries.push(Entry { name, root: root.to_owned(), path: path.to_owned() });
        Ok(())
    }
}

pub(in crate::machines) fn header(root: &Path) -> io::Result<(Option<String>, bool)> {
    let file =
        File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(root.join("SKILL.md"))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Expected a regular SKILL.md"));
    }
    let mut bytes = Vec::new();
    file.take(16 * 1024).read_to_end(&mut bytes)?;
    let mut lines = bytes.split(|&byte| byte == b'\n');
    let mut described = false;
    if lines.next().is_some_and(|l| l.trim_ascii() == b"---") {
        for line in lines {
            if line.trim_ascii_end() == b"---" {
                return Ok((declared_name(&bytes), described));
            }
            if let Some(value) = line.strip_prefix(b"description:") {
                described = !matches!(value.trim_ascii(), b"" | b"''" | b"\"\"");
            }
        }
    }
    Ok((None, false))
}
