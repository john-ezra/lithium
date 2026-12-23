mod antigravity;
mod discovery;
mod package;
pub(super) use discovery::{Discovery, Profiles, header};

use lithium_protocol::configuration::{PersonalSkill, PersonalSkills, SkillFolder, SkillLocation, SkillVersion};
pub(super) use package::{LibraryFiles, Package};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(super) async fn preview() -> Result<PersonalSkills, String> {
    tokio::task::spawn_blocking(|| Profiles::current().map(|profiles| profiles.inventory()).map_err(|e| e.to_string()))
        .await
        .map_err(|_| "Skill inspection interrupted")?
}

impl Profiles {
    pub fn inventory(&self) -> PersonalSkills {
        inspect(&self.home, &self.codex, &self.claude)
    }

    pub fn path(&self, shown: &str) -> io::Result<PathBuf> {
        let path = Path::new(shown);
        if let Ok(rest) = path.strip_prefix("~") {
            return Ok(self.home.join(rest));
        }
        if path.is_absolute() {
            return Ok(path.to_owned());
        }
        Err(io::Error::other("Use printable UTF-8 paths for import."))
    }
}

fn inspect(home: &Path, codex: &Path, claude: &Path) -> PersonalSkills {
    scan(home, codex, claude, None).finish()
}

fn reserved(home: &Path, codex: &Path, claude: &Path) -> Vec<PathBuf> {
    let gemini = home.join(".gemini");
    [
        codex.join("skills/.system"),
        codex.join("plugins"),
        home.join(".agents/plugins"),
        claude.join("skills/synced"),
        claude.join("plugins"),
        gemini.join("config/plugins"),
        gemini.join("antigravity-cli/plugins"),
        gemini.join("antigravity-acp/builtin"),
    ]
    .into_iter()
    .map(|path| path.canonicalize().unwrap_or(path))
    .collect()
}

impl Profiles {
    pub fn reserved(&self, path: &Path) -> bool {
        reserved(&self.home, &self.codex, &self.claude).iter().any(|root| path.starts_with(root))
    }
}

pub(super) fn provider_synced(name: &str) -> bool {
    name.eq_ignore_ascii_case("synced")
        || name.split(':').next().is_some_and(|prefix| prefix.eq_ignore_ascii_case("anthropic-skills"))
}

pub(super) fn plugin(root: &Path) -> io::Result<bool> {
    Ok(present(&root.join(".claude-plugin"))? || present(&root.join(".codex-plugin"))?)
}

fn scan<'a>(home: &'a Path, codex: &Path, claude: &Path, discovery: Option<Discovery>) -> Scan<'a> {
    let gemini = home.join(".gemini");
    let mut scan = Scan {
        home,
        discovery,
        profiles: [codex.join("skills"), claude.join("skills")],
        excluded: reserved(home, codex, claude),
        folders: BTreeMap::new(),
        report: PersonalSkills::default(),
    };
    scan.collection("codex", &codex.join("skills"), &[]);
    scan.collection("codex", &home.join(".agents/skills"), &[]);
    scan.collection("claude", &claude.join("skills"), &[]);
    scan.antigravity(&gemini);
    scan
}

struct Scan<'a> {
    home: &'a Path,
    discovery: Option<Discovery>,
    profiles: [PathBuf; 2],
    excluded: Vec<PathBuf>,
    folders: BTreeMap<(u64, u64), (SkillFolder, Package, String)>,
    report: PersonalSkills,
}

fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    if path.to_str().is_none() || text.contains(char::is_control) {
        return format!("{path:?}");
    }
    text.into_owned()
}

