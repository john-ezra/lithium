//! The machines page, which c in the list shows in its place, as T3 Code's connections settings show its saved
//! environments and the clients its server allows: the machines this one reaches, each with its addresses and how its
//! link stands, and those it allows to reach it. From it the user pairs with a machine, by its address and a code or
//! by a pairing link, which carries both; allows one, seeing the code and the pairing links it is to be given until the
//! code is used, runs out, or the page is left; and forgets one of either list, once confirmed. Each goes to this
//! machine's daemon, which alone pairs and keeps the pairings, and which tells the interface of every change to either
//! list, by whichever client, as [`lithium_protocol::DaemonMessage::Machines`].

use crate::fit::{columns, cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::link::{Answered, Disconnected};
use crate::machines::{self, ADDRESS_FAULT, is_pairing_link, pairing_link, read_pairing_link};
use lithium_protocol::machines::{MachinesAnswer, MachinesRequest, PairingCode, Reached, Side};
use opentui::input::{KeyCode, KeyEvent, KeyEventKind, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::net::SocketAddr;

/// What the user chose on the page.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Back,
    /// To ask this machine's daemon `asked`, numbered `request`, whose answer the page is to be given.
    Ask {
        request: u64,
        asked: MachinesRequest,
    },
}

/// A row the cursor can be on: a machine of one of the two lists, by its name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    side: Side,
    name: String,
}

/// What the page asks the user to type, or to confirm.
#[derive(Clone, Debug)]
enum Asking {
    /// The address of a machine to pair with, or a pairing link, which holds its code too.
    Address,
    /// The code the machine at the address made.
    Code(SocketAddr),
    /// The name to know the machine at the address by.
    Name(SocketAddr, PairingCode),
    /// The name to know the machine allowed by.
    Allowed,
    /// Whether to forget the machine of the row, which ctrl+y confirms.
    Forget(Row),
}

/// A code the daemon made for one machine to pair with this one, as the page shows it until it is used, runs out, or
/// the page is left.
struct Code {
    /// The name this machine will know the machine that uses it by.
    name: String,
    code: PairingCode,
    listening: Vec<SocketAddr>,
    /// When it runs out, in seconds since the Unix epoch.
    until: u64,
}

pub struct MachinesPage {
    pub view: View,
    rows: View,
    notice: Text,
    prompt: Text,
    keys: Text,
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    /// The machines this one reaches and those it allows, as the daemon last told, once it has.
    lists: Option<(Vec<Reached>, Vec<String>)>,
    cursor: Option<Row>,
    /// What the user is asked to type, if anything, and what they have typed.
    asking: Option<(Asking, String)>,
    code: Option<Code>,
    /// What the daemon was last asked and has yet to answer, by its number, as one request goes at a time.
    waiting: Option<(u64, MachinesRequest)>,
    /// The number of the last request asked.
    asked: u64,
    /// What the page says of what was done, or why it was not, until the next key.
    said: Option<(String, bool)>,
    theme: Theme,
    room: Room,
}

