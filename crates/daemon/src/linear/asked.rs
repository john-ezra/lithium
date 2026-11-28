//! What a client asks of the daemon's connection to Linear, as T3 Code's settings ask of its server's tracker and its
//! issues page lists the issues of every project bound to a team.

use super::issues;
use crate::daemon::{Daemon, no_such_thread};
use nullcode_protocol::{IssueLink, IssueLinkSource, IssueListState, LinearAnswer, LinearAsk, TeamIssues};
use std::sync::Arc;

/// How many issues of each team a listing holds, as T3 Code's issues page reads them.
const PAGE: u32 = 50;

/// What comes of `ask`.
pub(crate) async fn answer(daemon: Arc<Daemon>, ask: LinearAsk) -> LinearAnswer {
    let linear = daemon.linear().clone();
    let status = |done: Result<nullcode_protocol::LinearStatus, String>| match done {
        Ok(status) => LinearAnswer::Status { status },
        Err(reason) => LinearAnswer::Failed { reason },
    };
    let answered = match ask {
        LinearAsk::Status => linear.run(|linear| LinearAnswer::Status { status: linear.status() }).await,
        LinearAsk::Connect { key } => linear.run(move |linear| status(linear.connect(&key))).await,
        LinearAsk::Disconnect => linear.run(move |linear| status(linear.disconnect())).await,
        LinearAsk::Bind { project, teams } => {
            if daemon.project(project).is_none() {
                return LinearAnswer::Failed { reason: crate::projects::no_such_project(project) };
            }
            linear.run(move |linear| status(linear.bind(project, teams).map(|()| linear.status()))).await
        }
        LinearAsk::Issues { state } => {
            let bound = match linear.connected() {
                Ok(connected) => connected,
                Err(refusal) => return LinearAnswer::Failed { reason: refusal.detail },
            };
            let mut teams: Vec<(String, nullcode_protocol::ProjectId)> = Vec::new();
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
                    LinearAnswer::Issues { teams }
                })
                .await
        }
        LinearAsk::Link { thread, project, team, issue } => {
            let Some(held) = daemon.thread(thread) else {
                return LinearAnswer::Failed { reason: no_such_thread(thread) };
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
            return linked(held.link_issue(link).is_some());
        }
        LinearAsk::Unlink { thread, team, key } => {
            let Some(held) = daemon.thread(thread) else {
                return LinearAnswer::Failed { reason: no_such_thread(thread) };
            };
            return linked(held.unlink_issue(&team, &key).is_some());
        }
    };
    answered.unwrap_or_else(|reason| LinearAnswer::Failed { reason })
}

fn linked(written: bool) -> LinearAnswer {
    match written {
        true => LinearAnswer::Linked,
        false => LinearAnswer::Failed { reason: "Could not change the issue link.".to_owned() },
    }
}
