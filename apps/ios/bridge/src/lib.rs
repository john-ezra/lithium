//! The client library as the iPhone app's Swift reaches it. UniFFI writes the Swift side from what is exported here, so
//! the app draws and takes input and the library knows everything else, as every app's does. What crosses is plain
//! data: the library's own types where they are plain already, named to UniFFI as they are, and nothing worked out
//! here that the library could work out for every app.

use lithium_client::conversation::input::Given;
use lithium_client::conversation::lines::{Leads, StepLine};
use lithium_client::conversation::markdown::{Block, Cell, Cells, Marker, Side, Span, Written};
use lithium_client::conversation::rows::{Card, Edit, ListedTask, Row, RowId, Shows, Stands, Tells};
use lithium_client::data::{ItemId, OrganizeAction, SendId, ThreadId, TodoState};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::palette::{Hues, Mode, Palette, Rgb, Tone};
use lithium_client::panel::{Rgba, Tones};
use lithium_client::phone::{self, said};
use lithium_client::review::Decision;
use lithium_client::standing::{FADE, FAINT, Mark, TURN};

mod actions;
mod conversation;
mod message_box;
mod new_thread;
mod request;
mod session;

uniffi::setup_scaffolding!();

/// Pairs with the machine that made `link`, as this phone, named `name`: what the phone keeps of the pairing, which it
/// holds as a secret and gives [`session::Session::new`]. Waits for the machine, so the app calls it away from the
/// thread it draws on.
#[uniffi::export]
pub fn pair(link: String, name: String) -> Result<String, Refused> {
    phone::pair(&link, &name).map(|paired| paired.kept()).map_err(|reason| Refused::Refused { reason })
}

/// Has the machine of the pairing the phone kept, as [`pair`] gave it, remove this phone, once the app has let go of the
/// session through it: what to say, once, where the machine could not be told. Waits a few seconds for the machine at
/// most, so the app calls it away from the thread it draws on.
#[uniffi::export]
pub fn tell_forgotten(kept: String) -> Option<String> {
    let paired = phone::PairedDaemon::from_kept(&kept).ok()?;
    (!phone::tell_forgotten(&paired)).then(|| said::untold(&paired.name))
}

/// Why the machine did not pair, in a sentence for the user.
#[derive(Debug, uniffi::Error)]
pub enum Refused {
    Refused { reason: String },
}

impl std::fmt::Display for Refused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self::Refused { reason } = self;
        formatter.write_str(reason)
    }
}

impl std::error::Error for Refused {}

/// Every word the app says that names nothing of the machine it is paired with.
#[uniffi::export]
pub fn words() -> Words {
    Words {
        pair: said::PAIR.to_owned(),
        pair_how: said::PAIR_HOW.to_owned(),
        pair_command: said::PAIR_COMMAND.to_owned(),
        pairing: said::PAIRING.to_owned(),
        not_kept: said::NOT_KEPT.to_owned(),
        menu: said::MENU.to_owned(),
        forget: said::FORGET.to_owned(),
        forget_confirm: said::FORGET_CONFIRM.to_owned(),
        cancel: said::CANCEL.to_owned(),
        ok: said::OK.to_owned(),
        replace_asked: said::REPLACE_ASKED.to_owned(),
        replace_confirm: said::REPLACE_CONFIRM.to_owned(),
        version: said::version(lithium_client::VERSION),
        back: said::BACK.to_owned(),
        to_end: said::TO_END.to_owned(),
        copy: said::COPY.to_owned(),
        copied: said::COPIED.to_owned(),
        failed: said::FAILED.to_owned(),
        close: said::CLOSE.to_owned(),
        log: said::LOG.to_owned(),
        log_kept: said::LOG_KEPT.to_owned(),
    }
}

#[derive(uniffi::Record)]
pub struct Words {
    pub pair: String,
    pub pair_how: String,
    pub pair_command: String,
    pub pairing: String,
    pub not_kept: String,
    pub menu: String,
    pub forget: String,
    pub forget_confirm: String,
    pub cancel: String,
    pub ok: String,
    pub replace_asked: String,
    pub replace_confirm: String,
    pub version: String,
    pub back: String,
    pub to_end: String,
    pub copy: String,
    pub copied: String,
    pub failed: String,
    pub close: String,
    pub log: String,
    pub log_kept: String,
}

