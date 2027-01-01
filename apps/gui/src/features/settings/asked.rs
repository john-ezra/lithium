//! What Settings asked of the daemons and is yet to hear the answer to, and what it says of each answer: nothing where
//! the change was made, as the value then shows as the daemon holds it, and why where it was not. A shared preference
//! the group does not list is kept on this machine instead, at once.

use super::{Act, Settings};
use crate::daemons::Daemons;
use crate::feature::{Ask, Word};
use crate::preferences;
use gpui::{App, Context};
use lithium_client::client::{Client, Outcome, Ticket};
use lithium_client::data::{Account, AccountChange};
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::agent::AgentResponse;
use lithium_client::response::machines::MachinesResponse;
use lithium_client::settings::{Choice, Host, Revealed, SignIns};
use std::collections::HashMap;

const UNREACHED: &str = "Not changed, as the daemon could not be reached.";

#[derive(Default)]
pub(super) struct Asked {
    waiting: Vec<(Ticket, Choice)>,
    pub(super) sign_ins: SignIns<Ticket>,
}

impl Asked {
    /// The reveal follows the machines as they are now listed, and asks again where a proxy has been read since.
    pub(super) fn follow(&mut self, hosts: &[Host], cx: &App) {
        let ask = |machine, asked| Some(reveal_asked(Daemons::global(cx).client()?, machine, asked));
        self.sign_ins.follow(hosts, ask);
    }

    pub(super) fn waits_on(&self, act: Act) -> bool {
        self.waiting.iter().any(|(_, choice)| Act::Chose(*choice) == act)
    }

    fn preference_waits(&self) -> bool {
        self.waiting.iter().any(|(_, choice)| choice.preference(false, &[]).is_some())
    }

    /// Asks for the change the row chose, or makes it here; what to say where it could not be asked.
    pub(super) fn ask(
        &mut self,
        choice: Choice,
        machine: Machine,
        group_defaults: bool,
        cx: &mut Context<Settings>,
    ) -> Option<String> {
        let snapshot = Daemons::global(cx).snapshot();
        let listed = snapshot.machines_listed().filter(|group| group.preferences.is_some());
        let Some(client) = Daemons::global(cx).client() else { return Some(UNREACHED.to_owned()) };
        if let Some(group) = &listed
            && let Some(action) = choice.preference(group_defaults, &group.presets)
        {
            // One at a time, as each is read back before the next is made against it.
            if !self.preference_waits() {
                self.waiting.push((client.preferences(None, action), choice));
            }
            return None;
        }
        let ticket = match choice {
            Choice::ToolCalls(_) | Choice::LoadedSkills(_) | Choice::Readable(_) | Choice::EveryProject(_) => {
                if group_defaults {
                    return Some("Group defaults are unavailable.".into());
                }
                keep(choice, cx);
                cx.emit(Ask::Say(Word::Preferences));
                return None;
            }
            Choice::Mode(mode) => client.set_default_mode(machine, mode),
            Choice::AgentsStartFast(allowed) => client.let_agents_start_fast(machine, allowed),
            Choice::KeepAwake(enabled) => client.set_keep_awake(machine, enabled),
            Choice::RemoveWorktreesOnArchive(enabled) => client.set_remove_worktrees_on_archive(machine, enabled),
            Choice::ShowAccounts(machine, reveal) => {
                let Some(offer) = snapshot.offer(machine) else { return Some("Cannot reach this machine.".into()) };
                let ask = |asked| Some(reveal_asked(client, machine, asked));
                self.sign_ins.toggle(machine, reveal, &offer.accounts, &offer.proxies, ask);
                return None;
            }
            Choice::Provider(machine, index) if !self.waits_on(Act::Chose(choice)) => {
                let up = snapshot.machines().iter().any(|state| state.machine == machine && state.down.is_none());
                let account = snapshot
                    .offer(machine)
                    .and_then(|offer| offer.accounts.into_iter().filter(Account::is_first).nth(index))
                    .filter(|_| up);
                let Some(account) = account else { return Some("Cannot reach this machine.".to_owned()) };
                let change =
                    AccountChange::SetProviderEnabled { provider: account.provider, enabled: !account.enabled };
                client.change_account(machine, change)
            }
            Choice::RefreshProviders(machine) if !self.waits_on(Act::Chose(choice)) => {
                let ticket = client.refresh_providers(machine);
                self.sign_ins.refreshing(machine, ticket);
                ticket
            }
            _ => return None,
        };
        self.waiting.push((ticket, choice));
        None
    }

