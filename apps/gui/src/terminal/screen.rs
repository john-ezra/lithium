//! A terminal's screen drawn with GPUI: a grid of cells in the monospace face, each run of cells alike in color and
//! style shaped and set at its first cell's column, so that the columns hold whatever the face's glyphs measure. The
//! cell is the face's advance across and its height down, measured as the screen is laid out.

use super::emulator::{Cell, CursorShape, Grid};
use crate::look::{CODE, hsla};
use gpui::{
    App, Bounds, Font, FontStyle, FontWeight, Hsla, IntoElement, Pixels, Point, Size, StrikethroughStyle, Styled,
    TextAlign, TextRun, UnderlineStyle, Window, canvas, fill, font, outline, point, px, size,
};
use lithium_client::data::TerminalSize;
use lithium_client::palette::Rgb;

/// The face's advance across, and its height from the top of its tallest glyph to the foot of its lowest, so that the
/// lines a program draws with box-drawing characters meet.
pub fn cell(mono: &gpui::SharedString, window: &Window) -> Size<Pixels> {
    let text = window.text_system();
    let id = text.resolve_font(&font(mono.clone()));
    let width = text.advance(id, CODE, 'm').map_or(CODE * 0.6, |advance| advance.width);
    // GPUI gives the descent as a distance below the baseline, which is negative.
    let height = (text.ascent(id, CODE) + text.descent(id, CODE).abs()).ceil();
    size(width, height.max(CODE))
}

/// The screen, which says where it was laid out and how many cells it holds each time it is.
pub fn screen(
    grid: Grid,
    cell: Size<Pixels>,
    mono: gpui::SharedString,
    [_, background, cursor_color]: [Rgb; 3],
    focused: bool,
    laid_out: impl FnOnce(Point<Pixels>, Option<TerminalSize>, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        move |bounds, _, cx| {
            let count = |room: Pixels, of: Pixels| (room / of).floor().clamp(0., f32::from(u16::MAX)) as u16;
            let (cols, rows) = (count(bounds.size.width, cell.width), count(bounds.size.height, cell.height));
            let room = (cols > 0 && rows > 0).then_some(TerminalSize { cols, rows });
            laid_out(bounds.origin, room, cx);
        },
        move |bounds, (), window, cx| {
            let face = font(mono);
            for row in 0..grid.rows {
                let top = bounds.origin.y + cell.height * f32::from(row);
                let cells = grid.row(row);
                for (from, until, bg) in runs(cells, |cell| cell.bg) {
                    if bg != background {
                        let at = point(bounds.origin.x + cell.width * from as f32, top);
                        window.paint_quad(fill(
                            Bounds::new(at, size(cell.width * (until - from) as f32, cell.height)),
                            hsla(bg),
                        ));
                    }
                }
                for (from, until, _) in runs(cells, Style::of) {
                    let text: String = cells[from..until].iter().map(|cell| cell.text.as_str()).collect();
                    if text.trim().is_empty() && !cells[from].underline && !cells[from].strike {
                        continue;
                    }
                    let run = run_of(&cells[from], &face, text.len());
                    let shaped = window.text_system().shape_line(text.into(), CODE, &[run], None);
                    let at = point(bounds.origin.x + cell.width * from as f32, top);
                    _ = shaped.paint(at, cell.height, TextAlign::Left, None, window, cx);
                }
            }
            let Some(cursor) = grid.cursor.filter(|_| focused) else { return };
            let at = point(
                bounds.origin.x + cell.width * f32::from(cursor.col),
                bounds.origin.y + cell.height * f32::from(cursor.row),
            );
            let color = hsla(cursor.color.unwrap_or(cursor_color));
            match cursor.shape {
                CursorShape::Block => {
                    window.paint_quad(fill(Bounds::new(at, cell), color));
                    let under = grid.row(cursor.row).get(usize::from(cursor.col));
                    if let Some(under) = under.filter(|under| !under.text.trim().is_empty()) {
                        let run = TextRun { color: hsla(background), ..run_of(under, &face, under.text.len()) };
                        let shaped = window.text_system().shape_line(under.text.clone().into(), CODE, &[run], None);
                        _ = shaped.paint(at, cell.height, TextAlign::Left, None, window, cx);
                    }
                }
                CursorShape::Bar => window.paint_quad(fill(Bounds::new(at, size(px(2.), cell.height)), color)),
                CursorShape::Underline => {
                    let at = point(at.x, at.y + cell.height - px(2.));
                    window.paint_quad(fill(Bounds::new(at, size(cell.width, px(2.))), color));
                }
                CursorShape::Hollow => {
                    window.paint_quad(outline(Bounds::new(at, cell), color, gpui::BorderStyle::Solid))
                }
            }
        },
    )
    .size_full()
}

/// What a run of text is drawn alike in.
#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Rgb,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

impl Style {
    fn of(cell: &Cell) -> Self {
        let Cell { fg, bold, dim, italic, underline, strike, .. } = *cell;
        Self { fg, bold, dim, italic, underline, strike }
    }
}

/// Each run of cells alike by `key`, as the columns it spans. A wide character, and the half after it, are each a run
/// of their own, so that what follows is set at its own column whatever the wide glyph measures.
fn runs<K: PartialEq>(cells: &[Cell], key: impl Fn(&Cell) -> K) -> Vec<(usize, usize, K)> {
    let alone = |at: usize| cells[at].text.is_empty() || cells.get(at + 1).is_some_and(|next| next.text.is_empty());
    let mut runs: Vec<(usize, usize, K)> = Vec::new();
    for (at, cell) in cells.iter().enumerate() {
        let next = key(cell);
        match runs.last_mut() {
            Some((_, until, last)) if *last == next && !alone(at) && !alone(at - 1) => *until = at + 1,
            _ => runs.push((at, at + 1, next)),
        }
    }
    runs
}

fn run_of(cell: &Cell, face: &Font, len: usize) -> TextRun {
    let color: Hsla = hsla(cell.fg);
    let color = if cell.dim { color.opacity(0.6) } else { color };
    let font = Font {
        weight: if cell.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
        style: if cell.italic { FontStyle::Italic } else { FontStyle::Normal },
        ..face.clone()
    };
    TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: cell.underline.then(|| UnderlineStyle { thickness: px(1.), color: Some(color), wavy: false }),
        strikethrough: cell.strike.then(|| StrikethroughStyle { thickness: px(1.), color: Some(color) }),
    }
}
