//! The chooser, which ctrl+p shows in place of the thread: the models and the permission modes the thread's agent
//! offers, as its program lists them, each marked where the program says the thread runs on it, and what became of
//! the last choice of each.
//!
//! Choosing sends the choice to the daemon, which hands it to the agent before the next message, and goes back to the
//! thread, whose session row shows what the program then says it runs on. A mode that skips the agent's permission
//! checks is chosen only once the user confirms it, as [`crate::confirm`] asks.

use crate::confirm::{Answer, Confirmation};
use crate::fit::{columns, cut_end, fitted, one_line, shown_reason, wrapped, wrapped_within};
use nullcode_protocol::{Choosable, Offer, Part, Pick, Stands, Thread};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

/// What the user chose in the chooser.
#[derive(Debug, PartialEq, Eq)]
pub enum Chose {
    /// Back to the thread.
    Back,
    /// The choice `choice` of the `part`, which the user `confirmed` if it skips the checks.
    Choose { part: Part, choice: String, confirmed: bool },
}

pub struct Chooser {
    pub view: View,
    title: Text,
    status: Text,
    rows: View,
    notice: Text,
    keys: Text,
    /// The choice the cursor is on.
    cursor: Option<(Part, String)>,
    /// The choice the cursor was on in the frame last drawn, if its name was drawn, which enter chooses: what shows
    /// is the frame drawn, whatever the key that comes changes before the next.
    drawn: Option<(Part, String)>,
    /// The first of the chooser's lines shown.
    top: usize,
    /// What the chooser says under its choices until the next key, such as why a choice was not made.
    said: Option<String>,
    /// The choice that skips the checks the user is asked to confirm, if one is, and what the agent offered as the
    /// question was asked, which the question is about.
    confirming: Option<Confirmation<(Part, String, Offer)>>,
    theme: Theme,
}

