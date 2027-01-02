//! Folders and IDs stay where the files are. Once the group has registered a folder, the shared
//! settings overlay its local record. Detaching from the group restores that record unchanged.

use crate::child::watched::Stopping;
use crate::git::Git;
use crate::git::checkout::Remote;
use crate::machines::Standing;
use crate::store::{Worktree, replace};
use crate::thread::{ListChange, ListSender};
use lithium_protocol::request::{ProjectChange, ProjectCheckout};
use lithium_protocol::{Defaults, Project, ProjectAction, ProjectFolder, ProjectId, ProjectRepository, SendId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

/// A daemon refuses a file of another version, which it would misread.
const VERSION: u32 = 1;

/// Nothing says when a folder is renamed, so each is looked for this often.
const LOOKED_FOR_EVERY: Duration = Duration::from_secs(3);

pub(crate) struct Projects {
    path: PathBuf,
    held: Mutex<ProjectsFile>,
    // Registration installs the shared settings through apply(), which takes held itself.
    registration: Mutex<()>,
    list: ListSender,
    /// Only a machine that runs threads hosts projects and starts new conversations.
    standing: watch::Receiver<Standing>,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct ProjectsFile {
    version: u32,
    /// The id the next project takes, above every project's there has been, so that a client holding a removed one's
    /// id never acts on another by it.
    next: u64,
    /// In increasing order of id.
    projects: Vec<Project>,
    /// Already persisted in the roster. Only the entries for this machine are needed here.
    #[serde(skip)]
    shared: BTreeMap<ProjectId, SharedProject>,
    /// Those whose folder was not there when last looked for. Never kept, since a folder can come back while no
    /// daemon runs.
    #[serde(skip)]
    missing: BTreeSet<ProjectId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProjectSettings {
    title: String,
    defaults: Defaults,
    actions: Vec<ProjectAction>,
}

impl ProjectSettings {
    pub(crate) fn from_project(project: &Project) -> Self {
        Self { title: project.title.clone(), defaults: project.defaults.clone(), actions: project.actions.clone() }
    }

    pub(crate) fn apply_to(&self, project: &mut Project) {
        project.title.clone_from(&self.title);
        project.defaults.clone_from(&self.defaults);
        project.actions.clone_from(&self.actions);
    }

    pub(crate) fn edit(&mut self, change: ProjectChange) -> Result<(), String> {
        match change {
            ProjectChange::Rename(title) => {
                if title.trim().is_empty() {
                    return Err("a project's name cannot be empty".to_owned());
                }
                self.title = title.trim().to_owned();
            }
            ProjectChange::Defaults(defaults) => self.defaults = defaults,
            ProjectChange::Actions(actions) => {
                kept_as_actions(&actions)?;
                self.actions = actions;
            }
            ProjectChange::Prefer => {}
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SharedProject {
    pub(crate) identity: Option<SendId>,
    pub(crate) settings: ProjectSettings,
    pub(crate) preferred: bool,
}

/// A project in a checkout of its repository.
pub(crate) struct Cloned {
    pub(crate) at: ProjectFolder,
    /// The repository's top.
    pub(crate) top: String,
    /// Cloned just now.
    pub(crate) new: bool,
    listed: u64,
}

impl ProjectsFile {
    pub(crate) fn read(path: &Path) -> io::Result<Self> {
        match std::fs::read(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(ProjectsFile { version: VERSION, next: 1, ..ProjectsFile::default() })
            }
            Err(error) => Err(error),
            Ok(bytes) => {
                let unreadable = |why: String| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("projects.json cannot be read: {why}"))
                };
                let held: ProjectsFile =
                    serde_json::from_slice(&bytes).map_err(|error| unreadable(error.to_string()))?;
                if held.version != VERSION {
                    let why =
                        format!("it is of version {}, and this lithiumd reads only version {VERSION}", held.version);
                    return Err(unreadable(why));
                }
                Ok(held)
            }
        }
    }
}

impl Projects {
    /// A file that is there but cannot be read is left as it is, since writing over it would lose every project it
    /// holds.
    pub(crate) fn open(path: PathBuf, list: ListSender, standing: watch::Receiver<Standing>) -> io::Result<Self> {
        let mut held = ProjectsFile::read(&path)?;
        // So that the first listing already says which folders are gone.
        held.missing = held.projects.iter().filter(|kept| !is_there(&kept.folder)).map(|kept| kept.id).collect();
        let projects = Self { path, held: Mutex::new(held), registration: Mutex::new(()), list, standing };
        {
            let mut held = projects.lock();
            if held.projects.iter().any(|project| project.identity.is_none()) {
                for project in &mut held.projects {
                    if project.identity.is_none() {
                        project.identity = Some(SendId::new()?);
                    }
                }
                projects.write(&held)?;
            }
        }
        Ok(projects)
    }

    fn cannot_host(&self) -> bool {
        !self.standing.borrow().access.runs_threads()
    }

    fn listed_as(&self, held: &ProjectsFile, kept: &Project) -> Project {
        let Some(shared) = held.shared.get(&kept.id) else { return self.local_project(held, kept) };
        let mut project = kept.clone();
        shared.settings.apply_to(&mut project);
        project.identity = shared.identity.or(project.identity);
        project.linked |= shared.identity.is_some();
        project.checkout = !shared.preferred || self.cannot_host();
        project.missing = held.missing.contains(&kept.id);
        project
    }

    fn local_project(&self, held: &ProjectsFile, kept: &Project) -> Project {
        let mut project = kept.clone();
        if self.cannot_host() || kept.checkout {
            project.title = title_of(&kept.folder);
            project.defaults = Defaults::default();
            project.actions.clear();
            project.checkout = true;
        }
        project.missing = held.missing.contains(&kept.id);
        project
    }

    /// The owner reports only its own fields, never a copy of last week's group settings.
    pub(crate) fn local_listing(&self) -> Vec<Project> {
        let held = self.lock();
        held.projects.iter().map(|kept| self.local_project(&held, kept)).collect()
    }

    /// Git lookups or a hub handover can leave a listing behind the local edits. Only register
    /// folders from that listing, and keep local edits out until their shared settings are installed.
    pub(crate) fn for_registration(&self, listing: &[Project]) -> (MutexGuard<'_, ()>, Vec<Project>) {
        let registering = self.registration.lock().expect("project registration is consistent");
        let held = self.lock();
        let projects = listing
            .iter()
            .filter_map(|listed| {
                let at = held.projects.binary_search_by_key(&listed.id, |p| p.id).ok()?;
                Some(self.local_project(&held, &held.projects[at]))
            })
            .collect();
        (registering, projects)
    }

    pub(crate) fn apply(&self, shared: BTreeMap<ProjectId, SharedProject>) {
        let mut held = self.lock();
        // Keep the association even with no hub, after leaving the group or after a Git remote changes.
        let mut changed = false;
        for project in &mut held.projects {
            if let Some(identity) = shared.get(&project.id).and_then(|record| record.identity)
                && (project.identity != Some(identity) || !project.linked)
            {
                project.identity = Some(identity);
                project.linked = true;
                changed = true;
            }
        }
        if changed && let Err(error) = self.write(&held) {
            eprintln!("lithiumd: could not save project identities: {error}");
        }
        let previous = std::mem::replace(&mut held.shared, shared);
        for project in &held.projects {
            if previous.get(&project.id) != held.shared.get(&project.id) {
                self.list.send(ListChange::Project(self.listed_as(&held, project)));
            }
        }
    }

    /// Each folder listed anew, when the machine gains or loses the ability to host projects.
    pub(crate) fn relist(&self) {
        let held = self.lock();
        for kept in &held.projects {
            self.list.send(ListChange::Project(self.listed_as(&held, kept)));
        }
    }

    /// `then` is called while no project can change, so that each change is either in the projects returned or told
    /// after them.
    pub(crate) fn listed<T>(&self, then: impl FnOnce() -> T) -> (Vec<Project>, T) {
        let held = self.lock();
        let projects = held.projects.iter().map(|kept| self.listed_as(&held, kept)).collect();
        (projects, then())
    }

    pub(crate) fn knows_folder(&self, folder: &Path) -> bool {
        self.lock().projects.iter().any(|project| Path::new(&project.folder) == folder)
    }

    pub(crate) fn get(&self, id: ProjectId) -> Option<Project> {
        let held = self.lock();
        held.projects.iter().find(|project| project.id == id).map(|kept| self.listed_as(&held, kept))
    }

    /// Each of `folders` must be absolute, with its links resolved. The file keeps a new project before it is told of,
    /// and where it cannot, none is made. With the list's number that holds them all.
    pub(crate) fn of_folders<'a>(&self, folders: impl IntoIterator<Item = &'a str>) -> io::Result<(Vec<Project>, u64)> {
        self.titled(folders.into_iter().map(|folder| (folder, title_of(folder))), None)
    }

    pub(crate) fn of_folder_titled(&self, folder: &str, title: &str) -> io::Result<(Project, u64)> {
        self.titled([(folder, title.to_owned())], None).map(|(mut found, listed)| (found.remove(0), listed))
    }

    fn titled<'a>(
        &self,
        folders: impl IntoIterator<Item = (&'a str, String)>,
        identity: Option<SendId>,
    ) -> io::Result<(Vec<Project>, u64)> {
        let mut held = self.lock();
        let (mut found, mut made) = (Vec::new(), Vec::new());
        let mut next = held.next;
        for (folder, title) in folders {
            let had = held.projects.iter().chain(&made).find(|project| project.folder == folder).cloned();
            let project = if let Some(project) = had {
                let known = self.listed_as(&held, &project);
                if identity.is_some() && identity != known.identity {
                    return Err(io::Error::other("This folder already belongs to another project."));
                }
                project
            } else {
                let (folder, added) = (folder.to_owned(), Some(now()));
                let project = Project {
                    id: ProjectId(next),
                    identity: Some(match identity {
                        Some(held) => held,
                        None => SendId::new()?,
                    }),
                    linked: identity.is_some(),
                    title,
                    folder,
                    added,
                    active: None,
                    defaults: Defaults::default(),
                    actions: Vec::new(),
                    checkout: false,
                    missing: false,
                };
                next += 1;
                made.push(project.clone());
                project
            };
            found.push(self.listed_as(&held, &project));
        }
        if made.is_empty() {
            return Ok((found, self.list.count()));
        }
        let before = (held.next, held.projects.len());
        held.next = next;
        held.projects.extend(made.iter().cloned());
        if let Err(error) = self.write(&held) {
            held.next = before.0;
            held.projects.truncate(before.1);
            return Err(error);
        }
        let listed =
            made.iter().map(|project| self.list.send(ListChange::Project(self.listed_as(&held, project)))).max();
        Ok((found, listed.expect("a project was made")))
    }

    /// Made, with those above it, where it is not there. `~` names the home directory.
    pub(crate) async fn add(self: &Arc<Self>, folder: String) -> Result<(ProjectId, u64), String> {
        self.off("adding the project", move |projects| {
            projects.standing.borrow().require_agents()?;
            let folder = made_folder(&folder)?;
            projects.register(&folder)
        })
        .await
    }

    fn register(&self, folder: &str) -> Result<(ProjectId, u64), String> {
        self.of_folders([folder])
            .map(|(found, listed)| (found[0].id, listed))
            .map_err(|error| format!("the daemon cannot keep the project: {error}"))
    }

    /// The caller has resolved the path, which must name an existing folder.
    pub(crate) fn register_linked(&self, folder: &str, identity: SendId) -> Result<(ProjectId, u64), String> {
        self.standing.borrow().require_agents()?;
        self.titled([(folder, title_of(folder))], Some(identity))
            .map(|(found, listed)| (found[0].id, listed))
            .map_err(|error| format!("The daemon cannot register the folder: {error}"))
    }

    pub(crate) async fn link_existing(
        self: &Arc<Self>,
        folder: String,
        identity: Option<SendId>,
    ) -> Result<Cloned, String> {
        let identity = identity.ok_or("Update Lithium on the source machine before linking an existing folder.")?;
        self.off("linking the folder", move |projects| {
            let folder = resolve_folder(&typed_folder(&folder)?)?;
            let (project, listed) = projects.register_linked(&folder, identity)?;
            Ok(Cloned { at: ProjectFolder { project, folder: folder.clone() }, top: folder, new: false, listed })
        })
        .await
    }

    pub(crate) async fn checkout(
        self: &Arc<Self>,
        git: &Git,
        asked: ProjectCheckout,
    ) -> Result<(Vec<ProjectFolder>, u64), String> {
        self.standing.borrow().require_agents()?;
        let Some(folder) = asked.folder else {
            if let Some(identity) = asked.identity {
                let (all, listed) = self.listed(|| self.list.count());
                let matches = all
                    .into_iter()
                    .filter(|p| p.identity == Some(identity))
                    .map(|project| ProjectFolder { project: project.id, folder: project.folder })
                    .collect();
                return Ok((matches, listed));
            }
            let remote = given_remote(&asked.remote)?;
            let matches = self.repositories(git).await.into_iter().filter_map(|entry| {
                if entry.repository.as_ref() != Some(&remote.repository) {
                    return None;
                }
                let folder = self.get(entry.project)?.folder;
                Some(ProjectFolder { project: entry.project, folder })
            });
            return Ok((matches.collect(), self.list.count()));
        };
        let cloned = if asked.register {
            self.link_existing(folder, asked.identity).await?
        } else {
            self.clone_from(git, &asked.remote, None, (folder, asked.identity), &Stopping::never(), &|_| {}).await?
        };
        Ok((vec![cloned.at], cloned.listed))
    }

    /// Makes the project of `within` the repository, or of its top: in a checkout of it at `folder`, cloned there where
    /// the folder is empty or not there yet.
    pub(crate) async fn clone_from(
        self: &Arc<Self>,
        git: &Git,
        remote: &str,
        within: Option<&str>,
        (folder, identity): (String, Option<SendId>),
        stop: &Stopping,
        say: &(dyn Fn(String) + Sync),
    ) -> Result<Cloned, String> {
        self.standing.borrow().require_agents()?;
        let remote = given_remote(remote)?;
        let top = self.off("opening the folder", move |_| made_folder(&folder)).await?;
        let new = git.checkout(&top, &remote, stop, say).await?;
        let within = within.map(str::to_owned);
        self.off("registering the checkout", move |projects| {
            projects.standing.borrow().require_agents()?;
            let folder = match within {
                None => top.clone(),
                Some(within) => resolve_folder(&format!("{top}/{within}"))
                    .ok()
                    .filter(|folder| Path::new(folder).starts_with(&top))
                    .ok_or_else(|| {
                        format!("The repository is in {top}, but its default branch has no {within} folder.")
                    })?,
            };
            let (project, listed) = match identity {
                Some(identity) => projects.register_linked(&folder, identity)?,
                None => projects.register(&folder)?,
            };
            Ok(Cloned { at: ProjectFolder { project, folder }, top, new, listed })
        })
        .await
    }

    pub(crate) async fn edit_local(self: &Arc<Self>, id: ProjectId, change: ProjectChange) -> Result<u64, String> {
        self.off("saving the project", move |projects| {
            let _editing = projects.registration.lock().expect("project registration is consistent");
            projects.standing.borrow().require_threads()?;
            let mut held = projects.lock();
            if held.shared.contains_key(&id) {
                return Err("The project has joined a group. Try again.".into());
            }
            let at = held.projects.iter().position(|p| p.id == id).ok_or_else(|| no_such_project(id))?;
            let original = held.projects[at].clone();
            let mut settings = ProjectSettings::from_project(&original);
            settings.edit(change)?;
            settings.apply_to(&mut held.projects[at]);
            held.projects[at].checkout = false;
            if let Err(error) = projects.write(&held) {
                held.projects[at] = original;
                return Err(format!("the daemon cannot save the project: {error}"));
            }
            Ok(projects.list.send(ListChange::Project(projects.listed_as(&held, &held.projects[at]))))
        })
        .await
    }

    /// The repository on GitHub of each project's folder, where it has one.
    pub(crate) fn repositories(&self, git: &Git) -> impl Future<Output = Vec<ProjectRepository>> + Send + 'static {
        let (projects, ()) = self.listed(|| ());
        let git = git.clone();
        async move {
            let mut repositories = Vec::with_capacity(projects.len());
            for project in projects {
                let repository = git.repository(Path::new(&project.folder)).await;
                repositories.push(ProjectRepository { project: project.id, repository });
            }
            repositories
        }
    }

    /// A file that cannot keep it now keeps it with the next change that it can.
    /// The list's number of the change, unless there is no such project.
    pub(crate) fn touch(&self, id: ProjectId) -> Option<u64> {
        let mut held = self.lock();
        let at = held.projects.iter().position(|project| project.id == id)?;
        let kept = &mut held.projects[at];
        kept.active = Some(now().max(kept.active.unwrap_or(0)));
        let _ = self.write(&held);
        Some(self.list.send(ListChange::Project(self.listed_as(&held, &held.projects[at]))))
    }

    pub(crate) async fn remove(self: &Arc<Self>, id: ProjectId) -> Result<u64, String> {
        self.off("removing the project", move |projects| {
            let mut held = projects.lock();
            let Some(at) = held.projects.iter().position(|project| project.id == id) else {
                return Err(no_such_project(id));
            };
            let project = held.projects.remove(at);
            if let Err(error) = projects.write(&held) {
                held.projects.insert(at, project);
                return Err(format!("the daemon cannot keep the project's removal: {error}"));
            }
            held.missing.remove(&id);
            Ok(projects.list.send(ListChange::ProjectGone(id)))
        })
        .await
    }

    /// Where a project whose folder is not there would work once that folder is said to be at `folder`, which is named
    /// as for [`Self::add`] but must be there: where the project is kept, and where it would be.
    pub(crate) async fn moved(self: &Arc<Self>, id: ProjectId, folder: String) -> Result<(String, String), String> {
        self.off("locating the project", move |projects| {
            projects.standing.borrow().require_agents()?;
            let kept = |held: &ProjectsFile| held.projects.iter().find(|kept| kept.id == id).cloned();
            let was = kept(&projects.lock()).ok_or_else(|| no_such_project(id))?.folder;
            if is_there(&was) {
                return Err(format!("{was} is still there, so the project has no folder to locate."));
            }
            let folder = resolve_folder(&typed_folder(&folder)?)?;
            // Where the browser of folders opens, so what Enter pressed at once names: no folder moves to one above it.
            if Path::new(&was).starts_with(&folder) {
                return Err(format!("{folder} is a folder the project's folder was in, not the project's folder."));
            }
            let held = projects.lock();
            match held.projects.iter().find(|other| other.folder == folder) {
                Some(other) => {
                    Err(format!("{folder} is already the project {}.", projects.listed_as(&held, other).title))
                }
                None => Ok((was, folder)),
            }
        })
        .await
    }

    /// The project kept in `was` is kept in `folder` from now on.
    pub(crate) async fn relocate(self: &Arc<Self>, id: ProjectId, was: String, folder: String) -> Result<u64, String> {
        self.off("locating the project", move |projects| {
            let mut held = projects.lock();
            let held = &mut *held;
            let Some(at) = held.projects.iter().position(|kept| kept.id == id && kept.folder == was) else {
                return Err(no_such_project(id));
            };
            held.projects[at].folder = folder;
            if let Err(error) = projects.write(held) {
                held.projects[at].folder = was;
                return Err(format!("the daemon cannot keep where the project is: {error}"));
            }
            held.missing.remove(&id);
            Ok(projects.list.send(ListChange::Project(projects.listed_as(held, &held.projects[at]))))
        })
        .await
    }

    /// Tells of each project whose folder has gone, or has come back, for as long as it is polled.
    pub(crate) async fn watch_folders(self: Arc<Self>) {
        loop {
            tokio::time::sleep(LOOKED_FOR_EVERY).await;
            self.look_for_folders().await;
        }
    }

    async fn look_for_folders(self: &Arc<Self>) {
        let folders: Vec<(ProjectId, String)> =
            self.lock().projects.iter().map(|kept| (kept.id, kept.folder.clone())).collect();
        let looking = tokio::task::spawn_blocking(move || {
            let looked = folders.into_iter().map(|(id, folder)| {
                let missing = !is_there(&folder);
                (id, (folder, missing))
            });
            looked.collect::<HashMap<_, _>>()
        });
        let Ok(looked) = looking.await else { return };
        let mut held = self.lock();
        let held = &mut *held;
        for kept in &held.projects {
            // One whose folder changed meanwhile was looked for where it no longer is.
            let Some((_, missing)) = looked.get(&kept.id).filter(|(folder, _)| *folder == kept.folder) else {
                continue;
            };
            let changed = match missing {
                true => held.missing.insert(kept.id),
                false => held.missing.remove(&kept.id),
            };
            if changed {
                self.list.send(ListChange::Project(self.listed_as(held, kept)));
            }
        }
    }

    /// Off the runtime's threads, since a change writes the file before it returns. `doing` names it, should it fail.
    async fn off<T: Send + 'static>(
        self: &Arc<Self>,
        doing: &str,
        change: impl FnOnce(&Self) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let projects = self.clone();
        let done = tokio::task::spawn_blocking(move || change(&projects)).await;
        done.unwrap_or_else(|_| Err(format!("the daemon failed in {doing}")))
    }

    fn write(&self, held: &ProjectsFile) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(held).map_err(io::Error::other)?;
        bytes.push(b'\n');
        replace(&self.path, &bytes)
    }

    fn lock(&self) -> MutexGuard<'_, ProjectsFile> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.held.lock().expect("the projects are consistent")
    }
}

