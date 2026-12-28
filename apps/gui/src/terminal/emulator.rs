//! The one place the app meets a terminal emulator. It takes what the shell wrote, a size, keys, pastes, the pointer
//! and focus, and gives back a grid of cells, the cursor, the history and the bytes to send the shell. Nothing outside
//! this file names the emulator, so changing emulators changes this file alone.
//!
//! The emulator is the terminal interface's own, OpenTUI's `EmbeddedTerminal`, which is Ghostty's terminal core in
//! OpenTUI's native library, so that a program in a terminal is answered, and its keys and pastes encoded, as it is in
//! the terminal interface. It is used without OpenTUI's drawing: each emulator composes its screen into a buffer of
//! cells of its own, which [`Emulator::grid`] reads out, and none of it reaches a terminal, raw mode, signals, threads
//! or the clipboard. Whoever swaps it keeps the methods below and what they promise.

use gpui::Keystroke;
use lithium_client::data::TerminalSize;
use lithium_client::palette::Rgb;
use opentui::input::{KeyEventKind, Modifiers};
use opentui::native::{
    Buffer, Capture, Context, ContextOptions, EmbeddedTerminal, EmbeddedTerminalOptions, TerminalCursorShape,
    TerminalKey, TerminalMouse, TerminalMouseAction, TerminalMouseButton, WidthMethod,
};
use opentui::style::Attributes;
use std::cell::{Cell as StdCell, RefCell};
use std::sync::Arc;

pub const ATTR_BOLD: u8 = 1 << 0;
pub const ATTR_DIM: u8 = 1 << 1;
pub const ATTR_ITALIC: u8 = 1 << 2;
pub const ATTR_UNDERLINE: u8 = 1 << 3;
pub const ATTR_STRIKE: u8 = 1 << 4;

/// Compact visual style of one cell on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellStyle {
    pub fg: Rgb,
    pub bg: Rgb,
    pub attrs: u8,
}

/// Foreground and text decoration style shared across cells in a shaped run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextStyle {
    pub fg: Rgb,
    pub attrs: u8,
}

impl TextStyle {
    pub fn bold(self) -> bool {
        self.attrs & ATTR_BOLD != 0
    }

    pub fn dim(self) -> bool {
        self.attrs & ATTR_DIM != 0
    }

    pub fn italic(self) -> bool {
        self.attrs & ATTR_ITALIC != 0
    }

    pub fn underline(self) -> bool {
        self.attrs & ATTR_UNDERLINE != 0
    }

    pub fn strike(self) -> bool {
        self.attrs & ATTR_STRIKE != 0
    }
}

impl CellStyle {
    pub fn text_style(self) -> TextStyle {
        TextStyle { fg: self.fg, attrs: self.attrs }
    }

    pub fn underline(self) -> bool {
        self.attrs & ATTR_UNDERLINE != 0
    }

    pub fn strike(self) -> bool {
        self.attrs & ATTR_STRIKE != 0
    }
}

/// One row of the screen stored in a flat buffer instead of one heap string per cell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub text: String,
    /// Byte end offset in `text` for each column (`ends.len() == cols`). An empty slice marks the right half of a wide
    /// character.
    pub ends: Vec<u32>,
    pub styles: Vec<CellStyle>,
    /// Content hash of `(text, ends, styles)` used for fast cross-frame row cache lookup.
    pub hash: u64,
}

impl Row {
    pub fn cols(&self) -> usize {
        self.styles.len()
    }

    pub fn cell_text(&self, col: usize) -> &str {
        let start = if col == 0 { 0 } else { self.ends[col - 1] as usize };
        let end = self.ends[col] as usize;
        &self.text[start..end]
    }