/// A line of the chooser.
enum Line<'a> {
    /// A part's heading, and what became of its last choice, if that is still to say.
    Heading(&'static str, Option<String>),
    /// A choice of the part, and whether the agent's program says the thread runs on it.
    Choice(Part, &'a Choosable, bool),
    /// A line of what stands in place of the choices.
    Said(String),
}

/// What the chooser says while the agent is asked what it offers.
const ASKING: &str = "Asking the agent what it offers.";

/// What the chooser says of a part the agent lists nothing of.
const NONE_LISTED: &str = "The agent lists none.";

/// What the chooser says while a turn runs.
const RUNNING: &str = "A turn is running: a choice made now is taken for the turns after it.";

/// What the question of a choice that skips the checks says under the line that names it.
const SKIPS: &str = "The agent will then run commands, change files, and use its tools without asking you first. The \
                     mode lasts only while the program that takes it runs: once that stops, it ends, and the row under \
                     the thread's bar says so.";

/// What the chooser says where the question of a choice that skips the checks cannot show whole at the terminal's
/// size, of the past, so that it stays true once the terminal grows.
const TOO_SMALL: &str = "Not changed, as the terminal was too small to ask.";

/// The keys that work in the chooser, the most important first.
const KEYS: &[&str] = &["enter choose", "esc back", "↑↓ move", "ctrl+c quit"];

/// The keys while a choice that skips the checks asks to be confirmed, once the confirming key acts.
const CONFIRM_KEYS: &[&str] = &["ctrl+y skip checks", "any other key keeps the mode"];

/// The fewest columns the names of a part's choices are cut to, to leave their descriptions room, and the fewest a
/// description shows in, rather than none of it.
const NAME_LEAST: usize = 12;
const DESCRIPTION_LEAST: usize = 12;

/// The columns before a choice's name: the cursor's mark and the mark of the choice the thread runs on.
const MARKS: usize = 4;

/// What became of `pick`, for the user, naming its choice `name`, if anything is still to say of it: the reason a
/// refusal gave, if `whole`.
pub fn pick_said(app: &App, pick: &Pick, name: &str, whole: bool) -> Option<String> {
    match &pick.stands {
        Stands::Waiting => Some(format!("next turn: {name}")),
        Stands::Taken => None,
        Stands::Refused { reason } if whole => Some(format!("{name} refused: {}", shown_reason(app, reason))),
        Stands::Refused { .. } => Some(format!("{name} refused")),
        Stands::Lapsed => Some(format!("{name} ended")),
    }
}

impl Chooser {
    /// A chooser, hidden.
    pub fn new(app: &App) -> Self {
        let theme = app.theme();
        // Each line is one row, cut to fit rather than wrapped, so that it takes the one row counted for it.
        let title = Text::new(app, "").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
        let status = Text::new(app, "").fg(theme.highlight_fg).wrap(WrapMode::None);
        let bar = View::new(app)
            .row()
            .justify(Justify::SpaceBetween)
            .padding_x(1)
            .bg(theme.highlight_bg)
            .child(&title)
            .child(&status);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&rows).child(&notice).child(&keys);
        view.visible(false);
        Self {
            view,
            title,
            status,
            rows,
            notice,
            keys,
            cursor: None,
            drawn: None,
            top: 0,
            said: None,
            confirming: None,
            theme,
        }
    }

    /// Shows the chooser for `thread`, with the cursor on the choice of the model that waits, or else the one it runs
    /// on, and draws it as [`Self::draw`] does.
    pub fn show(&mut self, app: &App, thread: &Thread, down: Option<&str>) {
        (self.cursor, self.top, self.said) = (None, 0, None);
        self.view.visible(true);
        self.draw(app, thread, down);
    }

    /// Hides the chooser, which ends a question it asks.
    pub fn hide(&mut self) {
        self.view.visible(false);
        (self.confirming, self.drawn) = (None, None);
    }

    pub fn is_shown(&self) -> bool {
        self.view.is_visible()
    }

    /// Says `said`, why a choice was not made, under the choices, until the next key.
    pub fn tell(&mut self, said: String) {
        self.said = Some(said);
    }

    /// Acts on `key`, for `thread`, and says what the user chose by it, if anything.
    pub fn key(&mut self, app: &App, key: &KeyEvent, thread: &Thread) -> Option<Chose> {
        if self.confirming.is_some() {
            return self.confirm(key);
        }
        let page = isize::try_from(self.room(app, thread)).unwrap_or(1).max(1);
        self.said = None;
        let moved = match () {
            () if key.matches("up") => Some(-1),
            () if key.matches("down") => Some(1),
            () if key.matches("pageup") => Some(-page),
            () if key.matches("pagedown") => Some(page),
            () => None,
        };
        if let Some(by) = moved {
            self.step(thread, by);
            return None;
        }
        if key.matches("escape") || key.matches("ctrl+p") {
            return Some(Chose::Back);
        }
        if !key.matches("enter") {
            return None;
        }
        // As in the list, a choice is chosen only where it is drawn.
        let (part, id) = self.drawn.clone()?;
        let choice = thread.offer.find(part, &id)?;
        if !choice.skips_checks {
            return Some(Chose::Choose { part, choice: id, confirmed: false });
        }
        match self.whole(app, thread, part, &id) {
            Some(_) => self.confirming = Some(Confirmation::new((part, id, thread.offer.clone()))),
            None => self.said = Some(TOO_SMALL.to_owned()),
        }
        None
    }

    /// Acts on `key` while a choice that skips the checks asks to be confirmed. Ctrl+Y, which is never text, confirms
    /// it, once it acts. Any other key keeps the mode as it is, and does nothing else, as does Ctrl+Y pressed before
    /// then.
    fn confirm(&mut self, key: &KeyEvent) -> Option<Chose> {
        let answer = self.confirming.as_ref()?.answer(key, "ctrl+y")?;
        let (part, choice, _) = self.confirming.take()?.of;
        match answer {
            Answer::Confirmed => Some(Chose::Choose { part, choice, confirmed: true }),
            Answer::Early => {
                self.said = Some(
                    "Not changed: ctrl+y confirms only once the question has shown for half a second, and names \
                     itself then."
                        .to_owned(),
                );
                None
            }
            Answer::Kept => None,
        }
    }

    /// The choices `thread` offers, in the order of the chooser's lines.
    fn order(thread: &Thread) -> Vec<(Part, String)> {
        let Offer::Choices { models, modes } = &thread.offer else { return Vec::new() };
        let of = |part: Part, choices: &[Choosable]| {
            choices.iter().map(move |choice| (part, choice.id.clone())).collect::<Vec<_>>()
        };
        [of(Part::Model, models), of(Part::Mode, modes)].concat()
    }

    /// Moves the cursor `by` choices, down for more, and no further than the first or the last.
    fn step(&mut self, thread: &Thread, by: isize) {
        let order = Self::order(thread);
        let Some(last) = order.len().checked_sub(1) else { return };
        let at = self.cursor.as_ref().and_then(|cursor| order.iter().position(|choice| choice == cursor)).unwrap_or(0);
        self.cursor = Some(order[at.saturating_add_signed(by).min(last)].clone());
    }

    /// The chooser's lines for `thread`, `inside` columns wide.
    fn lines<'a>(app: &App, thread: &'a Thread, inside: usize) -> Vec<Line<'a>> {
        let said = |text: &str| wrapped(app, text, inside).into_iter().map(Line::Said).collect::<Vec<_>>();
        let (models, modes) = match &thread.offer {
            Offer::NotAsked | Offer::Asking => return said(ASKING),
            Offer::Unavailable { reason } => return said(&shown_reason(app, reason)),
            Offer::Choices { models, modes } => (models, modes),
        };
        let mut lines = Vec::new();
        for (part, heading, choices, now) in [
            (Part::Model, "Model", models, thread.settings.model.as_deref()),
            (Part::Mode, "Permission mode", modes, thread.settings.mode.as_deref()),
        ] {
            let pick =
                thread.chosen.of(part).and_then(|pick| pick_said(app, pick, &one_line(app, &pick.choice.name), true));
            lines.push(Line::Heading(heading, pick));
            if choices.is_empty() {
                lines.extend(said(NONE_LISTED));
            }
            for choice in choices {
                let runs_on = |said: &str| {
                    [Some(&choice.id), Some(&choice.name), choice.said_as.as_ref()].contains(&Some(&said.to_owned()))
                };
                lines.push(Line::Choice(part, choice, now.is_some_and(runs_on)));
            }
        }
        lines
    }

    /// How many of the chooser's lines fit: all the page's but the bar's, the keys', and the notice's.
    fn room(&self, app: &App, thread: &Thread) -> usize {
        let (width, height) = app.size();
        if width < 3 {
            return 0;
        }
        usize::from(height).saturating_sub(2 + self.notice(app, thread).len())
    }

    /// What the chooser says under its choices, as it shows, but for a question it asks: what it says until the next
    /// key, or else that a turn runs, in as many rows as it needs, of all but the bar's and the keys'.
    fn notice(&self, app: &App, thread: &Thread) -> Vec<String> {
        let (width, height) = app.size();
        let rows = usize::from(height).saturating_sub(2);
        if let Some(confirming) = &self.confirming {
            let (part, id, _) = &confirming.of;
            return self.question(app, thread, *part, id).unwrap_or_default();
        }
        let said = match (&self.said, thread.running_turn) {
            (Some(said), _) => said.as_str(),
            (None, Some(_)) => RUNNING,
            (None, None) => return Vec::new(),
        };
        wrapped_within(app, said, inside(width), rows)
    }

    /// What the question of the choice `id` of the `part` of `thread`, which skips the checks, says, whole, at the
    /// page's width: the choice, by its whole name, what it does, and the agent's description of it, each wrapped to
    /// the width. None where the agent no longer offers it.
    fn question(&self, app: &App, thread: &Thread, part: Part, id: &str) -> Option<Vec<String>> {
        let inside = inside(app.size().0);
        let choice = thread.offer.find(part, id)?;
        let naming = format!("Skip the permission checks, in “{}”?", one_line(app, &choice.name));
        let described = one_line(app, &choice.description);
        let described =
            (!described.is_empty()).then(|| format!("{} says of it: {described}", one_line(app, &thread.agent)));
        let said = [Some(naming), Some(SKIPS.to_owned()), described];
        Some(said.into_iter().flatten().flat_map(|said| wrapped(app, &said, inside)).collect())
    }

    /// The question of the choice `id` of the `part` as it shows whole at the page's size, every line of it between
    /// the bar and the keys, with the confirming key named under it; or None where it cannot.
    fn whole(&self, app: &App, thread: &Thread, part: Part, id: &str) -> Option<Vec<String>> {
        let (width, height) = app.size();
        let named = fitted(app, CONFIRM_KEYS, usize::from(width)).contains(CONFIRM_KEYS[0]);
        self.question(app, thread, part, id).filter(|lines| named && lines.len() + 2 <= usize::from(height))
    }

    /// Draws the chooser for `thread` as it stands, from the line that keeps the cursor in view, with the word for
    /// the link to the daemon while it is `down`. A question that cannot reach the daemon, whose offer changed under
    /// it, or that no longer shows whole, ends saying why.
    pub fn draw(&mut self, app: &App, thread: &Thread, down: Option<&str>) {
        let ended = match &self.confirming {
            Some(_) if down.is_some() => Some("Not changed, as the daemon could not be reached."),
            Some(Confirmation { of: (.., offer), .. }) if thread.offer != *offer => {
                Some("Not changed, as what the agent offers changed while it asked.")
            }
            Some(Confirmation { of: (part, id, _), .. }) if self.whole(app, thread, *part, id).is_none() => {
                Some(TOO_SMALL)
            }
            _ => None,
        };
        if let Some(ended) = ended {
            self.confirming = None;
            self.said = Some(ended.to_owned());
        }
        let order = Self::order(thread);
        if self.cursor.as_ref().is_none_or(|cursor| !order.contains(cursor)) {
            let waiting = thread.chosen.model.as_ref().filter(|pick| pick.stands == Stands::Waiting);
            let waiting =
                waiting.map(|pick| (Part::Model, pick.choice.id.clone())).filter(|choice| order.contains(choice));
            let inside = inside(app.size().0);
            let now = Self::lines(app, thread, inside).into_iter().find_map(|line| match line {
                Line::Choice(Part::Model, choice, true) => Some((Part::Model, choice.id.clone())),
                _ => None,
            });
            self.cursor = waiting.or(now).or_else(|| order.first().cloned());
        }
        self.draw_notice(app, thread);
        let (width, theme) = (app.size().0, &self.theme);
        let inside = inside(width);
        let title = cut_end(app, "Model and permission mode", inside);
        let status = down.unwrap_or_default().to_owned();
        let fits = columns(app, &title) + 1 + columns(app, &status) <= inside;
        self.status.set_text(if fits { status } else { String::new() });
        self.title.set_text(title);
        let room = self.room(app, thread);
        let lines = Self::lines(app, thread, inside);
        let at = lines.iter().position(|line| {
            matches!(line, Line::Choice(part, choice, _) if self.cursor.as_ref() == Some(&(*part, choice.id.clone())))
        });
        if let Some(at) = at {
            // A heading directly above the choice comes into view with it.
            let from = if at > 0 && matches!(lines[at - 1], Line::Heading(..)) { at - 1 } else { at };
            self.top = self.top.min(from).max((at + 1).saturating_sub(room));
        }
        self.top = self.top.min(lines.len().saturating_sub(room));
        self.drawn = None;
        // The names of each part's choices line up, as wide as the widest, so that their descriptions do too.
        let widest = |part: Part| {
            let names = lines.iter().filter_map(|line| match line {
                Line::Choice(of, choice, _) if *of == part => Some(columns(app, &one_line(app, &choice.name))),
                _ => None,
            });
            names.max().unwrap_or(0)
        };
        let widths = [widest(Part::Model), widest(Part::Mode)];
        self.rows.clear();
        for line in lines.iter().skip(self.top).take(room) {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            match line {
                Line::Heading(heading, said) => {
                    view.add(&Text::new(app, cut_end(app, heading, inside)).bold().wrap(WrapMode::None));
                    let room = inside.saturating_sub(columns(app, heading) + 3);
                    if let Some(said) = said.as_ref().filter(|_| room >= NAME_LEAST) {
                        let said = format!(" · {}", cut_end(app, said, room));
                        view.add(&Text::new(app, said).fg(theme.muted).wrap(WrapMode::None));
                    }
                }
                Line::Said(said) => {
                    view.add(&Text::new(app, said.as_str()).fg(theme.muted).wrap(WrapMode::None));
                }
                Line::Choice(part, choice, runs_on) => {
                    let chosen = self.cursor.as_ref() == Some(&(*part, choice.id.clone()));
                    if chosen {
                        view.bg(theme.surface);
                    }
                    let room = inside.saturating_sub(MARKS);
                    let name = one_line(app, &choice.name);
                    let description = one_line(app, &choice.description);
                    let width = widths[usize::from(*part == Part::Mode)].min(room);
                    // The names give way to the descriptions down to their least, and a description shows in at least
                    // its least, or not at all.
                    let named = width.min(room.saturating_sub(DESCRIPTION_LEAST + 2).max(NAME_LEAST));
                    let beside = room.saturating_sub(named + 2);
                    let shows = !description.is_empty() && beside >= DESCRIPTION_LEAST;
                    let named = if shows { named } else { room };
                    let marks = format!("{}{}", if chosen { "› " } else { "  " }, if *runs_on { "● " } else { "  " });
                    // The marks keep their columns, however narrow the row, so that a choice chosen is seen to be.
                    view.add(&Text::new(app, marks).shrink(0.0).wrap(WrapMode::None));
                    if chosen && named > 0 {
                        self.drawn = Some((*part, choice.id.clone()));
                    }
                    let name = Text::new(app, cut_end(app, &name, named)).width(named as u16).wrap(WrapMode::None);
                    view.add(&name);
                    if shows {
                        let description = format!("  {}", cut_end(app, &description, beside));
                        view.add(&Text::new(app, description).fg(theme.muted).wrap(WrapMode::None));
                    }
                }
            }
            self.rows.add(&view);
        }
    }

    /// Draws the notice, what the chooser says or the question of a choice that skips the checks, and the keys under
    /// it.
    fn draw_notice(&mut self, app: &App, thread: &Thread) {
        let width = app.size().0;
        let lines = self.notice(app, thread);
        let Some(confirming) = self.confirming.as_mut() else {
            let color = if self.said.is_some() { self.theme.error } else { self.theme.muted };
            self.notice.fg(color).visible(!lines.is_empty());
            self.notice.set_text(lines.join("\n"));
            self.keys.set_text(fitted(app, KEYS, usize::from(width)));
            return;
        };
        self.notice.fg(self.theme.warning).visible(true);
        self.notice.set_text(lines.join("\n"));
        let armed = confirming.show(app, lines, &self.keys, CONFIRM_KEYS);
        // Until the key acts its row is kept, so that nothing moves as it comes.
        self.keys.set_text(if armed { fitted(app, CONFIRM_KEYS, usize::from(width)) } else { " ".to_owned() });
    }
}

