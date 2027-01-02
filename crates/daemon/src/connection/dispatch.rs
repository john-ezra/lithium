use super::arriving::Taken;
use super::follows::{GroupFeed, ScheduleFeed, WorkspaceFeed};
use super::threads::Starting;
use super::{Caller, Connection, Replying};
use crate::daemon::{Daemon, Start, no_such_thread};
use crate::delegation::{OutlineFeed, TaskFeed};
use crate::github::Target;
use crate::projects::no_such_project;
use crate::pull_requests;
use crate::setup::AskedBy;
use crate::thread::{ForkAt, SentMessage, Thread};
use crate::workflows::Hosted;
use lithium_protocol::request;
use lithium_protocol::{
    At, Call, ClientMessage, Deleted, Delivered, Ended, Failure, FileMatches, Found, RESUME_LISTINGS, Replies,
    RequestId, SentFile, Source, Streamed, Subscription, ThreadId, WORKFLOW_AGENT,
};
use std::io;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

impl<W> Connection<'_, W> {
    /// Whether this machine carries out what a workflow's run on another asks of it: only for that machine's daemon,
    /// and only where this one takes work from agents on other machines.
    fn for_a_run_elsewhere(&self) -> Result<(), Failure> {
        if !self.caller.is_linked() {
            return Err(Failure::refused("Only another machine's daemon asks this, for a workflow's run there."));
        }
        self.daemon.machines.standing().require_agents_work().map_err(Failure::refused)
    }

    /// `for_workflow` as [`request::StartTask::for_workflow`] says, which only another machine's daemon says.
    fn start_thread(&self, request: RequestId, start: request::Start, delegated: bool, for_workflow: bool) -> Replying {
        let reply = start.replier(request);
        let standing = self.daemon.machines.standing();
        // An agent on another machine reads the first refusal, and the user the second.
        let allowed = if delegated { standing.require_agents_work() } else { standing.require_threads() };
        if let Err(why) = allowed {
            return Replying::Now(reply.reply(Err(Failure::refused(why))));
        }
        let streamer = start.streamer(request);
        let start = Start::Thread { start, asked_by: AskedBy::User, for_workflow: delegated && for_workflow };
        Replying::Start(Starting { reply, streamer, start })
    }

    /// Says, for each message a client sends, how it is carried out, and so when its reply comes. Every request gets a
    /// [`Replying`] that holds its one reply, which [`Connection::reply`] sends.
    pub(super) async fn dispatch(&mut self, request: RequestId, message: ClientMessage) -> io::Result<Replying> {
        let daemon = self.daemon;
        Ok(match message {
            ClientMessage::Start(asked) => self.start_thread(request, asked, false, false),
            ClientMessage::StartTask(asked) => {
                self.start_thread(request, asked.start, self.caller.is_linked(), asked.for_workflow)
            }
            ClientMessage::Fork(asked) => {
                let (reply, streamer) = (asked.replier(request), asked.streamer(request));
                let request::Fork { thread, reply: at, send_id } = asked;
                let start = Start::Fork { send_id, thread, at: ForkAt::Reply(at) };
                Replying::Start(Starting { reply, streamer, start })
            }
            ClientMessage::Handoff(asked) => {
                let (reply, streamer) = (asked.replier(request), asked.streamer(request));
                let request::Handoff { thread, send_id, agent, selection } = asked;
                let start = Start::Fork { send_id, thread, at: ForkAt::Handoff { agent, selection } };
                Replying::Start(Starting { reply, streamer, start })
            }
            ClientMessage::SideChat(asked) => {
                let (reply, streamer) = (asked.replier(request), asked.streamer(request));
                let request::SideChat { thread, send_id, agent, selection } = asked;
                let start = Start::Fork { send_id, thread, at: ForkAt::SideChat { agent, selection } };
                Replying::Start(Starting { reply, streamer, start })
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
            ClientMessage::ProjectCheckout(asked) => {
                let reply = asked.replier(request);
                if !self.caller.is_linked() {
                    return Ok(Replying::Now(reply.reply(listed(Err("Choose a linked machine.".into())))));
                }
                let daemon = daemon.clone();
                Replying::run(reply, async move { listed(daemon.projects().checkout(daemon.git(), asked).await) })
            }
            ClientMessage::AddCheckout(asked) => {
                let (reply, streamer) = (asked.replier(request), asked.streamer(request));
                if asked.copy_to.is_some() && (asked.assign_to.is_some() || asked.register) {
                    return Ok(Replying::Now(reply.reply(Err(Failure::refused("Choose one way to add the project.")))));
                }
                if self.caller.is_linked() && asked.assign_to.is_some() {
                    return Ok(Replying::Now(reply.reply(Err(Failure::refused(
                        "Add a checkout on a machine with limited access through your local daemon.",
                    )))));
                }
                self.open_stream(reply, streamer, Ok(crate::adding::begin(daemon, asked)))
            }
            ClientMessage::StopCheckout(asked) => {
                let reply = asked.replier(request);
                daemon.adding.stop(asked);
                Replying::Now(reply.reply(Ok(())))
            }
            ClientMessage::NoProject(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move {
                    if let Err(why) = daemon.machines.standing().require_threads() {
                        return listed(Err(why));
                    }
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
            ClientMessage::EditProject(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                if self.caller.is_linked() {
                    return Ok(Replying::Now(
                        reply.reply(listed(Err("Edit the group project through your local daemon.".into()))),
                    ));
                }
                Replying::run(reply, async move {
                    listed(daemon.machines.edit_project(daemon.projects(), asked).await.map(|at| ((), at)))
                })
            }
            ClientMessage::RemoveProject(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move {
                    done_at(daemon.remove_project(asked.project).await.map_err(Failure::refused))
                })
            }
            ClientMessage::LocateProject(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move {
                    done_at(daemon.locate_project(asked.project, asked.folder).await.map_err(Failure::refused))
                })
            }

            ClientMessage::Open(mut asked) => {
                let (id, held) = (asked.thread, asked.held.take());
                let thread = daemon.thread(id).ok_or_else(|| Failure::not_found(no_such_thread(id)));
                let source = thread.and_then(|thread| self.thread_feed(thread, held));
                daemon.opened(id);
                self.open_numbered(asked.replier(request), asked.streamer(request), source)
            }
            ClientMessage::Outline(asked) => {
                let source = self.thread(asked.thread).and_then(|thread| OutlineFeed::of(thread, self.linked()));
                self.open_numbered(asked.replier(request), asked.streamer(request), source)
            }
            ClientMessage::FollowTask(asked) => {
                let thread = self.thread(asked.thread);
                let source = thread.and_then(|thread| TaskFeed::of(thread, asked.message, self.linked()));
                self.open_numbered(asked.replier(request), asked.streamer(request), source)
            }
            ClientMessage::Workspace(asked) => {
                let (reply, streamer) = (asked.replier(request), asked.streamer(request));
                let source = WorkspaceFeed::of(
                    daemon.clone(),
                    self.caller.is_linked(),
                    self.hello.offers(RESUME_LISTINGS),
                    asked,
                );
                self.open_numbered(reply, streamer, Ok(source))
            }
            // Another machine's client has no say in this machine's group.
            ClientMessage::Group(asked) => {
                let (reply, streamer) = (asked.replier(request), asked.streamer(request).packing_for(&self.hello));
                let source = match self.caller.is_linked() {
                    true => Err(Failure::refused("a client of another machine does not follow this machine's group")),
                    false => Ok(GroupFeed::of(
                        daemon.clone(),
                        self.caller == Caller::Local,
                        self.hello.offers(RESUME_LISTINGS),
                        asked,
                    )),
                };
                self.open_stream(reply, streamer, source)
            }
            ClientMessage::Schedules(asked) => {
                let source = Ok(ScheduleFeed::of(daemon.clone()));
                self.open_numbered(asked.replier(request), asked.streamer(request), source)
            }
            ClientMessage::OpenBrowser(asked) => {
                let id = asked.thread;
                if let Some(&(_, earlier)) = self.browsers.get(&id) {
                    self.leave_stream(earlier);
                }
                let source = self.thread(id).and_then(|thread| {
                    daemon.machines.standing().require_agents().map_err(Failure::refused)?;
                    let (viewer, feed) = thread
                        .glance(|snapshot| {
                            if snapshot.place.archived.is_some() {
                                return Err(Failure::refused("Unarchive this thread to use its browser."));
                            }
                            thread.browser.open(asked.size)
                        })
                        .ok_or_else(|| Failure::not_found(no_such_thread(id)))??;
                    self.browsers.insert(id, (viewer, request));
                    Ok(feed)
                });
                self.open_stream(asked.replier(request), asked.streamer(request), source)
            }
            ClientMessage::BrowserInput(asked) => {
                let reply = asked.replier(request);
                let result = self
                    .browsers
                    .get(&asked.thread)
                    .ok_or_else(|| Failure::not_found("This connection is not viewing that browser."))
                    .and_then(|(viewer, _)| viewer.input(asked.session, asked.action));
                Replying::Now(reply.reply(result))
            }
            ClientMessage::OpenTerminal(asked) => {
                let request::OpenTerminal { thread: id, number, size } = asked;
                let opened = match daemon.machines.standing().require_agents() {
                    Ok(()) => daemon.thread(id).and_then(|thread| daemon.terminals().open(&thread, number, size)),
                    Err(reason) => Some(crate::terminal::TerminalOpening::Failed(reason)),
                };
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

            ClientMessage::Send(asked) => {
                let reply = asked.replier(request);
                let sent = take_message(daemon, asked, Sender::Person).await;
                Replying::Now(reply.reply(done(sent.map(|(_, at)| ((), at)))))
            }
            ClientMessage::AgentSend(asked) => {
                let reply = asked.replier(request);
                let from = Sender::Agent { restart: asked.restart };
                Replying::Now(reply.reply(done(take_message(daemon, asked.send, from).await)))
            }
            ClientMessage::SendNow(asked) => {
                let reply = asked.replier(request);
                let request::SendNow { thread, item, turn } = asked;
                let sent = daemon.machines.standing().require_agents().map_err(Failure::refused).and_then(|()| {
                    self.with_thread(thread, |thread| {
                        thread.send_now(item, turn);
                    })
                });
                Replying::Now(reply.reply(sent))
            }
            ClientMessage::EditWaiting(asked) => {
                let reply = asked.replier(request);
                let request::EditWaiting { thread, item, text } = asked;
                let edited = self.with_thread(thread, |thread| thread.edit_waiting(item, text));
                Replying::Now(reply.reply(done_at(edited.and_then(|edited| edited.map_err(Failure::refused)))))
            }
            ClientMessage::RemoveWaiting(asked) => {
                let reply = asked.replier(request);
                let request::RemoveWaiting { thread, item } = asked;
                let removed = self.with_thread(thread, |thread| thread.remove_waiting(item));
                Replying::Now(reply.reply(done_at(removed.and_then(|removed| removed.map_err(Failure::refused)))))
            }
            ClientMessage::MoveWaiting(asked) => {
                let reply = asked.replier(request);
                let request::MoveWaiting { thread, item, before } = asked;
                let moved = self.with_thread(thread, |thread| thread.move_waiting(item, before));
                Replying::Now(reply.reply(done_at(moved.and_then(|moved| moved.map_err(Failure::refused)))))
            }
            ClientMessage::Interrupt(asked) => {
                let reply = asked.replier(request);
                let request::Interrupt { thread, turn } = asked;
                Replying::Now(reply.reply(done_at(self.with_thread(thread, |thread| thread.interrupt_holding(turn)))))
            }
            ClientMessage::AgentInterrupt(asked) => {
                let reply = asked.replier(request);
                let request::AgentInterrupt { thread, turn } = asked;
                Replying::Now(reply.reply(done_at(self.with_thread(thread, |thread| thread.interrupt(turn)))))
            }
            ClientMessage::Stop(asked) => {
                let reply = asked.replier(request);
                let stopped = self.with_thread(asked.thread, |thread| crate::delegation::stop(daemon, thread));
                Replying::Now(reply.reply(done_at(stopped)))
            }
            ClientMessage::Resume(asked) => {
                let reply = asked.replier(request);
                Replying::Now(reply.reply(done_at(self.with_thread(asked.thread, |thread| thread.resume()))))
            }
            ClientMessage::ResumeRun(asked) => {
                let (reply, daemon, thread) = (asked.replier(request), daemon.clone(), self.thread(asked.thread));
                Replying::run(reply, async move {
                    done_at(match thread {
                        Ok(thread) => crate::delegation::resume_run(&daemon, &thread).await.map_err(Failure::refused),
                        Err(gone) => Err(gone),
                    })
                })
            }
            ClientMessage::Answer(asked) => {
                let reply = asked.replier(request);
                let request::Answer { thread, item, answer } = asked;
                Replying::Now(reply.reply(done_at(self.with_thread(thread, |thread| thread.answer(item, answer)))))
            }
            ClientMessage::PrivateReply(asked) => {
                let reply = asked.replier(request);
                let request::PrivateReply { thread, request, value } = asked;
                let replied = self.with_thread(thread, |thread| thread.reply_privately(request, value));
                Replying::Now(reply.reply(done_at(replied)))
            }
            ClientMessage::Reply(asked) => {
                let reply = asked.replier(request);
                let request::Reply { thread, item, first, replies } = asked;
                let replied = self.with_thread(thread, |thread| thread.reply(item, first, replies));
                Replying::Now(reply.reply(done_at(replied)))
            }
            ClientMessage::Seen(asked) => {
                let reply = asked.replier(request);
                let request::Seen { thread, turn } = asked;
                Replying::Now(reply.reply(done_at(self.with_thread(thread, |thread| thread.seen(turn)))))
            }
            ClientMessage::MarkUnread(asked) => {
                let reply = asked.replier(request);
                Replying::Now(reply.reply(done_at(self.with_thread(asked.thread, |thread| thread.mark_unread()))))
            }
            ClientMessage::Look(asked) => {
                let reply = asked.replier(request);
                let looked = daemon.served(asked.thread).map(|served| served.head.read());
                let looked = looked.ok_or_else(|| Failure::not_found(no_such_thread(asked.thread)));
                Replying::Now(reply.reply(looked))
            }
            ClientMessage::MergeFavorites(asked) => {
                let reply = asked.replier(request);
                Replying::Now(reply.reply(listed(daemon.machines.merge_favorites(asked.favorites))))
            }
            ClientMessage::SetWriter(asked) => {
                let reply = asked.replier(request);
                let set = daemon.remembered().set_writer(asked.writer, daemon.agents());
                Replying::Now(reply.reply(listed(set.map(|at| ((), at)))))
            }
            ClientMessage::SetDefaultMode(asked) => {
                let set = daemon.remembered().set_default_mode(asked.mode);
                Replying::Now(asked.replier(request).reply(listed(set.map(|at| ((), at)))))
            }
            ClientMessage::LetAgentsStartFast(asked) => {
                let set = daemon.remembered().let_agents_start_fast(asked.allowed);
                Replying::Now(asked.replier(request).reply(listed(set.map(|at| ((), at)))))
            }
            ClientMessage::SetKeepAwake(asked) => {
                let set = daemon.remembered().set_keep_awake(asked.enabled);
                Replying::Now(asked.replier(request).reply(listed(set.map(|at| ((), at)))))
            }
            ClientMessage::SetRemoveWorktreesOnArchive(asked) => {
                let set = daemon.remembered().set_remove_worktrees_on_archive(asked.enabled);
                Replying::Now(asked.replier(request).reply(listed(set.map(|at| ((), at)))))
            }
            ClientMessage::ArchiveSubagents(asked) => {
                let reply = asked.replier(request);
                if !self.caller.is_linked() {
                    return Ok(Replying::Now(reply.reply(done_at(Err(Failure::refused("Only for linked machines."))))));
                }
                let daemon = daemon.clone();
                Replying::run(reply, async move {
                    let archiving = tokio::task::spawn_blocking(move || daemon.archive_subagents(asked.threads));
                    done_at(archiving.await.map_err(|_| Failure::failed("Could not archive subagents.")))
                })
            }
            ClientMessage::Organize(asked) => {
                let reply = asked.replier(request);
                let request::Organize { thread, change } = asked;
                let organized = daemon.organize(thread, change.clone()).map_err(Failure::refused);
                if let Ok(at) = &organized
                    && change == lithium_protocol::OrganizeAction::Archive
                    && self.hello.offers(lithium_protocol::ARCHIVE_WORKTREE)
                    && daemon.remembered().remove_worktrees_on_archive()
                {
                    let (daemon, at) = (daemon.clone(), at.clone());
                    Replying::run(reply, async move { (Ok(daemon.archive_worktree(thread).await), at) })
                } else {
                    Replying::Now(reply.reply(done(organized.map(|at| (None, at)))))
                }
            }
            ClientMessage::ProviderSignIn(asked) => {
                let daemon = daemon.clone();
                Replying::read(asked.replier(request), async move { Ok(daemon.agents().sign_in(&asked.agent).await) })
            }
            ClientMessage::ProviderLoginStatus(asked) => {
                let daemon = daemon.clone();
                Replying::read(asked.replier(request), async move { super::login::status(&daemon, &asked.agent).await })
            }
            ClientMessage::ProviderLogin(asked) => self.login(request, asked),
            ClientMessage::ProviderLoginInput(asked) => {
                let reply = asked.replier(request);
                Replying::Now(reply.reply(self.type_in(asked)))
            }
            ClientMessage::RefreshProviders(asked) => {
                let daemon = daemon.clone();
                Replying::run(asked.replier(request), async move {
                    listed(daemon.accounts().refresh_providers(&daemon).await)
                })
            }
            ClientMessage::ChangeAccount(asked) => {
                let reply = asked.replier(request);
                let daemon = daemon.clone();
                Replying::run(reply, async move {
                    #[cfg(unix)]
                    if let lithium_protocol::AccountChange::SetPreference { account, before, edit } = asked.change {
                        return listed(crate::provider_preferences::edit(daemon, account, before, edit).await);
                    }
                    let changing = tokio::task::spawn_blocking(move || daemon.accounts().change(&daemon, asked.change));
                    let changed = changing.await.unwrap_or_else(|_| Err("Account change interrupted.".into()));
                    listed(changed.map(|(_, at)| ((), at)))
                })
            }

            ClientMessage::ChangeProxy(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move {
                    let changing = tokio::task::spawn_blocking(move || daemon.proxies().change(&daemon, asked.change));
                    let changed = changing.await.unwrap_or_else(|_| Err("Connection change interrupted.".into()));
                    listed(changed.map(|at| ((), at)))
                })
            }
            ClientMessage::PooledAccounts(asked) => {
                let named = daemon.proxies().names(&asked.connection).map_err(Failure::refused);
                Replying::Now(asked.replier(request).reply(named))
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
            ClientMessage::ListThreads(asked) => {
                let (reply, daemon, linked) = (asked.replier(request), daemon.clone(), self.caller.is_linked());
                Replying::read(reply, async move {
                    let no_project = || Failure::not_found(no_such_project(asked.project.unwrap_or_default()));
                    let mut listed = daemon.listed(asked.project).ok_or_else(no_project)?;
                    for thread in listed.iter_mut().filter(|_| linked) {
                        daemon.machines.linked_activity(&mut thread.activity);
                    }
                    Ok(listed)
                })
            }
            ClientMessage::Repositories(asked) => {
                let machines = daemon.machines.clone();
                let (reply, repositories) = (asked.replier(request), daemon.projects().repositories(daemon.git()));
                Replying::read(reply, async move {
                    let repositories = repositories.await;
                    machines.refresh_repositories(Some(repositories.clone()));
                    Ok(repositories)
                })
            }
            ClientMessage::WorkingCopy(asked) => {
                let reply = asked.replier(request);
                if !self.caller.is_linked() {
                    return Ok(Replying::Now(
                        reply.reply(Err(Failure::refused("Only a linked machine can transfer a working copy."))),
                    ));
                }
                let (daemon, copying) = (daemon.clone(), self.copying.clone());
                Replying::read(reply, async move { copying.receive(&daemon, asked).await.map_err(Failure::refused) })
            }
            ClientMessage::RunCommand(asked) => {
                let reply = asked.replier(request);
                if let Err(refused) = self.for_a_run_elsewhere() {
                    return Ok(Replying::Now(reply.reply(Err(refused))));
                }
                let daemon = daemon.clone();
                Replying::read(reply, async move { Hosted::run(&daemon, asked).await.map_err(Failure::failed) })
            }
            ClientMessage::EndCommand(asked) => {
                daemon.workflows().hosted().end(asked.name);
                Replying::Now(asked.replier(request).reply(Ok(())))
            }
            ClientMessage::ReadWithin(asked) => {
                let reply = asked.replier(request);
                if let Err(refused) = self.for_a_run_elsewhere() {
                    return Ok(Replying::Now(reply.reply(Err(refused))));
                }
                let daemon = daemon.clone();
                Replying::read(reply, async move { Hosted::read(&daemon, asked).await.map_err(Failure::refused) })
            }
            ClientMessage::AwaitAnswer(asked) => {
                let reply = asked.replier(request);
                if let Err(refused) = self.for_a_run_elsewhere() {
                    return Ok(Replying::Now(reply.reply(Err(refused))));
                }
                let daemon = daemon.clone();
                Replying::read(reply, async move { Ok(daemon.workflows().next_answer(asked).await) })
            }
            ClientMessage::Models(asked) => {
                let (reply, models) = (asked.replier(request), daemon.agents().models(asked.agent));
                Replying::read(reply, async move { Ok(models.await) })
            }
            ClientMessage::Piece(asked) => {
                let (reply, thread, sha256) = (asked.replier(request), asked.thread, asked.sha256);
                match self.arriving.take(daemon, asked).await {
                    Ok(Taken::Held(held)) => Replying::Now(reply.reply(Ok(held))),
                    Ok(Taken::Whole { names, bytes }) => {
                        let daemon = daemon.clone();
                        Replying::run(reply, async move {
                            let kept = crate::attachments::keep_followed(daemon.store(), thread, sha256, names, bytes);
                            kept.await.map_err(Failure::failed)
                        })
                    }
                    Err(refused) => Replying::Now(reply.reply(Err(refused))),
                }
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
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::read(reply, async move { Ok(daemon.standing(Path::new(&asked.folder)).await) })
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
                let (overtaking, overtaken) = oneshot::channel::<std::convert::Infallible>();
                // The earlier one, if still unanswered, stops and is answered as overtaken as its sender goes.
                self.searching = Some(overtaking);
                let projects = daemon.projects().listed(|| ()).0;
                let found = crate::search::search(daemon.threads(), projects, asked.query, overtaken);
                Replying::read(reply, async move {
                    match found.await {
                        Some(found) => Ok(Found { threads: found.threads, messages: found.messages }),
                        None => Err(Failure::overtaken("a newer search was asked for")),
                    }
                })
            }
            ClientMessage::Usage(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                let local = !self.caller.is_linked();
                Replying::read(reply, async move {
                    let mut report = daemon.usage(Some(asked.starts.clone())).await.map_err(Failure::failed)?;
                    if local {
                        report.cached = daemon.machines.cached_usage(&asked.starts).map_err(Failure::failed)?;
                    }
                    Ok(report)
                })
            }
            ClientMessage::PullRequest(asked) => {
                let reply = asked.replier(request);
                let request::PullRequest { thread: id, host, repository, number } = asked;
                let Some(thread) = daemon.thread(id) else {
                    return Ok(Replying::Now(reply.reply(done(Err(Failure::not_found(no_such_thread(id)))))));
                };
                let read = pull_requests::detail(daemon.clone(), thread.folder(), host, repository, number);
                Replying::read(reply, async move { done(read.await.map_err(Failure::failed)) })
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
            ClientMessage::PullRequestImage(asked) => {
                let reply = asked.replier(request);
                let Some(thread) = daemon.thread(asked.thread) else {
                    return Ok(Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(asked.thread))))));
                };
                let git = daemon.git().clone();
                let folder = thread.folder();
                Replying::read(reply, async move {
                    crate::github::image(&git, folder.as_ref(), asked.image)
                        .await
                        .ok_or_else(|| Failure::failed("GitHub image unavailable."))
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
            ClientMessage::Picture(asked) => {
                let reply = asked.replier(request);
                let request::Picture { thread: id, path } = asked;
                let Some(thread) = daemon.thread(id) else {
                    return Ok(Replying::Now(reply.reply(Err(Failure::not_found(no_such_thread(id))))));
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
                    let unfound = Failure::not_found(no_such_thread(asked.thread));
                    return Ok(Replying::Now(reply.reply(done(Err(unfound)))));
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
                let source = acting.and_then(|acting| {
                    let using = daemon.using_worktree(&acting.thread.folder()).map_err(Failure::refused)?;
                    let (tell, told) = mpsc::unbounded_channel();
                    tokio::spawn(async move {
                        let _using = using;
                        // Fails only once the stream has been left, when no one waits for the rest.
                        let progress = |step: &str| drop(tell.send(Streamed::Item(step.to_owned())));
                        let acted = crate::git_actions::act(acting, act, progress).await;
                        let end = acted.map_or_else(|reason| Ended::Failed(Failure::failed(reason)), Ended::Completed);
                        let _ = tell.send(Streamed::End(end));
                    });
                    Ok(told)
                });
                self.open_stream(asked.replier(request), asked.streamer(request), source)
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
                self.open_stream(asked.replier(request), asked.streamer(request), source)
            }
            // A checkout cut off part way would leave the folder half moved.
            ClientMessage::Switch(asked) => {
                let reply = asked.replier(request);
                let request::Switch { folder, branch, create } = asked;
                let daemon = daemon.clone();
                Replying::run(reply, async move {
                    let _using = daemon.using_worktree(&folder).map_err(Failure::refused)?;
                    let folder = Path::new(&folder);
                    daemon
                        .git()
                        .switch_unless_at_work(folder, &branch, create, daemon.at_work())
                        .await
                        .map_err(Failure::refused)?;
                    Ok(daemon.standing(folder).await)
                })
            }
            ClientMessage::ProjectWorkflows(asked) => {
                let (reply, daemon) = (asked.replier(request), daemon.clone());
                Replying::run(reply, async move { crate::workflows::answer(&daemon, asked.project, asked.ask).await })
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
                    return Ok(Replying::Now(reply.reply(done(Err(Failure::not_found(no_such_thread(id)))))));
                };
                let Some(target) = Target::of(&host, &repository, number) else {
                    let unnamed = Failure::refused(pull_requests::unnamed(&repository));
                    return Ok(Replying::Now(reply.reply((Err(unnamed), At::default()))));
                };
                let daemon = daemon.clone();
                Replying::run(reply, async move {
                    done(pull_requests::act(&daemon, &thread, &target, act).await.map_err(Failure::failed))
                })
            }
        })
    }

    /// The thread, or that the daemon has no such thread.
    fn thread(&self, id: ThreadId) -> Result<Arc<Thread>, Failure> {
        self.daemon.thread(id).ok_or_else(|| Failure::not_found(no_such_thread(id)))
    }

    /// What the thread does with what was asked, or that the daemon has no such thread.
    fn with_thread<T>(&self, id: ThreadId, act: impl FnOnce(&Thread) -> T) -> Result<T, Failure> {
        Ok(act(&*self.thread(id)?))
    }
}

/// Who wrote a message a client sends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sender {
    Person,
    /// An agent of the client's machine, as [`request::AgentSend`] says.
    Agent {
        restart: bool,
    },
}