    pub fn is_empty_cell(&self, col: usize) -> bool {
        let start = if col == 0 { 0 } else { self.ends[col - 1] };
        start == self.ends[col]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
    Hollow,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    pub col: u16,
    pub row: u16,
    pub shape: CursorShape,
    pub color: Option<Rgb>,
}

/// The screen as shown, row by row, sharing unchanged rows across captures.
#[derive(Clone, Debug, Default)]
pub struct Grid {
    pub rows: u16,
    pub lines: Vec<Arc<Row>>,
    /// Where the program shows it and the view is on the live screen.
    pub cursor: Option<Cursor>,
}

impl Grid {
    pub fn row(&self, row: u16) -> Option<&Arc<Row>> {
        self.lines.get(usize::from(row))
    }
}

/// A press, release or move of the pointer, or a step of its wheel, at a cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointer {
    pub action: PointerAction,
    pub col: f32,
    pub row: f32,
    pub shift: bool,
    pub alt: bool,
    pub control: bool,
    /// A button is held, as during a drag.
    pub held: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerAction {
    Press(PointerButton),
    Release(PointerButton),
    Move,
    WheelUp,
    WheelDown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerButton {
    Left,
    Middle,
    Right,
}

/// Where the view sits in the screen's rows: `offset` rows back from the live screen, of `total`, `visible` at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Viewport {
    pub offset: u32,
    pub total: u32,
    pub visible: u32,
}

#[derive(Default)]
struct RowScratch {
    text: String,
    ends: Vec<u32>,
    styles: Vec<CellStyle>,
}

pub struct Emulator {
    terminal: EmbeddedTerminal,
    /// What the screen is composed into, kept between compositions, which redraw only the rows that changed.
    buffer: Buffer,
    size: TerminalSize,
    dirty: StdCell<bool>,
    cached: RefCell<Arc<Grid>>,
    scratch: RefCell<RowScratch>,
}

impl Emulator {
    /// A blank screen of `size`, drawn in the given colors where its programs choose none.
    pub fn new(size: TerminalSize, colors: [Rgb; 3]) -> Result<Self, String> {
        let failed = |error: opentui::Error| format!("the terminal emulator did not start: {error}");
        let context = Context::new(ContextOptions::default()).map_err(failed)?;
        let options =
            EmbeddedTerminalOptions { cols: size.cols, rows: size.rows, ..EmbeddedTerminalOptions::default() };
        let terminal = EmbeddedTerminal::new(&context, options).map_err(failed)?;
        let buffer = Buffer::new(&context, size.cols.into(), size.rows.into(), WidthMethod::Unicode).map_err(failed)?;
        let emulator = Self {
            terminal,
            buffer,
            size,
            dirty: StdCell::new(true),
            cached: RefCell::new(Arc::new(Grid::default())),
            scratch: RefCell::new(RowScratch::default()),
        };
        emulator.colors(colors);
        Ok(emulator)
    }

    /// Foreground, background and cursor, as a terminal's theme sets them, which the programs can ask for.
    pub fn colors(&self, [foreground, background, cursor]: [Rgb; 3]) {
        let osc =
            |number: u8, color: Rgb| format!("\x1b]{number};rgb:{:02x}/{:02x}/{:02x}\x1b\\", color.r, color.g, color.b);
        self.write((osc(10, foreground) + &osc(11, background) + &osc(12, cursor)).as_bytes());
        // Every row again, as the colors it drew in are gone.
        _ = self.terminal.invalidate();
        self.dirty.set(true);
    }

    /// What the shell wrote. A sequence may be split across writes.
    pub fn write(&self, bytes: &[u8]) {
        _ = self.terminal.write(bytes);
        self.dirty.set(true);
    }

    /// What the emulator owes the programs, such as the answer to where the cursor is, to send them as a reply.
    pub fn replies(&self) -> Vec<u8> {
        self.terminal.drain_responses().unwrap_or_default()
    }

    /// At once, as what follows is drawn at it.
    pub fn resize(&mut self, size: TerminalSize) {
        if size == self.size {
            return;
        }
        let (cols, rows) = (size.cols.max(1), size.rows.max(1));
        _ = self.terminal.resize(cols, rows);
        _ = self.buffer.resize(cols.into(), rows.into());
        _ = self.terminal.invalidate();
        self.size = TerminalSize { cols, rows };
        self.dirty.set(true);
    }

    pub fn grid(&self) -> Arc<Grid> {
        if !self.dirty.get() {
            return Arc::clone(&self.cached.borrow());
        }
        if self.terminal.compose(&self.buffer, 0, 0).is_err() {
            return Arc::new(Grid::default());
        }
        let Ok(capture) = self.buffer.capture() else { return Arc::new(Grid::default()) };
        let cursor = self.terminal.cursor().ok().filter(|cursor| cursor.visible).and_then(|cursor| {
            let (col, row) = cursor.position?;
            let shape = match cursor.shape {
                TerminalCursorShape::Block => CursorShape::Block,
                TerminalCursorShape::Bar => CursorShape::Bar,
                TerminalCursorShape::Underline => CursorShape::Underline,
                TerminalCursorShape::HollowBlock => CursorShape::Hollow,
            };
            let color = cursor.color.map(|color| Rgb { r: color.r, g: color.g, b: color.b });
            Some(Cursor { col: col.saturating_sub(u16::from(cursor.wide_tail)), row, shape, color })
        });
        let prev = Arc::clone(&self.cached.borrow());
        let grid = Arc::new(grid_of(capture, cursor, &prev, &mut self.scratch.borrow_mut()));
        *self.cached.borrow_mut() = Arc::clone(&grid);
        self.dirty.set(false);
        grid
    }

