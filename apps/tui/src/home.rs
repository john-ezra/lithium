//! A preference is one hub edit. Choosing it neither moves a folder nor reassigns existing threads.

use crate::feature::{Answer, Context};
use crate::fit::shown_reason;
use lithium_client::daemons::Ticket;
use lithium_client::machine::ProjectAt;
use lithium_client::response::Response;
use opentui::prelude::*;

#[derive(Default)]
pub struct Preferences {
    pending: Vec<Ticket>,
}

impl Preferences {
    pub fn choose(&mut self, to: ProjectAt, cx: &mut dyn Context) -> Result<(), &'static str> {
        let ticket = cx.daemons().prefer_checkout(to).map_err(|_| "Cannot reach the local daemon.")?;
        cx.hear(ticket);
        self.pending.push(ticket);
        Ok(())
    }

    pub fn heard(&mut self, app: &App, ticket: Ticket, answer: Answer) -> Option<String> {
        let at = self.pending.iter().position(|asked| *asked == ticket)?;
        self.pending.swap_remove(at);
        match answer {
            Answer::Response(Response::Refused(reason)) => Some(shown_reason(app, &reason)),
            Answer::Dropped => Some("Connection lost. Check the preferred machine when the hub reconnects.".into()),
            _ => None,
        }
    }
}
