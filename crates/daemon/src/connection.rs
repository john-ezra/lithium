use crate::daemon::{Daemon, Opened, no_such_thread};
use crate::delegation::remote;
use crate::github::Target;
use crate::machines::{Answered, carry};
use crate::terminal::{Feed, Following};
use crate::thread::{Changes, ForkAt, ListChange, Sent, Thread};
use lithium_protocol::machines::{MachinesAnswer, MachinesHello, Opening, ReachableBy};
use lithium_protocol::{
    ClientMessage, DaemonMessage, DecodeError, Hello, NewWorktree, Retitled, SendId, TerminalEvent, TerminalNumber,
    ThreadId, decode, encode,
};
use serde::Serialize;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{mpsc, watch};
use tokio::task::{self, AbortHandle, JoinHandle, JoinSet};

/// Beyond this a slow client falls behind in the thread's or the list's own feed, and is later sent a fresh snapshot or
/// the whole list.
const MESSAGES_IN_FLIGHT: usize = 16;

pub async fn serve(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>) -> io::Result<()> {
    served(stream, daemon, false).await
}

pub async fn serve_linked(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>) -> io::Result<()> {
    served(stream, daemon, true).await
}

async fn served(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>, linked: bool) -> io::Result<()> {
    match exchange(stream, daemon, linked).await {
        Err(error) if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) => Ok(()),
        result => result,
    }
}

