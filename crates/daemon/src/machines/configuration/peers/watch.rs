use super::{Arc, Configuration, ListChange, Machines, lock};
use crate::machines::library::LocalLibrary;
use std::time::Duration;

impl Machines {
    // Only opted-in machines watch metadata. Idle groups never dial each other on a timer.
    pub(in crate::machines::configuration) async fn watch_library(self: Arc<Self>, config: Arc<Configuration>) {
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
            if last.replace(now) != Some(now) {
                let machines = self.clone();
                let refresh = tokio::task::spawn_blocking(move || {
                    let _writing = lock(&machines.writing);
                    let roster = machines.roster()?;
                    machines.refresh_hub_library(&roster).map_err(|e| e.to_string())
                })
                .await;
                if let Ok(Err(error)) = refresh {
                    eprintln!("lithiumd: cannot update the shared library: {error}");
                }
                self.list.send(ListChange::ConfigurationChanged);
                self.library_changed();
            }
            tokio::select! {
                _ = active.changed() => last = None,
                _ = tokio::time::sleep(Duration::from_secs(3)) => {},
            }
        }
    }
}
