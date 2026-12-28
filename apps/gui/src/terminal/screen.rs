//! A terminal's screen drawn with GPUI: a grid of cells in the monospace face, consecutive non-wide cells batched into
//! multi-run lines shaped with fixed cell width and cached per row across frames, while wide characters are shaped
//! individually at their column so that what follows keeps exact column alignment. The cell is the face's advance
//! across and its height down, measured as the screen is laid out.

use super::emulator::{CursorShape, Grid, Row, TextStyle};
use crate::look::{CODE, hsla};
use gpui::{
    App, Bounds, Font, FontStyle, FontWeight, Hsla, IntoElement, Pixels, Point, ShapedLine, SharedString, Size,
    StrikethroughStyle, Styled, TextAlign, TextRun, UnderlineStyle, Window, canvas, fill, font, outline, point, px,
    size,
};
use lithium_client::data::TerminalSize;
use lithium_client::palette::Rgb;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Consecutive unstyled blank cells that split a row into separate text segments, avoiding shaping wide empty spans.
const BLANK_SPLIT: usize = 4;

#[derive(Clone, PartialEq)]
struct CacheKey {
    mono: SharedString,
    cell: Size<Pixels>,
    background: Rgb,
}

#[derive(Clone, Copy)]
struct BgRun {
    from: u16,
    len: u16,
    color: Hsla,
}

struct ShapedSegment {
    col: u16,
    shaped: ShapedLine,
}

struct CachedRow {
    row: Arc<Row>,
    bgs: Vec<BgRun>,
    segments: Vec<ShapedSegment>,
}

impl CachedRow {
    fn matches(&self, row: &Arc<Row>) -> bool {
        Arc::ptr_eq(&self.row, row) || *self.row == **row
    }
}

/// Two-frame cache of shaped terminal rows keyed by row content hash, keeping unchanged and scrolled rows warm while
/// evicting dead rows after a frame.
#[derive(Default)]
pub struct ScreenCache {
    key: Option<CacheKey>,
    previous: HashMap<u64, CachedRow>,
    current: HashMap<u64, CachedRow>,
}

impl ScreenCache {
    fn begin_frame(&mut self, mono: &SharedString, cell: Size<Pixels>, background: Rgb) {
        let key = CacheKey { mono: mono.clone(), cell, background };
        if self.key.as_ref() != Some(&key) {
            self.previous.clear();
            self.current.clear();
            self.key = Some(key);
        } else {
            self.previous = std::mem::take(&mut self.current);
        }
    }

    fn get_or_shape(
        &mut self,
        row: &Arc<Row>,
        face: &Font,
        cell_width: Pixels,
        background: Rgb,
        window: &Window,
    ) -> &CachedRow {
        let hash = row.hash;
        if self.current.get(&hash).is_some_and(|cached| cached.matches(row)) {
            return &self.current[&hash];
        }
        if let Some(cached) = self.previous.remove(&hash)
            && cached.matches(row)
        {
            self.current.insert(hash, cached);
            return &self.current[&hash];
        }
        let built = shape_row(row, face, cell_width, background, window);
        self.current.insert(hash, built);
        &self.current[&hash]
    }
}

/// The face's advance across, and its height from the top of its tallest glyph to the foot of its lowest, so that the
/// lines a program draws with box-drawing characters meet.
pub fn cell(mono: &SharedString, window: &Window) -> Size<Pixels> {
    let text = window.text_system();
    let id = text.resolve_font(&font(mono.clone()));
    let width = text.advance(id, CODE, 'm').map_or(CODE * 0.6, |advance| advance.width);
    // GPUI gives the descent as a distance below the baseline, which is negative.
    let height = (text.ascent(id, CODE) + text.descent(id, CODE).abs()).ceil();
    size(width, height.max(CODE))
}