async fn exchange(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>, linked: bool) -> io::Result<()> {
    let (reader, writer) = tokio::io::split(stream);
    let mut lines = Lines::new(reader);
    let mut writer = Writer { half: writer };

    writer.send(&Hello::current()).await?;
    let Some(line) = lines.next_line().await? else {
        return Ok(());
    };
    match decode::<Opening>(&line).map_err(|error| unreadable(1, error))? {
        Opening::Threads(hello) if hello.is_compatible() => {}
        Opening::Threads(_) => return Ok(()),
        // A link is made only for a client of this machine's own.
        Opening::Machines(_) if linked => return Ok(()),
        Opening::Machines(hello) => return machines(lines, writer, hello, daemon).await,
        Opening::Tools(hello) => return crate::tools::serve(hello, lines, writer, daemon).await,
    }

    let (outbox, mut queue) = mpsc::channel(MESSAGES_IN_FLIGHT);
    // Dropped with the connection, which stops following its threads.
    let mut followed = JoinSet::new();
    // Answered as each finishes, out of turn, so each answer names what it answers. Dropping one ends every `git` still
    // reading for it.
    let mut reading = JoinSet::new();
    let mut asked: Option<AbortHandle> = None;
    let mut following = HashMap::new();
    // The follower of a thread the client left. Holds the client's next lines, as `starting` does, until it has ended
    // and what it had sent is written, so that none of it comes after the answer to opening the thread again.
    let mut leaving: Option<task::Id> = None;
    // Brings back each start that went unanswered because its thread was gone.
    let (back, mut returned) = mpsc::unbounded_channel();
    let mut terminals: HashMap<(ThreadId, TerminalNumber), (Following, AbortHandle)> = HashMap::new();
    let mut listing = false;
    let mut scheduling = false;
    // Runs on its own, so that a client that leaves cuts nothing short. While one runs, the client's next lines wait,
    // so that answers come in the order asked.
    let mut starting: Option<Starting> = None;
    // Runs on its own and holds the client's next lines, as `starting` does, until its answer is written.
    let mut acting: Option<JoinHandle<DaemonMessage>> = None;
    // Holds the client's next lines, as `starting` does, until the handed answer is written or its start comes back.
    let mut answering: Option<ThreadId> = None;
    loop {
        tokio::select! {
            started = async { (&mut starting.as_mut().expect("polled only while a start is under way").task).await },
                if starting.is_some() =>
            {
                let Some(Starting { start, .. }) = starting.take() else { unreachable!("polled while one is") };
                let opened = started.unwrap_or_else(|_| Err("the daemon failed in starting the thread".to_owned()));
                match opened_answer(Asked::Start(start, &back), opened, &mut following, &mut followed, &outbox) {
                    Answer::Now(answer) => writer.send(&*answer).await?,
                    Answer::Handed(thread) => answering = Some(thread),
                }
            }
            Some(start) = returned.recv() => {
                answering = None;
                starting = Some(Starting::carried_out(daemon, start));
            }
            acted = async { acting.as_mut().expect("polled only while one is under way").await },
                if acting.is_some() =>
            {
                acting = None;
                let failed = || DaemonMessage::Refused { reason: "the daemon failed in carrying it out".to_owned() };
                writer.send(&acted.unwrap_or_else(|_| failed())).await?;
            }
            line = lines.next_line(),
                if starting.is_none() && acting.is_none() && answering.is_none() && leaving.is_none() =>
            {
                let Some(line) = line? else {
                    return Ok(());
                };
                let opened = match decode(&line).map_err(|error| unreadable(lines.number, error))? {
                    ClientMessage::Start { agent, folder, worktree, first, send_id } => {
                        let start = Start { send_id, making: Making::Thread { agent, folder, worktree, first } };
                        starting = Some(Starting::carried_out(daemon, start));
                        continue;
                    }
                    ClientMessage::Fork { thread, reply, send_id } => {
                        let start = Start { send_id, making: Making::Fork { thread, at: ForkAt::Reply(reply) } };
                        starting = Some(Starting::carried_out(daemon, start));
                        continue;
                    }
                    ClientMessage::SideChat { thread, send_id } => {
                        let start = Start { send_id, making: Making::Fork { thread, at: ForkAt::SideChat } };
                        starting = Some(Starting::carried_out(daemon, start));
                        continue;
                    }
                    ClientMessage::Open { thread: id } => {
                        daemon.open_thread(id).ok_or_else(|| no_such_thread(id))
                    }
                    ClientMessage::Leave { thread: id } => {
                        if let Some(follower) = following.remove(&id) {
                            follower.task.abort();
                            leaving = Some(follower.task.id());
                        }
                        continue;
                    }
                    ClientMessage::List => {
                        if listing {
                            let reason = "this connection already follows the list".to_owned();
                            writer.send(&DaemonMessage::Refused { reason }).await?;
                            continue;
                        }
                        listing = true;
                        let (threads, changes, projects) = daemon.list();
                        followed.spawn(follow_list(daemon.clone(), changes, outbox.clone()));
                        daemon.read_heads();
                        daemon.asking().look();
                        let list = DaemonMessage::List {
                            agents: daemon.agents(),
                            choosing: daemon.choosing(),
                            accounts: daemon.accounts(),
                            remembered: daemon.remembered(),
                            projects,
                            threads,
                        };
                        writer.send(&list).await?;
                        writer.send(&daemon.new_threads()).await?;
                        writer.send(&DaemonMessage::Writer { writer: daemon.writing(), writers: daemon.writers() }).await?;
                        writer.send(&DaemonMessage::Scratch { folder: daemon.scratch_folder().await }).await?;
                        // Another machine's client has no say in this machine's group.
                        if !linked {
                            let changes = daemon.machines.follow();
                            if let Ok(told) = daemon.machines.told() {
                                writer.send(&told).await?;
                            }
                            followed.spawn(follow_machines(daemon.clone(), changes, outbox.clone()));
                            let changes = daemon.machines.follow_reachability();
                            let (by, listening) = daemon.machines.reachability();
                            writer.send(&DaemonMessage::Reachability { by, listening }).await?;
                            followed.spawn(follow_reachability(daemon.clone(), changes, outbox.clone()));
                        }
                        continue;
                    }
                    ClientMessage::SetWriter { writer: chosen } => {
                        daemon.set_writer(chosen);
                        continue;
                    }
                    ClientMessage::RegenerateTitle { thread: id } => {
                        // Answered when the writing ends, not in turn, so a `Refused` would seem to answer another
                        // question.
                        let Some(thread) = daemon.thread(id) else {
                            let retitled = Retitled::Failed { reason: no_such_thread(id) };
                            writer.send(&DaemonMessage::Retitled { thread: id, retitled }).await?;
                            continue;
                        };
                        // Detached, so it runs to its end whether or not the client stays.
                        let (retitling, outbox) = (crate::naming::title_again(daemon.clone(), thread), outbox.clone());
                        tokio::spawn(async move {
                            if let Some(retitled) = retitling.await {
                                let _ = outbox.send(DaemonMessage::Retitled { thread: id, retitled }).await;
                            }
                        });
                        continue;
                    }
                    // A client may name a thread another client has just deleted.
                    ClientMessage::Send { thread: id, text, send_id, selection, steer, attachments } => {
                        let Some(thread) = daemon.thread(id) else { continue };
                        // Kept before the message is sent, since the message refers to them.
                        let sent = match crate::attachments::keep(daemon.store(), id, attachments).await {
                            Ok(kept) => {
                                let (chosen, unattended) = (selection.clone(), false);
                                let message = Sent { text, send_id, selection: chosen, steer, attachments: kept, unattended };
                                let sent = crate::delegation::send(daemon, &thread, message, None);
                                // A message sent again after a dropped link is answered as before and starts nothing.
                                if let Ok(Some(_)) = &sent {
                                    if let Some(selection) = &selection {
                                        daemon.remember(&thread.runs_on().0, selection);
                                    }
                                    daemon.touch(thread.project());
                                    crate::naming::title_first(daemon, &thread, send_id);
                                }
                                sent
                            }
                            Err(reason) => Err(reason),
                        };
                        let Err(reason) = sent else {
                            continue;
                        };
                        writer.send(&DaemonMessage::NotKept { thread: id, send_id, reason }).await?;
                        continue;
                    }
                    ClientMessage::SendNow { thread: id, item, turn } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.send_now(item, turn);
                        }
                        continue;
                    }
                    ClientMessage::EditWaiting { thread: id, item, text } => {
                        let Some(thread) = daemon.thread(id) else { continue };
                        if let Err(reason) = thread.edit_waiting(item, text.clone()) {
                            let text = Some(text);
                            writer.send(&DaemonMessage::NotChanged { thread: id, item, text, reason }).await?;
                        }
                        continue;
                    }
                    ClientMessage::RemoveWaiting { thread: id, item } => {
                        let Some(thread) = daemon.thread(id) else { continue };
                        if let Err(reason) = thread.remove_waiting(item) {
                            writer.send(&DaemonMessage::NotChanged { thread: id, item, text: None, reason }).await?;
                        }
                        continue;
                    }
                    ClientMessage::Interrupt { thread: id, turn } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.interrupt_holding(turn);
                        }
                        continue;
                    }
                    ClientMessage::Stop { thread: id } => {
                        if let Some(thread) = daemon.thread(id) {
                            crate::delegation::stop(daemon, &thread);
                        }
                        continue;
                    }
                    ClientMessage::StopSubagent { thread: id, task } => {
                        let (stopping, outbox) = (daemon.stop_subagent(id, task), outbox.clone());
                        reading.spawn(async move {
                            if let Err(reason) = stopping.await {
                                let _ = outbox.send(DaemonMessage::NotStopped { thread: id, task, reason }).await;
                            }
                        });
                        continue;
                    }
                    ClientMessage::Resume { thread: id } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.resume();
                        }
                        continue;
                    }
                    ClientMessage::Answer { thread: id, item, answer } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.answer(item, answer);
                        }
                        continue;
                    }
                    ClientMessage::Seen { thread: id, turn } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.seen(turn);
                        }
                        continue;
                    }
                    ClientMessage::MarkUnread { thread: id } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.mark_unread();
                        }
                        continue;
                    }
                    ClientMessage::Worktree { thread } => {
                        let (removable, outbox) = (daemon.removable(thread), outbox.clone());
                        reading.spawn(async move {
                            let _ = outbox.send(DaemonMessage::Worktree { thread, removable: removable.await }).await;
                        });
                        continue;
                    }
                    ClientMessage::Delete { thread, remove_worktree } => {
                        let daemon = daemon.clone();
                        acting = Some(tokio::spawn(async move {
                            match daemon.delete(thread, remove_worktree).await {
                                Ok(not_removed) => DaemonMessage::Deleted { thread, not_removed },
                                Err(reason) => DaemonMessage::Refused { reason },
                            }
                        }));
                        continue;
                    }
                    ClientMessage::AddProject { folder } => {
                        let daemon = daemon.clone();
                        acting = Some(tokio::spawn(async move { project_answer(daemon.add_project(folder).await) }));
                        continue;
                    }
                    ClientMessage::NoProject => {
                        let daemon = daemon.clone();
                        acting = Some(tokio::spawn(async move { project_answer(daemon.no_project().await) }));
                        continue;
                    }
                    ClientMessage::ProjectFromThread { thread } => {
                        let daemon = daemon.clone();
                        acting = Some(tokio::spawn(async move {
                            project_answer(daemon.project_from_thread(thread).await)
                        }));
                        continue;
                    }
                    ClientMessage::RenameProject { project, title } => {
                        let daemon = daemon.clone();
                        acting = Some(tokio::spawn(async move {
                            project_answer(daemon.rename_project(project, title).await)
                        }));
                        continue;
                    }
                    ClientMessage::SetProjectDefaults { project, defaults } => {
                        let daemon = daemon.clone();
                        acting = Some(tokio::spawn(async move {
                            project_answer(daemon.set_project_defaults(project, defaults).await)
                        }));
                        continue;
                    }
                    ClientMessage::SetProjectActions { project, actions } => {
                        let daemon = daemon.clone();
                        acting = Some(tokio::spawn(async move {
                            project_answer(daemon.set_project_actions(project, actions).await)
                        }));
                        continue;
                    }
                    ClientMessage::SetDefaultMode { mode } => {
                        daemon.set_default_mode(mode);
                        continue;
                    }
                    ClientMessage::RemoveProject { project } => {
                        let daemon = daemon.clone();
                        acting = Some(tokio::spawn(async move {
                            match daemon.remove_project(project).await {
                                Ok(()) => DaemonMessage::ProjectRemoved { project },
                                Err(reason) => DaemonMessage::Refused { reason },
                            }
                        }));
                        continue;
                    }
                    ClientMessage::Organize { thread: id, change } => {
                        let answer = match daemon.organize(id, change) {
                            Ok(()) => DaemonMessage::Organized { thread: id },
                            Err(reason) => DaemonMessage::Refused { reason },
                        };
                        writer.send(&answer).await?;
                        continue;
                    }
                    ClientMessage::ChangeAccount { change } => {
                        let answer = match daemon.change_account(change) {
                            Ok(account) => DaemonMessage::AccountChanged { account },
                            Err(reason) => DaemonMessage::Refused { reason },
                        };
                        writer.send(&answer).await?;
                        continue;
                    }
                    ClientMessage::Schedules => {
                        if !scheduling {
                            scheduling = true;
                            followed.spawn(follow_schedules(daemon.clone(), outbox.clone()));
                        }
                        continue;
                    }
                    // Detached, so a run asked for goes on whether or not the client stays.
                    ClientMessage::Schedule { request, act } => {
                        let (daemon, outbox) = (daemon.clone(), outbox.clone());
                        tokio::spawn(async move {
                            let refused = crate::schedules::act(&daemon, act).await.err();
                            let _ = outbox.send(DaemonMessage::ScheduleActed { request, refused }).await;
                        });
                        continue;
                    }
                    ClientMessage::Look { thread: id } => {
                        daemon.look(id);
                        continue;
                    }
                    ClientMessage::Reply { thread: id, item, question, reply } => {
                        if let Some(thread) = daemon.thread(id) {
                            thread.reply(item, question, reply);
                        }
                        continue;
                    }
                    ClientMessage::OpenTerminal { thread: id, number, size, following } => {
                        if let Some((_, task)) = terminals.remove(&(id, number)) {
                            task.abort();
                        }
                        let opened = daemon.open_terminal(id, number, size);
                        let at = (id, number);
                        if let Some(answer) = take_terminal(at, following, opened, &mut terminals, &mut followed, &outbox) {
                            writer.send(&answer).await?;
                        }
                        continue;
                    }
                    ClientMessage::FollowTerminal { thread: id, number, terminal, size, following } => {
                        if let Some((_, task)) = terminals.remove(&(id, number)) {
                            task.abort();
                        }
                        let opened = daemon.follow_terminal(id, number, terminal, size);
                        let at = (id, number);
                        if let Some(answer) = take_terminal(at, following, opened, &mut terminals, &mut followed, &outbox) {
                            writer.send(&answer).await?;
                        }
                        continue;
                    }
                    ClientMessage::LeaveTerminal { thread: id, number } => {
                        if let Some((_, task)) = terminals.remove(&(id, number)) {
                            task.abort();
                        }
                        continue;
                    }
                    // A connection that follows the terminal goes on following it, so that it is told the terminal
                    // ended.
                    ClientMessage::CloseTerminal { thread: id, number } => {
                        daemon.close_terminal(id, number);
                        continue;
                    }
                    // Only while the client follows the terminal: input after it left goes nowhere.
                    ClientMessage::TerminalInput { thread: id, number, bytes, reply } => {
                        if let Some((terminal, _)) = terminals.get(&(id, number)) {
                            terminal.type_in(&bytes.0, reply);
                        }
                        continue;
                    }
                    ClientMessage::ResizeTerminal { thread: id, number, size } => {
                        if let Some((terminal, _)) = terminals.get(&(id, number)) {
                            terminal.resize(size);
                        }
                        continue;
                    }
                    ClientMessage::Repositories { request } => {
                        let (repositories, outbox) = (daemon.repositories(), outbox.clone());
                        reading.spawn(async move {
                            let projects = repositories.await;
                            let _ = outbox.send(DaemonMessage::Repositories { request, projects }).await;
                        });
                        continue;
                    }
                    ClientMessage::Models { agent } => {
                        let (models, outbox) = (daemon.models(agent.clone()), outbox.clone());
                        reading.spawn(async move {
                            let _ = outbox.send(DaemonMessage::Models { agent, models: models.await }).await;
                        });
                        continue;
                    }
                    ClientMessage::GitStatus { thread: id, request } => {
                        let outbox = outbox.clone();
                        let tell = move |status| {
                            let outbox = outbox.clone();
                            async move {
                                let answer = match status {
                                    Ok(status) => DaemonMessage::GitStatus { thread: id, request, status },
                                    Err(reason) => DaemonMessage::NoGitStatus { thread: id, request, reason },
                                };
                                let _ = outbox.send(answer).await;
                            }
                        };
                        let Some(telling) = daemon.git_status(id, tell) else {
                            let reason = no_such_thread(id);
                            writer.send(&DaemonMessage::NoGitStatus { thread: id, request, reason }).await?;
                            continue;
                        };
                        reading.spawn(telling);
                        continue;
                    }
                    ClientMessage::GitAct { thread: id, request, act } => {
                        let Some(acting) = daemon.acting(id) else {
                            let (title, reason) = ("Action failed".to_owned(), no_such_thread(id));
                            writer.send(&DaemonMessage::GitFailed { thread: id, request, title, reason }).await?;
                            continue;
                        };
                        // Detached: a commit or a push cut off part way would leave the repository as no one asked.
                        let outbox = outbox.clone();
                        tokio::spawn(async move {
                            let telling = outbox.clone();
                            let progress = move |step: &str| {
                                let step = DaemonMessage::GitProgress { thread: id, request, step: step.to_owned() };
                                let _ = telling.try_send(step);
                            };
                            let answer = match crate::git_actions::act(acting, act, progress).await {
                                Ok(done) => DaemonMessage::GitActed { thread: id, request, done },
                                Err(failed) => {
                                    let title = failed.title.to_owned();
                                    DaemonMessage::GitFailed { thread: id, request, title, reason: failed.reason }
                                }
                            };
                            let _ = outbox.send(answer).await;
                        });
                        continue;
                    }
                    ClientMessage::Content { sha256 } => {
                        let (content, outbox) = (daemon.content(sha256), outbox.clone());
                        reading.spawn(async move {
                            let answer = match content.await {
                                Ok(text) => DaemonMessage::Content { sha256, text },
                                Err(reason) => DaemonMessage::NoContent { sha256, reason },
                            };
                            let _ = outbox.send(answer).await;
                        });
                        continue;
                    }
                    ClientMessage::Commands { agent, folder } => {
                        let (commands, outbox) = (daemon.commands(&agent, &folder), outbox.clone());
                        reading.spawn(async move {
                            let commands = commands.await;
                            let _ = outbox.send(DaemonMessage::Commands { agent, folder, commands }).await;
                        });
                        continue;
                    }
                    ClientMessage::Files { folder, query, request } => {
                        let (found, outbox) = (daemon.files(&folder, query), outbox.clone());
                        reading.spawn(async move {
                            let (entries, truncated) = found.await;
                            let _ = outbox.send(DaemonMessage::Files { request, entries, truncated }).await;
                        });
                        continue;
                    }
                    ClientMessage::Head { folder } => {
                        let (standing, outbox) = (daemon.standing(&folder), outbox.clone());
                        reading.spawn(async move {
                            let standing = standing.await;
                            let _ = outbox.send(DaemonMessage::Head { folder, standing }).await;
                        });
                        continue;
                    }
                    ClientMessage::Branches { folder } => {
                        let (listed, outbox) = (daemon.branches(&folder), outbox.clone());
                        reading.spawn(async move {
                            let listed = listed.await;
                            let _ = outbox.send(DaemonMessage::Branches { folder, listed }).await;
                        });
                        continue;
                    }
                    ClientMessage::Switch { folder, branch, create } => {
                        // Detached: a checkout cut off part way would leave the folder half moved.
                        let (switching, outbox) = (daemon.switch(&folder, branch.clone(), create), outbox.clone());
                        tokio::spawn(async move {
                            let (switched, standing) = switching.await;
                            let _ = outbox.send(DaemonMessage::Head { folder: folder.clone(), standing }).await;
                            let refused = switched.err();
                            let _ = outbox.send(DaemonMessage::Switched { folder, branch, refused }).await;
                        });
                        continue;
                    }
                    ClientMessage::Rewind { thread: id, message, files } => {
                        let (rewinding, outbox) = (daemon.rewind(id, message, files), outbox.clone());
                        reading.spawn(async move {
                            if let Err(reason) = rewinding.await {
                                let _ = outbox.send(DaemonMessage::NotRewound { thread: id, message, reason }).await;
                            }
                        });
                        continue;
                    }
                    ClientMessage::Linear { request, ask } => {
                        // Detached: a change cut off part way would leave the key or the teams as no one asked.
                        let (daemon, outbox) = (daemon.clone(), outbox.clone());
                        tokio::spawn(async move {
                            let answer = crate::linear::answer(daemon, ask).await;
                            let _ = outbox.send(DaemonMessage::Linear { request, answer }).await;
                        });
                        continue;
                    }
                    ClientMessage::Browse { path, from, request } => {
                        let outbox = outbox.clone();
                        reading.spawn(async move {
                            let listed = crate::browse::listed(path, from).await;
                            let _ = outbox.send(DaemonMessage::Browsed { request, listed }).await;
                        });
                        continue;
                    }
                    ClientMessage::Search { query, request } => {
                        let (found, outbox) = (daemon.search(query), outbox.clone());
                        reading.spawn(async move {
                            let found = found.await;
                            let (threads, messages) = (found.threads, found.messages);
                            let _ = outbox.send(DaemonMessage::Found { request, threads, messages }).await;
                        });
                        continue;
                    }
                    ClientMessage::PullRequest { thread: id, request, host, repository, number } => {
                        let Some(read) = daemon.pull_request(id, &host, &repository, number) else {
                            let reason = no_such_thread(id);
                            writer.send(&DaemonMessage::NoPullRequest { thread: id, request, reason }).await?;
                            continue;
                        };
                        let outbox = outbox.clone();
                        reading.spawn(async move {
                            let answer = match read.await {
                                Ok(read) => DaemonMessage::PullRequest { thread: id, request, pull_request: Box::new(read) },
                                Err(reason) => DaemonMessage::NoPullRequest { thread: id, request, reason },
                            };
                            let _ = outbox.send(answer).await;
                        });
                        continue;
                    }
                    ClientMessage::PullRequestAct { thread: id, request, host, repository, number, act } => {
                        let Some(thread) = daemon.thread(id) else {
                            let reason = no_such_thread(id);
                            writer.send(&DaemonMessage::PullRequestNotActed { thread: id, request, reason }).await?;
                            continue;
                        };
                        let Some(target) = Target::of(&host, &repository, number) else {
                            let reason = format!("{repository} names no repository on GitHub.");
                            writer.send(&DaemonMessage::PullRequestNotActed { thread: id, request, reason }).await?;
                            continue;
                        };
                        // Detached: a merge or a reply the user asked for runs to its end whoever is left to hear it.
                        let (daemon, outbox) = (daemon.clone(), outbox.clone());
                        tokio::spawn(async move {
                            let answer = match crate::pull_requests::act(&daemon, &thread, &target, act).await {
                                Ok(acted) => DaemonMessage::PullRequestActed { thread: id, request, acted },
                                Err(reason) => DaemonMessage::PullRequestNotActed { thread: id, request, reason },
                            };
                            let _ = outbox.send(answer).await;
                        });
                        continue;
                    }
                    ClientMessage::PullRequestDiff { thread: id, request, host, repository, number, page } => {
                        let Some(read) = daemon.pull_request_diff(id, &host, &repository, number, page) else {
                            let reason = no_such_thread(id);
                            writer.send(&DaemonMessage::NoPullRequestDiff { thread: id, request, reason }).await?;
                            continue;
                        };
                        let outbox = outbox.clone();
                        reading.spawn(async move {
                            let answer = match read.await {
                                Ok((diff, more)) => DaemonMessage::PullRequestDiff { thread: id, request, diff, more },
                                Err(reason) => DaemonMessage::NoPullRequestDiff { thread: id, request, reason },
                            };
                            let _ = outbox.send(answer).await;
                        });
                        continue;
                    }
                    ClientMessage::File { thread: id, request, path } => {
                        let Some(read) = daemon.file(id, path) else {
                            writer.send(&DaemonMessage::NoFile { thread: id, request, reason: no_such_thread(id) }).await?;
                            continue;
                        };
                        let outbox = outbox.clone();
                        reading.spawn(async move {
                            let answer = match read.await {
                                Ok(text) => DaemonMessage::File { thread: id, request, text },
                                Err(reason) => DaemonMessage::NoFile { thread: id, request, reason },
                            };
                            let _ = outbox.send(answer).await;
                        });
                        continue;
                    }
                    ClientMessage::Diff { thread: id, request, turn } => {
                        if let Some(earlier) = asked.take() {
                            earlier.abort();
                        }
                        let Some(diff) = daemon.diff(id, turn) else {
                            writer.send(&DaemonMessage::NoDiff { thread: id, request, reason: no_such_thread(id) }).await?;
                            continue;
                        };
                        let outbox = outbox.clone();
                        asked = Some(reading.spawn(async move {
                            let answer = match diff.await {
                                Ok(diff) => DaemonMessage::Diff { thread: id, request, diff },
                                Err(reason) => DaemonMessage::NoDiff { thread: id, request, reason },
                            };
                            let _ = outbox.send(answer).await;
                        }));
                        continue;
                    }
                };
                if let Answer::Now(answer) = opened_answer(Asked::Open, opened, &mut following, &mut followed, &outbox) {
                    writer.send(&*answer).await?;
                }
            }
            Some(message) = queue.recv() => {
                writer.send(&message).await?;
                if answering.is_some_and(|thread| answers_again(&message, thread)) {
                    answering = None;
                }
            }
            Some(done) = followed.join_next_with_id(), if !followed.is_empty() => {
                let (ended, gone) = match done {
                    Ok((ended, gone)) => (ended, gone),
                    Err(stopped) => (stopped.id(), None),
                };
                if let Some(gone) = gone {
                    following.remove(&gone);
                }
                if leaving == Some(ended) {
                    leaving = None;
                    while let Ok(message) = queue.try_recv() {
                        writer.send(&message).await?;
                    }
                }
            }
            Some(_) = reading.join_next(), if !reading.is_empty() => {}
        }
    }
}

