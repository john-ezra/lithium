//! The library's commands: each a method of [`Daemons`] (and for machines, also of [`Link`]), building the request so
//! that the app never does.

use crate::daemons::{Daemons, NotSent, Reading, Ticket};
use crate::link::{Link, answered_otherwise};
use crate::machine::{self, FolderAt, Machine, ProjectAt, ThreadAt};
use crate::response::{
    self, FilesResponse, GitFailure, GitResponse, MachinesResponse, ProjectResponse, PullRequestResponse, Response,
    RetitleOutcome, TerminalResponse, ThreadResponse,
};
use crate::schedules::ScheduledTasks;
use lithium_protocol::machines::{MachineKind, MachinesRequest, PairingCode, ReachableBy};
use lithium_protocol::request::CarriedProject;
use lithium_protocol::{
    AccountChange, Answer, Bytes, ContentHash, Defaults, Ended, Failure, FailureKind, GitAct, ItemId, LinearAsk,
    ModelList, OrganizeAction, ProjectAction, PullRequestAct, Reply, RequestId, Retitled, ScheduleAct, ScheduleList,
    SendId, Streamed, TerminalEvent, TerminalId, TerminalNumber, TerminalSize, Writer, request,
};
use std::io;
use std::net::SocketAddr;

/// A pull request as a thread reaches it: by its host, repository, and number, since two repositories may each have
/// one of the same number.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PullRequestAt {
    pub thread: ThreadAt,
    pub host: String,
    pub repository: String,
    pub number: u64,
}

/// One of a thread's terminals, by its number in the thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TerminalAt {
    pub thread: ThreadAt,
    pub number: TerminalNumber,
}

impl TerminalAt {
    pub fn new(thread: ThreadAt, number: TerminalNumber) -> Self {
        Self { thread, number }
    }
}

/// Agent models, accounts, and writer.
impl Daemons {
    /// Asked even where the list is held or already asked for, unlike [`Daemons::ask_models`].
    pub fn refresh_models(&self, machine: Machine, agent: String) -> Result<(), NotSent> {
        let agent_named = agent.clone();
        let listed = move |daemons: &mut Daemons, _, models: Result<ModelList, Failure>| {
            if let Ok(models) = models {
                daemons.models.listed(machine, agent_named, models);
            }
        };
        self.call_quietly(machine, request::Models { agent }, listed).map(drop)
    }

    pub fn change_account(&self, machine: Machine, change: AccountChange) -> Result<Ticket, NotSent> {
        self.call_map(machine, request::ChangeAccount { change }, |()| Response::AccountChanged)
    }

    pub fn set_writer(&self, machine: Machine, writer: Writer) -> Result<(), NotSent> {
        self.tell(machine, request::SetWriter { writer })
    }
}

/// A folder's files, a file's text, a picture a reply names, and an attachment's content.
impl Daemons {
    pub fn find_files(&self, at: FolderAt, query: String) -> Result<Ticket, NotSent> {
        self.call_map(at.machine, request::Files { folder: at.folder, query }, FilesResponse::Files)
    }

    pub fn read_file(&self, at: ThreadAt, path: String) -> Result<Ticket, NotSent> {
        self.call_result(at.machine, request::File { thread: at.id, path }, FilesResponse::File)
    }

    pub fn read_picture(&self, at: ThreadAt, path: String) -> Result<Ticket, NotSent> {
        self.call_result(at.machine, request::Picture { thread: at.id, path }, FilesResponse::Picture)
    }

    pub fn read_attachment(&self, machine: Machine, sha256: ContentHash) -> Result<Ticket, NotSent> {
        self.call_result(machine, request::Content { sha256 }, move |read| FilesResponse::Content { sha256, read })
    }
}

/// A folder's Git: its status, acting on it, and what a thread changed.
impl Daemons {
    pub fn git_status(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.subscribe(at.machine, request::GitStatus { thread: at.id }, |_, _, read| match read {
            Streamed::Item(status) => Some(GitResponse::Status(Ok(status)).into()),
            Streamed::End(Ended::Failed(failure)) => Some(GitResponse::Status(Err(failure.message)).into()),
            Streamed::End(Ended::Completed(()) | Ended::Left | Ended::Deleted) => None,
        })
    }

    pub fn act_on_git(&self, at: ThreadAt, act: GitAct) -> Result<Ticket, NotSent> {
        let title = match act {
            GitAct::Pull => "Pull failed",
            GitAct::Run { .. } => "Action failed",
        };
        self.subscribe(at.machine, request::GitAct { thread: at.id, act }, move |_, _, read| {
            let read = match read {
                Streamed::Item(step) => GitResponse::Progress(step),
                Streamed::End(Ended::Completed(done)) => GitResponse::Acted(Ok(done)),
                Streamed::End(Ended::Failed(failure)) => {
                    GitResponse::Acted(Err(GitFailure { title: title.to_owned(), reason: failure.message }))
                }
                Streamed::End(Ended::Left | Ended::Deleted) => return None,
            };
            Some(read.into())
        })
    }