/// The screen, which says where it was laid out and how many cells it holds each time it is.
pub fn screen(
    grid: Option<Arc<Grid>>,
    cache: Rc<RefCell<ScreenCache>>,
    cell: Size<Pixels>,
    mono: SharedString,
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
            let Some(grid) = grid.as_ref().filter(|grid| grid.rows > 0) else { return };
            let face = font(mono.clone());
            let mut cache = cache.borrow_mut();
            cache.begin_frame(&mono, cell, background);
            for (row_ix, row) in grid.lines.iter().enumerate() {
                let top = bounds.origin.y + cell.height * row_ix as f32;
                let cached = cache.get_or_shape(row, &face, cell.width, background, window);
                for bg in &cached.bgs {
                    let at = point(bounds.origin.x + cell.width * f32::from(bg.from), top);
                    window
                        .paint_quad(fill(Bounds::new(at, size(cell.width * f32::from(bg.len), cell.height)), bg.color));
                }
                for segment in &cached.segments {
                    let at = point(bounds.origin.x + cell.width * f32::from(segment.col), top);
                    _ = segment.shaped.paint(at, cell.height, TextAlign::Left, None, window, cx);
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
                    if let Some(row) = grid.row(cursor.row) {
                        let col = usize::from(cursor.col);
                        if col < row.cols() {
                            let text = row.cell_text(col);
                            if !text.trim().is_empty() {
                                let run = TextRun {
                                    color: hsla(background),
                                    ..run_of(row.styles[col].text_style(), &face, text.len())
                                };
                                let shaped =
                                    window.text_system().shape_line(text.to_owned().into(), CODE, &[run], None);
                                _ = shaped.paint(at, cell.height, TextAlign::Left, None, window, cx);
                            }
                        }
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

struct TextSegment {
    col: u16,
    text: String,
    runs: Vec<TextRun>,
    force_width: bool,
}

fn shape_row(row: &Arc<Row>, face: &Font, cell_width: Pixels, background: Rgb, window: &Window) -> CachedRow {
    let (bgs, text_segments) = build_row_runs(row, face, background);
    let text_system = window.text_system();
    let segments = text_segments
        .into_iter()
        .map(|segment| {
            let force = segment.force_width.then_some(cell_width);
            let shaped = text_system.shape_line(segment.text.into(), CODE, &segment.runs, force);
            ShapedSegment { col: segment.col, shaped }
        })
        .collect();
    CachedRow { row: Arc::clone(row), bgs, segments }
}

/// Coalesces non-default background runs and batches consecutive non-wide cells into multi-`TextRun` segments,
/// splitting around wide characters and long blank spans so column alignment stays exact.
fn build_row_runs(row: &Row, face: &Font, background: Rgb) -> (Vec<BgRun>, Vec<TextSegment>) {
    let cols = row.cols();
    let mut bgs: Vec<BgRun> = Vec::new();
    let mut col = 0;
    while col < cols {
        let bg = row.styles[col].bg;
        let start = col;
        col += 1;
        while col < cols && row.styles[col].bg == bg {
            col += 1;
        }
        if bg != background {
            bgs.push(BgRun { from: start as u16, len: (col - start) as u16, color: hsla(bg) });
        }
    }

    let is_blank = |at: usize| {
        let style = row.styles[at];
        !style.underline() && !style.strike() && row.cell_text(at).trim().is_empty()
    };
    let is_wide_start = |at: usize| at + 1 < cols && row.is_empty_cell(at + 1);

    let mut segments: Vec<TextSegment> = Vec::new();
    let mut seg_start: Option<usize> = None;
    let mut seg_text = String::new();
    let mut seg_runs: Vec<TextRun> = Vec::new();
    let mut seg_last_style: Option<TextStyle> = None;
    let mut pending_blanks: usize = 0;

    let push_cell =
        |at: usize, seg_text: &mut String, seg_runs: &mut Vec<TextRun>, seg_last_style: &mut Option<TextStyle>| {
            let cell_text = row.cell_text(at);
            let style = row.styles[at].text_style();
            seg_text.push_str(cell_text);
            if *seg_last_style == Some(style)
                && let Some(last) = seg_runs.last_mut()
            {
                last.len += cell_text.len();
            } else {
                seg_runs.push(run_of(style, face, cell_text.len()));
                *seg_last_style = Some(style);
            }
        };

    let flush = |seg_start: &mut Option<usize>,
                 seg_text: &mut String,
                 seg_runs: &mut Vec<TextRun>,
                 seg_last_style: &mut Option<TextStyle>,
                 pending_blanks: &mut usize,
                 segments: &mut Vec<TextSegment>| {
        if let Some(start) = seg_start.take() {
            if !seg_text.is_empty() {
                segments.push(TextSegment {
                    col: start as u16,
                    text: std::mem::take(seg_text),
                    runs: std::mem::take(seg_runs),
                    force_width: true,
                });
            } else {
                seg_runs.clear();
            }
        }
        *seg_last_style = None;
        *pending_blanks = 0;
    };

    for at in 0..cols {
        if row.is_empty_cell(at) {
            flush(
                &mut seg_start,
                &mut seg_text,
                &mut seg_runs,
                &mut seg_last_style,
                &mut pending_blanks,
                &mut segments,
            );
            continue;
        }
        if is_wide_start(at) {
            flush(
                &mut seg_start,
                &mut seg_text,
                &mut seg_runs,
                &mut seg_last_style,
                &mut pending_blanks,
                &mut segments,
            );
            if !is_blank(at) {
                let text = row.cell_text(at);
                let run = run_of(row.styles[at].text_style(), face, text.len());
                segments.push(TextSegment {
                    col: at as u16,
                    text: text.to_owned(),
                    runs: vec![run],
                    force_width: false,
                });
            }
            continue;
        }
        if is_blank(at) {
            if seg_start.is_some() {
                pending_blanks += 1;
                if pending_blanks >= BLANK_SPLIT {
                    flush(
                        &mut seg_start,
                        &mut seg_text,
                        &mut seg_runs,
                        &mut seg_last_style,
                        &mut pending_blanks,
                        &mut segments,
                    );
                }
            }
            continue;
        }
        if seg_start.is_none() {
            seg_start = Some(at);
        } else if pending_blanks > 0 {
            for blank_at in (at - pending_blanks)..at {
                push_cell(blank_at, &mut seg_text, &mut seg_runs, &mut seg_last_style);
            }
            pending_blanks = 0;
        }
        push_cell(at, &mut seg_text, &mut seg_runs, &mut seg_last_style);
    }
    flush(&mut seg_start, &mut seg_text, &mut seg_runs, &mut seg_last_style, &mut pending_blanks, &mut segments);

    (bgs, segments)
}

fn run_of(style: TextStyle, face: &Font, len: usize) -> TextRun {
    let color: Hsla = hsla(style.fg);
    let color = if style.dim() { color.opacity(0.6) } else { color };
    let font = Font {
        weight: if style.bold() { FontWeight::BOLD } else { FontWeight::NORMAL },
        style: if style.italic() { FontStyle::Italic } else { FontStyle::Normal },
        ..face.clone()
    };
    TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: style.underline().then(|| UnderlineStyle { thickness: px(1.), color: Some(color), wavy: false }),
        strikethrough: style.strike().then(|| StrikethroughStyle { thickness: px(1.), color: Some(color) }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::emulator::{ATTR_BOLD, ATTR_UNDERLINE, CellStyle};

    fn make_row(cells: &[(&str, CellStyle)]) -> Row {
        let mut text = String::new();
        let mut ends = Vec::with_capacity(cells.len());
        let mut styles = Vec::with_capacity(cells.len());
        for (sym, style) in cells {
            text.push_str(sym);
            ends.push(text.len() as u32);
            styles.push(*style);
        }
        Row { text, ends, styles, hash: 0 }
    }

    /// Batching must paint every non-blank cell and underlined space at its exact column with matching style, isolate
    /// wide characters without fixed-width forcing, keep run byte lengths consistent with segment text, and emit
    /// background quads covering all non-default backgrounds including blank selected cells.
    #[test]
    fn row_batching_preserves_columns_around_wide_chars_and_blanks() {
        let bg = Rgb { r: 20, g: 20, b: 24 };
        let selected_bg = Rgb { r: 60, g: 90, b: 140 };
        let fg1 = Rgb { r: 220, g: 220, b: 220 };
        let fg2 = Rgb { r: 100, g: 200, b: 100 };
        let plain = CellStyle { fg: fg1, bg, attrs: 0 };
        let bold = CellStyle { fg: fg2, bg, attrs: ATTR_BOLD };
        let selected_blank = CellStyle { fg: fg1, bg: selected_bg, attrs: 0 };
        let underlined = CellStyle { fg: fg1, bg: selected_bg, attrs: ATTR_UNDERLINE };

        let cells = [
            (" ", plain),
            ("a", plain),
            ("b", bold),
            (" ", plain),
            ("c", plain),
            ("日", plain),
            ("", plain),
            ("x", plain),
            (" ", selected_blank),
            (" ", selected_blank),
            (" ", plain),
            (" ", plain),
            (" ", underlined),
            ("z", plain),
        ];
        let row = make_row(&cells);
        let face = font("monospace");
        let (bgs, segments) = build_row_runs(&row, &face, bg);

        let mut painted_cells: HashMap<usize, (String, TextRun, bool)> = HashMap::new();
        for segment in &segments {
            assert_eq!(segment.runs.iter().map(|run| run.len).sum::<usize>(), segment.text.len());
            let mut col = usize::from(segment.col);
            let mut byte = 0usize;
            for run in &segment.runs {
                let slice = &segment.text[byte..byte + run.len];
                for ch in slice.chars() {
                    let mut buf = [0u8; 4];
                    let ch_str = ch.encode_utf8(&mut buf);
                    let expected_run = TextRun { len: ch_str.len(), ..run.clone() };
                    assert!(
                        painted_cells.insert(col, (ch_str.to_owned(), expected_run, segment.force_width)).is_none(),
                        "duplicate paint at col {col}"
                    );
                    col += 1;
                }
                byte += run.len;
            }
        }

        for (col, &(sym, style)) in cells.iter().enumerate() {
            let is_wide_start = col + 1 < cells.len() && cells[col + 1].0.is_empty();
            let is_blank = !style.underline() && !style.strike() && sym.trim().is_empty();
            if sym.is_empty() {
                assert!(!painted_cells.contains_key(&col), "wide trailing cell {col} must not be painted");
            } else if !is_blank {
                let (text, run, force_width) =
                    painted_cells.get(&col).unwrap_or_else(|| panic!("missing painted cell at col {col}"));
                assert_eq!(text, sym, "wrong text at col {col}");
                assert_eq!(*run, run_of(style.text_style(), &face, sym.len()), "wrong style at col {col}");
                assert_eq!(*force_width, !is_wide_start, "wrong force_width at col {col}");
            }
        }

        let mut painted_bg: Vec<Option<Hsla>> = vec![None; cells.len()];
        for quad in &bgs {
            let start = usize::from(quad.from);
            let end = start + usize::from(quad.len);
            for (offset, slot) in painted_bg[start..end].iter_mut().enumerate() {
                assert!(slot.is_none(), "overlapping background quad at col {}", start + offset);
                *slot = Some(quad.color);
            }
        }
        for (col, &(_, style)) in cells.iter().enumerate() {
            let expected = (style.bg != bg).then(|| hsla(style.bg));
            assert_eq!(painted_bg[col], expected, "wrong background at col {col}");
        }
    }
}