fn project_answer(done: Result<lithium_protocol::Project, String>) -> DaemonMessage {
    match done {
        Ok(project) => DaemonMessage::Project { project },
        Err(reason) => DaemonMessage::Refused { reason },
    }
}

pub(crate) struct Writer<W> {
    half: W,
}

impl<W: AsyncWrite + Unpin> Writer<W> {
    pub(crate) fn new(half: W) -> Self {
        Self { half }
    }

    pub(crate) async fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
        self.half.write_all(&encode(message)).await
    }
}

#[derive(Clone)]
struct Start {
    send_id: SendId,
    making: Making,
}

/// A fork is answered as a start is.
#[derive(Clone)]
enum Making {
    Thread { agent: Option<String>, folder: String, worktree: Option<NewWorktree>, first: Option<String> },
    Fork { thread: ThreadId, at: ForkAt },
}

struct Starting {
    start: Start,
    task: JoinHandle<Result<Arc<Thread>, String>>,
}

impl Starting {
    fn carried_out(daemon: &Arc<Daemon>, start: Start) -> Self {
        let daemon = daemon.clone();
        let Start { send_id, making } = start.clone();
        let task = tokio::spawn(async move {
            match making {
                Making::Thread { agent, folder, worktree, first } => {
                    daemon.start(send_id, agent.as_deref(), &folder, worktree.as_ref(), first.as_deref()).await
                }
                Making::Fork { thread, at } => daemon.fork(send_id, thread, at).await,
            }
        });
        Self { start, task }
    }
}

