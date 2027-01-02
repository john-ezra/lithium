//! The updates page's rules are the client library's, in [`lithium_client::settings::Updates`]; this carries what they
//! ask to this interface's daemons and hears the answers for them.

use super::{Answer, Context, Settings, TerminalFit};
use crate::feature::Ask;
use crate::fit::{columns, cut_end};
use lithium_client::daemons::{Daemons, MachinesListed, Ticket};
use lithium_client::data::ReleaseAction;
use lithium_client::link::Outage;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::revision::Revision;
use lithium_client::settings::Releases;
use lithium_client::settings::{Fit, UpdateReview};
use opentui::native::WrapMode;
use opentui::prelude::*;

pub use lithium_client::settings::Manage;

pub type Updates = lithium_client::settings::Updates<Ticket>;

/// What the page asks of the daemons, through the interface's own.
pub struct Releasing<'a>(pub &'a mut dyn Context);

impl Releases for Releasing<'_> {
    type Ticket = Ticket;

    fn manage_release(&mut self, machine: Option<String>, action: ReleaseAction) -> Ticket {
        let ticket = self.0.daemons().manage_release(machine, action);
        self.0.hear(ticket);
        ticket
    }

    fn list_machines(&mut self) -> Ticket {
        let ticket = self.0.daemons().list_machines();
        self.0.hear(ticket);
        ticket
    }

    fn reopen(&mut self) {
        self.0.queue(Ask::Reopen);
    }

    fn group_told(&mut self) -> Revision {
        self.0.daemons().group_told().0
    }

    fn group(&mut self) -> Option<MachinesListed> {
        self.0.daemons().machines_listed().cloned()
    }

    fn apart(&mut self) -> Vec<String> {
        apart(self.0.daemons())
    }
}

/// The daemon's answer, where it gave one.
pub fn answered(answer: &Answer) -> Option<&Response> {
    match answer {
        Answer::Response(response) => Some(response),
        _ => None,
    }
}

fn apart(daemons: &Daemons) -> Vec<String> {
    let machines = daemons.machines();
    let outage = |machine| daemons.down(machine).map(|down| down.outage);
    let apart = |machine: &Machine| matches!(outage(*machine), Some(Outage::Older | Outage::Newer));
    machines.all().into_iter().filter(apart).map(|machine| machines.name(machine)).collect()
}