    /// What to say of the answer, where it was to something asked here; the result of a refresh goes in `refreshed`.
    pub(super) fn answered(
        &mut self,
        ticket: Ticket,
        outcome: &Outcome,
        refreshed: &mut HashMap<Machine, Result<(), String>>,
        cx: &App,
    ) -> Option<String> {
        let ask = |machine, asked| Some(reveal_asked(Daemons::global(cx).client()?, machine, asked));
        match outcome {
            Outcome::Response(reply) => self.sign_ins.heard(ticket, Some(reply), ask),
            Outcome::Dropped | Outcome::NotSent(_) | Outcome::Ended => self.sign_ins.heard(ticket, None, ask),
            _ => {}
        }
        let at = self.waiting.iter().position(|(asked, _)| *asked == ticket)?;
        let (_, choice) = self.waiting.remove(at);
        let refused = match outcome {
            Outcome::Response(Response::Refused(why)) => Some(why.clone()),
            _ => None,
        };
        let dropped = matches!(outcome, Outcome::Dropped | Outcome::NotSent(_));
        let name = |machine: Machine| {
            let machines = Daemons::global(cx).snapshot().machines();
            let named = machines.into_iter().find(|state| state.machine == machine).map(|state| state.name);
            named.unwrap_or_else(|| "this machine".to_owned())
        };
        match choice {
            Choice::RefreshProviders(machine) => {
                let status = match (outcome, refused) {
                    (Outcome::Response(Response::Agent(AgentResponse::ProvidersRefreshed { unavailable })), _) => {
                        if unavailable.is_empty() {
                            Ok(())
                        } else {
                            Err(format!("Unavailable · {}", unavailable.join(", ")))
                        }
                    }
                    (_, Some(why)) => Err(why),
                    _ if dropped => Err("Connection lost. Try again.".to_owned()),
                    // Answered with no word of what came of it: still waiting.
                    _ => {
                        self.waiting.push((ticket, choice));
                        return None;
                    }
                };
                refreshed.insert(machine, status);
                None
            }
            Choice::Provider(machine, _) => match refused {
                Some(why) => Some(format!("Cannot change providers on {}. {why}", name(machine))),
                None if dropped => {
                    Some(format!("Connection lost. Check the provider setting when {} reconnects.", name(machine)))
                }
                None => None,
            },
            Choice::Mode(_)
            | Choice::AgentsStartFast(_)
            | Choice::KeepAwake(_)
            | Choice::RemoveWorktreesOnArchive(_) => match refused {
                Some(why) => Some(format!("Not changed: {why}")),
                None if dropped => Some(UNREACHED.to_owned()),
                None => None,
            },
            _ => match (outcome, refused) {
                (Outcome::Response(Response::Machines(MachinesResponse::Preferences(_))), _) => None,
                (_, Some(why)) => Some(why),
                _ => Some("Connection lost. Check the preference when the machine reconnects.".to_owned()),
            },
        }
    }
}

/// Asks the machine what a reveal shows: who an account of its own is signed in as, or what a connection's proxy calls
/// the accounts it pools.
fn reveal_asked(client: &Client, machine: Machine, asked: Revealed) -> Ticket {
    match asked {
        Revealed::SignIn(agent) => client.provider_sign_in(machine, agent),
        Revealed::Pooled(connection) => client.pooled_accounts(machine, connection),
    }
}

/// Kept on this machine, where the group lists no preferences.
fn keep(choice: Choice, cx: &mut App) {
    match choice {
        Choice::ToolCalls(chosen) => preferences::keep_tool_calls(chosen, cx),
        Choice::LoadedSkills(show) => preferences::keep_loaded_skills(show, cx),
        Choice::Readable(readable) => preferences::keep_readable(readable, cx),
        Choice::EveryProject(every) => preferences::keep_every_project(every, cx),
        _ => {}
    }
}