/// A start that found its thread, until it is answered. Dropped unanswered, because the thread was gone or its follower
/// ended before reading it, it goes back to the connection, which carries the start out afresh.
struct Unanswered {
    start: Option<Start>,
    back: mpsc::UnboundedSender<Start>,
}

impl Unanswered {
    fn answered(mut self) {
        self.start = None;
    }
}

impl Drop for Unanswered {
    fn drop(&mut self) {
        if let Some(start) = self.start.take() {
            // Fails only once the connection has ended, when no one waits for the answer.
            let _ = self.back.send(start);
        }
    }
}

enum Asked<'a> {
    Start(Start, &'a mpsc::UnboundedSender<Start>),
    Open,
}

enum Answer {
    Now(Box<DaemonMessage>),
    /// To come from the thread's follower among the thread's events, or from the start carried out afresh.
    Handed(ThreadId),
}

impl Answer {
    fn now(message: DaemonMessage) -> Self {
        Self::Now(Box::new(message))
    }
}

/// A thread the connection follows.
struct Follower {
    /// Hands the follower a start sent again.
    again: mpsc::UnboundedSender<Unanswered>,
    task: AbortHandle,
}

/// A connection follows a thread once. A start sent again of a followed thread is answered by the thread's follower,
/// since the client's copy then begins again.
fn opened_answer(
    asked: Asked,
    opened: Result<Arc<Thread>, String>,
    following: &mut HashMap<ThreadId, Follower>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) -> Answer {
    let thread = match opened {
        Ok(thread) => thread,
        Err(reason) => return Answer::now(DaemonMessage::Refused { reason }),
    };
    let id = thread.id();
    match asked {
        Asked::Open if following.contains_key(&id) => {
            Answer::now(DaemonMessage::Refused { reason: format!("this connection already follows thread {}", id.0) })
        }
        Asked::Open => match follow_thread(thread, following, followed, outbox) {
            Some(snapshot) => Answer::now(DaemonMessage::Opened { thread: snapshot }),
            None => Answer::now(DaemonMessage::Refused { reason: no_such_thread(id) }),
        },
        Asked::Start(start, back) => {
            let unanswered = Unanswered { start: Some(start), back: back.clone() };
            if let Some(follower) = following.get(&id) {
                if follower.again.send(unanswered).is_err() {
                    following.remove(&id);
                }
            } else if let Some(snapshot) = follow_thread(thread, following, followed, outbox) {
                unanswered.answered();
                return Answer::now(DaemonMessage::Opened { thread: snapshot });
            }
            Answer::Handed(id)
        }
    }
}