    pub fn diff_thread(&self, at: ThreadAt, turn: Option<ItemId>) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::Diff { thread: at.id, turn }, |_, _, diff| match diff {
            Err(failure) if failure.kind == FailureKind::Overtaken => None,
            diff => Some(GitResponse::Diff(diff.map_err(|failure| failure.message)).into()),
        })
    }
}

/// Linear's issues, asked through the daemon.
impl Daemons {
    pub fn ask_linear(&self, machine: Machine, ask: LinearAsk) -> Result<Ticket, NotSent> {
        self.call_result(machine, request::Linear { ask }, Response::Linear)
    }
}

/// Generates matching machines commands on both [`Daemons`] and [`Link`].
macro_rules! machines_commands {
    (
        both { $(fn $both:ident($($bp:ident: $bt:ty),*) => $breq:expr;)* }
        daemons { $(fn $daemons:ident($($dp:ident: $dt:ty),*) => $dreq:expr;)* }
        link { $(fn $link:ident($($lp:ident: $lt:ty),*) => $lreq:expr;)* }
    ) => {
        impl Daemons {
            $(pub fn $both(&self, $($bp: $bt),*) -> Ticket { self.ask_group($breq) })*
            $(pub fn $daemons(&self, $($dp: $dt),*) -> Ticket { self.ask_group($dreq) })*
        }

        impl Link {
            $(pub async fn $both(&mut self, $($bp: $bt),*) -> Response { self.ask_group($breq).await })*
            $(pub async fn $link(&mut self, $($lp: $lt),*) -> Response { self.ask_group($lreq).await })*
        }
    };
}

machines_commands! {
    both {
        fn make_pairing_code(name: String) => MachinesRequest::Allow { name };
        fn pair_machine(name: String, address: SocketAddr, code: PairingCode) => MachinesRequest::Pair { name, address, code };
        fn forget_machine(name: String) => MachinesRequest::Forget { name };
        fn pair_tailnet_device(device: String, name: Option<String>, port: Option<u16>) => MachinesRequest::PairTailnet { device, name, port };
        fn set_reachability(by: ReachableBy) => MachinesRequest::SetReachability { by };
        fn set_kind(machine: Option<String>, kind: MachineKind) => MachinesRequest::SetKind { machine, kind };
        fn switch_machine(name: String, on: bool) => MachinesRequest::Switch { name, on };
        fn revoke_pairing_code(code: u64) => MachinesRequest::Revoke { code };
    }
    daemons {
        fn refresh_machines() => MachinesRequest::Refresh;
    }
    link {
        fn list_machines() => MachinesRequest::List;
        fn list_tailnet() => MachinesRequest::Tailnet;
        fn read_reachability() => MachinesRequest::Reachability;
    }
}

impl Link {
    /// The members this machine links to, in the order the interface lists them.
    pub async fn linked_machines(&mut self) -> io::Result<Vec<machine::Linked>> {
        match self.list_machines().await {
            Response::Machines(MachinesResponse::Machines(listed)) => Ok(machine::linked_to(&listed.members)),
            Response::Machines(MachinesResponse::Unanswered(reason)) => Err(io::Error::other(reason)),
            _ => Err(answered_otherwise()),
        }
    }

    /// This machine's kind, as its daemon keeps it.
    pub async fn own_kind(&mut self) -> io::Result<MachineKind> {
        match self.read_reachability().await {
            Response::Machines(MachinesResponse::Reachability(reachability)) => Ok(reachability.kind),
            Response::Machines(MachinesResponse::Unanswered(reason)) => Err(io::Error::other(reason)),
            _ => Err(answered_otherwise()),
        }
    }

    async fn ask_group(&mut self, asked: MachinesRequest) -> Response {
        response::read_machines(self.ask(&asked).await.map_err(|error| error.to_string()))
    }
}

/// Projects: adding, browsing for, renaming, setting up, and moving threads into one.
impl Daemons {
    pub fn add_project(&self, machine: Machine, folder: String) -> Result<Ticket, NotSent> {
        self.call_map(machine, request::AddProject { folder }, ProjectResponse::Made)
    }

    pub fn rename_project(&self, at: ProjectAt, title: String) -> Result<Ticket, NotSent> {
        self.call_map(at.machine, request::RenameProject { project: at.id, title }, |()| ProjectResponse::Changed)
    }

    pub fn open_scratch_project(&self, machine: Machine) -> Result<Ticket, NotSent> {
        self.call_map(machine, request::NoProject {}, ProjectResponse::Made)
    }

    pub fn make_project_from(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.call_map(at.machine, request::ProjectFromThread { thread: at.id }, |()| ProjectResponse::Changed)
    }

