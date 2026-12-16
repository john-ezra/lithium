use super::{Scan, present};
use lithium_protocol::configuration::SkillLocation;
use semver::Version;
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

const PROVIDER: &str = "antigravity";

#[derive(Default, Deserialize)]
#[serde(default)]
struct Manifest {
    entries: Vec<Entry>,
    inherits: Vec<Entry>,
    exclude: Vec<String>,
}

#[derive(Deserialize)]
struct Entry {
    path: PathBuf,
    #[serde(flatten)]
    filter: Filter,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Filter {
    include_only: Vec<String>,
    exclude: Vec<String>,
}

impl Filter {
    pub fn allows(&self, name: &str) -> bool {
        let matches = |s: &String| name == s || name.rsplit('/').next() == Some(s);
        (self.include_only.is_empty() || self.include_only.iter().any(matches)) && !self.exclude.iter().any(matches)
    }
}

impl Scan<'_> {
    pub(super) fn antigravity(&mut self, gemini: &Path) {
        let config = gemini.join("config");
        let manifest = config.join("skills.json");
        let mut filter = Filter::default();
        if !matches!(present(&manifest), Ok(false)) {
            match read(&manifest) {
                Ok(data) => {
                    if let Some(index) = &mut self.discovery {
                        index.hidden = data.exclude.clone();
                    }
                    filter.exclude = data.exclude.clone();
                    self.registered(&config, data, &[&filter]);
                }
                Err(error) => self.manifest_error(&manifest, error),
            }
        }
        self.collection(PROVIDER, &config.join("skills"), &[&filter]);
        self.collection(PROVIDER, &self.home.join(".agents/skills"), &[&filter]);
        self.collection(PROVIDER, &gemini.join("antigravity-cli/skills"), &[&filter]);
        self.collection(PROVIDER, &gemini.join("skills"), &[&filter]);
    }

    fn manifest_error(&mut self, path: &Path, error: io::Error) {
        if let Some(index) = &mut self.discovery {
            index.manifest_error = Some(format!("Cannot check {}. {error}", path.display()));
        }
        self.issue(PROVIDER, path, error);
    }

    fn registered(&mut self, base: &Path, manifest: Manifest, filters: &[&Filter]) {
        let resolve = |path: &Path| match path.strip_prefix("~") {
            Ok(rest) => self.home.join(rest),
            Err(_) => base.join(path),
        };
        for entry in manifest.inherits {
            let path = resolve(&entry.path);
            if filters.len() > 10 {
                self.issue(PROVIDER, &path, "Too many inherited manifests");
                continue;
            }
            match read(&path) {
                Ok(data) => {
                    let parent = path.parent().unwrap_or(base);
                    let base = if parent.ends_with(".agents") { parent.parent().unwrap_or(parent) } else { parent };
                    let mut narrowed = filters.to_vec();
                    narrowed.push(&entry.filter);
                    self.registered(base, data, &narrowed);
                }
                Err(error) => self.manifest_error(&path, error),
            }
        }
        for entry in manifest.entries {
            let path = resolve(&entry.path);
            let mut narrowed = filters.to_vec();
            narrowed.push(&entry.filter);
            if let Err(error) = self.registered_path(&path, &narrowed) {
                self.issue(PROVIDER, &path, error);
            }
        }
    }

    fn registered_path(&mut self, path: &Path, filters: &[&Filter]) -> io::Result<()> {
        let dir = if path.ends_with("SKILL.md") { path.parent().unwrap() } else { path };
        if let Some(index) = &mut self.discovery
            && !index.location(PROVIDER, dir)
        {
            return Ok(());
        }
        self.report.locations.push(SkillLocation { provider: PROVIDER.into(), path: self.path(path) });
        if present(&dir.join("SKILL.md"))? {
            let name = dir.file_name().unwrap_or_default().to_string_lossy();
            if filters.iter().all(|filter| filter.allows(&name)) {
                self.candidate(PROVIDER, dir, dir, 0)?;
            }
            return Ok(());
        }
        self.children(PROVIDER, dir, filters, 0)?;
        for name in filters.iter().flat_map(|f| &f.include_only) {
            if name.contains('/')
                && Path::new(name).components().all(|c| matches!(c, Component::Normal(_)))
                && filters.iter().all(|f| f.allows(name))
            {
                let path = dir.join(name);
                if let Err(e) = self.candidate(PROVIDER, &path, &path, 0) {
                    self.issue(PROVIDER, &path, e);
                }
            }
        }
        Ok(())
    }
}

fn read(path: &Path) -> io::Result<Manifest> {
    if !path.metadata()?.is_file() {
        return Err(io::Error::other("Expected a skills manifest"));
    }
    let file = File::options().read(true).custom_flags(libc::O_NONBLOCK).open(path)?;
    if !file.metadata()?.is_file() || file.metadata()?.len() > 1024 * 1024 {
        return Err(io::Error::other("Expected a skills manifest of at most 1 MiB"));
    }
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|_| io::Error::other("Cannot read the skills manifest"))
}

pub(super) fn version(path: &Path) -> io::Result<Option<PathBuf>> {
    let stable = path.join("stable");
    if present(&stable.join("SKILL.md"))? {
        return Ok(Some(stable));
    }
    let mut highest = None;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Ok(version) = Version::parse(name.strip_prefix('v').unwrap_or(name))
            && highest.as_ref().is_none_or(|(current, _)| version > *current)
            && present(&entry.path().join("SKILL.md"))?
        {
            highest = Some((version, entry.path()));
        }
    }
    Ok(highest.map(|(_, path)| path))
}