/// None when the thread has been deleted.
fn follow_thread(
    thread: Arc<Thread>,
    following: &mut HashMap<ThreadId, Follower>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) -> Option<lithium_protocol::Thread> {
    let (snapshot, events) = thread.subscribe()?;
    let (again, asked_again) = mpsc::unbounded_channel();
    let id = thread.id();
    let task = followed.spawn(follow(thread, events, asked_again, outbox.clone()));
    following.insert(id, Follower { again, task });
    Some(snapshot)
}

fn answers_again(message: &DaemonMessage, thread: ThreadId) -> bool {
    matches!(message, DaemonMessage::Opened { thread: whole } if whole.id == thread)
}

async fn machines(
    mut lines: Lines<impl AsyncRead + Unpin>,
    mut writer: Writer<impl AsyncWrite + Unpin>,
    hello: MachinesHello,
    daemon: &Daemon,
) -> io::Result<()> {
    writer.send(&MachinesHello::current()).await?;
    if !hello.is_compatible() {
        return Ok(());
    }
    while let Some(line) = lines.next_line().await? {
        let request = decode(&line).map_err(|error| unreadable(lines.number, error))?;
        let telling = async |machine: &str| remote::tell_to_stop(daemon, machine).await;
        match daemon.machines.answer(request, telling).await {
            Answered::Said(answer) => writer.send(&answer).await?,
            Answered::Linked(channel) => {
                writer.send(&MachinesAnswer::Done).await?;
                return carry(channel, lines.reader, writer.half).await;
            }
        }
    }
    Ok(())
}