/// The keys while nothing is asked, the most important first, but for forget, which names itself on a row.
const KEYS: &[Hint] = &[Hint::own("p", "pair"), Hint::own("a", "allow")];
const MOVE_KEYS: &[Hint] = &[Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

impl MachinesPage {
    /// A machines page, hidden, which knows nothing of the lists until the daemon tells it.
    pub fn new(app: &App, room: &Room, named: KeysLine) -> Self {
        let theme = app.theme();
        let title = Text::new(app, "Machines").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
        let bar = View::new(app).row().padding_x(1).bg(theme.highlight_bg).child(&title);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let prompt = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None);
        let view =
            View::new(app).column().grow(1.0).child(&bar).child(&rows).child(&notice).child(&prompt).child(&keys);
        view.visible(false);
        Self {
            view,
            rows,
            notice,
            prompt,
            keys,
            named,
            lists: None,
            cursor: None,
            asking: None,
            code: None,
            waiting: None,
            asked: 0,
            said: None,
            theme,
            room: room.clone(),
        }
    }

    /// Shows the page as it is first opened: nothing asked, no code, and the cursor on the first machine.
    pub fn open(&mut self) {
        (self.asking, self.code, self.said) = (None, None, None);
        self.cursor = self.rows_in_order().into_iter().next();
        self.view.visible(true);
    }

    /// Shows the page again as it was, as when what covered it goes.
    pub fn show(&mut self) {
        self.view.visible(true);
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Takes the lists as the daemon now has them, keeping the cursor on its machine where that is still listed. The
    /// code shown goes once the machine it was made for is among those allowed, as it has then been used.
    pub fn listed(&mut self, reaches: Vec<Reached>, allowed: Vec<String>) {
        if self.code.as_ref().is_some_and(|code| allowed.contains(&code.name)) {
            self.code = None;
        }
        let at = self.cursor.as_ref().and_then(|cursor| self.rows_in_order().iter().position(|row| row == cursor));
        self.lists = Some((reaches, allowed));
        let rows = self.rows_in_order();
        if !self.cursor.as_ref().is_some_and(|cursor| rows.contains(cursor)) {
            self.cursor = at.and_then(|at| rows.get(at.min(rows.len().saturating_sub(1)))).or(rows.first()).cloned();
        }
        if let Some((Asking::Forget(row), _)) = &self.asking
            && !rows.contains(row)
        {
            self.asking = None;
        }
    }

    /// Takes the answer to what was asked, if it is to the request the page waits on, and says whether a code shows.
    pub fn answered(&mut self, app: &App, Answered { request, answer }: Answered, now: u64) -> bool {
        let Some((_, asked)) = self.waiting.take_if(|(waits_on, _)| *waits_on == request) else {
            return self.code.is_some();
        };
        let failed = |doing: &str, reason: &str| (format!("Cannot {doing}: {}", shown_reason(app, reason)), true);
        let doing = match &asked {
            MachinesRequest::Allow { .. } => "allow it",
            MachinesRequest::Pair { .. } => "pair",
            _ => "forget it",
        };
        self.said = match (asked, answer) {
            (_, Err(reason) | Ok(MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason })) => {
                Some(failed(doing, &reason))
            }
            (MachinesRequest::Allow { name }, Ok(MachinesAnswer::Code { code, seconds, listening })) => {
                self.code = Some(Code { name, code, listening, until: now.saturating_add(seconds) });
                None
            }
            (asked, Ok(MachinesAnswer::Done)) => machines::done(&asked).map(|said| (said, false)),
            _ => Some(failed(doing, "the daemon answered with what was not asked")),
        };
        self.code.is_some()
    }

    /// Takes it that the time is `now`, in seconds since the Unix epoch, and says whether a code still shows, which it
    /// does until it runs out.
    pub fn tick(&mut self, now: u64) -> bool {
        self.code.take_if(|code| code.until <= now);
        self.code.is_some()
    }

    /// Takes `text`, pasted, as typed, if the page asks for something to be typed.
    pub fn paste(&mut self, text: &str) {
        if let Some((asking, typed)) = &mut self.asking
            && !matches!(asking, Asking::Forget(_))
        {
            typed.extend(text.chars().filter(|char| !matches!(char, '\n' | '\r')));
        }
    }

    /// Acts on `key`, and says what the user chose by it, if anything.
    pub fn key(&mut self, key: &KeyEvent) -> Option<Chosen> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        self.said = None;
        if self.asking.is_some() {
            return self.typed(key);
        }
        let rows = self.rows_in_order();
        let at = self.cursor.as_ref().and_then(|cursor| rows.iter().position(|row| row == cursor));
        match () {
            () if key.matches("escape") => return Some(Chosen::Back),
            () if key.matches("up") => self.cursor = at.and_then(|at| rows.get(at.saturating_sub(1))).cloned(),
            () if key.matches("down") => {
                self.cursor = at.and_then(|at| rows.get((at + 1).min(rows.len() - 1))).cloned();
            }
            () if self.waiting.is_some() => {}
            () if key.matches("p") => self.asking = Some((Asking::Address, String::new())),
            () if key.matches("a") => self.asking = Some((Asking::Allowed, String::new())),
            () if key.matches("d") => {
                self.asking = self.cursor.clone().map(|row| (Asking::Forget(row), String::new()));
            }
            () => {}
        }
        None
    }

    /// Acts on `key` while the page asks for something: enter takes what was typed, or says why not and asks again,
    /// escape stops asking, and other keys type; forgetting is confirmed by ctrl+y alone, which is never text, and any
    /// other key keeps the machine.
    fn typed(&mut self, key: &KeyEvent) -> Option<Chosen> {
        let (asking, typed) = self.asking.as_mut()?;
        if let Asking::Forget(row) = asking {
            let Row { side, name } = row.clone();
            self.asking = None;
            return key.matches("ctrl+y").then(|| self.ask(MachinesRequest::Forget { name, side }));
        }
        match key.code {
            KeyCode::Escape => self.asking = None,
            KeyCode::Backspace => drop(typed.pop()),
            _ if key.matches("ctrl+u") => typed.clear(),
            KeyCode::Char(char) if (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => typed.push(char),
            KeyCode::Enter => {
                let (asking, typed) = self.asking.take()?;
                let typed = typed.trim();
                let next = match asking.clone() {
                    Asking::Address if is_pairing_link(typed) => {
                        read_pairing_link(typed).map(|(address, code)| Asking::Name(address, code))
                    }
                    Asking::Address => typed.parse().map(Asking::Code).map_err(|_| ADDRESS_FAULT.to_owned()),
                    Asking::Code(address) => {
                        PairingCode::read(typed).map(|code| Asking::Name(address, code)).map_err(str::to_owned)
                    }
                    Asking::Name(address, code) => {
                        return Some(self.ask(MachinesRequest::Pair { name: typed.to_owned(), address, code }));
                    }
                    Asking::Allowed => return Some(self.ask(MachinesRequest::Allow { name: typed.to_owned() })),
                    Asking::Forget(_) => unreachable!("forgetting is confirmed before"),
                };
                match next {
                    Ok(next) => self.asking = Some((next, String::new())),
                    Err(why) => {
                        self.said = Some((format!("Cannot pair: {why}."), true));
                        // What was typed is not kept where it may hold a code, which it would show again.
                        let kept =
                            if matches!(asking, Asking::Address) && !is_pairing_link(typed) { typed } else { "" };
                        self.asking = Some((asking, kept.to_owned()));
                    }
                }
            }
            _ => {}
        }
        None
    }

    /// Numbers `asked`, and waits on its answer.
    fn ask(&mut self, asked: MachinesRequest) -> Chosen {
        self.asked += 1;
        self.waiting = Some((self.asked, asked.clone()));
        Chosen::Ask { request: self.asked, asked }
    }

    /// The rows the cursor can be on, in the order they show.
    fn rows_in_order(&self) -> Vec<Row> {
        let Some((reaches, allowed)) = &self.lists else { return Vec::new() };
        let reaches = reaches.iter().map(|reached| Row { side: Side::Reaches, name: reached.name.clone() });
        reaches.chain(allowed.iter().map(|name| Row { side: Side::Allowed, name: name.clone() })).collect()
    }

    /// The keys that work now, the most important first.
    fn keys_now(&self) -> Vec<Hint> {
        match &self.asking {
            Some((Asking::Forget(_), _)) => {
                return vec![Hint::own("ctrl+y", "forget"), Hint::own("any other key", "keeps it")];
            }
            Some((asking, _)) => {
                let enter = match asking {
                    Asking::Name(..) => "pair",
                    Asking::Allowed => "allow",
                    _ => "next",
                };
                let keys = [Hint::own("enter", enter), Hint::own("esc", "cancel"), Hint::own("ctrl+u", "clear")];
                return keys.into_iter().chain([Hint::own("ctrl+c", "quit")]).collect();
            }
            None => {}
        }
        let mut keys = Vec::new();
        if self.waiting.is_none() && self.lists.is_some() {
            keys.extend(KEYS.iter().cloned());
            if self.cursor.is_some() {
                keys.push(Hint::own("d", "forget"));
            }
        }
        keys.extend(MOVE_KEYS.iter().cloned());
        keys
    }

    /// What the page asks, and what has been typed.
    fn asked(&self, app: &App) -> Option<String> {
        let (asking, typed) = self.asking.as_ref()?;
        let question = match asking {
            Asking::Address => "Address or pairing link: ".to_owned(),
            Asking::Code(address) => format!("Pairing code from {address}: "),
            Asking::Name(address, _) => format!("Name to know {address} by: "),
            Asking::Allowed => "Name to know the machine allowed by: ".to_owned(),
            Asking::Forget(Row { side: Side::Reaches, name }) => {
                let name = one_line(app, name);
                return Some(format!("Forget {name}? This forgets its pairing here, and its threads no longer show."));
            }
            Asking::Forget(Row { side: Side::Allowed, name }) => {
                return Some(format!("Forget {}? It can no longer reach this machine.", one_line(app, name)));
            }
        };
        Some(format!("{question}{}▏", one_line(app, typed)))
    }

    /// Draws the page as it stands at `now`, in seconds since the Unix epoch, `down` saying why the link to each
    /// machine reached, by its name, is down, while it is.
    pub fn draw<'a>(&mut self, app: &App, now: u64, down: impl Fn(&str) -> Option<&'a Disconnected>) {
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let asked = self.asked(app);
        self.prompt.visible(asked.is_some()).set_text(cut_end(app, asked.as_deref().unwrap_or_default(), inside));
        let said = match (&self.said, &self.waiting) {
            (Some((said, refusing)), _) => Some((said.clone(), *refusing)),
            (None, Some(_)) => Some(("Asking the daemon.".to_owned(), false)),
            (None, None) => None,
        };
        let theme = self.theme;
        // A reason from the daemon can be long, so it is broken into lines rather than cut.
        let noticed = said.as_ref().map_or(Vec::new(), |(said, _)| wrapped(app, said, inside));
        self.notice.visible(!noticed.is_empty()).set_text(noticed.join("\n"));
        if let Some((_, refusing)) = said {
            self.notice.fg(if refusing { theme.error } else { theme.muted });
        }
        let named = match self.asking {
            Some((Asking::Forget(_), _)) => self.named.asked(app, self.keys_now(), usize::from(width)),
            _ => self.named.row(app, self.keys_now(), usize::from(width)),
        };
        self.keys.set_text(named);
        self.rows.clear();
        let text = |text: &str| Text::new(app, cut_end(app, text, inside)).wrap(WrapMode::None);
        let line = |text: &Text| View::new(app).row().padding_x(1).child(text);
        let muted = |said: &str| line(&text(said).fg(theme.muted));
        let mut lines: Vec<(Option<Row>, View)> = Vec::new();
        let Some((reaches, allowed)) = &self.lists else {
            self.rows.add(&muted("Asking the daemon which machines this one reaches."));
            return;
        };
        lines.push((None, line(&text("This machine reaches").bold())));
        for reached in reaches {
            let addresses: Vec<String> = reached.addresses.iter().map(SocketAddr::to_string).collect();
            let stands = match down(&reached.name) {
                Some(disconnected) => {
                    let word = if disconnected.retrying { "reconnecting" } else { "disconnected" };
                    (format!("{word}: {}", shown_reason(app, &disconnected.reason)), theme.warning)
                }
                None => ("connected".to_owned(), theme.success),
            };
            let row = Row { side: Side::Reaches, name: reached.name.clone() };
            let said = [
                (one_line(app, &reached.name), None),
                (addresses.join(", "), Some(theme.muted)),
                (stands.0, Some(stands.1)),
            ];
            lines.push((Some(row.clone()), self.machine_line(app, &row, &said, inside)));
        }
        if reaches.is_empty() {
            lines.push((None, muted("    None yet: p pairs with a machine.")));
        }
        lines.push((None, line(&text("It allows").bold())));
        for name in allowed {
            let row = Row { side: Side::Allowed, name: name.clone() };
            lines.push((Some(row.clone()), self.machine_line(app, &row, &[(one_line(app, name), None)], inside)));
        }
        if allowed.is_empty() {
            lines.push((None, muted("    None yet: a allows one, with a code it pairs by.")));
        }
        if let Some(code) = &self.code {
            lines.push((None, line(&text(""))));
            let name = one_line(app, &code.name);
            lines.push((None, line(&text(&format!("A code for {name}, good once:")).bold())));
            lines.push((None, line(&text(&format!("    {}", code.code.written())).bold())));
            for address in &code.listening {
                lines.push((None, line(&text(&format!("    {}", pairing_link(*address, &code.code))))));
            }
            let listening = match &code.listening[..] {
                [] => "This daemon listens at no address yet: start it with LITHIUM_LISTEN naming where other \
                       machines reach it."
                    .to_owned(),
                listening => {
                    let addresses: Vec<String> = listening.iter().map(SocketAddr::to_string).collect();
                    format!(
                        "On {name}, pair with a pairing link, or with an address of {} and the code.",
                        addresses.join(", ")
                    )
                }
            };
            lines.extend(wrapped(app, &listening, inside).iter().map(|piece| (None, muted(piece))));
            let left = code.until.saturating_sub(now);
            lines.push((None, muted(&format!("Expires in {}m {}s", left / 60, left % 60))));
        }
        let room = usize::from(height).saturating_sub(2 + usize::from(asked.is_some()) + noticed.len());
        let at = lines.iter().position(|(row, _)| row.is_some() && *row == self.cursor).unwrap_or(0);
        let top = (at + 1).saturating_sub(room);
        for (_, line) in lines.iter().skip(top).take(room) {
            self.rows.add(line);
        }
    }

    /// The line of the machine of `row`, marked where the cursor is, saying `said`, each part in its color, or the
    /// text's, a gap between them.
    fn machine_line(&self, app: &App, row: &Row, said: &[(String, Option<Color>)], inside: usize) -> View {
        let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        let chosen = self.cursor.as_ref() == Some(row);
        if chosen {
            view.bg(self.theme.surface);
        }
        view.add(&Text::new(app, if chosen { "  › " } else { "    " }).shrink(0.0).wrap(WrapMode::None));
        let mut left = inside.saturating_sub(4);
        for (at, (part, color)) in said.iter().enumerate() {
            let part = if at == 0 { part.clone() } else { format!("   {part}") };
            let shown = cut_end(app, &part, left);
            left = left.saturating_sub(columns(app, &shown));
            let text = Text::new(app, shown).wrap(WrapMode::None);
            view.add(&match color {
                Some(color) => text.fg(*color),
                None => text,
            });
        }
        view
    }
}
