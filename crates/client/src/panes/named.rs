//! The names of what a pane shows that are longer than a number: a pull request and a file. Each is passed as cheaply as
//! the other panes' names, by a handle to the name, and saved as the name. The handles are the thread's that made them,
//! so an app makes and reads them on its own thread: neither is `Send` or `Sync`, so that one read on another thread,
//! which would find another name or none, does not compile. To hand one to work on another thread, hand it the name.

use crate::commands::pull_request::PullRequestAt;
use crate::data::{PullRequestLink, Thread};
use crate::machine::{Machine, ThreadAt};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cell::RefCell;
use std::marker::PhantomData;

/// Keeps a handle on the thread whose table it indexes.
type Here = PhantomData<*const ()>;

/// A pull request by what names it: its host, repository, and number, since two repositories may each have one of the
/// same number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PullRequestId(usize, Here);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Name {
    host: String,
    repository: String,
    number: u64,
}

thread_local! {
    /// Each name met, once, at its handle's place.
    static NAMES: RefCell<Vec<Name>> = const { RefCell::new(Vec::new()) };
    /// Each path met, once, at its handle's place.
    static PATHS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

impl PullRequestId {
    pub fn of(link: &PullRequestLink) -> Self {
        Self::named(&link.host, &link.repository, link.number)
    }

    pub fn named(host: &str, repository: &str, number: u64) -> Self {
        Self::of_name(Name { host: host.to_owned(), repository: repository.to_owned(), number })
    }

    fn of_name(name: Name) -> Self {
        NAMES.with_borrow_mut(|names| match names.iter().position(|met| *met == name) {
            Some(at) => Self(at, PhantomData),
            None => {
                names.push(name);
                Self(names.len() - 1, PhantomData)
            }
        })
    }

    fn name<T>(self, read: impl FnOnce(&Name) -> T) -> T {
        NAMES.with_borrow(|names| read(&names[self.0]))
    }

    pub fn number(self) -> u64 {
        self.name(|name| name.number)
    }

    /// As the thread reaches it.
    pub fn at(self, thread: ThreadAt) -> PullRequestAt {
        self.name(|name| PullRequestAt {
            thread,
            host: name.host.clone(),
            repository: name.repository.clone(),
            number: name.number,
        })
    }

    pub fn names(self, link: &PullRequestLink) -> bool {
        self.name(|name| link.names(&name.host, &name.repository, name.number))
    }

    /// Of those the thread shows.
    pub fn in_thread(self, thread: &Thread) -> Option<&PullRequestLink> {
        thread.shown_pull_requests().iter().find(|link| self.names(link))
    }
}

impl Serialize for PullRequestId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.name(|name| name.serialize(serializer))
    }
}

impl<'de> Deserialize<'de> for PullRequestId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Name::deserialize(deserializer).map(Self::of_name)
    }
}

/// A file by its path, as a thread's links spell it, since T3 Code keeps one view of each path. On the machine of the
/// thread shown the path alone says which file, whichever thread there names it, and that thread reads it. A file named
/// by a thread beside the one shown that is on another machine is that machine's, so it is known by that thread too,
/// and read through it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileId<Child = ThreadAt> {
    path: usize,
    by: Option<Child>,
    here: Here,
}

impl<Child> FileId<Child> {
    /// The file at `path` on the machine of the thread shown.
    pub fn of(path: &str) -> Self {
        Self::named_by(path, None)
    }

    /// The file at `path` on the machine of `by`, a thread beside the one shown, where one is given.
    pub fn named_by(path: &str, by: Option<Child>) -> Self {
        let path = PATHS.with_borrow_mut(|paths| match paths.iter().position(|met| met == path) {
            Some(at) => at,
            None => {
                paths.push(path.to_owned());
                paths.len() - 1
            }
        });
        Self { path, by, here: PhantomData }
    }

    pub fn path(&self) -> String {
        PATHS.with_borrow(|paths| paths[self.path].clone())
    }

    pub fn map_child<Other>(self, name: impl FnOnce(Child) -> Option<Other>) -> Option<FileId<Other>> {
        let by = match self.by {
            Some(by) => Some(name(by)?),
            None => None,
        };
        Some(FileId { path: self.path, by, here: PhantomData })
    }
}

impl FileId {
    /// The thread beside the one shown that it is read through, where it is on that thread's machine.
    pub fn by(self) -> Option<ThreadAt> {
        self.by
    }

    /// Whose file it is, `shown` being the machine of the thread shown.
    pub fn machine(self, shown: Machine) -> Machine {
        self.by.map_or(shown, |by| by.machine)
    }
}

/// The thread's own file is kept as its path alone, as every file pane was before one could be another thread's.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Kept<Child> {
    Own(String),
    Named { path: String, by: Child },
}

impl<Child: Serialize> Serialize for FileId<Child> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let kept = match &self.by {
            Some(by) => Kept::Named { path: self.path(), by },
            None => Kept::Own(self.path()),
        };
        kept.serialize(serializer)
    }
}

impl<'de, Child: Deserialize<'de>> Deserialize<'de> for FileId<Child> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Kept::deserialize(deserializer).map(|kept| match kept {
            Kept::Own(path) => Self::of(&path),
            Kept::Named { path, by } => Self::named_by(&path, Some(by)),
        })
    }
}