/// Each line is a request only once its newline has come.
pub(crate) struct Lines<R> {
    reader: BufReader<R>,
    partial: Vec<u8>,
    /// Counting the client's hello as the first.
    number: u64,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self { reader: BufReader::new(reader), partial: Vec::new(), number: 0 }
    }

    /// A line the input ends part way through is never read, so a client knows a line it did not write whole asked
    /// nothing. Dropped before it returns, it loses nothing.
    pub(crate) async fn next_line(&mut self) -> io::Result<Option<String>> {
        self.reader.read_until(b'\n', &mut self.partial).await?;
        if self.partial.last() != Some(&b'\n') {
            if self.partial.is_empty() {
                return Ok(None);
            }
            let cut = format!("the client went away part way through its line {}", self.number + 1);
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, cut));
        }
        self.number += 1;
        let mut line = std::mem::take(&mut self.partial);
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let unreadable =
            || io::Error::new(io::ErrorKind::InvalidData, format!("the client's line {} is not UTF-8", self.number));
        String::from_utf8(line).map(Some).map_err(|_| unreadable())
    }
}

/// Says where and how, never what the line held, since it goes to the daemon's log.
fn unreadable(number: u64, error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the client's line {number} is {error}"))
}

/// Returns the thread once it is deleted, as the connection then no longer follows it.
async fn follow(
    thread: Arc<Thread>,
    mut events: Changes,
    mut asked_again: mpsc::UnboundedReceiver<Unanswered>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    let id = thread.id();
    loop {
        let message = tokio::select! {
            Some(unanswered) = asked_again.recv() => match thread.subscribe() {
                Some((snapshot, resubscribed)) => {
                    events = resubscribed;
                    unanswered.answered();
                    DaemonMessage::Opened { thread: snapshot }
                }
                None => continue,
            },
            event = events.recv() => match event {
                Ok(event) => DaemonMessage::Event { thread: id, event },
                Err(RecvError::Lagged(_)) => match thread.subscribe() {
                    Some((snapshot, resubscribed)) => {
                        events = resubscribed;
                        DaemonMessage::Snapshot { thread: snapshot }
                    }
                    None => DaemonMessage::Gone { thread: id },
                },
                // A thread's events end only once it is deleted.
                Err(RecvError::Closed) => DaemonMessage::Gone { thread: id },
            },
        };
        let gone = matches!(message, DaemonMessage::Gone { .. });
        if outbox.send(message).await.is_err() {
            return None;
        }
        if gone {
            return Some(id);
        }
    }
}

fn take_terminal(
    (thread, number): (ThreadId, TerminalNumber),
    following: u64,
    opened: Option<Opened>,
    terminals: &mut HashMap<(ThreadId, TerminalNumber), (Following, AbortHandle)>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) -> Option<DaemonMessage> {
    let event = match opened {
        Some(Opened::Terminal(terminal, feed)) => {
            let task = followed.spawn(follow_terminal(thread, following, feed, outbox.clone()));
            terminals.insert((thread, number), (terminal, task));
            return None;
        }
        Some(Opened::Ended) => TerminalEvent::Ended,
        Some(Opened::Failed(reason)) => TerminalEvent::Failed { reason },
        None => TerminalEvent::Failed { reason: no_such_thread(thread) },
    };
    Some(DaemonMessage::Terminal { thread, following, event })
}

