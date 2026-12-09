//! The plan's usage limits of the account the page's agent uses, as T3 Code's `/usage-limits` shows them: each window
//! the provider reports, how much of it is used, and when it resets. What it shows is what the page's session row says,
//! in the same figures.

use crate::accounts::provider_name;
use crate::click::{PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::Model;
use crate::fit::{columns, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::limits::{self, Gauge, LimitGauges};
use lithium_client::data::Limits;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

const TITLE: &str = "Usage limits";

const NOT_YET_KNOWN: &str = "Not yet known. They show once the provider has said them.";
const NOT_AVAILABLE: &str = "Not available. The provider gives none for an API key, which no plan's limits apply \
                             to, or while it is not signed in.";
const NONE_REPORTED: &str = "The provider reported none.";
const NO_SOURCE: &str = "Lithium follows no limits for this agent.";

/// As "100%".
const PERCENT: usize = 4;

const GAP: &str = "  ";

/// Narrower than this, a window's meter is left out.
const METER_LEAST: usize = 8;

pub struct Usage {
    pub view: View,
    title: Text,
    aside: Text,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    room: Room,
}

/// The account the page's agent uses, named as T3 Code names a provider's instance, and its limits as the session row
/// has them.
struct Whose {
    account: String,
    limits: Limits,
}

fn whose(model: &Model) -> Option<Whose> {
    let agent = model.agent()?;
    let offered = model.offered(model.on());
    let account = offered.and_then(|offered| offered.accounts.into_iter().find(|account| account.id == agent));
    let limits = match model.shown() {
        Some(_) => model.thread_shown()?.limits.clone(),
        None => account.as_ref()?.limits.clone(),
    };
    let account = match account {
        Some(account) if account.name == provider_name(&account.provider) => account.name,
        Some(account) => format!("{} · {}", provider_name(&account.provider), account.name),
        None => agent,
    };
    Some(Whose { account, limits })
}

/// Whether the page's agent has limits that Lithium follows, which `/usage` needs.
pub fn follows(model: &Model) -> bool {
    whose(model).is_some_and(|whose| whose.limits != Limits::NoSource)
}

impl Usage {
    pub fn new(app: &App, room: &Room, named: KeysLine) -> Self {
        let title = Text::new(app, TITLE).wrap(WrapMode::None);
        let aside = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, Some(&aside), &rows, &keys);
        named.clicked_in(&keys);
        Self { view, title, aside, rows, keys, named, room: room.clone() }
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.aside), &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.keys.set_text(self.named.row(app, vec![Hint::own("esc", "close")], usize::from(width)));
        let model = around.model();
        let whose = whose(&model);
        let said = |text: &str| wrapped(app, text, inside).into_iter().map(|line| vec![line.fg(theme.muted)]).collect();
        let heard = whose.as_ref().map_or(&Limits::NoSource, |whose| &whose.limits);
        let (lines, age): (Vec<Vec<Span<'static>>>, _) = match (heard, limits::gauges(heard, around.now(), &theme)) {
            (_, LimitGauges::Heard { windows, age }) if !windows.is_empty() => {
                (Self::windows(app, windows, inside, &theme), age)
            }
            (_, LimitGauges::Heard { .. }) => (said(NONE_REPORTED), None),
            (Limits::NotYetKnown, _) => (said(NOT_YET_KNOWN), None),
            (Limits::Unavailable, _) => (said(NOT_AVAILABLE), None),
            _ => (said(NO_SOURCE), None),
        };
        let on = around.machine_named(app, around.on()).map(|on| format!(" on {on}"));
        let account = whose.map(|whose| format!("{}{}", whose.account, on.unwrap_or_default()));
        let aside: Vec<String> = account.into_iter().chain(age).collect();
        self.aside.set_text(aside.join(" · "));
        self.rows.clear();
        let room = usize::from(height).saturating_sub(3 + self.named.rows());
        for line in lines.into_iter().take(room) {
            self.rows.add(&Text::new(app, line).padding_x(1).wrap(WrapMode::None));
        }
    }

    /// One row each, its columns lined up as T3 Code's grid lines them: the window, its use, a meter of it, and when it
    /// resets.
    fn windows(app: &App, windows: Vec<Gauge>, inside: usize, theme: &Theme) -> Vec<Vec<Span<'static>>> {
        let named = windows.iter().map(|gauge| columns(app, &gauge.name)).max().unwrap_or(0);
        let resets = windows.iter().filter_map(|gauge| gauge.reset.as_deref()).map(|reset| columns(app, reset)).max();
        let resets = resets.unwrap_or(0);
        let meter = inside.saturating_sub(named + PERCENT + 3 * GAP.len() + resets);
        let meter = if meter >= METER_LEAST { meter } else { 0 };
        let row = |Gauge { name, used, reset }: Gauge| {
            let padded = format!("{name}{}", " ".repeat(named - columns(app, &name)));
            let mut line = vec![padded.fg(theme.foreground), GAP.into()];
            match used {
                Some((used, color)) => {
                    line.push(format!("{:>PERCENT$}", format!("{used}%")).fg(color));
                    if meter > 0 {
                        line.push(GAP.into());
                        line.extend(limits::meter(meter, used, color, theme));
                    }
                }
                None => line.push(" ".repeat(PERCENT + if meter > 0 { GAP.len() + meter } else { 0 }).into()),
            }
            line.extend(reset.map(|reset| [GAP.into(), reset.fg(theme.muted)]).into_iter().flatten());
            line
        };
        windows.into_iter().map(row).collect()
    }
}

impl Dialog for Usage {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in Usage limits", self.named.all())
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.view.visible(true);
        self.draw(app, around);
    }

    fn hide(&mut self) {
        self.view.visible(false);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, _: bool, _: &mut dyn DialogSurroundings) -> DialogOutcome {
        if key.matches("escape") { DialogOutcome::Close } else { DialogOutcome::Took }
    }

    fn point(&mut self, _: &App, _: RowClick) -> Option<PointerAction> {
        None
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        Usage::draw(self, app, around);
    }
}