impl Scan<'_> {
    fn path(&self, path: &Path) -> String {
        match path.strip_prefix(self.home) {
            Ok(rest) => shown(&Path::new("~").join(rest)),
            Err(_) => shown(path),
        }
    }

    fn issue(&mut self, provider: &str, path: &Path, problem: impl std::fmt::Display) {
        self.report.issues.push(format!("{provider} · {} · {problem}", self.path(path)));
    }

    fn collection(&mut self, provider: &str, root: &Path, filters: &[&antigravity::Filter]) {
        if let Some(index) = &mut self.discovery
            && !index.location(provider, root)
        {
            return;
        }
        self.report.locations.push(SkillLocation { provider: provider.into(), path: self.path(root) });
        if root.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return;
        }
        if let Err(e) = self.children(provider, root, filters, 0) {
            self.issue(provider, root, e);
        }
    }

    fn children(
        &mut self,
        provider: &str,
        root: &Path,
        filters: &[&antigravity::Filter],
        depth: usize,
    ) -> io::Result<()> {
        let mut children = false;
        for entry in fs::read_dir(root)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    self.issue(provider, root, e);
                    continue;
                }
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || !filters.iter().all(|filter| filter.allows(&name)) {
                continue;
            }
            if provider == "claude" && provider_synced(&name) {
                continue;
            }
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
            children = true;
            if let Err(error) = self.candidate(provider, &path, &path, depth) {
                self.issue(provider, &path, error);
            }
        }
        if depth > 0 && !children {
            return Err(io::Error::other("Missing SKILL.md"));
        }
        Ok(())
    }

    fn protected(&self, root: &Path) -> bool {
        if self.excluded.iter().any(|dir| root.starts_with(dir)) {
            return true;
        }
        root.ancestors().any(|dir| {
            (dir.ends_with(".agents/skills")
                || dir.ends_with(".claude/skills")
                || dir.ends_with(".codex/skills")
                || dir.ends_with(".gemini/skills")
                || dir.ends_with(".agent/skills"))
                && dir.parent().and_then(Path::parent) != Some(self.home)
                && !self.profiles.iter().any(|profile| profile == dir)
        })
    }

    fn candidate(&mut self, provider: &str, path: &Path, named: &Path, depth: usize) -> io::Result<()> {
        let meta = path.symlink_metadata()?;
        if meta.is_file() {
            return Err(io::Error::other("Expected a skill folder"));
        }
        let root = path.canonicalize()?;
        // The link itself can belong to a plugin or project even when the target is personal.
        if self.protected(&root) || (meta.is_symlink() && self.protected(&path.parent().unwrap().canonicalize()?)) {
            return Ok(());
        }
        let directory = File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(&root)?;
        let meta_dir = directory.metadata()?;
        let key = (meta_dir.dev(), meta_dir.ino());
        let usage = SkillLocation { provider: provider.into(), path: self.path(path) };
        if let Some((folder, _, _)) = self.folders.get_mut(&key) {
            if !folder.uses.contains(&usage) {
                folder.uses.push(usage);
            }
            return Ok(());
        }
        // A plugin installed directly under Claude's personal skills is still a plugin.
        if plugin(&root)? {
            return Ok(());
        }
        if !present(&root.join("SKILL.md"))? {
            if provider == "codex" && !meta.is_symlink() && depth < 6 {
                return self.children(provider, path, &[], depth + 1);
            }
            if provider == "antigravity"
                && depth == 0
                && let Some(version) = antigravity::version(path)?
            {
                return self.candidate(provider, &version, path, depth + 1);
            }
            return Err(io::Error::other("Missing SKILL.md"));
        }
        if let Some(index) = &mut self.discovery {
            return index.register(&root, path, named);
        }
        let package = Package::inspect(&directory, &root);
        let name = package.name.clone().unwrap_or_else(|| shown(Path::new(named.file_name().unwrap_or_default())));
        let folder = SkillFolder { directory: self.path(&root), uses: vec![usage] };
        self.folders.insert(key, (folder, package, name));
        Ok(())
    }

    fn finish(mut self) -> PersonalSkills {
        let mut groups = BTreeMap::<String, Vec<_>>::new();
        for (mut folder, package, name) in self.folders.into_values() {
            folder.uses.sort();
            groups.entry(name).or_default().push((folder, package));
        }
        for (name, mut folders) in groups {
            folders.sort_by(|a, b| a.0.directory.cmp(&b.0.directory));
            let mut packages = Vec::<Package>::new();
            let mut versions = Vec::<SkillVersion>::new();
            for (folder, package) in folders {
                if let Some(i) = packages.iter().position(|other| other.identical(&package)) {
                    versions[i].folders.push(folder);
                } else {
                    versions.push(SkillVersion { folders: vec![folder], problems: package.problems.clone() });
                    packages.push(package);
                }
            }
            let differences = Package::differences(&packages);
            let mut digest = Sha256::new();
            for package in &packages {
                digest.update(package.revision());
            }
            digest.update(lithium_protocol::encode(&versions));
            let revision = lithium_protocol::ContentHash(digest.finalize().into()).to_string();
            self.report.skills.push(PersonalSkill { name, revision, versions, differences });
        }
        self.report.issues.sort();
        self.report
    }
}

fn present(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests;