async fn follow_terminal(
    thread: ThreadId,
    following: u64,
    mut feed: Feed,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    while let Some(event) = feed.next().await {
        if outbox.send(DaemonMessage::Terminal { thread, following, event }).await.is_err() {
            break;
        }
    }
    None
}

async fn follow_list(
    daemon: Arc<Daemon>,
    mut changes: broadcast::Receiver<ListChange>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    loop {
        let message = match changes.recv().await {
            Ok(ListChange::Listed(thread)) => DaemonMessage::Listed { thread },
            Ok(ListChange::Unlisted(thread)) => DaemonMessage::Unlisted { thread },
            Ok(ListChange::Project(project)) => DaemonMessage::ProjectListed { project },
            Ok(ListChange::ProjectGone(project)) => DaemonMessage::ProjectUnlisted { project },
            Ok(ListChange::Remembered(agent, remembered)) => DaemonMessage::Remembered { agent, remembered },
            Ok(ListChange::Accounts) => DaemonMessage::Accounts {
                agents: daemon.agents(),
                choosing: daemon.choosing(),
                accounts: daemon.accounts(),
            },
            Ok(ListChange::Commands(agent, folder, commands)) => DaemonMessage::Commands { agent, folder, commands },
            Ok(ListChange::NewThreads(mode, agent)) => DaemonMessage::NewThreads { mode, agent },
            Ok(ListChange::Writer(writer)) => DaemonMessage::Writer { writer, writers: daemon.writers() },
            Err(RecvError::Lagged(_)) => {
                let (threads, projects);
                (threads, changes, projects) = daemon.list();
                let (agents, choosing, remembered) = (daemon.agents(), daemon.choosing(), daemon.remembered());
                let accounts = daemon.accounts();
                let list = DaemonMessage::List { agents, choosing, accounts, remembered, projects, threads };
                if outbox.send(list).await.is_err() || outbox.send(daemon.new_threads()).await.is_err() {
                    return None;
                }
                DaemonMessage::Writer { writer: daemon.writing(), writers: daemon.writers() }
            }
            Err(RecvError::Closed) => return None,
        };
        if outbox.send(message).await.is_err() {
            return None;
        }
    }
}

/// A roster that cannot be read is not sent; the next change sends it.
async fn follow_machines(
    daemon: Arc<Daemon>,
    mut changes: watch::Receiver<()>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    loop {
        changes.changed().await.ok()?;
        if let Ok(told) = daemon.machines.told()
            && outbox.send(told).await.is_err()
        {
            return None;
        }
    }
}

async fn follow_reachability(
    daemon: Arc<Daemon>,
    mut changes: watch::Receiver<ReachableBy>,
    outbox: mpsc::Sender<DaemonMessage>,
) -> Option<ThreadId> {
    loop {
        changes.changed().await.ok()?;
        let (by, listening) = daemon.machines.reachability();
        outbox.send(DaemonMessage::Reachability { by, listening }).await.ok()?;
    }
}

