use super::issues;
use crate::daemon::{Daemon, no_such_thread};
use crate::thread::Thread;
use lithium_protocol::{At, Failure, IssueLink, IssueLinkSource, IssueListState, LinearAnswer, LinearAsk, TeamIssues};
use std::sync::Arc;

const PAGE: u32 = 50;

/// With where a link or an unlink changed the thread; what else it asks is on no stream.
pub(crate) async fn answer(daemon: Arc<Daemon>, ask: LinearAsk) -> (Result<LinearAnswer, Failure>, At) {
    let refused = |failure| (Err(failure), At::default());
    let linear = daemon.linear().clone();
    let status =
        |done: Result<lithium_protocol::LinearStatus, String>| done.map(|status| LinearAnswer::Status { status });
    let answered = match ask {
        LinearAsk::Status => linear.run(|linear| Ok(LinearAnswer::Status { status: linear.status() })).await,
        LinearAsk::Connect { key } => linear.run(move |linear| status(linear.connect(&key))).await,
        LinearAsk::Disconnect => linear.run(move |linear| status(linear.disconnect())).await,
        LinearAsk::Bind { project, teams } => {
            if daemon.project(project).is_none() {
                return refused(Failure::not_found(crate::projects::no_such_project(project)));
            }
            linear.run(move |linear| status(linear.bind(project, teams).map(|()| linear.status()))).await
        }
        LinearAsk::Issues { state } => {
            let bound = match linear.connected() {
                Ok(connected) => connected,
                Err(refusal) => return refused(Failure::failed(refusal.detail)),
            };
            let mut teams: Vec<(String, lithium_protocol::ProjectId)> = Vec::new();
            for binding in bound.bindings.iter().filter(|binding| daemon.project(binding.project).is_some()) {
                for team in &binding.teams {
                    // A team bound to several projects is read once.
                    if !teams.iter().any(|(held, _)| held.eq_ignore_ascii_case(team)) {
                        teams.push((team.clone(), binding.project));
                    }
                }
            }
            let state = match state {
                IssueListState::All => "all",
                IssueListState::Open => "open",
                IssueListState::Closed => "closed",
            };
            linear
                .run(move |linear| {
                    let api = linear.api(&bound.key);
                    let teams = teams
                        .into_iter()
                        .map(|(team, project)| match issues::list(&api, &team, state, None, PAGE, None) {
                            Ok(page) => {
                                let issues = page.issues.iter().map(issues::row).collect();
                                TeamIssues { team, project, issues, error: None }
                            }
                            Err(refusal) => {
                                TeamIssues { team, project, issues: Vec::new(), error: Some(refusal.detail) }
                            }
                        })
                        .collect();
                    Ok(LinearAnswer::Issues { teams })
                })
                .await
        }
        LinearAsk::Link { thread, project, team, issue } => {
            let Some(held) = daemon.thread(thread) else {
                return refused(Failure::not_found(no_such_thread(thread)));
            };
            let link = IssueLink {
                project,
                team,
                key: issue.key.clone(),
                url: issue.url,
                source: IssueLinkSource::Manual,
                linked_at: crate::projects::now(),
                display_key: issue.key,
                title: issue.title,
            };
            return linked(&held, held.issues().link(link).is_some());
        }
        LinearAsk::Unlink { thread, team, key } => {
            let Some(held) = daemon.thread(thread) else {
                return refused(Failure::not_found(no_such_thread(thread)));
            };
            return linked(&held, held.issues().unlink(&team, &key).is_some());
        }
    };
    (answered.and_then(|answered| answered).map_err(Failure::failed), At::default())
}

fn linked(thread: &Thread, written: bool) -> (Result<LinearAnswer, Failure>, At) {
    match written {
        true => (Ok(LinearAnswer::Linked), thread.at()),
        false => (Err(Failure::failed("Could not change the issue link.")), At::default()),
    }
}