    pub fn browse_folders(&self, machine: Machine, path: String, from: Option<String>) -> Result<Ticket, NotSent> {
        self.call_map(machine, request::Browse { path, from }, ProjectResponse::Browsed)
    }

    pub fn set_project_defaults(&self, at: ProjectAt, defaults: Defaults) -> Result<Ticket, NotSent> {
        self.call_map(at.machine, request::SetProjectDefaults { project: at.id, defaults }, |()| {
            ProjectResponse::Changed
        })
    }

    pub fn set_project_actions(&self, at: ProjectAt, actions: Vec<ProjectAction>) -> Result<Ticket, NotSent> {
        self.call_map(at.machine, request::SetProjectActions { project: at.id, actions }, |()| ProjectResponse::Changed)
    }

    pub fn make_project_home(&self, at: ProjectAt, carried: Option<CarriedProject>) -> Result<Ticket, NotSent> {
        self.call_map(at.machine, request::MakeProjectHome { project: at.id, carried }, |()| ProjectResponse::Changed)
    }

    pub fn make_project_checkout(&self, at: ProjectAt) -> Result<Ticket, NotSent> {
        self.call_map(at.machine, request::MakeProjectCheckout { project: at.id }, |()| ProjectResponse::Changed)
    }
}

/// Pull requests linked to a thread.
impl Daemons {
    pub fn read_pull_request(&self, at: PullRequestAt) -> Result<Ticket, NotSent> {
        let PullRequestAt { thread, host, repository, number } = at;
        self.call_result(thread.machine, request::PullRequest { thread: thread.id, host, repository, number }, |read| {
            PullRequestResponse::Detail(read.map(Box::new))
        })
    }

    pub fn read_pull_request_diff(&self, at: PullRequestAt, page: Option<u32>) -> Result<Ticket, NotSent> {
        let PullRequestAt { thread, host, repository, number } = at;
        let asked = request::PullRequestDiff { thread: thread.id, host, repository, number, page };
        self.call_result(thread.machine, asked, PullRequestResponse::Diff)
    }

    pub fn act_on_pull_request(&self, at: PullRequestAt, act: PullRequestAct) -> Result<Ticket, NotSent> {
        let PullRequestAt { thread, host, repository, number } = at;
        let asked = request::PullRequestAct { thread: thread.id, host, repository, number, act };
        self.call_result(thread.machine, asked, PullRequestResponse::Acted)
    }
}

/// Scheduled tasks.
impl Daemons {
    pub fn follow_schedules(&mut self, machine: Machine) -> Result<(), NotSent> {
        if self.schedules.follows(machine) {
            return Ok(());
        }
        self.ask_schedules(machine)?;
        self.schedules.follow(machine);
        Ok(())
    }

    pub fn schedules(&self, machine: Machine) -> Option<&ScheduledTasks> {
        self.schedules.of(machine)
    }

    pub fn act_on_schedule(&self, machine: Machine, act: ScheduleAct) -> Result<Ticket, NotSent> {
        self.call_result(machine, request::Schedule { act }, Response::Schedule)
    }

    pub(crate) fn follow_schedules_again(&mut self, machine: Machine) {
        if self.schedules.follows(machine) {
            let _ = self.ask_schedules(machine);
        }
    }

    fn ask_schedules(&mut self, machine: Machine) -> Result<(), NotSent> {
        let quietly = Reading { told: false, held: true };
        let ticket = self.subscribing(machine, request::Schedules {}, quietly, move |daemons, _, said| {
            if let Streamed::Item(ScheduleList { tasks, time_zone }) = said {
                daemons.schedules.told(machine, &tasks, &time_zone);
            }
            None
        })?;
        self.daemon(ticket.machine()).schedules = Some(RequestId(ticket.request_id()));
        Ok(())
    }
}

/// Search across a machine's threads.
impl Daemons {
    pub fn search(&self, machine: Machine, query: String) -> Result<Ticket, NotSent> {
        self.call_map(machine, request::Search { query }, Response::Search)
    }
}

/// A thread's terminals.
impl Daemons {
    pub fn open_terminal(&self, at: TerminalAt, size: TerminalSize) -> Result<Ticket, NotSent> {
        let TerminalAt { thread, number } = at;
        self.subscribe(thread.machine, request::OpenTerminal { thread: thread.id, number, size }, followed_terminal)
    }

    pub fn follow_terminal(&self, at: TerminalAt, terminal: TerminalId, size: TerminalSize) -> Result<Ticket, NotSent> {
        let TerminalAt { thread, number } = at;
        let asked = request::FollowTerminal { thread: thread.id, number, terminal, size };
        self.subscribe(thread.machine, asked, followed_terminal)
    }