async fn follow_schedules(daemon: Arc<Daemon>, outbox: mpsc::Sender<DaemonMessage>) -> Option<ThreadId> {
    let mut changed = daemon.schedules().follow();
    loop {
        changed.borrow_and_update();
        let time_zone = crate::schedules::time::zone_name();
        if outbox.send(DaemonMessage::Schedules { tasks: daemon.schedules().list(), time_zone }).await.is_err() {
            return None;
        }
        changed.changed().await.ok()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{Started, started};
    use crate::daemon::Agents;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::test_agent::TestAgent;
    use std::time::Duration;

    #[tokio::test(flavor = "current_thread")]
    async fn a_start_sent_again_that_the_follower_ends_without_reading_is_answered() {
        let Started { _directory, store, thread, .. } = started(Box::new(TestAgent::default()));
        let thread = Arc::new(thread);
        let (_, events) = thread.subscribe().unwrap();
        thread.delete(store).await.unwrap();
        // Full, so that the follower holds the thread's end until the test takes what is ahead of it.
        let (outbox, mut queue) = mpsc::channel(1);
        outbox.send(DaemonMessage::Unlisted { thread: thread.id() }).await.unwrap();
        let (again, asked_again) = mpsc::unbounded_channel();
        let (back, mut returned) = mpsc::unbounded_channel();
        let following = tokio::spawn(follow(thread.clone(), events, asked_again, outbox));
        // The follower takes the thread's end, the one thing ready, and waits for room to hand it on.
        tokio::task::yield_now().await;
        let send_id = SendId::new().unwrap();
        let making = Making::Thread { agent: None, folder: "/".to_owned(), worktree: None, first: None };
        let start = Start { send_id, making };
        again.send(Unanswered { start: Some(start), back }).unwrap();
        queue.recv().await.unwrap();
        following.await.unwrap();
        let mut handed = Vec::new();
        while let Ok(message) = queue.try_recv() {
            handed.push(message);
        }

        assert_eq!(handed, [DaemonMessage::Gone { thread: thread.id() }]);
        let came_back = returned.try_recv().map(|start| start.send_id);
        assert_eq!(came_back, Ok(send_id), "the start sent again was neither answered nor given back");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_start_whose_thread_is_deleted_once_found_is_carried_out_afresh_on_any_connection() {
        for follows in [false, true] {
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let git = crate::git::Git::with_settings("/dev/null");
            let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
            let terminals = crate::Terminals::with_shell(["/bin/false"]);
            let daemon = Arc::new(Daemon::open(store.clone(), agents, git, terminals).unwrap());
            let folder = directory.0.to_str().unwrap().to_owned();
            let send_id = SendId::new().unwrap();
            let start =
                ClientMessage::Start { agent: None, folder: folder.clone(), worktree: None, first: None, send_id };
            let (client, served) = tokio::io::duplex(1 << 20);
            let (reader, mut writer) = tokio::io::split(client);
            let mut lines = BufReader::new(reader).lines();
            // Polled only here, so that nothing of the connection runs but where the test says.
            let mut serving = std::pin::pin!(serve(served, &daemon));
            writer.write_all(&encode(&Hello::current())).await.unwrap();
            assert!(next(serving.as_mut(), &mut lines).await.is_err(), "the daemon's hello is not a message");
            let found = match follows {
                true => {
                    writer.write_all(&encode(&start)).await.unwrap();
                    let Ok(DaemonMessage::Opened { thread }) = next(serving.as_mut(), &mut lines).await else {
                        panic!("not started")
                    };
                    thread.id
                }
                // As another client starts it.
                false => daemon.start(send_id, None, &folder, None, None).await.unwrap().id(),
            };

            writer.write_all(&encode(&start)).await.unwrap();
            step(serving.as_mut()).await;
            // The start, carried out on its own, finds the thread.
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
            if follows {
                // The connection hands the start to the thread's follower, which has yet to run.
                step(serving.as_mut()).await;
            }
            delete_now(&daemon, &store, found);
            writer.write_all(&encode(&ClientMessage::List)).await.unwrap();
            let mut answers = Vec::new();
            while !matches!(answers.last(), Some(DaemonMessage::List { .. })) {
                answers.push(next(serving.as_mut(), &mut lines).await.unwrap());
            }

            let at = format!("follows: {follows}: {answers:?}");
            let fresh = answers.iter().find_map(|answer| match answer {
                DaemonMessage::Opened { thread } => Some((thread.id != found, thread.started_by == Some(send_id))),
                _ => None,
            });
            assert_eq!(fresh, Some((true, true)), "{at}");
            assert!(!answers.iter().any(|answer| matches!(answer, DaemonMessage::Refused { .. })), "{at}");
            let gone =
                answers.iter().any(|answer| matches!(answer, DaemonMessage::Gone { thread } if *thread == found));
            assert_eq!(gone, follows, "{at}");
        }
    }

    async fn next(
        serving: std::pin::Pin<&mut impl Future<Output = io::Result<()>>>,
        lines: &mut tokio::io::Lines<impl tokio::io::AsyncBufRead + Unpin>,
    ) -> Result<DaemonMessage, DecodeError> {
        tokio::select! {
            _ = serving => panic!("the connection ended"),
            line = tokio::time::timeout(Duration::from_secs(10), lines.next_line()) => {
                decode(&line.expect("the connection answered nothing").unwrap().expect("the connection ended"))
            }
        }
    }

    async fn step(mut future: std::pin::Pin<&mut impl Future>) {
        std::future::poll_fn(|context| {
            let _ = future.as_mut().poll(context);
            std::task::Poll::Ready(())
        })
        .await;
    }

    /// On a runtime of its own, so that nothing on the test's runs meanwhile.
    fn delete_now(daemon: &Daemon, store: &Store, id: ThreadId) {
        let thread = daemon.thread(id).unwrap();
        std::thread::scope(|scope| {
            let deleting = scope.spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                runtime.block_on(thread.delete(store.clone()))
            });
            deleting.join().unwrap().unwrap();
        });
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_line_the_client_never_ends_is_never_a_request() {
        for ended in [true, false] {
            let directory = TestDirectory::new();
            let git = crate::git::Git::with_settings("/dev/null");
            let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
            let terminals = crate::Terminals::with_shell(["/bin/false"]);
            let daemon = Arc::new(Daemon::open(Store::open(&directory.0).unwrap(), agents, git, terminals).unwrap());
            let folder = directory.0.to_str().unwrap().to_owned();
            let start = ClientMessage::Start {
                agent: None,
                folder,
                worktree: None,
                first: None,
                send_id: SendId::new().unwrap(),
            };
            let mut written = [encode(&Hello::current()), encode(&start)].concat();
            if !ended {
                assert_eq!(written.pop(), Some(b'\n'));
            }
            let (client, served) = tokio::io::duplex(1 << 16);
            let (mut reader, mut writer) = tokio::io::split(client);
            writer.write_all(&written).await.unwrap();
            writer.shutdown().await.unwrap();
            let mut read = Vec::new();
            let (served, copied) = tokio::join!(serve(served, &daemon), tokio::io::copy(&mut reader, &mut read));
            copied.unwrap();

            let answers = String::from_utf8(read).unwrap().lines().count() - 1;
            assert_eq!((daemon.list().0.len(), answers), (usize::from(ended), usize::from(ended)), "ended: {ended}");
            let cut = served.map_err(|error| error.to_string());
            let said = if ended { Ok(()) } else { Err("the client went away part way through its line 2".to_owned()) };
            assert_eq!(cut, said, "the connection ended otherwise");
        }
    }

    #[tokio::test]
    async fn a_client_line_that_cannot_be_read_is_reported_by_where_and_how_never_by_what_it_holds() {
        let directory = TestDirectory::new();
        let git = crate::git::Git::with_settings("/dev/null");
        let terminals = crate::Terminals::with_shell(["/bin/false"]);
        let daemon = Arc::new(Daemon::open(Store::open(&directory.0).unwrap(), Agents::new(), git, terminals).unwrap());
        let damaged = [
            r#"{"type":"MARKER-7Q"}"#,
            r#"{"type":"send","thread":"MARKER-7Q","text":"x"}"#,
            r#"{"type":"send","thread":1,"text":"MARKER-7Q"#,
        ];
        let mut wrong = Vec::new();
        for line in damaged {
            let (client, served) = tokio::io::duplex(4096);
            let (mut reader, mut writer) = tokio::io::split(client);
            let hello = format!("{}{}\n", String::from_utf8(encode(&Hello::current())).unwrap(), line);
            writer.write_all(hello.as_bytes()).await.unwrap();
            drop(writer);
            let mut discarded = tokio::io::sink();
            let (failed, _) = tokio::join!(serve(served, &daemon), tokio::io::copy(&mut reader, &mut discarded));

            let error = failed.expect_err("the line was taken");

            for logged in [error.to_string(), format!("{error:?}")] {
                if logged.contains("MARKER") || !logged.contains("line 2") {
                    wrong.push(logged);
                }
            }
        }
        assert!(wrong.is_empty(), "these quote the line or do not say where:\n{}", wrong.join("\n"));
    }
}