/// The columns inside the page's margins, of `width`.
fn inside(width: u16) -> usize {
    usize::from(width).saturating_sub(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::ARM_AFTER;
    use crate::testing::*;
    use nullcode_protocol::{ClientMessage, DaemonMessage, ItemId, Setting, Settings, ThreadEvent};
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    fn choosable(id: &str, name: &str, description: &str, skips_checks: bool, said_as: Option<&str>) -> Choosable {
        Choosable {
            id: id.to_owned(),
            name: name.to_owned(),
            description: description.to_owned(),
            skips_checks,
            said_as: said_as.map(str::to_owned),
        }
    }

    /// What a Claude thread offers, as the daemon tells it.
    fn offered() -> DaemonMessage {
        let models = vec![
            choosable("default", "Default (recommended)", "Opus 5", false, Some("claude-opus-5")),
            choosable("sonnet", "Sonnet", "Fast", false, Some("claude-sonnet-5")),
        ];
        let modes = vec![
            choosable("default", "default", "Standard permission behavior", false, None),
            choosable("acceptEdits", "accept edits", "Auto-accept file edit operations", false, None),
            choosable("bypassPermissions", "bypass permissions", "Bypass all permission checks", true, None),
        ];
        event(ThreadEvent::Offered { offer: Offer::Choices { models, modes } })
    }

    /// What the thread runs on, as its agent's program says.
    fn runs_on(model: &str, mode: &str) -> DaemonMessage {
        let settings = Settings { model: Setting::new(model.to_owned()), mode: Setting::new(mode.to_owned()) };
        event(ThreadEvent::SettingsChanged { settings })
    }

    fn picked(part: Part, choice: Choosable, stands: Stands) -> DaemonMessage {
        event(ThreadEvent::Picked { part, pick: Pick { choice, stands } })
    }

    /// A screen `width` by `height` on a thread that runs on Opus 5 in the default mode, with the chooser open on
    /// what it offers, and the messages it hands to the daemon.
    fn choosing(width: u16, height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(width, height, earlier());
        app.proxy().send(runs_on("claude-opus-5", "default")).unwrap();
        app.press("ctrl+p");
        app.proxy().send(offered()).unwrap();
        settled(&app);
        (app, sent)
    }

    fn chosen(sent: &RefCell<Vec<ClientMessage>>) -> Vec<(Part, String, bool)> {
        let sent = sent.borrow();
        let chosen = sent.iter().filter_map(|message| match message {
            ClientMessage::Choose { part, choice, confirmed, .. } => Some((*part, choice.clone(), *confirmed)),
            _ => None,
        });
        chosen.collect()
    }

    /// Ctrl+P asks the daemon what the thread's agent offers, each time, says it is asking until it hears, and then
    /// lists every model and mode under their names, with their descriptions, marking those the thread runs on, the
    /// cursor on the model; enter chooses the one under it and goes back to the thread, and esc goes back choosing
    /// nothing.
    #[test]
    fn ctrl_p_lists_what_the_agent_offers_and_enter_chooses_the_one_under_the_cursor() {
        let (app, sent) = showing(80, 20, earlier());
        app.proxy().send(runs_on("claude-opus-5", "default")).unwrap();
        app.press("ctrl+p");
        let asking = settled(&app);
        app.proxy().send(offered()).unwrap();
        let listed = settled(&app);
        app.press("down");
        app.press("enter");
        let back = settled(&app);
        app.press("ctrl+p");
        app.press("escape");
        let left = settled(&app);

        assert!(asking.contains(ASKING), "{asking}");
        let expected = [
            "Model and permission mode",
            "Model",
            "› ● Default (recommended) Opus 5",
            "Sonnet Fast",
            "Permission mode",
            "● default Standard permission behavior",
            "accept edits Auto-accept file edit operations",
            "bypass permissions Bypass all permission checks",
            "enter choose · esc back · ↑↓ move · ctrl+c quit",
        ];
        assert_eq!(rows(&listed), expected, "{listed}");
        let asked =
            sent.borrow().iter().filter(|message| **message == ClientMessage::Choices { thread: THREAD }).count();
        assert_eq!(asked, 2);
        assert_eq!(chosen(&sent), [(Part::Model, "sonnet".to_owned(), false)]);
        assert!(back.contains("Earlier answer") && !back.contains("Model and permission mode"), "{back}");
        assert!(left.contains("Earlier answer") && chosen(&sent).len() == 1, "{left}");
    }

    /// A mode that skips the permission checks is chosen only once the user confirms it: enter asks, saying in plain
    /// words what the mode does and how long it lasts, with the agent's own words for it; ctrl+y confirms only once
    /// the question has shown for half a second; and any other key keeps the mode as it is.
    #[test]
    fn a_mode_that_skips_the_checks_is_chosen_only_by_ctrl_y_once_its_question_has_shown() {
        let (app, sent) = choosing(80, 24);
        for _ in 0..4 {
            app.press("down");
        }
        app.press("enter");
        let asked = settled(&app);
        app.press("ctrl+y");
        let early = settled(&app);
        app.press("enter");
        app.advance(ARM_AFTER);
        let armed = settled(&app);
        app.press("x");
        let kept = (settled(&app), chosen(&sent));
        app.press("enter");
        app.advance(ARM_AFTER - Duration::from_millis(1));
        app.press("ctrl+y");
        let unarmed = chosen(&sent);
        app.press("enter");
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("ctrl+y");
        let confirmed = settled(&app);

        assert!(asked.contains("Skip the permission checks, in “bypass permissions”?"), "{asked}");
        assert!(rows(&asked).join(" ").contains("without asking you first"), "{asked}");
        assert!(asked.contains("test says of it: Bypass all permission checks"), "{asked}");
        assert!(!keys(&asked).contains("ctrl+y"), "the key was named before it acts:\n{asked}");
        assert!(early.contains("Not changed: ctrl+y confirms only once"), "{early}");
        assert!(rows(&armed).last().unwrap().starts_with("ctrl+y skip checks"), "{armed}");
        assert!(!kept.0.contains("Skip the permission checks"), "{}", kept.0);
        assert_eq!((kept.1, unarmed), (vec![], vec![]));
        assert_eq!(chosen(&sent), [(Part::Mode, "bypassPermissions".to_owned(), true)]);
        assert!(confirmed.contains("Earlier answer"), "{confirmed}");
    }

    /// On a narrow terminal the question of a mode that skips the checks still asks, its lines wrapped and the mode
    /// named whole, however long its name, so that what is confirmed is always read whole.
    #[test]
    fn on_a_narrow_terminal_the_question_wraps_and_names_the_mode_whole() {
        let (app, sent) = choosing(40, 24);
        for _ in 0..4 {
            app.press("down");
        }
        app.press("enter");
        app.advance(ARM_AFTER);
        let asked = settled(&app);
        app.press("ctrl+y");

        assert!(asked.lines().all(|row| row.chars().count() <= 40), "{asked}");
        assert!(rows(&asked).join(" ").contains("Skip the permission checks, in “bypass permissions”?"), "{asked}");
        assert_eq!(chosen(&sent), [(Part::Mode, "bypassPermissions".to_owned(), true)]);
    }

    /// The question of a mode that skips the checks is never asked where it cannot show whole, so that nothing is
    /// confirmed unread, and one asked ends unconfirmed once it no longer shows whole, or the agent no longer offers
    /// what it offered as it was asked.
    #[test]
    fn the_question_of_a_mode_that_skips_the_checks_ends_unconfirmed_where_it_cannot_show_whole() {
        let (app, sent) = choosing(80, 6);
        for _ in 0..4 {
            app.press("down");
        }
        app.press("enter");
        let small = settled(&app);
        app.resize(80, 24);
        app.press("enter");
        app.resize(80, 6);
        let shrunk = settled(&app);
        app.resize(80, 24);
        app.press("enter");
        let unavailable = Offer::Unavailable { reason: "The agent stopped offering.".to_owned() };
        app.proxy().send(event(ThreadEvent::Offered { offer: unavailable })).unwrap();
        let withdrawn = settled(&app);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert!(small.contains(TOO_SMALL), "{small}");
        assert!(shrunk.contains(TOO_SMALL), "{shrunk}");
        assert!(withdrawn.contains("Not changed, as what the agent offers changed while it asked."), "{withdrawn}");
        assert!(withdrawn.contains("The agent stopped offering."), "{withdrawn}");
        assert!(chosen(&sent).is_empty());
    }

    /// An agent that offers nothing says why in the chooser, in its own words, and enter chooses nothing.
    #[test]
    fn an_agent_that_offers_nothing_says_why_and_nothing_can_be_chosen() {
        let (app, sent) = showing(80, 20, earlier());
        app.press("ctrl+p");
        let reason = "Null Code cannot change the model or the permission mode of this agent yet.";
        app.proxy()
            .send(event(ThreadEvent::Offered { offer: Offer::Unavailable { reason: reason.to_owned() } }))
            .unwrap();
        let frame = settled(&app);
        app.press("enter");

        assert!(rows(&frame).contains(&reason.to_owned()), "{frame}");
        assert!(chosen(&sent).is_empty());
    }

    /// While a turn runs, the chooser says a choice is taken for the turns after it.
    #[test]
    fn while_a_turn_runs_the_chooser_says_a_choice_is_taken_for_the_turns_after_it() {
        let (app, _) = choosing(80, 24);
        let idle = settled(&app);
        app.proxy().send(waiting(2, "Go on")).unwrap();
        app.proxy().send(event(ThreadEvent::TurnStarted { message: ItemId(2) })).unwrap();
        let running = settled(&app);

        assert!(!idle.contains(RUNNING), "{idle}");
        assert!(running.contains(RUNNING), "{running}");
    }

    /// What became of the last choice of each part, as the daemon tells it, whoever made it: the session row says a
    /// choice that waits for the next turn, one refused, and one that has ended, and the chooser says what the daemon
    /// says of a refusal; a choice taken says nothing, the row saying what the thread runs on.
    #[test]
    fn the_session_row_and_the_chooser_say_what_became_of_the_last_choice_of_each() {
        let (app, _) = showing(100, 20, earlier());
        app.proxy().send(runs_on("claude-opus-5", "default")).unwrap();
        app.proxy().send(offered()).unwrap();
        let sonnet = choosable("sonnet", "Sonnet", "Fast", false, Some("claude-sonnet-5"));
        let skipping = choosable("bypassPermissions", "bypass permissions", "", true, None);
        app.proxy().send(picked(Part::Model, sonnet.clone(), Stands::Waiting)).unwrap();
        let waits = settled(&app);
        let refused = Stands::Refused { reason: "Claude Code refused\nthe change.".to_owned() };
        app.proxy().send(picked(Part::Model, sonnet.clone(), refused)).unwrap();
        app.proxy().send(picked(Part::Mode, skipping, Stands::Lapsed)).unwrap();
        let ended = settled(&app);
        app.press("ctrl+p");
        let chooser = settled(&app);
        app.press("escape");
        app.proxy().send(picked(Part::Model, sonnet, Stands::Taken)).unwrap();
        app.proxy().send(runs_on("claude-sonnet-5", "default")).unwrap();
        let taken = settled(&app);

        let row = |frame: &str| rows(frame)[1].clone();
        assert_eq!(row(&waits), "claude-opus-5 · default · next turn: Sonnet limits: not yet known", "{waits}");
        let expected = "claude-opus-5 · default · Sonnet refused · bypass permissions ended limits: not yet known";
        assert_eq!(row(&ended), expected, "{ended}");
        assert!(chooser.contains("Model · Sonnet refused: Claude Code refused the change."), "{chooser}");
        assert!(chooser.contains("Permission mode · bypass permissions ended"), "{chooser}");
        assert_eq!(
            row(&taken),
            "claude-sonnet-5 · default · bypass permissions ended limits: not yet known",
            "{taken}"
        );
    }

    /// What a Claude thread offers, as [`offered`], with the second model's name `name`.
    fn renamed(name: &str) -> Offer {
        let DaemonMessage::Event { event: ThreadEvent::Offered { mut offer }, .. } = offered() else { unreachable!() };
        if let Offer::Choices { models, .. } = &mut offer {
            models[1].name = name.to_owned();
        }
        offer
    }

    /// How many times the screen has asked the daemon what the thread's agent offers.
    fn asked(sent: &RefCell<Vec<ClientMessage>>) -> usize {
        sent.borrow().iter().filter(|message| **message == ClientMessage::Choices { thread: THREAD }).count()
    }

    /// The chooser shows what the thread holds whenever the daemon sends the thread whole: after the link comes back
    /// to a daemon that has started again, which holds no offer, it asks again and says so, and enter chooses
    /// nothing until the agent has answered; and a thread sent whole whose offer has changed shows the change.
    #[test]
    fn the_chooser_shows_what_the_thread_holds_once_it_is_sent_whole_and_asks_again_where_it_holds_nothing() {
        let (app, sent) = choosing(80, 20);
        let mut thread = earlier();
        thread.apply(&ThreadEvent::SettingsChanged {
            settings: Settings {
                model: Setting::new("claude-opus-5".to_owned()),
                mode: Setting::new("default".to_owned()),
            },
        });
        app.proxy().send(dropped()).unwrap();
        settled(&app);
        app.proxy().send(crate::link::Reconnected).unwrap();
        app.proxy().send(DaemonMessage::List { agents: vec!["test".to_owned()], threads: Vec::new() }).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: thread.clone() }).unwrap();
        let again = settled(&app);
        app.press("enter");
        let unchosen = chosen(&sent);
        thread.offer = renamed("Sonnet, renamed");
        app.proxy().send(DaemonMessage::Snapshot { thread }).unwrap();
        let renamed = settled(&app);

        assert!(again.contains(ASKING) && !again.contains("Sonnet"), "{again}");
        assert_eq!(asked(&sent), 2, "the chooser did not ask again");
        assert!(unchosen.is_empty(), "enter chose what was not drawn: {unchosen:?}");
        assert!(renamed.contains("Sonnet, renamed"), "{renamed}");
    }

    /// A question of a mode that skips the checks is about what the agent offered as it was asked, so it ends
    /// unconfirmed, saying so, once that changes, however little.
    #[test]
    fn a_question_ends_unconfirmed_once_what_the_agent_offers_changes() {
        let (app, sent) = choosing(80, 24);
        for _ in 0..4 {
            app.press("down");
        }
        app.press("enter");
        app.proxy().send(event(ThreadEvent::Offered { offer: renamed("Sonnet, renamed") })).unwrap();
        let changed = settled(&app);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert!(changed.contains("Not changed, as what the agent offers changed while it asked."), "{changed}");
        assert!(!changed.contains("Skip the permission checks"), "{changed}");
        assert!(chosen(&sent).is_empty());
    }

    /// At a size with no row for a choice, enter chooses nothing, as in the list: the choice under the cursor is
    /// never drawn there.
    #[test]
    fn enter_chooses_nothing_where_no_choice_is_drawn() {
        let (short, short_sent) = choosing(80, 2);
        short.press("enter");
        let (running, running_sent) = choosing(40, 4);
        running.proxy().send(waiting(2, "Go on")).unwrap();
        running.proxy().send(event(ThreadEvent::TurnStarted { message: ItemId(2) })).unwrap();
        let frame = settled(&running);
        running.press("enter");

        assert!(chosen(&short_sent).is_empty(), "enter chose at 80 by 2");
        assert!(!frame.contains("Default (recommended)"), "a choice was drawn:\n{frame}");
        assert!(chosen(&running_sent).is_empty(), "enter chose at 40 by 4 while a turn ran");
    }

    /// Enter goes by the frame drawn: where the notice the last key cleared filled the only row there is, or the
    /// margins and the marks leave no column for a name, no choice was drawn, and enter chooses nothing.
    #[test]
    fn enter_chooses_only_a_choice_whose_name_the_frame_drew() {
        let (noticed, noticed_sent) = choosing(80, 3);
        noticed.press("down");
        link_takes(false);
        noticed.press("enter");
        let frame = settled(&noticed);
        link_takes(true);
        noticed.press("enter");
        let (narrow, narrow_sent) = choosing(6, 10);
        let drawn = settled(&narrow);
        narrow.press("enter");

        assert!(frame.contains("Not changed") && !frame.contains("Sonnet"), "{frame}");
        assert!(chosen(&noticed_sent).is_empty(), "enter chose a choice the notice covered");
        assert!(!drawn.contains("De"), "a name was drawn:\n{drawn}");
        assert!(chosen(&narrow_sent).is_empty(), "enter chose at 6 by 10");
    }

    /// A name too long for a row beside its description is cut, down to the least of a name, so that the
    /// descriptions of every choice of its part still show.
    #[test]
    fn a_long_name_gives_way_to_the_descriptions_of_its_part() {
        let (app, _) = choosing(80, 20);
        let long = "Sonnet, with a name far too long to leave its description or any other room in the row";
        app.proxy().send(event(ThreadEvent::Offered { offer: renamed(long) })).unwrap();

        let frame = settled(&app);

        let rows = rows(&frame);
        assert!(
            rows.iter().any(|row| row.starts_with("› ● Default (recommended)") && row.ends_with("Opus 5")),
            "{frame}"
        );
        assert!(rows.iter().any(|row| row.starts_with("Sonnet, with a name") && row.ends_with("Fast")), "{frame}");
    }
}