/// Milliseconds since the Unix epoch.
pub(crate) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

pub(crate) fn no_such_project(id: ProjectId) -> String {
    format!("this daemon has no project {}", id.0)
}

fn given_remote(url: &str) -> Result<Remote, String> {
    let remote = Remote::parse(url).filter(|remote| remote.url == url);
    remote.ok_or_else(|| "This project needs a supported Git remote.".to_owned())
}

/// Made, with those above it, if it is not there.
fn made_folder(typed: &str) -> Result<String, String> {
    let path = typed_folder(typed)?;
    if std::fs::symlink_metadata(&path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
        std::fs::create_dir_all(&path).map_err(|error| format!("cannot make the folder {path}: {error}"))?;
    }
    resolve_folder(&path)
}

/// The absolute path a client named. `~` names the home directory.
pub(crate) fn typed_folder(typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    let home = || lithium_protocol::home()?.into_os_string().into_string().ok();
    let path = match typed.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            let home = home().ok_or("the daemon does not know its home directory, which ~ names")?;
            format!("{home}{rest}")
        }
        _ => typed.to_owned(),
    };
    match Path::new(&path).is_absolute() {
        true => Ok(path),
        false => Err(format!("the folder \"{typed}\" is not an absolute path")),
    }
}

/// As a thread asks before each message it gives its agent.
fn is_there(folder: &str) -> bool {
    Path::new(folder).is_dir()
}

