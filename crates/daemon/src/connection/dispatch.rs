use super::threads::{Answer, Start, StartKind, ThreadRequest};
use super::{Connection, Replying};
use crate::daemon::no_such_thread;
use crate::github::Target;
use crate::pull_requests;
use crate::thread::{ForkAt, SentMessage};
use lithium_protocol::request;
use lithium_protocol::{
    Call, ClientMessage, DaemonLine, DaemonMessage, Deleted, Failure, FileMatches, Found, RequestId, ScheduleList,
};
use std::io;
use std::path::Path;
use tokio::io::AsyncWrite;
use tokio::sync::oneshot;

impl<W: AsyncWrite + Unpin> Connection<'_, W> {
    /// Says, for each message a client sends, how it is carried out, and so when its reply comes. Every request but the
    /// few answered as they go gets a [`Replying`] that holds its one reply, which [`Connection::take`] sends.
    pub(super) async fn dispatch(&mut self, request: RequestId, message: ClientMessage) -> io::Result<Replying> {
        let daemon = self.daemon;
        Ok(match message {
            ClientMessage::Start(asked) => {
                let reply = asked.replier(request);
                let request::Start { agent, folder, worktree, first, send_id } = asked;
                Replying::Start(reply, Start { send_id, making: StartKind::Thread { agent, folder, worktree, first } })
            }
            ClientMessage::Fork(asked) => {
                let reply = asked.replier(request);
                let request::Fork { thread, reply: at, send_id } = asked;
                Replying::Start(reply, Start { send_id, making: StartKind::Fork { thread, at: ForkAt::Reply(at) } })
            }
            ClientMessage::SideChat(asked) => {
                let reply = asked.replier(request);
                let request::SideChat { thread, send_id } = asked;
                Replying::Start(reply, Start { send_id, making: StartKind::Fork { thread, at: ForkAt::SideChat } })
            }
            ClientMessage::Delete(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                let request::Delete { thread, remove_worktree } = asked;
                Replying::run(reply, async move {
                    let not_removed = daemon.delete(thread, remove_worktree).await.map_err(Failure::refused)?;
                    Ok(Deleted { not_removed })
                })
            }
            ClientMessage::AddProject(asked) => {
                let (reply, projects) = (asked.replier(request), daemon.projects().clone());
                Replying::run(reply, async move { projects.add(asked.folder).await.map_err(Failure::refused) })
            }
            ClientMessage::NoProject(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move {
                    daemon.scratch().project(daemon.git(), daemon.projects()).await.map_err(Failure::refused)
                })
            }
            ClientMessage::ProjectFromThread(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(
                    reply,
                    async move { daemon.project_from_thread(asked.thread).await.map_err(Failure::refused) },
                )
            }
            ClientMessage::RenameProject(asked) => {
                let (reply, projects) = (asked.replier(request), daemon.projects().clone());
                let request::RenameProject { project, title } = asked;
                Replying::run(reply, async move { projects.rename(project, title).await.map_err(Failure::refused) })
            }
            ClientMessage::SetProjectDefaults(asked) => {
                let (reply, projects) = (asked.replier(request), daemon.projects().clone());
                let request::SetProjectDefaults { project, defaults } = asked;
                Replying::run(
                    reply,
                    async move { projects.set_defaults(project, defaults).await.map_err(Failure::refused) },
                )
            }
            ClientMessage::SetProjectActions(asked) => {
                let (reply, projects) = (asked.replier(request), daemon.projects().clone());
                let request::SetProjectActions { project, actions } = asked;
                Replying::run(
                    reply,
                    async move { projects.set_actions(project, actions).await.map_err(Failure::refused) },
                )
            }
            ClientMessage::RemoveProject(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(
                    reply,
                    async move { daemon.remove_project(asked.project).await.map_err(Failure::refused) },
                )
            }

            ClientMessage::Open(asked) => {
                let reply = asked.replier(request);
                let id = asked.thread;
                let opened = daemon.open_thread(id).ok_or_else(|| Failure::not_found(no_such_thread(id)));
                match self.opened_answer(reply, ThreadRequest::Open, opened) {
                    Answer::Now(replied) => Replying::Now(replied),
                    Answer::Handed => unreachable!("only a start is handed to the thread's follower"),
                }
            }
            ClientMessage::Leave(asked) => {
                if let Some(follower) = self.following.remove(&asked.thread) {
                    follower.task.abort();
                    self.leaving = Some(follower.task.id());
                }
                Replying::Now(asked.replier(request).reply(Ok(())))
            }
            ClientMessage::List(_) => {
                self.list(request).await?;
                Replying::Answering
            }
            ClientMessage::Schedules(asked) => Replying::Now(asked.replier(request).reply(Ok(self.schedules()))),
            ClientMessage::OpenTerminal(request::OpenTerminal { thread: id, number, size }) => {
                self.leave_terminal((id, number));
                let opened = daemon.thread(id).and_then(|thread| daemon.terminals().open(&thread, number, size));
                self.take_terminal((id, number), request, opened).await?;
                Replying::Answering
            }
            ClientMessage::FollowTerminal(request::FollowTerminal { thread: id, number, terminal, size }) => {
                self.leave_terminal((id, number));
                let opened = daemon.thread(id).map(|_| daemon.terminals().follow(id, number, terminal, size));
                self.take_terminal((id, number), request, opened).await?;
                Replying::Answering
            }
            ClientMessage::LeaveTerminal(asked) => {
                self.leave_terminal((asked.thread, asked.number));
                Replying::Now(asked.replier(request).reply(Ok(())))
            }
            // A connection that follows the terminal goes on following it, so that it is told the terminal ended.
            ClientMessage::CloseTerminal(asked) => {
                let reply = asked.replier(request);
                let request::CloseTerminal { thread: id, number } = asked;
                let closed = daemon.thread(id).map(|_| daemon.terminals().close(id, number));
                let closed = closed.ok_or_else(|| Failure::not_found(no_such_thread(id)));
                Replying::Now(reply.reply(closed))
            }
            // Only while the client follows the terminal: input after it left goes nowhere.
            ClientMessage::TerminalInput(asked) => {
                let reply = asked.replier(request);
                let request::TerminalInput { thread, number, bytes, reply: answering } = asked;
                let typed =
                    self.followed_terminal((thread, number)).map(|terminal| terminal.type_in(&bytes.0, answering));
                Replying::Now(reply.reply(typed))
            }
            ClientMessage::ResizeTerminal(asked) => {
                let reply = asked.replier(request);
                let request::ResizeTerminal { thread, number, size } = asked;
                let resized = self.followed_terminal((thread, number)).map(|terminal| terminal.resize(size));
                Replying::Now(reply.reply(resized))
            }

            // A client may name a thread another client has just deleted.
            ClientMessage::Send(asked) => {
                let reply = asked.replier(request);
                let request::Send { thread: id, text, send_id, selection, steer, attachments } = asked;
                let Some(thread) = daemon.thread(id) else {
                    return Ok(Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(id))))));
                };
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
                Replying::Now(reply.reply(sent.map(drop).map_err(Failure::failed)))
            }
            ClientMessage::SendNow(asked) => {
                let reply = asked.replier(request);
                let request::SendNow { thread, item, turn } = asked;
                Replying::Now(reply.reply(self.with_thread(thread, |thread| thread.send_now(item, turn))))
            }
            ClientMessage::EditWaiting(asked) => {
                let reply = asked.replier(request);
                let request::EditWaiting { thread, item, text } = asked;
                let edited = self.with_thread(thread, |thread| thread.edit_waiting(item, text));
                Replying::Now(reply.reply(edited.and_then(|edited| edited.map_err(Failure::refused))))
            }
            ClientMessage::RemoveWaiting(asked) => {
                let reply = asked.replier(request);
                let request::RemoveWaiting { thread, item } = asked;
                let removed = self.with_thread(thread, |thread| thread.remove_waiting(item));
                Replying::Now(reply.reply(removed.and_then(|removed| removed.map_err(Failure::refused))))
            }
            ClientMessage::Interrupt(asked) => {
                let reply = asked.replier(request);
                let request::Interrupt { thread, turn } = asked;
                Replying::Now(reply.reply(self.with_thread(thread, |thread| thread.interrupt_holding(turn))))
            }
            ClientMessage::Stop(asked) => {
                let reply = asked.replier(request);
                let stopped = self.with_thread(asked.thread, |thread| crate::delegation::stop(daemon, thread));
                Replying::Now(reply.reply(stopped))
            }
            ClientMessage::Resume(asked) => {
                let reply = asked.replier(request);
                Replying::Now(reply.reply(self.with_thread(asked.thread, |thread| thread.resume())))
            }
            ClientMessage::Answer(asked) => {
                let reply = asked.replier(request);
                let request::Answer { thread, item, answer } = asked;
                Replying::Now(reply.reply(self.with_thread(thread, |thread| thread.answer(item, answer))))
            }
            ClientMessage::Reply(asked) => {
                let reply = asked.replier(request);
                let request::Reply { thread, item, question, reply: replied } = asked;
                Replying::Now(reply.reply(self.with_thread(thread, |thread| thread.reply(item, question, replied))))
            }
            ClientMessage::Seen(asked) => {
                let reply = asked.replier(request);
                let request::Seen { thread, turn } = asked;
                Replying::Now(reply.reply(self.with_thread(thread, |thread| thread.seen(turn))))
            }
            ClientMessage::MarkUnread(asked) => {
                let reply = asked.replier(request);
                Replying::Now(reply.reply(self.with_thread(asked.thread, |thread| thread.mark_unread())))
            }
            ClientMessage::Look(asked) => {
                let reply = asked.replier(request);
                let looked = daemon.served(asked.thread).map(|served| served.head.read());
                let looked = looked.ok_or_else(|| Failure::not_found(no_such_thread(asked.thread)));
                Replying::Now(reply.reply(looked))
            }
            ClientMessage::SetWriter(asked) => {
                let reply = asked.replier(request);
                let agent = asked.writer.agent.clone();
                let set = daemon
                    .agents()
                    .writes(&agent)
                    .then(|| daemon.remembered().set_writer(asked.writer, daemon.agents()));
                let set = set.ok_or_else(|| Failure::refused(format!("{agent} does not write")));
                Replying::Now(reply.reply(set))
            }
            ClientMessage::SetDefaultMode(asked) => {
                daemon.remembered().set_default_mode(asked.mode);
                Replying::Now(asked.replier(request).reply(Ok(())))
            }
            ClientMessage::Organize(asked) => {
                let reply = asked.replier(request);
                let request::Organize { thread, change } = asked;
                Replying::Now(reply.reply(daemon.organize(thread, change).map_err(Failure::refused)))
            }
            ClientMessage::ChangeAccount(asked) => {
                let reply = asked.replier(request);
                let changed = daemon.accounts().change(daemon.agents(), daemon.remembered(), asked.change);
                Replying::Now(reply.reply(changed.map_err(Failure::refused)))
            }

            ClientMessage::StopSubagent(asked) => {
                let (reply, natives) = (asked.replier(request), daemon.natives().clone());
                let request::StopSubagent { thread, task } = asked;
                Replying::read(reply, async move { natives.stop(thread, task).await.map_err(Failure::refused) })
            }
            ClientMessage::Rewind(asked) => {
                let reply = asked.replier(request);
                let request::Rewind { thread, message, files } = asked;
                let rewinding = daemon.rewind(thread, message, files);
                Replying::read(reply, async move { rewinding.await.map_err(Failure::refused) })
            }
            ClientMessage::Worktree(asked) => {
                let (reply, removable) = (asked.replier(request), daemon.removable(asked.thread));
                Replying::read(reply, async move { Ok(removable.await) })
            }
            ClientMessage::Repositories(asked) => {
                let (reply, repositories) = (asked.replier(request), daemon.projects().repositories(daemon.git()));
                Replying::read(reply, async move { Ok(repositories.await) })
            }
            ClientMessage::Models(asked) => {
                let (reply, models) = (asked.replier(request), daemon.agents().models(asked.agent));
                Replying::read(reply, async move { Ok(models.await) })
            }
            ClientMessage::Content(asked) => {
                let (reply, content) = (asked.replier(request), daemon.store().text_of(asked.sha256));
                Replying::read(reply, async move { content.await.map_err(Failure::not_found) })
            }
            ClientMessage::Commands(asked) => {
                let (reply, commands) = (asked.replier(request), daemon.agents().commands(&asked.agent, &asked.folder));
                Replying::read(reply, async move { Ok(commands.await) })
            }
            ClientMessage::Files(asked) => {
                let (reply, git) = (asked.replier(request), daemon.git().clone());
                let request::Files { folder, query } = asked;
                Replying::read(reply, async move {
                    let (entries, truncated) = crate::files::find(&git, Path::new(&folder), &query).await;
                    Ok(FileMatches { entries, truncated })
                })
            }
            ClientMessage::Head(asked) => {
                let (reply, git) = (asked.replier(request), daemon.git().clone());
                Replying::read(reply, async move { Ok(git.standing(Path::new(&asked.folder)).await) })
            }
            ClientMessage::Branches(asked) => {
                let (reply, git) = (asked.replier(request), daemon.git().clone());
                Replying::read(reply, async move { Ok(git.branch_list(Path::new(&asked.folder)).await) })
            }
            ClientMessage::Browse(asked) => {
                let reply = asked.replier(request);
                let request::Browse { path, from } = asked;
                Replying::read(reply, async move { Ok(crate::browse::listed(path, from).await) })
            }
            ClientMessage::Search(asked) => {
                let reply = asked.replier(request);
                let found = crate::search::search(daemon.threads(), daemon.projects().listed(|| ()).0, asked.query);
                Replying::read(reply, async move {
                    let found = found.await;
                    Ok(Found { threads: found.threads, messages: found.messages })
                })
            }
            ClientMessage::PullRequest(asked) => {
                let reply = asked.replier(request);
                let request::PullRequest { thread: id, host, repository, number } = asked;
                let Some(thread) = daemon.thread(id) else {
                    return Ok(Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(id))))));
                };
                let read = pull_requests::detail(daemon.clone(), thread.folder(), host, repository, number);
                Replying::read(reply, async move { read.await.map_err(Failure::failed) })
            }
            ClientMessage::PullRequestDiff(asked) => {
                let reply = asked.replier(request);
                let request::PullRequestDiff { thread: id, host, repository, number, page } = asked;
                let Some(thread) = daemon.thread(id) else {
                    return Ok(Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(id))))));
                };
                let git = daemon.git().clone();
                let read = pull_requests::changes(git, thread.folder(), host, repository, number, page);
                Replying::read(reply, async move {
                    let (diff, more) = read.await.map_err(Failure::failed)?;
                    Ok(lithium_protocol::DiffPage { diff, more })
                })
            }
            ClientMessage::File(asked) => {
                let reply = asked.replier(request);
                let request::File { thread: id, path } = asked;
                let Some(thread) = daemon.thread(id) else {
                    return Ok(Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(id))))));
                };
                let read = crate::viewer::read(thread.folder(), path, daemon.store().home().userdata());
                Replying::read(reply, async move { read.await.map_err(Failure::failed) })
            }
            ClientMessage::Diff(asked) => {
                let reply = asked.replier(request);
                let request::Diff { thread: id, turn } = asked;
                let (overtaking, overtaken) = oneshot::channel::<std::convert::Infallible>();
                // The earlier one, if still unanswered, is answered as overtaken as its sender goes.
                self.diffing = Some(overtaking);
                let Some(served) = daemon.served(id) else {
                    return Ok(Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(id))))));
                };
                let turn = turn.map(|turn| (turn, served.thread.ended_turn(turn)));
                let diff = served.checkpoints.changes(served.thread.folder(), served.origin.started_at, turn);
                Replying::read(reply, async move {
                    tokio::select! {
                        diff = diff => diff.map_err(Failure::failed),
                        _ = overtaken => Err(Failure::overtaken("a newer diff of the thread was asked for")),
                    }
                })
            }

            ClientMessage::RegenerateTitle(asked) => {
                let reply = asked.replier(request);
                let Some(thread) = daemon.thread(asked.thread) else {
                    return Ok(Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(asked.thread))))));
                };
                Replying::run(reply, crate::naming::title_again(daemon.clone(), thread))
            }
            // A run asked for goes on whether or not the client stays.
            ClientMessage::Schedule(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move {
                    crate::schedules::act(&daemon, asked.act).await.map_err(Failure::refused)
                })
            }
            // A commit or a push cut off part way would leave the repository as no one asked.
            ClientMessage::GitAct(request::GitAct { thread: id, act }) => {
                let answer = move |message| DaemonLine::answer(request, message);
                match daemon.acting(id) {
                    Some(acting) => {
                        let telling = self.outbox.clone();
                        tokio::spawn(async move {
                            let progress = |step: &str| {
                                let step = DaemonMessage::GitProgress { thread: id, step: step.to_owned() };
                                let _ = telling.try_send(answer(step));
                            };
                            let end = match crate::git_actions::act(acting, act, progress).await {
                                Ok(done) => DaemonMessage::GitActed { thread: id, done },
                                Err(failed) => {
                                    let title = failed.title.to_owned();
                                    DaemonMessage::GitFailed { thread: id, title, reason: failed.reason }
                                }
                            };
                            let _ = telling.send(answer(end)).await;
                        });
                    }
                    None => {
                        let (title, reason) = ("Action failed".to_owned(), no_such_thread(id));
                        self.pass_on(answer(DaemonMessage::GitFailed { thread: id, title, reason })).await?;
                    }
                }
                Replying::Answering
            }
            ClientMessage::GitStatus(request::GitStatus { thread: id }) => {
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
                        self.reading.spawn(async move {
                            crate::git_actions::tell_status(&git, Path::new(&folder), &syncing, tell).await;
                        });
                    }
                    None => {
                        let reason = no_such_thread(id);
                        let answer = DaemonLine::answer(request, DaemonMessage::NoGitStatus { thread: id, reason });
                        self.pass_on(answer).await?;
                    }
                }
                Replying::Answering
            }
            // A checkout cut off part way would leave the folder half moved.
            ClientMessage::Switch(request::Switch { folder, branch, create }) => {
                let (git, at_work, outbox) = (daemon.git().clone(), daemon.at_work(), self.outbox.clone());
                tokio::spawn(async move {
                    let (switched, standing) =
                        git.switch_unless_at_work(Path::new(&folder), &branch, create, at_work).await;
                    let head = DaemonMessage::Head { folder: folder.clone(), standing };
                    let _ = outbox.send(DaemonLine::answer(request, head)).await;
                    let end = DaemonMessage::Switched { folder, branch, refused: switched.err() };
                    let _ = outbox.send(DaemonLine::answer(request, end)).await;
                });
                Replying::Answering
            }
            // A change cut off part way would leave the key or the teams as no one asked.
            ClientMessage::Linear(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move { crate::linear::answer(daemon, asked.ask).await })
            }
            // A merge or a reply the user asked for runs to its end whoever is left to hear it.
            ClientMessage::PullRequestAct(asked) => {
                let reply = asked.replier(request);
                let request::PullRequestAct { thread: id, host, repository, number, act } = asked;
                let Some(thread) = daemon.thread(id) else {
                    return Ok(Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(id))))));
                };
                let Some(target) = Target::of(&host, &repository, number) else {
                    return Ok(Replying::Now(reply.reply(Err(Failure::refused(pull_requests::unnamed(&repository))))));
                };
                let daemon = daemon.clone();
                Replying::run(reply, async move {
                    pull_requests::act(&daemon, &thread, &target, act).await.map_err(Failure::failed)
                })
            }
        })
    }

    /// What the thread does with what was asked, or that the daemon has no such thread.
    fn with_thread<T>(
        &self,
        id: lithium_protocol::ThreadId,
        act: impl FnOnce(&crate::thread::Thread) -> T,
    ) -> Result<T, Failure> {
        let thread = self.daemon.thread(id).ok_or_else(|| Failure::not_found(no_such_thread(id)))?;
        Ok(act(&thread))
    }

    /// The tasks as they stand, followed from then on, once on each connection.
    fn schedules(&mut self) -> ScheduleList {
        let changed = self.daemon.schedules().follow();
        let listed = super::follows::schedule_list(self.daemon);
        if !self.scheduling {
            self.scheduling = true;
            self.follow(super::follows::follow_schedules(self.daemon.clone(), changed, self.outbox.clone()));
        }
        listed
    }
}
