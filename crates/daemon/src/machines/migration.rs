//! Members without listeners can connect to the chosen hub for migration. Only the direction of the requests changes.
use super::exchange::{Answer, Connection, Request, receive, send};
use super::hub::{Operation, Outcome};
use super::noise::PublicKey;
use super::{Machines, lock};
use lithium_protocol::machines::ANSWERED_WITHIN;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

const WINDOW: Duration = Duration::from_secs(5 * 60);
pub(super) const UNREACHABLE: &str =
    "Cannot reach this member. Update and connect it, or run lithium pair --migrate-via <hub> there.";

type Call = (Operation, oneshot::Sender<Result<Outcome, String>>);

#[derive(Default)]
pub(super) struct Migrations {
    offers: Mutex<HashMap<PublicKey, mpsc::Sender<Call>>>,
    outbound: Mutex<Option<oneshot::Sender<()>>>,
}

pub(super) struct Route(mpsc::Sender<Call>);

impl Migrations {
    pub(super) fn route(&self, key: PublicKey) -> Option<Route> {
        lock(&self.offers).get(&key).filter(|offer| !offer.is_closed()).cloned().map(Route)
    }
}

impl Route {
    pub(super) async fn ask(self, operation: Operation) -> Result<Outcome, String> {
        let (reply, result) = oneshot::channel();
        self.0.try_send((operation, reply)).map_err(|_| UNREACHABLE)?;
        result.await.map_err(|_| UNREACHABLE)?
    }
}

impl Connection {
    async fn migration_reply(&mut self, result: Result<Outcome, String>) -> bool {
        let answer = Answer::Hub { result };
        matches!(timeout(ANSWERED_WITHIN, send(&mut self.stream, &mut self.transport, &answer)).await, Ok(Ok(())))
    }
}

impl Operation {
    pub(super) fn for_migration(&self) -> bool {
        matches!(self, Self::Inspect | Self::Migrate { .. })
    }
}

impl Machines {
    pub(super) async fn migrate_via(self: &Arc<Self>, name: &str) -> Result<String, String> {
        let (hub, addresses) = self.settings_target(name)?;
        if self.roster()?.hub().is_some_and(|key| key != hub) {
            return Err("This machine already follows another hub.".into());
        }
        let mut connection = self.connect(&hub, addresses).await.map_err(|_| "Cannot reach the chosen hub.")?;
        if !matches!(connection.ask(&Request::MigrateVia).await, Ok(Answer::Hub { result: Ok(Outcome::Ready) })) {
            return Err("Check that the chosen hub is up to date and has this machine switched on.".into());
        }
        let (replace, mut replaced) = oneshot::channel();
        *lock(&self.migrations.outbound) = Some(replace);
        let machines = self.clone();
        tokio::spawn(async move {
            let window = machines.migration_window(hub);
            tokio::pin!(window);
            loop {
                let request = tokio::select! {
                    _ = &mut replaced => return,
                    _ = &mut window => return,
                    request = receive::<Request>(&mut connection.stream, &mut connection.transport) => request,
                };
                let Ok(Some(Request::Hub { operation })) = request else { return };
                if !operation.for_migration() {
                    return;
                }
                let applying = matches!(*operation, Operation::Migrate { .. });
                let result = machines.hub_operation(hub, *operation).await;
                let done = applying && result.is_ok();
                if !connection.migration_reply(result).await || done {
                    return;
                }
            }
        });
        Ok(format!("Connected for five minutes. Review and apply the upgrade with lithium pair --migrate on {name}."))
    }

    async fn migration_window(&self, peer: PublicKey) {
        let mut changed = self.follow();
        let _ = timeout(WINDOW, async {
            while self.roster().is_ok_and(|roster| roster.enabled(peer)) && changed.changed().await.is_ok() {}
        })
        .await;
    }

    pub(super) async fn accept_migration(&self, caller: PublicKey, mut connection: Connection) {
        let Ok(own) = self.key().map(|key| key.public()) else { return };
        let Ok(roster) = self.roster() else { return };
        if !roster.enabled(caller) || roster.hub().is_some_and(|hub| hub != own) {
            return;
        }
        let (offer, mut calls) = mpsc::channel::<Call>(1);
        lock(&self.migrations.offers).insert(caller, offer);
        if connection.migration_reply(Ok(Outcome::Ready)).await {
            let window = self.migration_window(caller);
            tokio::pin!(window);
            let mut byte = [0];
            loop {
                let call = tokio::select! {
                    _ = &mut window => break,
                    _ = connection.stream.peek(&mut byte) => break,
                    call = calls.recv() => call,
                };
                let Some((operation, reply)) = call else { break };
                if !self.roster().is_ok_and(|current| current.enabled(caller)) {
                    break;
                }
                let request = Request::Hub { operation: Box::new(operation) };
                let Ok(Answer::Hub { result }) = connection.ask(&request).await else { break };
                let _ = reply.send(result);
            }
        }
        drop(calls);
        lock(&self.migrations.offers).retain(|_, offer| !offer.is_closed());
    }
}