/// The message as the thread took it, with where that took effect. A message sent again after a dropped link is
/// answered as before, at the thread as it stands, and starts nothing. A client may name a thread another client
/// has just deleted.
async fn take_message(
    daemon: &Arc<Daemon>,
    asked: request::Send,
    from: Sender,
) -> Result<(Option<Delivered>, At), Failure> {
    let request::Send { thread: id, text, send_id, agent, selection, steer, attachments } = asked;
    let thread = daemon.thread(id).ok_or_else(|| Failure::not_found(no_such_thread(id)))?;
    let following = attachments.iter().any(|file| matches!(file, SentFile::Following(_)));
    // Kept before the message is sent, since the message refers to them.
    let kept = crate::attachments::keep(daemon.store(), id, attachments).await.map_err(Failure::failed)?;
    // A person's message is offered to the turn it was sent into once its files are kept, and after each they sent
    // into it before. An agent's, which no file follows, is offered as it is taken, and the agent told how it joined.
    let into = steer.filter(|_| from == Sender::Person);
    let arrived = into.filter(|_| following).map(|_| daemon.store().arrived(&kept));
    let message = SentMessage {
        text,
        send_id,
        agent: agent.clone(),
        selection: selection.clone(),
        steer: steer.filter(|_| into.is_none()),
        attachments: kept,
        unattended: from != Sender::Person,
        scheduled_task: None,
        values: None,
    };
    let author = match from {
        Sender::Person => crate::delegation::Author::User,
        Sender::Agent { .. } => crate::delegation::Author::AgentElsewhere,
    };
    let sent = crate::delegation::send(daemon, &thread, message, author).map_err(Failure::failed)?;
    let Some(taken) = sent else { return Ok((None, thread.at())) };
    if let Some(turn) = into {
        thread.send_into(taken.message, turn, arrived);
    }
    let taken = if from == (Sender::Agent { restart: true }) { taken.restarting(&thread) } else { taken };
    let listed = |count: Option<u64>| count.map_or_else(At::default, |count| At::of(Source::Workspace, count));
    let on = agent.unwrap_or_else(|| thread.runs_on().0);
    // A workflow is chosen for one thread, and is never what the next one starts on unasked.
    let chosen = selection.as_ref().filter(|_| on != WORKFLOW_AGENT);
    let remembered = chosen.and_then(|selection| daemon.remembered().remember(&on, selection));
    let touched = daemon.projects().touch(thread.project());
    let titling = crate::naming::title_first(daemon, &thread, send_id, &on);
    let at = taken.at.and(listed(remembered)).and(listed(touched)).and(titling);
    Ok((Some(Delivered { item: taken.message, joined: taken.joined }), at))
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
