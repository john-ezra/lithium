use super::follows::{GroupFeed, ScheduleFeed, WorkspaceFeed};
use super::threads::{Start, StartKind, Starting, ThreadFeed};
use super::{Connection, Replying};
use crate::daemon::no_such_thread;
use crate::github::Target;
use crate::pull_requests;
use crate::thread::{ForkAt, SentMessage};
use lithium_protocol::request;
use lithium_protocol::{
    At, Call, ClientMessage, Deleted, Ended, Failure, FileMatches, Found, Replies, RequestId, Source, Streamed,
    Subscription,
};
use std::path::Path;
use tokio::io::AsyncWrite;
use tokio::sync::{mpsc, oneshot};

impl<W: AsyncWrite + Unpin> Connection<'_, W> {
    /// Says, for each message a client sends, how it is carried out, and so when its reply comes. Every request gets a
    /// [`Replying`] that holds its one reply, which [`Connection::take`] sends.
    pub(super) async fn dispatch(&mut self, request: RequestId, message: ClientMessage) -> Replying {
        let daemon = self.daemon;
        match message {
            ClientMessage::Start(asked) => {
                let (reply, streamer) = (asked.replier(request), asked.streamer(request));
                let request::Start { agent, folder, worktree, first, send_id } = asked;
                Replying::Start(Starting {
                    reply,
                    streamer,
                    start: Start { send_id, making: StartKind::Thread { agent, folder, worktree, first } },
                })
            }
            ClientMessage::Fork(asked) => {
                let (reply, streamer) = (asked.replier(request), asked.streamer(request));
                let request::Fork { thread, reply: at, send_id } = asked;
                Replying::Start(Starting {
                    reply,
                    streamer,
                    start: Start { send_id, making: StartKind::Fork { thread, at: ForkAt::Reply(at) } },
                })
            }
            ClientMessage::SideChat(asked) => {
                let (reply, streamer) = (asked.replier(request), asked.streamer(request));
                let request::SideChat { thread, send_id } = asked;
                Replying::Start(Starting {
                    reply,
                    streamer,
                    start: Start { send_id, making: StartKind::Fork { thread, at: ForkAt::SideChat } },
                })
            }
            ClientMessage::Delete(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                let request::Delete { thread, remove_worktree } = asked;
                Replying::run(reply, async move {
                    let deleted = daemon.delete(thread, remove_worktree).await.map_err(Failure::refused);
                    done(deleted.map(|(not_removed, at)| (Deleted { not_removed }, at)))
                })
            }
            ClientMessage::AddProject(asked) => {
                let (reply, projects) = (asked.replier(request), daemon.projects().clone());
                Replying::run(reply, async move { listed(projects.add(asked.folder).await) })
            }
            ClientMessage::NoProject(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move {
                    let made = daemon.scratch().project(daemon.git(), daemon.projects()).await;
                    listed(made.map(|(project, at)| (project.id, at)))
                })
            }
            ClientMessage::ProjectFromThread(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move {
                    done_at(daemon.project_from_thread(asked.thread).await.map_err(Failure::refused))
                })
            }
            ClientMessage::RenameProject(asked) => {
                let (reply, projects) = (asked.replier(request), daemon.projects().clone());
                run_listed(reply, async move { projects.rename(asked.project, asked.title).await })
            }
            ClientMessage::SetProjectDefaults(asked) => {
                let (reply, projects) = (asked.replier(request), daemon.projects().clone());
                run_listed(reply, async move { projects.set_defaults(asked.project, asked.defaults).await })
            }
            ClientMessage::SetProjectActions(asked) => {
                let (reply, projects) = (asked.replier(request), daemon.projects().clone());
                run_listed(reply, async move { projects.set_actions(asked.project, asked.actions).await })
            }
            ClientMessage::MakeProjectHome(asked) => {
                let (reply, projects) = (asked.replier(request), daemon.projects().clone());
                run_listed(reply, async move { projects.make_home(asked.project, asked.carried).await })
            }
            ClientMessage::MakeProjectCheckout(asked) => {
                let (reply, projects) = (asked.replier(request), daemon.projects().clone());
                run_listed(reply, async move { projects.make_checkout(asked.project).await })
            }
            ClientMessage::RemoveProject(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move {
                    done_at(daemon.remove_project(asked.project).await.map_err(Failure::refused))
                })
            }

            ClientMessage::Open(asked) => {
                let id = asked.thread;
                let opened = daemon.open_thread(id).ok_or_else(|| Failure::not_found(no_such_thread(id)));
                let source = opened.and_then(ThreadFeed::of);
                Replying::Now(self.open_numbered(asked.replier(request), asked.streamer(request), source))
            }
            ClientMessage::Workspace(asked) => {
                let source = Ok(WorkspaceFeed::of(daemon.clone()));
                Replying::Now(self.open_numbered(asked.replier(request), asked.streamer(request), source))
            }
            // Another machine's client has no say in this machine's group.
            ClientMessage::Group(asked) => {
                let source = match self.linked {
                    true => Err(Failure::refused("a client of another machine does not follow this machine's group")),
                    false => Ok(GroupFeed::of(daemon.clone())),
                };
                Replying::Now(self.open_stream(asked.replier(request), asked.streamer(request), source))
            }
            ClientMessage::Schedules(asked) => {
                let source = Ok(ScheduleFeed::of(daemon.clone()));
                Replying::Now(self.open_numbered(asked.replier(request), asked.streamer(request), source))
            }
            ClientMessage::OpenTerminal(asked) => {
                let request::OpenTerminal { thread: id, number, size } = asked;
                let opened = daemon.thread(id).and_then(|thread| daemon.terminals().open(&thread, number, size));
                self.follow_terminal(request, &asked, (id, number), opened)
            }
            ClientMessage::FollowTerminal(asked) => {
                let request::FollowTerminal { thread: id, number, terminal, size } = asked;
                let opened = daemon.thread(id).map(|_| daemon.terminals().follow(id, number, terminal, size));
                self.follow_terminal(request, &asked, (id, number), opened)
            }
            ClientMessage::LeaveStream(asked) => {
                self.leave_stream(asked.stream);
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
                    return Replying::Now(reply.reply(done(Err(Failure::not_found(no_such_thread(id))))));
                };
                // Kept before the message is sent, since the message refers to them.
                let kept = crate::attachments::keep(daemon.store(), id, attachments).await;
                let sent = kept.and_then(|kept| {
                    let (chosen, unattended) = (selection.clone(), false);
                    let message =
                        SentMessage { text, send_id, selection: chosen, steer, attachments: kept, unattended };
                    let sent = crate::delegation::send(daemon, &thread, message, None)?;
                    // A message sent again after a dropped link is answered as before, at the thread as it stands, and
                    // starts nothing.
                    let Some(taken) = sent else { return Ok(thread.at()) };
                    let listed =
                        |count: Option<u64>| count.map_or_else(At::default, |count| At::of(Source::Workspace, count));
                    let remembered = selection
                        .as_ref()
                        .and_then(|selection| daemon.remembered().remember(&thread.runs_on().0, selection));
                    let touched = daemon.projects().touch(thread.project());
                    let titling = crate::naming::title_first(daemon, &thread, send_id);
                    Ok(taken.at.and(listed(remembered)).and(listed(touched)).and(titling))
                });
                Replying::Now(reply.reply(done(sent.map_err(Failure::failed).map(|at| ((), at)))))
            }
            ClientMessage::SendNow(asked) => {
                let reply = asked.replier(request);
                let request::SendNow { thread, item, turn } = asked;
                Replying::Now(reply.reply(self.with_thread(thread, |thread| thread.send_now(item, turn))))
            }
            ClientMessage::EditWaiting(asked) => {
                self.commit_thread_refused(asked.replier(request), asked.thread, |t| {
                    t.edit_waiting(asked.item, asked.text)
                })
            }
            ClientMessage::RemoveWaiting(asked) => {
                self.commit_thread_refused(asked.replier(request), asked.thread, |t| t.remove_waiting(asked.item))
            }
            ClientMessage::Interrupt(asked) => {
                self.commit_thread(asked.replier(request), asked.thread, |t| t.interrupt_holding(asked.turn))
            }
            ClientMessage::Stop(asked) => {
                self.commit_thread(asked.replier(request), asked.thread, |t| crate::delegation::stop(daemon, t))
            }
            ClientMessage::Resume(asked) => self.commit_thread(asked.replier(request), asked.thread, |t| t.resume()),
            ClientMessage::Answer(asked) => {
                self.commit_thread(asked.replier(request), asked.thread, |t| t.answer(asked.item, asked.answer))
            }
            ClientMessage::Reply(asked) => self.commit_thread(asked.replier(request), asked.thread, |t| {
                t.reply(asked.item, asked.first, asked.replies)
            }),
            ClientMessage::Seen(asked) => {
                self.commit_thread(asked.replier(request), asked.thread, |t| t.seen(asked.turn))
            }
            ClientMessage::MarkUnread(asked) => {
                self.commit_thread(asked.replier(request), asked.thread, |t| t.mark_unread())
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
                let set = daemon.remembered().set_writer(asked.writer, daemon.agents());
                Replying::Now(
                    reply.reply(listed(set.map(|at| ((), at)).ok_or_else(|| format!("{agent} does not write")))),
                )
            }
            ClientMessage::SetDefaultMode(asked) => {
                let at = At::of(Source::Workspace, daemon.remembered().set_default_mode(asked.mode));
                Replying::Now(asked.replier(request).reply((Ok(()), at)))
            }
            ClientMessage::Organize(asked) => {
                let reply = asked.replier(request);
                let request::Organize { thread, change } = asked;
                Replying::Now(reply.reply(done_at(daemon.organize(thread, change).map_err(Failure::refused))))
            }
            ClientMessage::ChangeAccount(asked) => {
                let reply = asked.replier(request);
                let changed = daemon.accounts().change(daemon.agents(), daemon.remembered(), asked.change);
                Replying::Now(reply.reply(listed(changed.map(|(_, at)| ((), at)))))
            }

            ClientMessage::StopSubagent(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                let request::StopSubagent { thread, task } = asked;
                Replying::read(reply, async move {
                    // Confirmed only once the parent's task has ended.
                    let stopped = daemon.natives().stop(thread, task).await.map_err(Failure::refused);
                    done(stopped.map(|()| ((), daemon.thread(thread).map(|parent| parent.at()).unwrap_or_default())))
                })
            }
            ClientMessage::Rewind(asked) => {
                let reply = asked.replier(request);
                let request::Rewind { thread, message, files } = asked;
                let rewinding = daemon.rewind(thread, message, files);
                Replying::read(reply, async move { done_at(rewinding.await.map_err(Failure::refused)) })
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
                let (reply, content) = (asked.replier(request), daemon.store().content_of(asked.sha256));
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
                    return Replying::Now(reply.reply(done(Err(Failure::not_found(no_such_thread(id))))));
                };
                let read = pull_requests::detail(daemon.clone(), thread.folder(), host, repository, number);
                Replying::read(reply, async move { done(read.await.map_err(Failure::failed)) })
            }
            ClientMessage::PullRequestDiff(asked) => {
                let reply = asked.replier(request);
                let request::PullRequestDiff { thread: id, host, repository, number, page } = asked;
                let Some(thread) = daemon.thread(id) else {
                    return Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(id)))));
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
                    return Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(id)))));
                };
                let read = crate::viewer::read(thread.folder(), path, daemon.store().home().userdata());
                Replying::read(reply, async move { read.await.map_err(Failure::failed) })
            }
            ClientMessage::Picture(asked) => {
                let reply = asked.replier(request);
                let request::Picture { thread: id, path } = asked;
                let Some(thread) = daemon.thread(id) else {
                    return Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(id)))));
                };
                let read = crate::viewer::picture(thread.folder(), path, daemon.store().home().userdata());
                Replying::read(reply, async move { read.await.map_err(Failure::failed) })
            }
            ClientMessage::Diff(asked) => {
                let reply = asked.replier(request);
                let request::Diff { thread: id, turn } = asked;
                let (overtaking, overtaken) = oneshot::channel::<std::convert::Infallible>();
                // The earlier one, if still unanswered, is answered as overtaken as its sender goes.
                self.diffing = Some(overtaking);
                let Some(served) = daemon.served(id) else {
                    return Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(id)))));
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
                    let unfound = Failure::not_found(no_such_thread(asked.thread));
                    return Replying::Now(reply.reply(done(Err(unfound))));
                };
                Replying::run(reply, crate::naming::title_again(daemon.clone(), thread))
            }
            // A run asked for goes on whether or not the client stays.
            ClientMessage::Schedule(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move {
                    done_at(crate::schedules::act(&daemon, asked.act).await.map_err(Failure::refused))
                })
            }
            // A commit or a push cut off part way would leave the repository as no one asked.
            ClientMessage::GitAct(asked) => {
                let acting =
                    daemon.acting(asked.thread).ok_or_else(|| Failure::not_found(no_such_thread(asked.thread)));
                let act = asked.act.clone();
                let source = acting.map(|acting| {
                    let (tell, told) = mpsc::unbounded_channel();
                    tokio::spawn(async move {
                        // Fails only once the stream has been left, when no one waits for the rest.
                        let progress = |step: &str| drop(tell.send(Streamed::Item(step.to_owned())));
                        let acted = crate::git_actions::act(acting, act, progress).await;
                        let end = acted.map_or_else(|reason| Ended::Failed(Failure::failed(reason)), Ended::Completed);
                        let _ = tell.send(Streamed::End(end));
                    });
                    told
                });
                Replying::Now(self.open_stream(asked.replier(request), asked.streamer(request), source))
            }
            ClientMessage::GitStatus(asked) => {
                let thread =
                    daemon.thread(asked.thread).ok_or_else(|| Failure::not_found(no_such_thread(asked.thread)));
                let source = thread.map(|thread| {
                    let (tell, told) = mpsc::unbounded_channel();
                    let (git, syncing, folder) = (daemon.git().clone(), daemon.syncing().clone(), thread.folder());
                    self.reading.spawn(async move {
                        crate::git_actions::tell_status(&git, Path::new(&folder), &syncing, tell).await;
                    });
                    told
                });
                Replying::Now(self.open_stream(asked.replier(request), asked.streamer(request), source))
            }
            // A checkout cut off part way would leave the folder half moved.
            ClientMessage::Switch(asked) => {
                let reply = asked.replier(request);
                let request::Switch { folder, branch, create } = asked;
                let (git, at_work) = (daemon.git().clone(), daemon.at_work());
                Replying::run(reply, async move {
                    git.switch_unless_at_work(Path::new(&folder), &branch, create, at_work)
                        .await
                        .map_err(Failure::refused)
                })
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
                    return Replying::Now(reply.reply(done(Err(Failure::not_found(no_such_thread(id))))));
                };
                let Some(target) = Target::of(&host, &repository, number) else {
                    let unnamed = Failure::refused(pull_requests::unnamed(&repository));
                    return Replying::Now(reply.reply((Err(unnamed), At::default())));
                };
                let daemon = daemon.clone();
                Replying::run(reply, async move {
                    done(pull_requests::act(&daemon, &thread, &target, act).await.map_err(Failure::failed))
                })
            }
        }
    }

    fn commit_thread(
        &self,
        reply: lithium_protocol::Replier<(), lithium_protocol::Commits>,
        id: lithium_protocol::ThreadId,
        act: impl FnOnce(&crate::thread::Thread) -> At,
    ) -> Replying {
        Replying::Now(reply.reply(done_at(self.with_thread(id, act))))
    }

    fn commit_thread_refused(
        &self,
        reply: lithium_protocol::Replier<(), lithium_protocol::Commits>,
        id: lithium_protocol::ThreadId,
        act: impl FnOnce(&crate::thread::Thread) -> Result<At, String>,
    ) -> Replying {
        let outcome = self.with_thread(id, act).and_then(|outcome| outcome.map_err(Failure::refused));
        Replying::Now(reply.reply(done_at(outcome)))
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
}

fn run_listed(
    reply: lithium_protocol::Replier<(), lithium_protocol::Commits>,
    run: impl std::future::Future<Output = Result<u64, String>> + Send + 'static,
) -> Replying {
    Replying::run(reply, async move { listed(run.await.map(|at| ((), at))) })
}

/// The outcome of a request that changed what it was asked to, or nothing.
fn done<T>(outcome: Result<(T, At), Failure>) -> (Result<T, Failure>, At) {
    match outcome {
        Ok((value, at)) => (Ok(value), at),
        Err(failure) => (Err(failure), At::default()),
    }
}

/// Of one whose answer only says it was done.
fn done_at(outcome: Result<At, Failure>) -> (Result<(), Failure>, At) {
    done(outcome.map(|at| ((), at)))
}

/// Of one that changed the workspace alone, at the number given.
fn listed<T>(outcome: Result<(T, u64), String>) -> (Result<T, Failure>, At) {
    done(outcome.map(|(value, at)| (value, At::of(Source::Workspace, at))).map_err(Failure::refused))
}