    pub fn close_terminal(&self, at: TerminalAt) -> Result<(), NotSent> {
        self.tell(at.thread.machine, request::CloseTerminal { thread: at.thread.id, number: at.number })
    }

    pub fn type_into_terminal(&self, at: TerminalAt, bytes: Vec<u8>) -> Result<(), NotSent> {
        self.terminal_input(at, bytes, false)
    }

    pub fn answer_terminal(&self, at: TerminalAt, bytes: Vec<u8>) -> Result<(), NotSent> {
        self.terminal_input(at, bytes, true)
    }

    pub fn resize_terminal(&self, at: TerminalAt, size: TerminalSize) -> Result<(), NotSent> {
        self.tell(at.thread.machine, request::ResizeTerminal { thread: at.thread.id, number: at.number, size })
    }

    fn terminal_input(&self, at: TerminalAt, bytes: Vec<u8>, reply: bool) -> Result<(), NotSent> {
        let asked = request::TerminalInput { thread: at.thread.id, number: at.number, bytes: Bytes(bytes), reply };
        self.tell(at.thread.machine, asked)
    }
}

fn followed_terminal(_: &mut Daemons, _: Ticket, read: Streamed<TerminalEvent, ()>) -> Option<Response> {
    let read = match read {
        Streamed::Item(event) => TerminalResponse::Event(event),
        Streamed::End(Ended::Completed(())) => TerminalResponse::Ended,
        Streamed::End(Ended::Failed(failure)) => TerminalResponse::Failed(failure.message),
        Streamed::End(Ended::Left | Ended::Deleted) => return None,
    };
    Some(read.into())
}

/// Acting on a thread: forking, stopping, answering, deleting, organizing, and the like.
impl Daemons {
    pub fn fork_thread(&self, at: ThreadAt, reply: ItemId) -> Result<Ticket, NotSent> {
        let send_id = SendId::new()?;
        self.ask_fork(at.machine, request::Fork { thread: at.id, reply, send_id })
    }

    pub fn interrupt_turn(&self, at: ThreadAt, turn: ItemId) -> Result<(), NotSent> {
        self.tell(at.machine, request::Interrupt { thread: at.id, turn })
    }

    pub fn stop_thread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, request::Stop { thread: at.id })
    }

    pub fn stop_subagent(&self, at: ThreadAt, task: u32) -> Result<Ticket, NotSent> {
        let stopped = move |daemons: &mut Daemons, _, stopped: Result<(), Failure>| {
            if let Err(not_stopped) = stopped {
                daemons.refused_stop(at, task, not_stopped.message);
            }
        };
        self.call_quietly(at.machine, request::StopSubagent { thread: at.id, task }, stopped)
    }

    pub fn resume_thread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, request::Resume { thread: at.id })
    }

    pub fn answer_request(&self, at: ThreadAt, item: ItemId, answer: Answer) -> Result<(), NotSent> {
        self.tell(at.machine, request::Answer { thread: at.id, item, answer })
    }

    pub fn reply_to_questions(
        &self,
        at: ThreadAt,
        item: ItemId,
        first: u32,
        replies: Vec<Reply>,
    ) -> Result<(), NotSent> {
        self.tell(at.machine, request::Reply { thread: at.id, item, first, replies })
    }

    pub fn delete_thread(&self, at: ThreadAt, remove_worktree: bool) -> Result<Ticket, NotSent> {
        self.call_map(at.machine, request::Delete { thread: at.id, remove_worktree }, |deleted| {
            ThreadResponse::Deleted(deleted.not_removed)
        })
    }

    pub fn find_removable_worktree(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.call_map(at.machine, request::Worktree { thread: at.id }, ThreadResponse::Worktree)
    }

    pub fn mark_seen(&self, at: ThreadAt, turn: ItemId) -> Result<(), NotSent> {
        self.tell(at.machine, request::Seen { thread: at.id, turn })
    }

    pub fn mark_unread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, request::MarkUnread { thread: at.id })
    }

    pub fn organize_thread(&self, at: ThreadAt, change: OrganizeAction) -> Result<Ticket, NotSent> {
        self.call_map(at.machine, request::Organize { thread: at.id, change }, |()| ThreadResponse::Organized)
    }

    pub fn regenerate_title(&self, at: ThreadAt) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::RegenerateTitle { thread: at.id }, |_, _, retitled| {
            let outcome = match retitled {
                Ok(Retitled::Renamed) => RetitleOutcome::Renamed,
                Ok(Retitled::Kept) => RetitleOutcome::Kept,
                Ok(Retitled::Overtaken) => return None,
                Err(failure) => RetitleOutcome::Failed { reason: failure.message },
            };
            Some(ThreadResponse::Retitled(outcome).into())
        })
    }

    pub fn look_at_thread(&self, at: ThreadAt) -> Result<(), NotSent> {
        self.tell(at.machine, request::Look { thread: at.id })
    }
}