/// So that a thread names its folder the same way however a client reached it.
pub(crate) fn resolve_folder(folder: &str) -> Result<String, String> {
    let path = Path::new(folder);
    if !path.is_absolute() {
        return Err(format!("the folder \"{folder}\" is not an absolute path"));
    }
    let resolved =
        lithium_protocol::canonical(path).map_err(|error| format!("cannot open the folder {folder}: {error}"))?;
    if !resolved.is_dir() {
        return Err(format!("{folder} is not a folder"));
    }
    resolved.into_os_string().into_string().map_err(|_| format!("the folder {folder} has a name that is not UTF-8"))
}

/// Two actions of one id would leave the user no way to tell the daemon which is meant.
fn kept_as_actions(actions: &[ProjectAction]) -> Result<(), String> {
    let ids: std::collections::HashSet<&str> = actions.iter().map(|action| action.id.as_str()).collect();
    if ids.len() != actions.len() {
        return Err("two of the project's actions have one id".to_owned());
    }
    if actions.iter().any(|action| action.command.trim().is_empty()) {
        return Err("an action's command cannot be empty".to_owned());
    }
    Ok(())
}

pub(crate) fn title_of(folder: &str) -> String {
    folder.rsplit(['/', std::path::MAIN_SEPARATOR]).find(|name| !name.is_empty()).unwrap_or(folder).to_owned()
}