    pub fn viewport(&self) -> Viewport {
        let viewport = self.terminal.viewport().unwrap_or_default();
        Viewport { offset: viewport.offset, total: viewport.total, visible: viewport.visible }
    }

    /// Back through the history where `rows` is negative; `None` goes back to the live screen.
    pub fn scroll(&self, rows: Option<i32>) {
        _ = match rows {
            Some(rows) => self.terminal.scroll(rows),
            None => self.terminal.scroll_to_bottom(),
        };
        self.dirty.set(true);
    }

    /// From one cell to another of the screen as shown, both in, in reading order.
    pub fn select(&self, from: (u16, u16), to: (u16, u16)) {
        _ = self.terminal.set_selection(from, to);
        self.dirty.set(true);
    }

    pub fn clear_selection(&self) {
        _ = self.terminal.clear_selection();
        self.dirty.set(true);
    }

    pub fn selected_text(&self) -> String {
        self.terminal.selected_text().unwrap_or_default()
    }

    /// The bytes the key sends, in the form the programs asked for; empty where it sends nothing.
    pub fn key(&self, keystroke: &Keystroke) -> Vec<u8> {
        let held = &keystroke.modifiers;
        let mut modifiers = Modifiers::NONE;
        for (down, modifier) in [
            (held.shift, Modifiers::SHIFT),
            (held.alt, Modifiers::ALT),
            (held.control, Modifiers::CTRL),
            (held.platform, Modifiers::SUPER),
        ] {
            if down {
                modifiers |= modifier;
            }
        }
        let key = keystroke.key.as_str();
        let single = {
            let mut characters = key.chars();
            match (characters.next(), characters.next()) {
                (Some(character), None) => Some(character),
                _ => None,
            }
        };
        let code = match key {
            "space" => "Space".to_owned(),
            "enter" => "Enter".to_owned(),
            "tab" => "Tab".to_owned(),
            "backspace" => "Backspace".to_owned(),
            "escape" => "Escape".to_owned(),
            "up" => "ArrowUp".to_owned(),
            "down" => "ArrowDown".to_owned(),
            "left" => "ArrowLeft".to_owned(),
            "right" => "ArrowRight".to_owned(),
            "home" => "Home".to_owned(),
            "end" => "End".to_owned(),
            "pageup" => "PageUp".to_owned(),
            "pagedown" => "PageDown".to_owned(),
            "insert" => "Insert".to_owned(),
            "delete" => "Delete".to_owned(),
            _ => match single {
                Some(character) if character.is_ascii_alphabetic() => format!("Key{}", character.to_ascii_uppercase()),
                Some(character) if character.is_ascii_digit() => format!("Digit{character}"),
                _ => match key.strip_prefix('f').and_then(|number| number.parse::<u8>().ok()) {
                    Some(number @ 1..=25) => format!("F{number}"),
                    _ => String::new(),
                },
            },
        };
        // The character it types, for any modifiers: the encoder decides what Ctrl or Alt make of it.
        let typed = match key {
            "space" => Some(" ".to_owned()),
            _ => keystroke.key_char.clone().or_else(|| single.map(String::from)),
        };
        let text = typed.filter(|text| !text.chars().any(char::is_control)).unwrap_or_default();
        let unshifted = match key {
            "space" => Some(' '),
            _ => single.map(|character| character.to_lowercase().next().unwrap_or(character)),
        };
        let key = TerminalKey {
            kind: KeyEventKind::Press,
            code: &code,
            modifiers,
            text: &text,
            unshifted,
            ..TerminalKey::default()
        };
        self.terminal.encode_key(&key).unwrap_or_default()
    }

    /// Bracketed where the programs asked for it.
    pub fn paste(&self, text: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let mut end = rest.len().min(opentui::native::TERMINAL_INPUT_BYTES_MAX);
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            bytes.extend(self.terminal.encode_paste(&rest.as_bytes()[..end]).unwrap_or_default());
            rest = &rest[end..];
        }
        bytes
    }

    /// The report of gaining or losing focus, where the programs asked for one.
    pub fn focus(&self, focused: bool) -> Vec<u8> {
        self.terminal.encode_focus(focused).unwrap_or_default()
    }