/// A color the library tells something in, in light and in dark, so that what is drawn follows the system's appearance
/// without asking again.
#[derive(uniffi::Record)]
pub struct Ink {
    pub light: Rgb,
    pub dark: Rgb,
}

/// What the library tells in `tone` is drawn in.
#[uniffi::export]
pub fn ink(tone: Tone) -> Ink {
    Ink { light: Palette::own(Mode::Light).tone(tone), dark: Palette::own(Mode::Dark).tone(tone) }
}

/// The client library's version, which is the app's own: a release builds the library for each package it ships in.
#[uniffi::export]
pub fn version() -> String {
    lithium_client::VERSION.to_owned()
}

/// Lithium's own palette in light or dark, and the Panel look's tones stepped from it. A phone follows the system's
/// appearance, and has no theme to choose from.
#[uniffi::export]
pub fn look(mode: Mode) -> Look {
    let palette = Palette::own(mode);
    let marks = Marks { turn: TURN.as_secs_f64(), fade: FADE.as_secs_f64(), faint: FAINT };
    Look { tones: Tones::of(&palette), palette, marks }
}

#[derive(uniffi::Record)]
pub struct Look {
    pub palette: Palette,
    pub tones: Tones,
    pub marks: Marks,
}

/// How the marks that move are moved: in seconds, a turn of the working mark's arc, and how long the waiting mark
/// takes to fade to `faint` and as long to come back.
#[derive(uniffi::Record)]
pub struct Marks {
    pub turn: f64,
    pub fade: f64,
    pub faint: f32,
}

#[uniffi::remote(Enum)]
pub enum Mode {
    Dark,
    Light,
}

#[uniffi::remote(Record)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[uniffi::remote(Record)]
pub struct Rgba {
    pub color: Rgb,
    pub alpha: f32,
}

#[uniffi::remote(Record)]
pub struct Palette {
    pub mode: Mode,
    pub background: Rgb,
    pub surface: Rgb,
    pub foreground: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub fill: Rgb,
    pub on_fill: Rgb,
    pub border: Rgb,
    pub selection: Rgb,
    pub highlight: Rgb,
    pub raised: Rgb,
    pub track: Rgb,
    pub thumb: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub hues: Hues,
}

#[uniffi::remote(Record)]
pub struct Hues {
    pub muted: Rgb,
    pub red: Rgb,
    pub green: Rgb,
    pub yellow: Rgb,
    pub blue: Rgb,
    pub magenta: Rgb,
    pub cyan: Rgb,
}

#[uniffi::remote(Record)]
pub struct Tones {
    pub base: Rgba,
    pub pane: Rgba,
    pub well: Rgba,
    pub field: Rgba,
    pub message_box: Rgba,
    pub float: Rgba,
    pub line: Rgba,
    pub edge: Rgba,
    pub hover: Rgba,
    pub chosen: Rgba,
    pub meter_track: Rgba,
    pub keyed: Rgba,
    pub glow: Rgba,
    pub rest: Rgba,
    pub note: Rgba,
    pub added: Rgba,
    pub removed: Rgba,
    pub added_within: Rgba,
    pub removed_within: Rgba,
    pub found: Rgba,
    pub scrim: Rgba,
    pub wide_shadow: Rgba,
    pub close_shadow: Rgba,
}

#[uniffi::remote(Enum)]
pub enum Tone {
    Foreground,
    Muted,
    Accent,
    Fill,
    Border,
    Track,
    Success,
    Warning,
    Error,
    Shade(u8),
}

uniffi::custom_type!(Machine, u32, {
    remote,
    lower: |machine| machine.number(),
    try_lift: |number| Ok(Machine::numbered(number)),
});
uniffi::custom_type!(ThreadId, u64, { remote, lower: |id| id.0, try_lift: |id| Ok(ThreadId(id)) });
uniffi::custom_type!(SendId, String, {
    remote,
    lower: |id| id.to_string(),
    try_lift: |id| id.parse().map_err(uniffi::deps::anyhow::Error::msg),
});
uniffi::custom_type!(ItemId, u64, { remote, lower: |id| id.0, try_lift: |id| Ok(ItemId(id)) });

#[uniffi::remote(Record)]
pub struct ThreadAt {
    pub machine: Machine,
    pub id: ThreadId,
}

