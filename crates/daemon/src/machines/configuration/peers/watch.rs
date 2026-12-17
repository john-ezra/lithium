use super::{Arc, ListChange, Machines, PublicKey, lock};
use std::time::Duration;

impl Machines {
    pub(in crate::machines::configuration) fn library_changed(&self) {
        {
            let _guard = lock(&self.writing);
            self.exchanges.revise();
        }
        self.changed.send_replace(());
        self.exchange_with_all(true);
    }

    pub(in crate::machines) fn library_disconnected(&self, peer: PublicKey) {
        let reports = &self.configuration.peer_status;
        if reports.participating(peer)
            && let Ok(roster) = self.roster()
            && self.hub_contact(&roster, peer)
        {
            reports.offline(peer);
            // Only the hub publishes a directory to the other members.
            if roster.hub() != Some(peer) {
                self.library_changed();
            }
        }
    }

    // Only opted-in machines watch metadata. Idle groups never dial each other on a timer.
    pub(in crate::machines) async fn watch_library(self: Arc<Self>) {
        let config = &self.configuration;
        let mut active = config.peers_active.subscribe();
        {
            let _guard = lock(&config.writing);
            config.peers_active.send_replace(config.participating());
        }
        let mut last = None;
        loop {
            if !*active.borrow_and_update() {
                last = None;
                if active.changed().await.is_err() {
                    return;
                }
                continue;
            }
            let shared = config.clone();
            let now =
                tokio::task::spawn_blocking(move || shared.read().and_then(|s| s.peer_stamp(shared.home.path())).ok())
                    .await
                    .unwrap_or_default();
            if last.replace(now).is_some_and(|old| old != now) {
                self.list.send(ListChange::ConfigurationChanged);
                self.library_changed();
            }
            tokio::select! {
                _ = active.changed() => {},
                _ = tokio::time::sleep(Duration::from_secs(3)) => {},
            }
        }
    }
}
