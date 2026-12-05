use super::threads::{Answer, Start, StartKind, ThreadRequest};
use super::{Connection, Hold};
use crate::daemon::no_such_thread;
use crate::github::Target;
use crate::thread::{ForkAt, SentMessage};
use lithium_protocol::{ClientMessage, DaemonMessage, RetitleOutcome};
use std::io;
use tokio::io::AsyncWrite;

impl<W: AsyncWrite + Unpin> Connection<'_, W> {
    /// Says, for each message a client sends, how it is carried out, and so when its answer comes: by the kind it is
    /// handed to, or written here before the next line is read.
    pub(super) async fn take(&mut self, message: ClientMessage) -> io::Result<()> {
        let daemon = self.daemon;
        match message {
            ClientMessage::Start { agent, folder, worktree, first, send_id } => {
                self.start(Start { send_id, making: StartKind::Thread { agent, folder, worktree, first } })
            }
            ClientMessage::Fork { thread, reply, send_id } => {
                self.start(Start { send_id, making: StartKind::Fork { thread, at: ForkAt::Reply(reply) } })
            }
            ClientMessage::SideChat { thread, send_id } => {
                self.start(Start { send_id, making: StartKind::Fork { thread, at: ForkAt::SideChat } })
            }
            ClientMessage::Delete { thread, remove_worktree } => {
                let daemon = daemon.clone();
                self.act(async move {
                    match daemon.delete(thread, remove_worktree).await {
                        Ok(not_removed) => DaemonMessage::Deleted { thread, not_removed },
                        Err(reason) => DaemonMessage::Refused { reason },
                    }
                })
            }
            ClientMessage::AddProject { folder } => {
                let daemon = daemon.clone();
                self.act(async move { project_answer(daemon.add_project(folder).await) })
            }
            ClientMessage::NoProject => {
                let daemon = daemon.clone();
                self.act(async move { project_answer(daemon.no_project().await) })
            }
            ClientMessage::ProjectFromThread { thread } => {
                let daemon = daemon.clone();
                self.act(async move { project_answer(daemon.project_from_thread(thread).await) })
            }
            ClientMessage::RenameProject { project, title } => {
                let daemon = daemon.clone();
                self.act(async move { project_answer(daemon.rename_project(project, title).await) })
            }
            ClientMessage::SetProjectDefaults { project, defaults } => {
                let daemon = daemon.clone();
                self.act(async move { project_answer(daemon.set_project_defaults(project, defaults).await) })
            }
            ClientMessage::SetProjectActions { project, actions } => {
                let daemon = daemon.clone();
                self.act(async move { project_answer(daemon.set_project_actions(project, actions).await) })
            }
            ClientMessage::RemoveProject { project } => {
                let daemon = daemon.clone();
                self.act(async move {
                    match daemon.remove_project(project).await {
                        Ok(()) => DaemonMessage::ProjectRemoved { project },
                        Err(reason) => DaemonMessage::Refused { reason },
                    }
                })
            }

            ClientMessage::Open { thread: id } => {
                let opened = daemon.open_thread(id).ok_or_else(|| no_such_thread(id));
                if let Answer::Now(answer) = self.opened_answer(ThreadRequest::Open, opened) {
                    self.writer.send(&*answer).await?;
                }
            }
            ClientMessage::Leave { thread: id } => {
                if let Some(follower) = self.following.remove(&id) {
                    follower.task.abort();
                    self.hold = Some(Hold::Leaving(follower.task.id()));
                }
            }
            ClientMessage::List => self.list().await?,
            ClientMessage::Schedules => self.schedules(),
            ClientMessage::OpenTerminal { thread: id, number, size, following } => {
                self.leave_terminal((id, number));
                let opened = daemon.open_terminal(id, number, size);
                self.take_terminal((id, number), following, opened).await?
            }
            ClientMessage::FollowTerminal { thread: id, number, terminal, size, following } => {
                self.leave_terminal((id, number));
                let opened = daemon.follow_terminal(id, number, terminal, size);
                self.take_terminal((id, number), following, opened).await?
            }
            ClientMessage::LeaveTerminal { thread: id, number } => self.leave_terminal((id, number)),
            // A connection that follows the terminal goes on following it, so that it is told the terminal ended.
            ClientMessage::CloseTerminal { thread: id, number } => daemon.close_terminal(id, number),
            // Only while the client follows the terminal: input after it left goes nowhere.
            ClientMessage::TerminalInput { thread: id, number, bytes, reply } => {
                if let Some((terminal, _)) = self.terminals.get(&(id, number)) {
                    terminal.type_in(&bytes.0, reply);
                }
            }
            ClientMessage::ResizeTerminal { thread: id, number, size } => {
                if let Some((terminal, _)) = self.terminals.get(&(id, number)) {
                    terminal.resize(size);
                }
            }

            // A client may name a thread another client has just deleted.
            ClientMessage::Send { thread: id, text, send_id, selection, steer, attachments } => {
                let Some(thread) = daemon.thread(id) else { return Ok(()) };
                // Kept before the message is sent, since the message refers to them.
                let kept = crate::attachments::keep(daemon.store(), id, attachments).await;
                let sent = kept.and_then(|kept| {
                    let (chosen, unattended) = (selection.clone(), false);
                    let message =
                        SentMessage { text, send_id, selection: chosen, steer, attachments: kept, unattended };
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
                });
                if let Err(reason) = sent {
                    self.writer.send(&DaemonMessage::NotKept { thread: id, send_id, reason }).await?;
                }
            }
            ClientMessage::SendNow { thread: id, item, turn } => {
                if let Some(thread) = daemon.thread(id) {
                    thread.send_now(item, turn);
                }
            }
            ClientMessage::EditWaiting { thread: id, item, text } => {
                let Some(thread) = daemon.thread(id) else { return Ok(()) };
                if let Err(reason) = thread.edit_waiting(item, text.clone()) {
                    let text = Some(text);
                    self.writer.send(&DaemonMessage::NotChanged { thread: id, item, text, reason }).await?;
                }
            }
            ClientMessage::RemoveWaiting { thread: id, item } => {
                let Some(thread) = daemon.thread(id) else { return Ok(()) };
                if let Err(reason) = thread.remove_waiting(item) {
                    self.writer.send(&DaemonMessage::NotChanged { thread: id, item, text: None, reason }).await?;
                }
            }
            ClientMessage::Interrupt { thread: id, turn } => {
                if let Some(thread) = daemon.thread(id) {
                    thread.interrupt_holding(turn);
                }
            }
            ClientMessage::Stop { thread: id } => {
                if let Some(thread) = daemon.thread(id) {
                    crate::delegation::stop(daemon, &thread);
                }
            }
            ClientMessage::Resume { thread: id } => {
                if let Some(thread) = daemon.thread(id) {
                    thread.resume();
                }
            }
            ClientMessage::Answer { thread: id, item, answer } => {
                if let Some(thread) = daemon.thread(id) {
                    thread.answer(item, answer);
                }
            }
            ClientMessage::Reply { thread: id, item, question, reply } => {
                if let Some(thread) = daemon.thread(id) {
                    thread.reply(item, question, reply);
                }
            }
            ClientMessage::Seen { thread: id, turn } => {
                if let Some(thread) = daemon.thread(id) {
                    thread.seen(turn);
                }
            }
            ClientMessage::MarkUnread { thread: id } => {
                if let Some(thread) = daemon.thread(id) {
                    thread.mark_unread();
                }
            }
            ClientMessage::Look { thread: id } => daemon.look(id),
            ClientMessage::SetWriter { writer } => daemon.set_writer(writer),
            ClientMessage::SetDefaultMode { mode } => daemon.set_default_mode(mode),
            ClientMessage::Organize { thread: id, change } => {
                let answer = match daemon.organize(id, change) {
                    Ok(()) => DaemonMessage::Organized { thread: id },
                    Err(reason) => DaemonMessage::Refused { reason },
                };
                self.writer.send(&answer).await?;
            }
            ClientMessage::ChangeAccount { change } => {
                let answer = match daemon.change_account(change) {
                    Ok(account) => DaemonMessage::AccountChanged { account },
                    Err(reason) => DaemonMessage::Refused { reason },
                };
                self.writer.send(&answer).await?;
            }

            ClientMessage::StopSubagent { thread: id, task } => {
                let stopping = daemon.stop_subagent(id, task);
                self.read(async move {
                    stopping.await.err().map(|reason| DaemonMessage::NotStopped { thread: id, task, reason })
                });
            }
            ClientMessage::Rewind { thread: id, message, files } => {
                let rewinding = daemon.rewind(id, message, files);
                self.read(async move {
                    rewinding.await.err().map(|reason| DaemonMessage::NotRewound { thread: id, message, reason })
                });
            }
            ClientMessage::Worktree { thread } => {
                let removable = daemon.removable(thread);
                self.read(async move { DaemonMessage::Worktree { thread, removable: removable.await } });
            }
            ClientMessage::Repositories { request } => {
                let repositories = daemon.repositories();
                self.read(async move { DaemonMessage::Repositories { request, projects: repositories.await } });
            }
            ClientMessage::Models { agent } => {
                let models = daemon.models(agent.clone());
                self.read(async move { DaemonMessage::Models { agent, models: models.await } });
            }
            ClientMessage::Content { sha256 } => {
                let content = daemon.content(sha256);
                self.read(async move {
                    match content.await {
                        Ok(text) => DaemonMessage::Content { sha256, text },
                        Err(reason) => DaemonMessage::NoContent { sha256, reason },
                    }
                });
            }
            ClientMessage::Commands { agent, folder } => {
                let commands = daemon.commands(&agent, &folder);
                self.read(async move { DaemonMessage::Commands { agent, folder, commands: commands.await } });
            }
            ClientMessage::Files { folder, query, request } => {
                let found = daemon.files(&folder, query);
                self.read(async move {
                    let (entries, truncated) = found.await;
                    DaemonMessage::Files { request, entries, truncated }
                });
            }
            ClientMessage::Head { folder } => {
                let standing = daemon.standing(&folder);
                self.read(async move { DaemonMessage::Head { folder, standing: standing.await } });
            }
            ClientMessage::Branches { folder } => {
                let listed = daemon.branches(&folder);
                self.read(async move { DaemonMessage::Branches { folder, listed: listed.await } });
            }
            ClientMessage::Browse { path, from, request } => {
                self.read(async move {
                    DaemonMessage::Browsed { request, listed: crate::browse::listed(path, from).await }
                });
            }
            ClientMessage::Search { query, request } => {
                let found = daemon.search(query);
                self.read(async move {
                    let found = found.await;
                    DaemonMessage::Found { request, threads: found.threads, messages: found.messages }
                });
            }
            ClientMessage::GitStatus { thread: id, request } => {
                let outbox = self.outbox.clone();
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
                match daemon.git_status(id, tell) {
                    Some(telling) => {
                        self.read(async move {
                            telling.await;
                            None::<DaemonMessage>
                        });
                    }
                    None => {
                        let reason = no_such_thread(id);
                        self.writer.send(&DaemonMessage::NoGitStatus { thread: id, request, reason }).await?;
                    }
                }
            }
            ClientMessage::PullRequest { thread: id, request, host, repository, number } => {
                match daemon.pull_request(id, &host, &repository, number) {
                    Some(read) => {
                        self.read(async move {
                            match read.await {
                                Ok(read) => {
                                    DaemonMessage::PullRequest { thread: id, request, pull_request: Box::new(read) }
                                }
                                Err(reason) => DaemonMessage::NoPullRequest { thread: id, request, reason },
                            }
                        });
                    }
                    None => {
                        let reason = no_such_thread(id);
                        self.writer.send(&DaemonMessage::NoPullRequest { thread: id, request, reason }).await?;
                    }
                }
            }
            ClientMessage::PullRequestDiff { thread: id, request, host, repository, number, page } => {
                match daemon.pull_request_diff(id, &host, &repository, number, page) {
                    Some(read) => {
                        self.read(async move {
                            match read.await {
                                Ok((diff, more)) => DaemonMessage::PullRequestDiff { thread: id, request, diff, more },
                                Err(reason) => DaemonMessage::NoPullRequestDiff { thread: id, request, reason },
                            }
                        });
                    }
                    None => {
                        let reason = no_such_thread(id);
                        self.writer.send(&DaemonMessage::NoPullRequestDiff { thread: id, request, reason }).await?;
                    }
                }
            }
            ClientMessage::File { thread: id, request, path } => match daemon.file(id, path) {
                Some(read) => {
                    self.read(async move {
                        match read.await {
                            Ok(text) => DaemonMessage::File { thread: id, request, text },
                            Err(reason) => DaemonMessage::NoFile { thread: id, request, reason },
                        }
                    });
                }
                None => {
                    self.writer.send(&DaemonMessage::NoFile { thread: id, request, reason: no_such_thread(id) }).await?
                }
            },
            ClientMessage::Diff { thread: id, request, turn } => {
                if let Some(earlier) = self.diffing.take() {
                    earlier.abort();
                }
                match daemon.diff(id, turn) {
                    Some(diff) => {
                        self.diffing = Some(self.read(async move {
                            match diff.await {
                                Ok(diff) => DaemonMessage::Diff { thread: id, request, diff },
                                Err(reason) => DaemonMessage::NoDiff { thread: id, request, reason },
                            }
                        }));
                    }
                    None => {
                        let reason = no_such_thread(id);
                        self.writer.send(&DaemonMessage::NoDiff { thread: id, request, reason }).await?;
                    }
                }
            }

            ClientMessage::RegenerateTitle { thread: id } => match daemon.thread(id) {
                Some(thread) => {
                    let retitling = crate::naming::title_again(daemon.clone(), thread);
                    self.detach(async move {
                        retitling.await.map(|retitled| DaemonMessage::Retitled { thread: id, retitled })
                    });
                }
                // Answered when the writing ends, not in turn, so a `Refused` would seem to answer another question.
                None => {
                    let retitled = RetitleOutcome::Failed { reason: no_such_thread(id) };
                    self.writer.send(&DaemonMessage::Retitled { thread: id, retitled }).await?;
                }
            },
            // A run asked for goes on whether or not the client stays.
            ClientMessage::Schedule { request, act } => {
                let daemon = daemon.clone();
                self.detach(async move {
                    let refused = crate::schedules::act(&daemon, act).await.err();
                    DaemonMessage::ScheduleActed { request, refused }
                });
            }
            // A commit or a push cut off part way would leave the repository as no one asked.
            ClientMessage::GitAct { thread: id, request, act } => match daemon.acting(id) {
                Some(acting) => {
                    let telling = self.outbox.clone();
                    self.detach(async move {
                        let progress = move |step: &str| {
                            let step = DaemonMessage::GitProgress { thread: id, request, step: step.to_owned() };
                            let _ = telling.try_send(step);
                        };
                        match crate::git_actions::act(acting, act, progress).await {
                            Ok(done) => DaemonMessage::GitActed { thread: id, request, done },
                            Err(failed) => {
                                let title = failed.title.to_owned();
                                DaemonMessage::GitFailed { thread: id, request, title, reason: failed.reason }
                            }
                        }
                    });
                }
                None => {
                    let (title, reason) = ("Action failed".to_owned(), no_such_thread(id));
                    self.writer.send(&DaemonMessage::GitFailed { thread: id, request, title, reason }).await?;
                }
            },
            // A checkout cut off part way would leave the folder half moved.
            ClientMessage::Switch { folder, branch, create } => {
                let (switching, outbox) = (daemon.switch(&folder, branch.clone(), create), self.outbox.clone());
                self.detach(async move {
                    let (switched, standing) = switching.await;
                    let _ = outbox.send(DaemonMessage::Head { folder: folder.clone(), standing }).await;
                    DaemonMessage::Switched { folder, branch, refused: switched.err() }
                });
            }
            // A change cut off part way would leave the key or the teams as no one asked.
            ClientMessage::Linear { request, ask } => {
                let daemon = daemon.clone();
                self.detach(async move {
                    DaemonMessage::Linear { request, answer: crate::linear::answer(daemon, ask).await }
                });
            }
            // A merge or a reply the user asked for runs to its end whoever is left to hear it.
            ClientMessage::PullRequestAct { thread: id, request, host, repository, number, act } => {
                let Some(thread) = daemon.thread(id) else {
                    let reason = no_such_thread(id);
                    return self.writer.send(&DaemonMessage::PullRequestNotActed { thread: id, request, reason }).await;
                };
                let Some(target) = Target::of(&host, &repository, number) else {
                    let reason = format!("{repository} names no repository on GitHub.");
                    return self.writer.send(&DaemonMessage::PullRequestNotActed { thread: id, request, reason }).await;
                };
                let daemon = daemon.clone();
                self.detach(async move {
                    match crate::pull_requests::act(&daemon, &thread, &target, act).await {
                        Ok(acted) => DaemonMessage::PullRequestActed { thread: id, request, acted },
                        Err(reason) => DaemonMessage::PullRequestNotActed { thread: id, request, reason },
                    }
                });
            }
        }
        Ok(())
    }
}

fn project_answer(done: Result<lithium_protocol::Project, String>) -> DaemonMessage {
    match done {
        Ok(project) => DaemonMessage::Project { project },
        Err(reason) => DaemonMessage::Refused { reason },
    }
}