#[uniffi::remote(Enum)]
pub enum OrganizeAction {
    Rename(String),
    Pin,
    Unpin,
    Settle,
    Unsettle,
    Archive,
    Unarchive,
}

#[uniffi::remote(Enum)]
pub enum Decision {
    Once,
    Session,
    Deny,
    Feedback,
}

#[uniffi::remote(Enum)]
pub enum Mark {
    Idle,
    Working,
    Waiting,
    Unread,
    Asking,
    Failed,
    Unknown,
    Blocked,
    Terminal,
    Deleting,
}

#[uniffi::remote(Enum)]
pub enum Edit {
    Replace { at: u32, gone: u32, rows: Vec<Row> },
    Redraw { at: u32, row: Row },
}

#[uniffi::remote(Record)]
pub struct Row {
    pub id: RowId,
    pub stands: Stands,
    pub shows: Shows,
}

#[uniffi::remote(Enum)]
pub enum RowId {
    Item { item: ItemId },
    Block { item: ItemId, at: u32 },
    Whole { item: ItemId },
    Carried { item: ItemId, at: u32 },
    Run { item: ItemId },
    Fold { item: ItemId },
    Group { task: u32 },
    Card { task: u32 },
    Sent { sent: SendId },
}

#[uniffi::remote(Enum)]
pub enum Stands {
    Apart,
    Next,
    Close,
    Under,
    Step { joined: bool },
}

#[uniffi::remote(Enum)]
pub enum Shows {
    Message { sent_by: Option<String>, text: String, carried: Vec<String>, waits: bool, word: String },
    Block { block: Block, quiet: bool, copies: bool },
    Carried { said: String },
    Line { line: StepLine, under: Option<String>, opens: bool },
    Whole { given: Vec<Given>, gave: String, failed: bool },
    Tasks { tasks: Vec<ListedTask> },
    Note { said: String, tells: Tells },
    Asked { mark: String, text: String, after: String, asks: bool, held: Vec<String> },
    Card { card: Card },
}

#[uniffi::remote(Record)]
pub struct StepLine {
    pub leads: Leads,
    pub said: String,
    pub on: String,
    pub aside: String,
    pub bright: bool,
    pub opened: bool,
    pub at_work: bool,
    pub failed: bool,
    pub counts_failed: bool,
}

#[uniffi::remote(Enum)]
pub enum Leads {
    Folded,
    Unfolded,
    Thought,
    Command,
    Edit,
    Tool,
    Tasks,
}

#[uniffi::remote(Record)]
pub struct Given {
    pub muted: String,
    pub rest: String,
}

#[uniffi::remote(Record)]
pub struct ListedTask {
    pub state: TodoState,
    pub mark: Tone,
    pub words: Tone,
    pub text: String,
}

#[uniffi::remote(Enum)]
pub enum TodoState {
    Pending,
    InProgress,
    Done,
}

#[uniffi::remote(Enum)]
pub enum Tells {
    Quiet,
    Quieter,
    Warning,
    Failure,
}

#[uniffi::remote(Record)]
pub struct Card {
    pub name: String,
    pub standing: String,
    pub mark: Mark,
    pub mark_tone: Tone,
    pub runs_on: String,
    pub detail: String,
    pub opens: Option<ThreadAt>,
}

#[uniffi::remote(Record)]
pub struct Block {
    pub depth: u8,
    pub quoted: u8,
    pub marker: Option<Marker>,
    pub close: bool,
    pub shows: Written,
}

#[uniffi::remote(Enum)]
pub enum Marker {
    Bullet,
    Number(String),
    Task { done: bool },
}

#[uniffi::remote(Enum)]
pub enum Written {
    Text { spans: Vec<Span> },
    Heading { level: u8, spans: Vec<Span> },
    Code { language: String, code: String },
    Table { columns: Vec<Side>, head: Vec<Cell>, rows: Vec<Cells> },
    Rule,
}

#[uniffi::remote(Record)]
pub struct Cells {
    pub cells: Vec<Cell>,
}

#[uniffi::remote(Record)]
pub struct Cell {
    pub spans: Vec<Span>,
}

#[uniffi::remote(Enum)]
pub enum Side {
    Leading,
    Middle,
    Trailing,
}

#[uniffi::remote(Record)]
pub struct Span {
    pub text: String,
    pub strong: bool,
    pub slanted: bool,
    pub struck: bool,
    pub code: bool,
    pub link: Option<String>,
}