    /// Whether the programs follow the pointer, which then goes to them rather than selecting.
    pub fn tracks_pointer(&self) -> bool {
        self.terminal.tracks_mouse().unwrap_or(false)
    }

    /// The bytes the pointer sends the programs, empty unless they follow it.
    pub fn pointer(&self, pointer: Pointer) -> Vec<u8> {
        let button = |button| match button {
            PointerButton::Left => TerminalMouseButton::Left,
            PointerButton::Middle => TerminalMouseButton::Middle,
            PointerButton::Right => TerminalMouseButton::Right,
        };
        let (action, button) = match pointer.action {
            PointerAction::Press(pressed) => (TerminalMouseAction::Press, Some(button(pressed))),
            PointerAction::Release(released) => (TerminalMouseAction::Release, Some(button(released))),
            PointerAction::Move => (TerminalMouseAction::Motion, pointer.held.then_some(TerminalMouseButton::Left)),
            PointerAction::WheelUp => (TerminalMouseAction::Press, Some(TerminalMouseButton::WheelUp)),
            PointerAction::WheelDown => (TerminalMouseAction::Press, Some(TerminalMouseButton::WheelDown)),
        };
        let mut modifiers = Modifiers::NONE;
        for (down, modifier) in
            [(pointer.shift, Modifiers::SHIFT), (pointer.alt, Modifiers::ALT), (pointer.control, Modifiers::CTRL)]
        {
            if down {
                modifiers |= modifier;
            }
        }
        let mouse = TerminalMouse {
            action,
            button,
            modifiers,
            x: pointer.col,
            y: pointer.row,
            any_button_pressed: pointer.held,
        };
        self.terminal.encode_mouse(&mouse).unwrap_or_default()
    }
}

fn grid_of(capture: Capture, cursor: Option<Cursor>, prev: &Grid, scratch: &mut RowScratch) -> Grid {
    let rgb = |color: opentui::style::Color| Rgb { r: color.r, g: color.g, b: color.b };
    let (cols, rows) = (capture.width as u16, capture.height as u16);
    let col_count = usize::from(cols);
    let row_count = usize::from(rows);
    let mut lines = Vec::with_capacity(row_count);
    let mut cells = capture.cells.into_iter();
    for row_ix in 0..row_count {
        scratch.text.clear();
        scratch.ends.clear();
        scratch.styles.clear();
        scratch.ends.reserve(col_count);
        scratch.styles.reserve(col_count);
        for cell in cells.by_ref().take(col_count) {
            scratch.text.push_str(&cell.symbol);
            scratch.ends.push(scratch.text.len() as u32);
            let bits = cell.attributes.bits();
            let mut attrs = 0u8;
            if bits & Attributes::BOLD.bits() != 0 {
                attrs |= ATTR_BOLD;
            }
            if bits & Attributes::DIM.bits() != 0 {
                attrs |= ATTR_DIM;
            }
            if bits & Attributes::ITALIC.bits() != 0 {
                attrs |= ATTR_ITALIC;
            }
            if bits & Attributes::UNDERLINE.bits() != 0 {
                attrs |= ATTR_UNDERLINE;
            }
            if bits & Attributes::STRIKETHROUGH.bits() != 0 {
                attrs |= ATTR_STRIKE;
            }
            scratch.styles.push(CellStyle { fg: rgb(cell.fg), bg: rgb(cell.bg), attrs });
        }
        let hash = row_hash(&scratch.text, &scratch.ends, &scratch.styles);
        let reused = prev.lines.get(row_ix).filter(|existing| {
            existing.hash == hash
                && existing.text == scratch.text
                && existing.ends == scratch.ends
                && existing.styles == scratch.styles
        });
        match reused {
            Some(existing) => lines.push(Arc::clone(existing)),
            None => lines.push(Arc::new(Row {
                text: scratch.text.clone(),
                ends: scratch.ends.clone(),
                styles: scratch.styles.clone(),
                hash,
            })),
        }
    }
    Grid { rows, lines, cursor }
}

fn row_hash(text: &str, ends: &[u32], styles: &[CellStyle]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mix = |hash: &mut u64, byte: u8| {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x100000001b3);
    };
    for &byte in text.as_bytes() {
        mix(&mut hash, byte);
    }
    mix(&mut hash, 0xff);
    for &end in ends {
        for byte in end.to_ne_bytes() {
            mix(&mut hash, byte);
        }
    }
    for style in styles {
        for byte in [style.fg.r, style.fg.g, style.fg.b, style.bg.r, style.bg.g, style.bg.b, style.attrs] {
            mix(&mut hash, byte);
        }
    }
    hash
}
