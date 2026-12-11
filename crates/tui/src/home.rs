//! Choosing a project's home: which of the machines that are sat at and hold its repository keeps its one record.
//!
//! The interface carries the record between machines, as T3 Code's client writes a setting its machines share to each
//! in turn. The machine chosen is made the home first, and only once its daemon has answered are the other machines'
//! folders made checkouts, so a choice cut short leaves the record on at least one machine: two homes, which show as
//! two projects until the user chooses again, and never none.

use crate::feature::{Answer, Context};
use crate::fit::shown_reason;
use crate::group::Group;
use lithium_client::daemons::Ticket;
use lithium_client::data::{CarriedProject, Defaults, Project};
use lithium_client::link::DROPPED;
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use opentui::prelude::*;

/// What the machine chosen is asked to keep.
pub enum Takes {
    /// It is the project's home already, and only the other machines change.
    Nothing,
    /// Its folder, a checkout whose project no machine is seen to keep, is a project again with what it held.
    Back,
    /// The record of the home the project moves from.
    Carried(CarriedProject),
}

pub struct HomePlan {
    pub to: ProjectAt,
    pub takes: Takes,
    /// The home moved from, which becomes a checkout.
    from: Option<ProjectAt>,
    /// Each other project of the repository, which becomes a checkout, with what of its own it then no longer uses.
    others: Vec<(ProjectAt, Vec<String>)>,
    /// What of the chosen machine's own record the one carried replaces.
    replaced: Vec<String>,
    title: String,
}

impl HomePlan {
    /// For the project `of` of the group, or for its checkouts where no machine is seen to keep it, with the folder
    /// `to` on the machine chosen. `None` where the group no longer stands as it was offered.
    pub fn of(group: &Group, of: ProjectAt, to: ProjectAt) -> Option<Self> {
        let homes = group.homes();
        let Some((_, kept)) = homes.iter().find(|(at, _)| *at == of) else {
            let back = homes.is_empty() && group.checkouts().iter().any(|(at, _)| *at == to);
            let title = group.title().to_owned();
            let plan = Self { to, takes: Takes::Back, from: None, others: Vec::new(), replaced: Vec::new(), title };
            return back.then_some(plan);
        };
        let others = homes.iter().filter(|(at, _)| *at != of && *at != to);
        let others = others.map(|(at, own)| (*at, own_of(own, kept))).collect();
        let title = kept.title.clone();
        if of == to {
            let plan = Self { to, takes: Takes::Nothing, from: None, others, replaced: Vec::new(), title };
            return Some(plan);
        }
        let replaced = homes.iter().find(|(at, _)| *at == to).map(|(_, own)| own_of(own, kept));
        if replaced.is_none() && !group.checkouts().iter().any(|(at, _)| *at == to) {
            return None;
        }
        let carried =
            CarriedProject { title: title.clone(), defaults: kept.defaults.clone(), actions: kept.actions.clone() };
        let (takes, replaced) = (Takes::Carried(carried), replaced.unwrap_or_default());
        Some(Self { to, takes, from: Some(of), others, replaced, title })
    }

    /// Whether nothing would change: the machine chosen is the project's one home already.
    pub fn idle(&self) -> bool {
        matches!(self.takes, Takes::Nothing) && self.others.is_empty()
    }

    /// Every machine the choice changes something on, each of which must be reachable for it to be made.
    pub fn machines(&self) -> impl Iterator<Item = Machine> + '_ {
        let left = self.from.iter().chain(self.others.iter().map(|(at, _)| at));
        [self.to.machine].into_iter().chain(left.map(|at| at.machine))
    }

    fn leaves(&self) -> impl Iterator<Item = ProjectAt> + '_ {
        self.from.iter().copied().chain(self.others.iter().map(|(at, _)| *at))
    }

    /// The question, then what choosing does, a sentence each. `unreached` says some machine of the group is not
    /// reachable, and `alone` that the machine chosen is a controller, which no other machine reaches.
    pub fn asked(&self, name: &dyn Fn(Machine) -> String, unreached: bool, alone: bool) -> Vec<String> {
        let (to, title) = (name(self.to.machine), &self.title);
        let mut said = Vec::new();
        match &self.takes {
            Takes::Back => {
                said.push(format!("Make the folder on {to} a project again?"));
                said.push("It has the name, defaults, and actions it held.".to_owned());
                if unreached {
                    said.push(
                        "If a machine that is not reachable now keeps this project, both show once it is back, until \
                         you choose its home."
                            .to_owned(),
                    );
                }
            }
            Takes::Nothing => said.push(format!("Make {to} the only home of “{title}”?")),
            Takes::Carried(_) => {
                said.push(format!("Make {to} the home of “{title}”?"));
                said.push(format!("Its name, defaults, and actions go to {to}, where its new threads then start."));
                if !self.replaced.is_empty() {
                    said.push(format!("They replace {to}'s own {}.", listed(&self.replaced, "and")));
                }
            }
        }
        if let Some(from) = self.from {
            said.push(format!("The folder on {} becomes a checkout.", name(from.machine)));
        }
        for (at, own) in &self.others {
            let on = name(at.machine);
            said.push(match own.is_empty() {
                true => format!("The project on {on} becomes a checkout of it."),
                false => format!(
                    "The project on {on} becomes a checkout of it, and no longer uses its own {}.",
                    listed(own, "or")
                ),
            });
        }
        if self.leaves().next().is_some() {
            said.push("Threads stay on the machine they ran on.".to_owned());
        }
        if alone {
            said.push(format!("No other machine can reach {to}, a controller, so the project shows only there."));
        }
        said
    }
}

