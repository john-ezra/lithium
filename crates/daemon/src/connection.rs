use crate::daemon::{Daemon, Opened, no_such_thread};
use crate::delegation::remote;
use crate::machines::{Answered, carry};
use crate::terminal::{Feed, Following};
use crate::thread::{ListChange, Sent, Thread};
use lithium_protocol::machines::{MachinesAnswer, MachinesHello, Opening, ReachableBy};
use lithium_protocol::{
    ClientMessage, DaemonMessage, DecodeError, Hello, NewWorktree, Retitled, SendId, TerminalEvent, ThreadEvent,
    ThreadId, decode, encode,
};
use serde::Serialize;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinHandle, JoinSet};

/// How many messages of the threads and the list a client follows may wait for its socket. Beyond that a thread's
/// events back up in its own feed, and the list's changes in the list's, so a client that cannot keep up falls behind
/// there and is sent a fresh snapshot, or the whole list.
const MESSAGES_IN_FLIGHT: usize = 16;

/// Serves one client over `stream`, whatever carries it, until the client leaves, abruptly or not: as `daemon`'s threads, or
/// as its tools if its first line opens the tools protocol, or as its machines if its first line opens that. A client
/// whose hello names another version gets the daemon's hello and nothing more.
pub async fn serve(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>) -> io::Result<()> {
    served(stream, daemon, false).await
}

/// Serves a client that came over a link from another machine as [`serve`] does, but for the machines protocol, which
/// it is not served.
pub async fn serve_linked(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>) -> io::Result<()> {
    served(stream, daemon, true).await
}

async fn served(stream: impl AsyncRead + AsyncWrite, daemon: &Arc<Daemon>, linked: bool) -> io::Result<()> {
    match exchange(stream, daemon, linked).await {
        Err(error) if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) => Ok(()),
        result => result,
    }
}