impl Settings {
    pub(super) fn draw_review(&self, fit: &TerminalFit<'_>, mut review: UpdateReview, room: usize) {
        let app = fit.app;
        let theme = app.theme();
        let mut lines = Vec::new();
        let muted = theme.muted;
        let text = theme.foreground;
        let paragraph = |s: &str, color| fit.wrapped(&fit.one_line(s)).into_iter().map(move |part| (part, color));
        if !review.subtitle.is_empty() {
            lines.extend(paragraph(&review.subtitle, muted));
            lines.push((String::new(), muted));
        }
        for warning in &review.warnings {
            lines.extend(paragraph(warning, theme.warning));
        }
        if !review.warnings.is_empty() {
            lines.push((String::new(), muted));
        }

        let mut widths = vec![0; review.columns.len()];
        for row in std::iter::once(&mut review.columns).chain(&mut review.machines) {
            for (cell, width) in row.iter_mut().zip(&mut widths) {
                *cell = fit.one_line(cell);
                *width = (*width).max(columns(app, cell));
            }
        }
        let spare = fit.inside.saturating_sub(widths.iter().sum());
        let gap = (spare / (widths.len() - 1)).min(3);
        if gap > 0 {
            let aligned = |cells: &[String]| {
                let mut line = String::new();
                for (i, cell) in cells.iter().enumerate() {
                    line.push_str(cell);
                    if i + 1 < cells.len() {
                        line.push_str(&" ".repeat(widths[i] - columns(app, cell) + gap));
                    }
                }
                line
            };
            lines.push((aligned(&review.columns), muted));
            lines.extend(review.machines.iter().map(|row| (aligned(row), text)));
        } else {
            // Keep every version beside its package when the table would run past the edge.
            for row in &review.machines {
                lines.extend(paragraph(&row[0], text));
                for (name, value) in review.columns.iter().zip(row).skip(1) {
                    if value != "-" {
                        lines.extend(paragraph(&format!("{name} {value}"), muted));
                    }
                }
            }
        }
        if !review.skipped.is_empty() {
            lines.push((String::new(), muted));
            lines.push(("Skipped".into(), muted));
            for (machine, why) in review.skipped {
                lines.extend(paragraph(&format!("{machine} · {why}"), text));
            }
        }
        lines.push((String::new(), muted));
        for note in &review.notes {
            lines.extend(paragraph(note, text));
        }

        if room == 1 {
            lines.retain(|(line, _)| !line.is_empty());
        }
        let shown = self.window.show(lines.len(), room, None);
        let scope = if room < lines.len() {
            format!("{}–{} of {}", shown.start + 1, shown.end, lines.len())
        } else {
            String::new()
        };
        self.scope.set(&scope, false);
        self.title.set_text(cut_end(app, &review.title, fit.inside.saturating_sub(scope.chars().count() + 1)));
        self.notice.visible(false);
        self.rows.clear();
        for (line, color) in lines.drain(shown) {
            self.rows.add(&Text::new(app, line).height(1).padding_x(1).wrap(WrapMode::None).fg(color));
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Interface;
    use crate::reopen::{Found, Left, Replace, Wanted};
    use crate::testing::{
        TestDirectory, choose_value, in_settings, machine_requests, mark, next_interface, screen_of_height, settled,
    };
    use lithium_client::link::MachinesReply;
    use lithium_protocol::machines::{
        Channel, MachineAccess, MachinesAnswer, MachinesRequest, Member, ReleaseAction, ReleaseStatus, UpdateOffer,
        WorkSwitches,
    };
    use opentui::testing::TestApp;
    use std::{cell::RefCell, rc::Rc, time::Duration};

    fn reply(app: &TestApp, asked: MachinesRequest, answer: MachinesAnswer) {
        let (request, _) = machine_requests().into_iter().rfind(|(_, req)| *req == asked).unwrap();
        app.proxy().send(MachinesReply { request, answer: Ok(answer) }).unwrap();
        settled(app);
    }

    fn other() -> Member {
        Member {
            name: "Other".into(),
            addresses: vec!["192.0.2.7:7300".parse().unwrap()],
            access: MachineAccess::Full(WorkSwitches::BOTH),
            off: false,
            connected: false,
            other_links: None,
            last_connected: None,
        }
    }

    fn release(app: &TestApp, machine: Option<&str>, action: ReleaseAction, status: ReleaseStatus) {
        let asked = MachinesRequest::Release { machine: machine.map(str::to_owned), action };
        reply(app, asked, MachinesAnswer::Release { status });
    }

    fn running(version: &str) -> ReleaseStatus {
        ReleaseStatus { installed: vec![], running: version.into(), channel: Channel::Stable, update: None }
    }

    fn offered(offer: u64) -> ReleaseStatus {
        let update = UpdateOffer {
            changes: vec![],
            affected: vec![],
            target: "1.1.0".into(),
            offer,
            turns: 1,
            terminals: 0,
            browsers: 0,
            threads: vec![],
        };
        ReleaseStatus { update: Some(update), ..running("1.0.0") }
    }

    fn in_updates(app: &TestApp) {
        in_settings(app, &["Updates"]);
        let members = vec![other()];
        reply(
            app,
            MachinesRequest::List,
            MachinesAnswer::Machines {
                members,
                dialed_at: vec![],
                codes: vec![],
                pairing_requests: vec![],
                trust: Default::default(),
            },
        );
        release(app, None, ReleaseAction::Status, running("1.0.0"));
        release(app, Some("Other"), ReleaseAction::Status, running("1.0.0"));
    }

    fn check_all(app: &TestApp) {
        mark(app, "Check for updates");
        app.press("enter");
    }

    #[test]
    fn a_group_check_reaches_an_apparently_offline_machine_once_even_if_its_older_protocol_is_seen_twice() {
        use crate::testing::{FromMachine, among, earlier, thread_page};
        use lithium_client::link::{Disconnected, Outage};
        use lithium_client::machine::Machine;
        use lithium_protocol::{GroupUpdate, MachinesListed};

        let (app, machines, _) = among(80, 36, thread_page(earlier()), &["Other"], |_| Machine::HERE);
        let members = vec![Member { other_links: Some(vec![]), ..other() }];
        app.proxy()
            .send(GroupUpdate::Machines(Box::new(MachinesListed { members: members.clone(), ..Default::default() })))
            .unwrap();
        settled(&app);
        crate::testing::shortcut(&app, "s u");
        settled(&app);
        reply(
            &app,
            MachinesRequest::List,
            MachinesAnswer::Machines {
                members,
                dialed_at: vec![],
                codes: vec![],
                pairing_requests: vec![],
                trust: Default::default(),
            },
        );
        let disconnected = |outage| {
            app.proxy()
                .send(FromMachine {
                    machine: machines.named("Other").unwrap(),
                    said: Disconnected { reason: "Cannot open threads".into(), outage },
                })
                .unwrap();
            settled(&app);
        };
        let on_other = |action| MachinesRequest::Release { machine: Some("Other".into()), action };
        let answer = |action| {
            let status =
                ReleaseStatus { installed: vec![], running: "1.0.0".into(), channel: Channel::Stable, update: None };
            reply(&app, on_other(action), MachinesAnswer::Release { status });
        };
        disconnected(Outage::Older);
        answer(ReleaseAction::Status);
        answer(ReleaseAction::Check);
        disconnected(Outage::Retrying);
        disconnected(Outage::Older);
        answer(ReleaseAction::Status);

        let checks = machine_requests().into_iter().filter(|(_, request)| *request == on_other(ReleaseAction::Check));
        assert_eq!(checks.count(), 1);
    }

    #[test]
    fn enter_at_another_channel_of_a_machine_switches_that_machine_alone() {
        let (app, _) = screen_of_height(36);
        in_settings(&app, &["Updates"]);
        release(&app, None, ReleaseAction::Status, running("1.0.0"));
        choose_value(&app, "Release channel", "Dev");
        let switched: Vec<_> = machine_requests()
            .into_iter()
            .filter_map(|(_, request)| match request {
                MachinesRequest::Release { machine, action: ReleaseAction::Choose(channel) } => {
                    Some((machine, channel))
                }
                _ => None,
            })
            .collect();
        assert_eq!(switched, [(None, Channel::Dev)]);
    }

    #[test]
    fn update_all_never_restarts_a_machine_that_answered_after_confirmation_opened() {
        let (app, _) = screen_of_height(36);
        in_updates(&app);
        check_all(&app);
        release(&app, None, ReleaseAction::Check, offered(1));
        mark(&app, "Update all");
        app.press("enter");
        release(&app, Some("Other"), ReleaseAction::Check, offered(2));
        app.press("right");
        app.press("enter");
        assert_eq!(installs(), [(None, 1)]);
    }

    fn installs() -> Vec<(Option<String>, u64)> {
        machine_requests()
            .into_iter()
            .filter_map(|(_, request)| match request {
                MachinesRequest::Release { machine, action: ReleaseAction::Install { offer, .. } } => {
                    Some((machine, offer))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn updating_one_machine_leaves_the_other_ready_machine_alone() {
        let (app, _) = screen_of_height(36);
        in_updates(&app);
        check_all(&app);
        release(&app, None, ReleaseAction::Check, offered(1));
        release(&app, Some("Other"), ReleaseAction::Check, offered(2));
        mark(&app, "Other");
        app.press("enter");
        app.press("right");
        app.press("enter");
        release(&app, Some("Other"), offered(2).update.unwrap().install(), running("1.1.0"));

        assert_eq!(installs(), [(Some("Other".into()), 2)]);
    }

    #[test]
    fn updates_opened_again_shows_what_a_machine_updated_from_elsewhere_now_runs() {
        let (app, _) = screen_of_height(36);
        in_updates(&app);
        check_all(&app);
        release(&app, None, ReleaseAction::Check, running("1.0.0"));
        release(&app, Some("Other"), ReleaseAction::Check, running("1.0.0"));
        assert!(!settled(&app).contains("1.1.0"));
        app.press("esc");
        app.press("esc");

        in_settings(&app, &["Updates"]);
        release(&app, Some("Other"), ReleaseAction::Status, running("1.1.0"));

        let shown = settled(&app);
        assert!(shown.contains("1.1.0"), "{shown}");
    }

    #[test]
    fn the_interface_an_update_opens_names_the_machine_the_update_went_on_without() {
        let state = TestDirectory::new("update-all-left");
        next_interface(Interface::in_state(&state.0));
        let (app, _) = screen_of_height(36);
        let left = Rc::new(RefCell::new(None));
        app.on_message(|cx, _: &Wanted| cx.app().proxy().send(Found(Ok("lithium".into()))).unwrap());
        app.on_message({
            let left = left.clone();
            move |_, replace: &Replace| *left.borrow_mut() = Some(Left::read(replace.left.clone()).unwrap())
        });
        in_updates(&app);
        check_all(&app);
        release(&app, None, ReleaseAction::Check, offered(1));
        mark(&app, "Update all");
        app.press("enter");
        app.press("right");
        app.press("enter");
        let install = offered(1).update.unwrap().install();
        release(&app, None, install, running("1.1.0"));

        assert!(app.wait_until(Duration::from_secs(5), || left.borrow().is_some()), "{}", settled(&app));
        let left = left.take().unwrap();
        assert!(left.notes.iter().any(|note| note.contains("Other")), "{:?}", left.notes);
    }
}
