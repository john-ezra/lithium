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

/// One cell of the screen as shown: the history where the view is scrolled back, with the selection drawn in.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// Its character, or empty for the right half of a wide one.
    pub text: String,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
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

/// The screen as shown, row by row.
#[derive(Clone, Debug, Default)]
pub struct Grid {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<Cell>,
    /// Where the program shows it and the view is on the live screen.
    pub cursor: Option<Cursor>,
}

impl Grid {
    pub fn row(&self, row: u16) -> &[Cell] {
        let start = usize::from(row) * usize::from(self.cols);
        self.cells.get(start..start + usize::from(self.cols)).unwrap_or_default()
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

pub struct Emulator {
    terminal: EmbeddedTerminal,
    /// What the screen is composed into, kept between compositions, which redraw only the rows that changed.
    buffer: Buffer,
    size: TerminalSize,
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
        let emulator = Self { terminal, buffer, size };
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
    }

    /// What the shell wrote. A sequence may be split across writes.
    pub fn write(&self, bytes: &[u8]) {
        _ = self.terminal.write(bytes);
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
    }

    pub fn grid(&self) -> Grid {
        if self.terminal.compose(&self.buffer, 0, 0).is_err() {
            return Grid::default();
        }
        let Ok(capture) = self.buffer.capture() else { return Grid::default() };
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
        grid_of(&capture, cursor)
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
    }

    /// From one cell to another of the screen as shown, both in, in reading order.
    pub fn select(&self, from: (u16, u16), to: (u16, u16)) {
        _ = self.terminal.set_selection(from, to);
    }

    pub fn clear_selection(&self) {
        _ = self.terminal.clear_selection();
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

fn grid_of(capture: &Capture, cursor: Option<Cursor>) -> Grid {
    let rgb = |color: opentui::style::Color| Rgb { r: color.r, g: color.g, b: color.b };
    let cells = capture
        .cells
        .iter()
        .map(|cell| {
            let has = |attribute: Attributes| cell.attributes.bits() & attribute.bits() != 0;
            Cell {
                text: cell.symbol.clone(),
                fg: rgb(cell.fg),
                bg: rgb(cell.bg),
                bold: has(Attributes::BOLD),
                dim: has(Attributes::DIM),
                italic: has(Attributes::ITALIC),
                underline: has(Attributes::UNDERLINE),
                strike: has(Attributes::STRIKETHROUGH),
            }
        })
        .collect();
    let (cols, rows) = (capture.width as u16, capture.height as u16);
    Grid { cols, rows, cells, cursor }
}