/// What of `own`, a project that stops being one, differs from `kept`, the record that stays, and so is no longer used.
fn own_of(own: &Project, kept: &Project) -> Vec<String> {
    let name = (own.title != kept.title).then(|| format!("name “{}”", own.title));
    let defaults = own.defaults != kept.defaults && own.defaults != Defaults::default();
    let actions = own.actions != kept.actions && !own.actions.is_empty();
    let parts = [defaults.then(|| "defaults".to_owned()), actions.then(|| "actions".to_owned())];
    name.into_iter().chain(parts.into_iter().flatten()).collect()
}

fn listed(parts: &[String], joined: &str) -> String {
    match parts {
        [] => String::new(),
        [only] => only.clone(),
        [first, second] => format!("{first} {joined} {second}"),
        [rest @ .., last] => format!("{}, {joined} {last}", rest.join(", ")),
    }
}

/// The choices under way, each waiting on a daemon's answer.
#[derive(Default)]
pub struct Moves {
    under_way: Vec<Move>,
}

struct Move {
    plan: HomePlan,
    to: String,
    /// Still unanswered, each with the name of the machine it was asked of.
    asked: Vec<(Ticket, String)>,
    /// Whether the machine chosen has answered that it is the home.
    made: bool,
    /// Each machine that did not make its folder a checkout, with why.
    kept: Vec<(String, String)>,
}

impl Moves {
    /// What to say at once where the choice could not be begun.
    pub fn begin(&mut self, plan: HomePlan, name: &dyn Fn(Machine) -> String, cx: &mut dyn Context) -> Option<String> {
        let to = name(plan.to.machine);
        let mut choice = Move { plan, to, asked: Vec::new(), made: false, kept: Vec::new() };
        let carried = match &choice.plan.takes {
            Takes::Nothing => {
                choice.leave(name, cx);
                return choice.ended().or_else(|| self.wait(choice));
            }
            Takes::Back => None,
            Takes::Carried(carried) => Some(carried.clone()),
        };
        match cx.daemons().make_project_home(choice.plan.to, carried) {
            Ok(ticket) => {
                cx.hear(ticket);
                choice.asked.push((ticket, choice.to.clone()));
                self.wait(choice)
            }
            Err(_) => Some(format!("Not chosen, as the daemon on {} could not be reached.", choice.to)),
        }
    }

    fn wait(&mut self, choice: Move) -> Option<String> {
        self.under_way.push(choice);
        None
    }

    /// `None` for a ticket that is no choice's, and else what to say, once the choice has ended.
    pub fn heard(
        &mut self,
        app: &App,
        ticket: Ticket,
        answer: Answer,
        name: &dyn Fn(Machine) -> String,
        cx: &mut dyn Context,
    ) -> Option<Option<String>> {
        let at = self.under_way.iter().position(|choice| choice.asked.iter().any(|(asked, _)| *asked == ticket))?;
        let choice = &mut self.under_way[at];
        let asked = choice.asked.iter().position(|(asked, _)| *asked == ticket)?;
        let (_, on) = choice.asked.remove(asked);
        let (refused, dropped) = match answer {
            Answer::Response(Response::Project(ProjectResponse::Changed)) => (None, false),
            Answer::Response(Response::Refused(reason)) => (Some(shown_reason(app, &reason)), false),
            Answer::Dropped => (Some(shown_reason(app, DROPPED)), true),
            _ => return Some(None),
        };
        match (choice.made, refused) {
            // The machine chosen may have kept the record before its link dropped, so only a refusal says it did not.
            (false, Some(reason)) if dropped => {
                let Move { plan, to, .. } = self.under_way.remove(at);
                let title = plan.title;
                return Some(Some(format!(
                    "Not known whether {to} keeps “{title}” now: {reason}. No other machine was changed. Where it \
                     shows on more than one machine, choose its home again."
                )));
            }
            (false, Some(reason)) => {
                self.under_way.remove(at);
                return Some(Some(format!("Not chosen, and nothing was changed: {reason}")));
            }
            (false, None) => choice.leave(name, cx),
            (true, Some(reason)) => choice.kept.push((on, reason)),
            (true, None) => {}
        }
        let ended = choice.ended();
        if ended.is_some() {
            self.under_way.remove(at);
        }
        Some(ended)
    }
}

impl Move {
    /// Asks each other machine to keep its folder as a checkout, the home being made.
    fn leave(&mut self, name: &dyn Fn(Machine) -> String, cx: &mut dyn Context) {
        self.made = true;
        for at in self.plan.leaves().collect::<Vec<_>>() {
            let on = name(at.machine);
            match cx.daemons().make_project_checkout(at) {
                Ok(ticket) => {
                    cx.hear(ticket);
                    self.asked.push((ticket, on));
                }
                Err(_) => self.kept.push((on, "its daemon could not be reached".to_owned())),
            }
        }
    }

    /// What to say, once every machine asked has answered.
    fn ended(&self) -> Option<String> {
        if !self.asked.is_empty() {
            return None;
        }
        let (title, to) = (&self.plan.title, &self.to);
        let done = match self.plan.takes {
            Takes::Back => format!("“{title}” is a project again, kept on {to}."),
            Takes::Nothing | Takes::Carried(_) => format!("“{title}” is kept on {to} now."),
        };
        let Some((on, reason)) = self.kept.first() else { return Some(done) };
        let still = match self.kept.len() {
            1 => format!("{on} still keeps it as a project too: {reason}"),
            more => format!("{on} and {} more still keep it as a project too: {reason}", more - 1),
        };
        Some(format!("{done} But {still}. Choose its home again to finish."))
    }
}