/// Serves a client as [`serve`] does.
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
    // The diff the client asked for last, while it is being read, each question of a thread's worktree, while Git
    // counts what it holds, the models, commands, and files it asked for. Each is answered once it is read, after whatever came
    // between, which is why its answer names what it answers. A diff ends the diff before it, and the connection's end
    // ends them all, each ending every `git` still reading for it.
    let mut reading = JoinSet::new();
    let mut asked: Option<AbortHandle> = None;
    // Each thread the connection follows, by what hands its follower a start of it sent again.
    let mut following = HashMap::new();
    // Brings back each start that found its thread and went unanswered, as the thread was gone by then.
    let (back, mut returned) = mpsc::unbounded_channel();
    // The terminals the connection follows, by their threads, each with the task that hands on its changes.
    let mut terminals: HashMap<ThreadId, (Following, AbortHandle)> = HashMap::new();
    // Whether the connection follows the list.
    let mut listing = false;
    // Whether the connection follows the scheduled tasks.
    let mut scheduling = false;
    // A start under way, which runs on its own, so that a client that leaves cuts nothing short. While one is, the
    // client's next lines wait, so that every answer still comes in the order asked, and what it follows still
    // reaches it.
    let mut starting: Option<Starting> = None;
    // A deletion, or a change to a project, which runs on its own as a start does, and holds the client's next lines
    // as one does, until its answer is written.
    let mut acting: Option<JoinHandle<DaemonMessage>> = None;
    // A start whose answer is to come later, from the follower of its thread among the thread's events, or from the
    // start carried out afresh, which holds the client's next lines as a start under way does, until its answer is
    // written or it comes back unanswered.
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
            line = lines.next_line(), if starting.is_none() && acting.is_none() && answering.is_none() => {
                let Some(line) = line? else {
                    return Ok(());
                };
                let opened = match decode(&line).map_err(|error| unreadable(lines.number, error))? {
                    ClientMessage::Start { agent, folder, worktree, first, send_id } => {
                        let start = Start { agent, folder, worktree, first, send_id };
                        starting = Some(Starting::carried_out(daemon, start));
                        continue;
                    }
                    ClientMessage::Open { thread: id } => {
                        daemon.open_thread(id).ok_or_else(|| no_such_thread(id))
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
                        // Answered as the writing ends, not in turn, so a refusal would answer another question.
                        let Some(thread) = daemon.thread(id) else {
                            let retitled = Retitled::Failed { reason: no_such_thread(id) };
                            writer.send(&DaemonMessage::Retitled { thread: id, retitled }).await?;
                            continue;
                        };
                        // Written to its end whether or not the client stays to hear of it, as T3 Code writes it.
                        let (retitling, outbox) = (crate::naming::title_again(daemon.clone(), thread), outbox.clone());
                        tokio::spawn(async move {
                            if let Some(retitled) = retitling.await {
                                let _ = outbox.send(DaemonMessage::Retitled { thread: id, retitled }).await;
                            }
                        });
                        continue;
                    }
                    // A client may name a thread another has just deleted, which it has yet to be told of.
                    ClientMessage::Send { thread: id, text, send_id, selection, steer, attachments } => {
                        let Some(thread) = daemon.thread(id) else { continue };
                        // Kept before the message, which refers to them, and in the order sent, as all that is sent.
                        let sent = match crate::attachments::keep(daemon.store(), id, attachments).await {
                            Ok(kept) => {
                                let (chosen, unattended) = (selection.clone(), false);
                                let message = Sent { text, send_id, selection: chosen, steer, attachments: kept, unattended };
                                let sent = crate::delegation::send(daemon, &thread, message, None);
                                // One sent again, after a link that dropped, is answered as it was, and starts nothing.
                                if let Ok(Some(_)) = &sent {
                                    if let Some(selection) = &selection {
                                        daemon.remember(&thread.runs_on().0, selection);
                                    }
                                    // What the user writes is what T3 Code counts as a project's activity.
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
                        let organized = daemon.thread(id).map_or_else(|| Err(no_such_thread(id)), |thread| {
                            thread.organize(change)
                        });
                        let answer = match organized {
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
                    // A run asked for goes on whether or not the client stays to hear of it, as a Git action does.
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
                    ClientMessage::OpenTerminal { thread: id, size, following } => {
                        if let Some((_, task)) = terminals.remove(&id) {
                            task.abort();
                        }
                        let opened = daemon.open_terminal(id, size);
                        if let Some(answer) = take_terminal(id, following, opened, &mut terminals, &mut followed, &outbox) {
                            writer.send(&answer).await?;
                        }
                        continue;
                    }
                    ClientMessage::FollowTerminal { thread: id, terminal, size, following } => {
                        if let Some((_, task)) = terminals.remove(&id) {
                            task.abort();
                        }
                        let opened = daemon.follow_terminal(id, terminal, size);
                        if let Some(answer) = take_terminal(id, following, opened, &mut terminals, &mut followed, &outbox) {
                            writer.send(&answer).await?;
                        }
                        continue;
                    }
                    ClientMessage::LeaveTerminal { thread: id } => {
                        if let Some((_, task)) = terminals.remove(&id) {
                            task.abort();
                        }
                        continue;
                    }
                    // A connection that follows it goes on following, and so is told it ended, as every other is.
                    ClientMessage::CloseTerminal { thread: id } => {
                        daemon.close_terminal(id);
                        continue;
                    }
                    // A client may type into a terminal, or resize it, only while it follows it; what comes after it
                    // left, as it left, goes nowhere.
                    ClientMessage::TerminalInput { thread: id, bytes, reply } => {
                        if let Some((terminal, _)) = terminals.get(&id) {
                            terminal.type_in(&bytes.0, reply);
                        }
                        continue;
                    }
                    ClientMessage::ResizeTerminal { thread: id, size } => {
                        if let Some((terminal, _)) = terminals.get(&id) {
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
                        // An action runs to its end whether or not the client stays to hear of it, as a commit or a
                        // push cut off part way would leave the repository as no one asked.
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
                        // A move runs to its end whether or not the client stays to hear of it, as a checkout cut off
                        // part way would leave the folder half moved.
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
                        // A change runs to its end whether or not the client stays, as one cut off part way would
                        // leave the key or the teams as no one asked.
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
                    ClientMessage::Diff { thread: id, request, turn } => {
                        if let Some(earlier) = asked.take() {
                            earlier.abort();
                        }
                        // A client may name a thread another has just deleted.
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
            Some(done) = followed.join_next(), if !followed.is_empty() => {
                if let Ok(Some(gone)) = done {
                    following.remove(&gone);
                }
            }
            Some(_) = reading.join_next(), if !reading.is_empty() => {}
        }
    }
}

/// The answer to a change to a project that came to `done`.
fn project_answer(done: Result<lithium_protocol::Project, String>) -> DaemonMessage {
    match done {
        Ok(project) => DaemonMessage::Project { project },
        Err(reason) => DaemonMessage::Refused { reason },
    }
}

/// What writes to the client.
pub(crate) struct Writer<W> {
    half: W,
}

impl<W: AsyncWrite + Unpin> Writer<W> {
    pub(crate) fn new(half: W) -> Self {
        Self { half }
    }

    /// Writes `message` to the client as a line.
    pub(crate) async fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
        self.half.write_all(&encode(message)).await
    }
}

/// A start as the client asked for it.
#[derive(Clone)]
struct Start {
    agent: Option<String>,
    folder: String,
    worktree: Option<NewWorktree>,
    first: Option<String>,
    send_id: SendId,
}

/// A start under way, and what it was asked to do, to hand on with its answer.
struct Starting {
    start: Start,
    task: JoinHandle<Result<Arc<Thread>, String>>,
}

impl Starting {
    /// `start` carried out by `daemon`, on its own.
    fn carried_out(daemon: &Arc<Daemon>, start: Start) -> Self {
        let daemon = daemon.clone();
        let Start { agent, folder, worktree, first, send_id } = start.clone();
        let task = tokio::spawn(async move {
            daemon.start(send_id, agent.as_deref(), &folder, worktree.as_ref(), first.as_deref()).await
        });
        Self { start, task }
    }
}

/// A start that found its thread, until it is answered with the thread as it stands then: by the connection, or, on
/// a connection that follows the thread already, by the thread's follower, among the thread's events. One dropped
/// unanswered, however that comes, the thread gone before it could be answered, its follower ended before reading
/// it, or never reached, is a start not yet made: it goes back to the connection, which carries it out afresh, as it
/// would a start sent once the thread was deleted.
struct Unanswered {
    start: Option<Start>,
    back: mpsc::UnboundedSender<Start>,
}

impl Unanswered {
    /// Takes it that the start has been answered.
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

/// What a client asked for that answers with a thread: a start, with where one that goes unanswered goes back to, or
/// an open.
enum Asked<'a> {
    Start(Start, &'a mpsc::UnboundedSender<Start>),
    Open,
}

/// The answer to a start or an open.
enum Answer {
    /// To be written now.
    Now(Box<DaemonMessage>),
    /// A start's, to come later: from the follower of the thread, which writes it in its place among the thread's
    /// events, or, the start having gone unanswered, from the start carried out afresh.
    Handed(ThreadId),
}

impl Answer {
    fn now(message: DaemonMessage) -> Self {
        Self::Now(Box::new(message))
    }
}

/// The answer to what the client `asked` that came to `opened`: the thread, which the connection then follows, handing
/// its changes to `outbox`, or why not. An open of a thread deleted since is refused; a start of one goes unanswered,
/// to be carried out afresh. The connection follows a thread once: an open of one it follows already is refused, and a
/// start sent again of one is handed to the thread's follower to answer, as the client's copy then begins again. A
/// follower that no longer reads has ended, and its thread is followed no more.
fn opened_answer(
    asked: Asked,
    opened: Result<Arc<Thread>, String>,
    following: &mut HashMap<ThreadId, mpsc::UnboundedSender<Unanswered>>,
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
            if let Some(again) = following.get(&id) {
                if again.send(unanswered).is_err() {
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

/// Follows `thread`, handing its changes to `outbox`, and returns it as it stands, unless it has been deleted.
fn follow_thread(
    thread: Arc<Thread>,
    following: &mut HashMap<ThreadId, mpsc::UnboundedSender<Unanswered>>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) -> Option<lithium_protocol::Thread> {
    let (snapshot, events) = thread.subscribe()?;
    let (again, asked_again) = mpsc::unbounded_channel();
    following.insert(thread.id(), again);
    followed.spawn(follow(thread, events, asked_again, outbox.clone()));
    Some(snapshot)
}

/// Whether `message`, just written, answers a start of `thread` sent again, which its follower writes.
fn answers_again(message: &DaemonMessage, thread: ThreadId) -> bool {
    matches!(message, DaemonMessage::Opened { thread: whole } if whole.id == thread)
}

/// Serves a client that speaks the machines protocol, its hello being `hello`, until it leaves, answering each request
/// in turn. One whose hello names another version of it gets the daemon's hello and nothing more.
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

/// What a client writes, read a line at a time, each line a request only once its newline has come.
pub(crate) struct Lines<R> {
    reader: BufReader<R>,
    /// The line being read, as much of it as has been taken from `reader`.
    partial: Vec<u8>,
    /// How many lines have been read, counting the client's hello as the first.
    number: u64,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self { reader: BufReader::new(reader), partial: Vec::new(), number: 0 }
    }

    /// The next line, without its line ending, or `None` once the client's input has ended. A line the input ends
    /// part way through was cut short, as by the client going away as it wrote it, and is never read, so that a
    /// client can know that a line it did not write whole asked nothing. Dropped before it returns, it has lost
    /// nothing.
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

/// The failure of the client's line `number`, counting its hello as the first, which says where and how it failed
/// but not what it held, since the failure goes to the daemon's log.
fn unreadable(number: u64, error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the client's line {number} is {error}"))
}

/// Hands each change to `thread` to the connection's `outbox`, and a fresh snapshot instead of the changes the
/// connection fell too far behind to receive, until the thread is deleted, which it says last, returning the thread
/// then, as the connection no longer follows it. Each start of the thread sent again that `asked_again` hands it, it
/// answers with the thread as it stands then, in place of what it had yet to hand on, which the answer holds, as a
/// fresh snapshot does; one it cannot, the thread being gone, or has yet to read when it ends, it drops unanswered.
async fn follow(
    thread: Arc<Thread>,
    mut events: broadcast::Receiver<ThreadEvent>,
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

/// Follows the terminal of `thread` as the client's following numbered `following`, as `opened` says: hands its
/// changes to `outbox` from a task of `followed`, kept among the connection's `terminals`; or returns the answer that
/// says why not, to be written at once.
fn take_terminal(
    thread: ThreadId,
    following: u64,
    opened: Option<Opened>,
    terminals: &mut HashMap<ThreadId, (Following, AbortHandle)>,
    followed: &mut JoinSet<Option<ThreadId>>,
    outbox: &mpsc::Sender<DaemonMessage>,
) -> Option<DaemonMessage> {
    let event = match opened {
        Some(Opened::Terminal(terminal, feed)) => {
            let task = followed.spawn(follow_terminal(thread, following, feed, outbox.clone()));
            terminals.insert(thread, (terminal, task));
            return None;
        }
        Some(Opened::Ended) => TerminalEvent::Ended,
        Some(Opened::Failed(reason)) => TerminalEvent::Failed { reason },
        // A client may name a thread another has just deleted.
        None => TerminalEvent::Failed { reason: no_such_thread(thread) },
    };
    Some(DaemonMessage::Terminal { thread, following, event })
}

/// Hands what `feed` hands on of the terminal of `thread` to the connection's `outbox`, as of the client's following
/// numbered `following`, until it has said the terminal ended, which a terminal does as its thread is deleted too.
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

/// Hands each change to the daemon's list to the connection's `outbox`, and the whole list instead of the changes the
/// connection fell too far behind to receive.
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

/// Sends this machine's group, and its codes yet to be used, to `outbox` at each change that `changes` tells of, until
/// the connection ends. A roster that cannot be read is not sent, and the next change sends it.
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

/// Sends how this machine can be reached to `outbox` at each change to it that `changes` tells of, until the
/// connection ends.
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

/// Sends the scheduled tasks to `outbox` as they stand, and again at each change to them, until the connection ends.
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

    /// A start sent again that its thread's follower is handed while it waits to say the thread is gone, and so
    /// never reads, comes back to the connection unanswered once the follower ends, to be carried out afresh.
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
        let start = Start { agent: None, folder: "/".to_owned(), worktree: None, first: None, send_id };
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

    /// A start that found its thread, which is deleted before the start is answered, is a start not yet made, and is
    /// carried out afresh, whether the connection follows the thread already, its follower holding the start, or
    /// follows nothing: the client is answered with a new thread of that start, then with what it asks after it.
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

    /// The next message the daemon writes to `lines`, while `serving` serves the connection, or why it is none.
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

    /// Polls `future` once, as far as it goes without waiting.
    async fn step(mut future: std::pin::Pin<&mut impl Future>) {
        std::future::poll_fn(|context| {
            let _ = future.as_mut().poll(context);
            std::task::Poll::Ready(())
        })
        .await;
    }

    /// Deletes the thread `id` of `daemon`'s, whose store is `store`, at once: on a runtime of its own, so that
    /// nothing on the test's runs meanwhile.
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

    /// A request is a line ended with its newline. A client that goes away part way through writing one, its newline
    /// included, has asked nothing by it, so a client that cannot tell how much of a line it wrote can tell whether it
    /// was a request.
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

    /// What a connection fails with goes to the daemon's log, which holds no conversation content, so it says what
    /// kind of line could not be read and where, never what the line held.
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
