use super::threads::{Answer, Start, StartKind, ThreadRequest};
use super::Connection;
use crate::daemon::no_such_thread;
use crate::github::Target;
use crate::pull_requests;
use crate::thread::{ForkAt, SentMessage};
use lithium_protocol::{ClientMessage, DaemonLine, DaemonMessage, RequestId, RetitleOutcome};
use std::io;
use std::path::Path;
use tokio::io::AsyncWrite;

impl<W: AsyncWrite + Unpin> Connection<'_, W> {
    /// Says, for each message a client sends, how it is carried out, and so when its answer comes: by the way it is
    /// handed to, or written here before the next line is read. Every answer carries `request`.
    pub(super) async fn take(&mut self, request: RequestId, message: ClientMessage) -> io::Result<()> {
        let daemon = self.daemon;
        match message {
            ClientMessage::Start { agent, folder, worktree, first, send_id } => {
                self.start(request, Start { send_id, making: StartKind::Thread { agent, folder, worktree, first } })
            }
            ClientMessage::Fork { thread, reply, send_id } => {
                self.start(request, Start { send_id, making: StartKind::Fork { thread, at: ForkAt::Reply(reply) } })
            }
            ClientMessage::SideChat { thread, send_id } => {
                self.start(request, Start { send_id, making: StartKind::Fork { thread, at: ForkAt::SideChat } })
            }
            ClientMessage::Delete { thread, remove_worktree } => {
                let daemon = daemon.clone();
                self.detach(request, async move {
                    match daemon.delete(thread, remove_worktree).await {
                        Ok(not_removed) => DaemonMessage::Deleted { thread, not_removed },
                        Err(reason) => DaemonMessage::Refused { reason },
                    }
                })
            }
            ClientMessage::AddProject { folder } => {
                let projects = daemon.projects().clone();
                self.detach(request, async move { project_answer(projects.add(folder).await) })
            }
            ClientMessage::NoProject => {
                let daemon = daemon.clone();
                self.detach(request, async move { project_answer(daemon.scratch().project(daemon.git(), daemon.projects()).await) })
            }
            ClientMessage::ProjectFromThread { thread } => {
                let daemon = daemon.clone();
                self.detach(request, async move { project_answer(daemon.project_from_thread(thread).await) })
            }
            ClientMessage::RenameProject { project, title } => {
                let projects = daemon.projects().clone();
                self.detach(request, async move { project_answer(projects.rename(project, title).await) })
            }
            ClientMessage::SetProjectDefaults { project, defaults } => {
                let projects = daemon.projects().clone();
                self.detach(request, async move { project_answer(projects.set_defaults(project, defaults).await) })
            }
            ClientMessage::SetProjectActions { project, actions } => {
                let projects = daemon.projects().clone();
                self.detach(request, async move { project_answer(projects.set_actions(project, actions).await) })
            }
            ClientMessage::RemoveProject { project } => {
                let daemon = daemon.clone();
                self.detach(request, async move {
                    match daemon.remove_project(project).await {
                        Ok(()) => DaemonMessage::ProjectRemoved { project },
                        Err(reason) => DaemonMessage::Refused { reason },
                    }
                })
            }

            ClientMessage::Open { thread: id } => {
                let opened = daemon.open_thread(id).ok_or_else(|| no_such_thread(id));
                if let Answer::Now(answer) = self.opened_answer(request, ThreadRequest::Open, opened) {
                    self.answer(request, *answer).await?;
                }
            }
            ClientMessage::Leave { thread: id } => {
                if let Some(follower) = self.following.remove(&id) {
                    follower.task.abort();
                    self.leaving = Some(follower.task.id());
                }
            }
            ClientMessage::List => self.list(request).await?,
            ClientMessage::Schedules => self.schedules(request),
            ClientMessage::OpenTerminal { thread: id, number, size } => {
                self.leave_terminal((id, number));
                let opened = daemon.thread(id).and_then(|thread| daemon.terminals().open(&thread, number, size));
                self.take_terminal((id, number), request, opened).await?
            }
            ClientMessage::FollowTerminal { thread: id, number, terminal, size } => {
                self.leave_terminal((id, number));
                let opened = daemon.thread(id).map(|_| daemon.terminals().follow(id, number, terminal, size));
                self.take_terminal((id, number), request, opened).await?
            }
            ClientMessage::LeaveTerminal { thread: id, number } => self.leave_terminal((id, number)),
            // A connection that follows the terminal goes on following it, so that it is told the terminal ended.
            ClientMessage::CloseTerminal { thread: id, number } => {
                if daemon.thread(id).is_some() {
                    daemon.terminals().close(id, number);
                }
            }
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
                            daemon.remembered().remember(&thread.runs_on().0, selection);
                        }
                        daemon.projects().touch(thread.project());
                        crate::naming::title_first(daemon, &thread, send_id);
                    }
                    sent
                });
                if let Err(reason) = sent {
                    self.answer(request, DaemonMessage::NotKept { thread: id, send_id, reason }).await?;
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
                    self.answer(request, DaemonMessage::NotChanged { thread: id, item, text, reason }).await?;
                }
            }
            ClientMessage::RemoveWaiting { thread: id, item } => {
                let Some(thread) = daemon.thread(id) else { return Ok(()) };
                if let Err(reason) = thread.remove_waiting(item) {
                    self.answer(request, DaemonMessage::NotChanged { thread: id, item, text: None, reason }).await?;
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
            ClientMessage::Look { thread: id } => {
                if let Some(served) = daemon.served(id) {
                    served.head.read();
                }
            }
            ClientMessage::SetWriter { writer } => daemon.remembered().set_writer(writer, daemon.agents()),
            ClientMessage::SetDefaultMode { mode } => daemon.remembered().set_default_mode(mode),
            ClientMessage::Organize { thread: id, change } => {
                let answer = match daemon.organize(id, change) {
                    Ok(()) => DaemonMessage::Organized { thread: id },
                    Err(reason) => DaemonMessage::Refused { reason },
                };
                self.answer(request, answer).await?;
            }
            ClientMessage::ChangeAccount { change } => {
                let answer = match daemon.accounts().change(daemon.agents(), daemon.remembered(), change) {
                    Ok(account) => DaemonMessage::AccountChanged { account },
                    Err(reason) => DaemonMessage::Refused { reason },
                };
                self.answer(request, answer).await?;
            }

            ClientMessage::StopSubagent { thread: id, task } => {
                let natives = daemon.natives().clone();
                self.read(request, async move {
                    natives.stop(id, task).await.err().map(|reason| DaemonMessage::NotStopped {
                        thread: id,
                        task,
                        reason,
                    })
                });
            }
            ClientMessage::Rewind { thread: id, message, files } => {
                let rewinding = daemon.rewind(id, message, files);
                self.read(request, async move {
                    rewinding.await.err().map(|reason| DaemonMessage::NotRewound { thread: id, message, reason })
                });
            }
            ClientMessage::Worktree { thread } => {
                let removable = daemon.removable(thread);
                self.read(request, async move { DaemonMessage::Worktree { thread, removable: removable.await } });
            }
            ClientMessage::Repositories => {
                let repositories = daemon.projects().repositories(daemon.git());
                self.read(request, async move { DaemonMessage::Repositories { projects: repositories.await } });
            }
            ClientMessage::Models { agent } => {
                let models = daemon.agents().models(agent.clone());
                self.read(request, async move { DaemonMessage::Models { agent, models: models.await } });
            }
            ClientMessage::Content { sha256 } => {
                let content = daemon.store().text_of(sha256);
                self.read(request, async move {
                    match content.await {
                        Ok(text) => DaemonMessage::Content { sha256, text },
                        Err(reason) => DaemonMessage::NoContent { sha256, reason },
                    }
                });
            }
            ClientMessage::Commands { agent, folder } => {
                let commands = daemon.agents().commands(&agent, &folder);
                self.read(request, async move { DaemonMessage::Commands { agent, folder, commands: commands.await } });
            }
            ClientMessage::Files { folder, query } => {
                let git = daemon.git().clone();
                self.read(request, async move {
                    let (entries, truncated) = crate::files::find(&git, Path::new(&folder), &query).await;
                    DaemonMessage::Files { entries, truncated }
                });
            }
            ClientMessage::Head { folder } => {
                let git = daemon.git().clone();
                self.read(
                    request,
                    async move { DaemonMessage::Head { standing: git.standing(Path::new(&folder)).await, folder } },
                );
            }
            ClientMessage::Branches { folder } => {
                let git = daemon.git().clone();
                self.read(request, async move {
                    DaemonMessage::Branches { listed: git.branch_list(Path::new(&folder)).await, folder }
                });
            }
            ClientMessage::Browse { path, from } => {
                self.read(request, async move {
                    DaemonMessage::Browsed { listed: crate::browse::listed(path, from).await }
                });
            }
            ClientMessage::Search { query } => {
                let found = crate::search::search(daemon.threads(), daemon.projects().listed(|| ()).0, query);
                self.read(request, async move {
                    let found = found.await;
                    DaemonMessage::Found { threads: found.threads, messages: found.messages }
                });
            }
            ClientMessage::GitStatus { thread: id } => {
                let outbox = self.outbox.clone();
                let tell = move |status| {
                    let outbox = outbox.clone();
                    async move {
                        let answer = match status {
                            Ok(status) => DaemonMessage::GitStatus { thread: id, status },
                            Err(reason) => DaemonMessage::NoGitStatus { thread: id, reason },
                        };
                        let _ = outbox.send(DaemonLine::answer(request, answer)).await;
                    }
                };
                match daemon.thread(id) {
                    Some(thread) => {
                        let (git, syncing, folder) = (daemon.git().clone(), daemon.syncing().clone(), thread.folder());
                        self.read(request, async move {
                            crate::git_actions::tell_status(&git, Path::new(&folder), &syncing, tell).await;
                            None::<DaemonMessage>
                        });
                    }
                    None => {
                        let reason = no_such_thread(id);
                        self.answer(request, DaemonMessage::NoGitStatus { thread: id, reason }).await?;
                    }
                }
            }
            ClientMessage::PullRequest { thread: id, host, repository, number } => match daemon.thread(id) {
                Some(thread) => {
                    let read = pull_requests::detail(daemon.clone(), thread.folder(), host, repository, number);
                    self.read(request, async move {
                        match read.await {
                            Ok(read) => {
                                DaemonMessage::PullRequest { thread: id, pull_request: Box::new(read) }
                            }
                            Err(reason) => DaemonMessage::NoPullRequest { thread: id, reason },
                        }
                    });
                }
                None => {
                    let reason = no_such_thread(id);
                    self.answer(request, DaemonMessage::NoPullRequest { thread: id, reason }).await?;
                }
            },
            ClientMessage::PullRequestDiff { thread: id, host, repository, number, page } => {
                match daemon.thread(id) {
                    Some(thread) => {
                        let git = daemon.git().clone();
                        let read = pull_requests::changes(git, thread.folder(), host, repository, number, page);
                        self.read(request, async move {
                            match read.await {
                                Ok((diff, more)) => DaemonMessage::PullRequestDiff { thread: id, diff, more },
                                Err(reason) => DaemonMessage::NoPullRequestDiff { thread: id, reason },
                            }
                        });
                    }
                    None => {
                        let reason = no_such_thread(id);
                        self.answer(request, DaemonMessage::NoPullRequestDiff { thread: id, reason }).await?;
                    }
                }
            }
            ClientMessage::File { thread: id, path } => match daemon.thread(id) {
                Some(thread) => {
                    let read = crate::viewer::read(thread.folder(), path, daemon.store().home().userdata());
                    self.read(request, async move {
                        match read.await {
                            Ok(text) => DaemonMessage::File { thread: id, text },
                            Err(reason) => DaemonMessage::NoFile { thread: id, reason },
                        }
                    });
                }
                None => {
                    self.answer(request, DaemonMessage::NoFile { thread: id, reason: no_such_thread(id) }).await?
                }
            },
            ClientMessage::Diff { thread: id, turn } => {
                if let Some(earlier) = self.diffing.take() {
                    earlier.abort();
                }
                match daemon.served(id) {
                    Some(served) => {
                        let turn = turn.map(|turn| (turn, served.thread.ended_turn(turn)));
                        let diff = served.checkpoints.changes(served.thread.folder(), served.origin.started_at, turn);
                        self.diffing = Some(self.read(request, async move {
                            match diff.await {
                                Ok(diff) => DaemonMessage::Diff { thread: id, diff },
                                Err(reason) => DaemonMessage::NoDiff { thread: id, reason },
                            }
                        }));
                    }
                    None => {
                        let reason = no_such_thread(id);
                        self.answer(request, DaemonMessage::NoDiff { thread: id, reason }).await?;
                    }
                }
            }

            ClientMessage::RegenerateTitle { thread: id } => match daemon.thread(id) {
                Some(thread) => {
                    let retitling = crate::naming::title_again(daemon.clone(), thread);
                    self.detach(request, async move {
                        retitling.await.map(|retitled| DaemonMessage::Retitled { thread: id, retitled })
                    });
                }
                // Answered when the writing ends, not in turn, so a `Refused` would seem to answer another question.
                None => {
                    let retitled = RetitleOutcome::Failed { reason: no_such_thread(id) };
                    self.answer(request, DaemonMessage::Retitled { thread: id, retitled }).await?;
                }
            },
            // A run asked for goes on whether or not the client stays.
            ClientMessage::Schedule { act } => {
                let daemon = daemon.clone();
                self.detach(request, async move {
                    let refused = crate::schedules::act(&daemon, act).await.err();
                    DaemonMessage::ScheduleActed { refused }
                });
            }
            // A commit or a push cut off part way would leave the repository as no one asked.
            ClientMessage::GitAct { thread: id, act } => match daemon.acting(id) {
                Some(acting) => {
                    let telling = self.outbox.clone();
                    self.detach(request, async move {
                        let progress = move |step: &str| {
                            let step = DaemonMessage::GitProgress { thread: id, step: step.to_owned() };
                            let _ = telling.try_send(DaemonLine::answer(request, step));
                        };
                        match crate::git_actions::act(acting, act, progress).await {
                            Ok(done) => DaemonMessage::GitActed { thread: id, done },
                            Err(failed) => {
                                let title = failed.title.to_owned();
                                DaemonMessage::GitFailed { thread: id, title, reason: failed.reason }
                            }
                        }
                    });
                }
                None => {
                    let (title, reason) = ("Action failed".to_owned(), no_such_thread(id));
                    self.answer(request, DaemonMessage::GitFailed { thread: id, title, reason }).await?;
                }
            },
            // A checkout cut off part way would leave the folder half moved.
            ClientMessage::Switch { folder, branch, create } => {
                let (git, at_work, outbox) = (daemon.git().clone(), daemon.at_work(), self.outbox.clone());
                self.detach(request, async move {
                    let (switched, standing) =
                        git.switch_unless_at_work(Path::new(&folder), &branch, create, at_work).await;
                    let head = DaemonMessage::Head { folder: folder.clone(), standing };
                    let _ = outbox.send(DaemonLine::answer(request, head)).await;
                    DaemonMessage::Switched { folder, branch, refused: switched.err() }
                });
            }
            // A change cut off part way would leave the key or the teams as no one asked.
            ClientMessage::Linear { ask } => {
                let daemon = daemon.clone();
                self.detach(request, async move {
                    DaemonMessage::Linear { answer: crate::linear::answer(daemon, ask).await }
                });
            }
            // A merge or a reply the user asked for runs to its end whoever is left to hear it.
            ClientMessage::PullRequestAct { thread: id, host, repository, number, act } => {
                let Some(thread) = daemon.thread(id) else {
                    let reason = no_such_thread(id);
                    return self.answer(request, DaemonMessage::PullRequestNotActed { thread: id, reason }).await;
                };
                let Some(target) = Target::of(&host, &repository, number) else {
                    let reason = pull_requests::unnamed(&repository);
                    return self.answer(request, DaemonMessage::PullRequestNotActed { thread: id, reason }).await;
                };
                let daemon = daemon.clone();
                self.detach(request, async move {
                    match pull_requests::act(&daemon, &thread, &target, act).await {
                        Ok(acted) => DaemonMessage::PullRequestActed { thread: id, acted },
                        Err(reason) => DaemonMessage::PullRequestNotActed { thread: id, reason },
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