/// Only for a thread kept before projects were. A repository whose records name no top, as a bare one's, gives the
/// thread's own folder.
pub(crate) fn home_of(folder: &str, worktree: Option<&Worktree>, git: &Git) -> String {
    let Some(worktree) = worktree else { return folder.to_owned() };
    let repository = Path::new(&worktree.repository);
    let top = match repository.parent() {
        Some(top) if repository.file_name().is_some_and(|name| name == ".git") => Some(top.to_owned()),
        _ => git.recorded_top(repository),
    };
    let below = Path::new(folder).strip_prefix(&worktree.path).ok();
    let Some(home) = top.zip(below).map(|(top, below)| top.join(below)) else { return folder.to_owned() };
    let home = lithium_protocol::canonical(&home).unwrap_or(home);
    home.into_os_string().into_string().unwrap_or_else(|_| folder.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;

    #[test]
    fn a_file_kept_before_projects_had_times_loads_and_keeps_their_activity_from_then() {
        let directory = TestDirectory::new();
        let path = directory.beside("projects.json");
        let earlier = r#"{"version":1,"next":3,"projects":[{"id":2,"title":"site","folder":"/srv/site"}]}"#;
        std::fs::write(&path, earlier).unwrap();
        let list = ListSender::new(4);

        let standing = watch::channel(Standing::STANDALONE).1;
        let projects = Projects::open(path.clone(), list.clone(), standing.clone()).unwrap();
        let loaded = projects.get(ProjectId(2)).unwrap();
        projects.touch(ProjectId(2));
        let reopened = Projects::open(path, list, standing).unwrap().get(ProjectId(2)).unwrap();

        assert_eq!((loaded.title.as_str(), loaded.added, loaded.active), ("site", None, None));
        assert!(reopened.active.is_some_and(|active| active > 0), "{reopened:?}");
    }

    #[tokio::test]
    async fn a_project_is_told_as_missing_while_its_folder_is_renamed_away() {
        let directory = TestDirectory::new();
        let (path, folder, renamed) =
            (directory.beside("projects.json"), directory.beside("site"), directory.beside("renamed"));
        std::fs::create_dir_all(&folder).unwrap();
        let open = || {
            let standing = watch::channel(Standing::STANDALONE).1;
            Arc::new(Projects::open(path.clone(), ListSender::new(4), standing).unwrap())
        };
        let projects = open();
        let id = projects.of_folders([folder.to_str().unwrap()]).unwrap().0[0].id;
        let missing = |projects: &Projects| projects.get(id).unwrap().missing;

        std::fs::rename(&folder, &renamed).unwrap();
        projects.look_for_folders().await;
        let (away, restarted_away) = (missing(&projects), missing(&open()));
        std::fs::rename(&renamed, &folder).unwrap();
        projects.look_for_folders().await;

        assert_eq!((away, restarted_away, missing(&projects)), (true, true, false));
    }
}
