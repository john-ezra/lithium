use crate::accounts::{by_provider, provider_name};
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::Model;
use crate::fit::{columns, cut_end, one_line, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::limits::{self, Gauge, LimitGauges};
use crate::window::Window;
use lithium_client::data::{Account, Limits};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

const TITLE: &str = "Usage limits";

const NOT_YET_KNOWN: &str = "Not yet known. They show once the provider has said them.";
const NOT_AVAILABLE: &str = "Not available. The provider gives none for an API key, which no plan's limits apply \
                             to, or while it is not signed in.";
const NONE_REPORTED: &str = "The provider reported none.";
const NO_SOURCE: &str = "No usage limits available on this machine.";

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
    window: Window,
}

fn follows_limits(account: &Account) -> bool {
    account.active() && account.limits != Limits::NoSource
}

pub fn follows(model: &Model) -> bool {
    model.offered(model.on()).is_some_and(|offer| offer.accounts.iter().any(follows_limits))
}

impl Usage {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, TITLE).wrap(WrapMode::None);
        let aside = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, Some(&aside), &rows, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self { view, title, aside, rows, keys, named, room: room.clone(), window }
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.aside), &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let machine = around.machine_named(app, around.on());
        let model = around.model();
        let accounts = model.offered(model.on()).map(|offer| offer.accounts).unwrap_or_default();
        let mut headings = Vec::new();
        let now = around.now();
        let mut lines = Vec::new();
        let said = |text: &str| wrapped(app, text, inside).into_iter().map(|line| vec![line.fg(theme.muted)]).collect();
        for account in by_provider(accounts).into_iter().filter(follows_limits) {
            let (rows, age): (Vec<Vec<Span<'static>>>, _) = match limits::gauges(&account.limits, now, &theme) {
                LimitGauges::Heard { windows, age } if !windows.is_empty() => {
                    (Self::windows(app, windows, inside, &theme), age)
                }
                LimitGauges::Heard { .. } => (said(NONE_REPORTED), None),
                LimitGauges::Unknown(_) if account.limits == Limits::NotYetKnown => (said(NOT_YET_KNOWN), None),
                LimitGauges::Unknown(_) => (said(NOT_AVAILABLE), None),
            };
            if !lines.is_empty() {
                lines.push(vec![]);
            }
            let provider = provider_name(&account.provider);
            let mut heading = provider.to_owned();
            if account.name != provider {
                heading.push_str(&format!(" · {}", account.name));
            }
            if let Some(age) = age {
                heading.push_str(&format!(" · {age}"));
            }
            let start = lines.len();
            let heading = one_line(app, &heading);
            lines.extend(wrapped(app, &heading, inside).into_iter().map(|line| vec![line.fg(theme.foreground).bold()]));
            lines.extend(rows);
            headings.push((start + 1..lines.len(), heading));
        }
        if lines.is_empty() {
            lines = said(NO_SOURCE);
        }
        let mut hints = vec![Hint::own("esc", "close")];
        if lines.len() > usize::from(height).saturating_sub(4) {
            hints.insert(0, Hint::own("↑↓", "scroll"));
        }
        self.keys.set_text(self.named.row(app, hints, usize::from(width)));
        self.rows.clear();
        let room = usize::from(height).saturating_sub(3 + self.named.rows());
        let shown = self.window.show(lines.len(), room, None);
        // Keep the account above its readings even when its heading has scrolled out of view.
        let continued = headings.into_iter().find(|(range, _)| range.contains(&shown.start)).map(|(_, name)| name);
        let aside = continued.into_iter().chain(machine).collect::<Vec<_>>().join(" · ");
        self.aside.set_text(cut_end(app, &aside, inside.saturating_sub(TITLE.len() + 1)));
        for line in lines.drain(shown) {
            self.rows.add(&Text::new(app, line).height(1).padding_x(1).wrap(WrapMode::None));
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
        self.window.to_first();
        self.view.visible(true);
        self.draw(app, around);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, _: bool, _: &mut dyn DialogSurroundings) -> DialogOutcome {
        match () {
            () if key.matches("escape") => return DialogOutcome::Close,
            () if key.matches("up") => self.window.scroll(-1),
            () if key.matches("down") => self.window.scroll(1),
            () if key.matches("home") => self.window.to_first(),
            () if key.matches("end") => self.window.scroll(isize::MAX),
            _ => {}
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, _: RowClick) -> Option<PointerAction> {
        None
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        Usage::draw(self, app, around);
    }
}

impl crate::feature::Feature for Usage {}
