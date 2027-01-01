//! `lithiumd uninstall` asks the daemon at its socket what its ending would end and, once the user has agreed, to end.
//! The daemon ends itself, so nothing outside it has to find its process or tell what started it.

use super::{Machines, lock};
use lithium_protocol::machines::{MachinesAnswer, StopOffer};
use std::time::{SystemTime, UNIX_EPOCH};

impl Machines {
    pub(super) async fn stop(&self, offer: Option<u64>) -> Result<MachinesAnswer, String> {
        let ending = self.updates.ending()?;
        let Some(offer) = offer else {
            // A program that has moved since it started, as the Mac app's has once the app is moved, is named as it
            // was started, which leads into no installation.
            let program =
                std::env::current_exe().map(|started| lithium_protocol::canonical(&started).unwrap_or(started));
            let program = program.map_err(|error| format!("Cannot name the daemon's program: {error}"))?;
            let offer = StopOffer {
                offer: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64,
                program: program.to_str().ok_or("The daemon's program is not UTF-8")?.to_owned(),
                turns: ending.turns,
                terminals: ending.terminals,
                browsers: ending.browsers,
                threads: ending.threads.clone(),
            };
            *lock(&self.updates.stop) = Some((offer.offer, ending));
            return Ok(MachinesAnswer::Stop { offer });
        };
        let offered = lock(&self.updates.stop).take_if(|(offered, _)| *offered == offer);
        let (_, offered) = offered.ok_or("The offer to stop has changed. Check again.")?;
        if !offered.covers(&ending) {
            return Err("New work started. Check again to confirm the stop.".into());
        }
        crate::service::end().await.map(|()| MachinesAnswer::Done)
    }
}
