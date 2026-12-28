//! A diff's files and the chosen file's change, as the changes pane and a pull request's pane show one, after the
//! terminal interface's view of a diff that both its panes share: any note that they are not all shown, the files as
//! rows of a list, a third of the room at most, a hairline, and the chosen file's change, which wraps a long line
//! rather than cutting it; or what is said in their place. What shows and what its keys do are the client library's
//! [`DiffState`], which the pane holds; this lays the change out, scrolls it, and measures the room it is given.
//!
//! The change's lines are selected with the mouse and copied without their numbers and marks, as [`crate::selecting`]
//! says. So a line is pressed only once the button is let go on it with nothing selected, as in the terminal.

mod rows;

pub use rows::one_line;

use crate::look::{CODE, HAIRLINE, LINE, Look, MARGIN, ROW, SMALL, SMALL_LINE, UNIT};
use crate::parts;
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, InteractiveElement, IntoElement, ListAlignment, ListOffset,
    ListState, MouseButton, ParentElement, Pixels, ScrollStrategy, Styled, Task, UniformListScrollHandle, Window,
    canvas, div, font, list, px, uniform_list,
};
use gpui_component::ActiveTheme;
use lithium_client::diff::{DiffState, Moved, SIDE_BY_SIDE_LEAST, Scrolled, Tone};
use lithium_client::keys::Press;
use rows::{ColorJob, Laid, OnClick};

/// A view that shows a diff through a [`DiffView`] of its own, and hears a file pressed or a line clicked.
pub trait ShowsDiff: 'static + Sized {
    /// Its view of the diff and the diff it shows, each held apart from the other.
    fn diff_parts(&mut self) -> (&mut DiffView, &DiffState);
    fn click_file(&mut self, file: usize, window: &mut Window, cx: &mut Context<Self>);
    fn click_line(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>);
}

pub struct DiffView {
    files: UniformListScrollHandle,
    change: ListState,
    /// The chosen file's change as last laid out, kept while the diff is read again.
    laid: Option<Laid>,
    /// In-flight background syntax highlighting for `laid`, dropped on file switch or hunk change.
    coloring: Option<Task<()>>,
    /// Monotonic token matching async highlight results to the layout that requested them.
    color_generation: u64,
    /// The room it is given, and how wide a column of the monospace face is, as it last drew.
    room: Bounds<Pixels>,
    column: Pixels,
    /// Whether the chosen file's change ran past its room as it last drew.
    scrolls: bool,
    /// The diff was read again, so it is laid out again even where it shows the same file the same way.
    reread: bool,
    /// The file last laid out and where it was scrolled to, kept while no file shows.
    kept: Option<(String, ListOffset)>,
}

impl Default for DiffView {
    fn default() -> Self {
        Self {
            files: UniformListScrollHandle::new(),
            change: ListState::new(0, ListAlignment::Top, px(600.)),
            laid: None,
            coloring: None,
            color_generation: 0,
            room: Bounds::default(),
            column: px(8.),
            scrolls: false,
            reread: false,
            kept: None,
        }
    }
}

impl DiffView {
    fn cancel_coloring(&mut self) {
        self.color_generation = self.color_generation.wrapping_add(1);
        self.coloring = None;
    }

    fn spawn_coloring<V: ShowsDiff>(&mut self, job: Option<ColorJob>, cx: &mut Context<V>) {
        self.cancel_coloring();
        let Some(job) = job else { return };
        let generation = self.color_generation;
        let task = cx.background_spawn(async move { rows::color_hunks(&job) });
        self.coloring = Some(cx.spawn(async move |shows, cx| {
            let colors = task.await;
            let _ = shows.update(cx, |shows, cx| {
                let (view, _) = shows.diff_parts();
                if view.color_generation == generation
                    && let Some(laid) = &mut view.laid
                {
                    laid.set_colors(colors);
                    cx.notify();
                }
            });
        }));
    }

    /// Whether two sides fit.
    pub fn wide(&self) -> bool {
        self.room.size.width >= self.column * f32::from(SIDE_BY_SIDE_LEAST)
    }

    /// Whether the chosen file's change runs past its room, which a keys line names.
    pub fn scrolls(&self) -> bool {
        self.scrolls
    }

    /// What it has laid out is laid out again as it next draws, as the diff was read again.
    pub fn laid_again(&mut self) {
        self.reread = true;
    }

    /// Back to the first file and its change's start, forgetting where a file was scrolled to and what was selected, as
    /// other changes show.
    pub fn afresh(&mut self) {
        self.cancel_coloring();
        self.laid = None;
        self.kept = None;
        self.scroll(Scrolled::Afresh);
    }

    /// What is selected of the chosen file's change, as its lines have it.
    pub fn selected(&self, cx: &App) -> Option<String> {
        self.laid.as_ref()?.selecting.selected(cx)
    }

    /// The chosen file's change laid out, again only where what it shows has changed. The same file read again stays
    /// where it was scrolled to, as the terminal's does, even through a read that showed no file while it was waited
    /// on. What was selected stays exactly while the same file shows the same way with its hunks byte for byte as they
    /// were, however often it is read, and goes otherwise, so that nothing stale is copied.
    pub fn lay_out<V: ShowsDiff>(&mut self, diff: &DiffState, cx: &mut Context<V>) {
        if diff.reading() {
            return;
        }
        let Some(file) = diff.chosen_file() else {
            self.cancel_coloring();
            if let Some(before) = self.laid.take() {
                self.kept = Some((before.path, self.change.logical_scroll_top()));
            }
            if self.change.item_count() > 0 {
                self.change.reset(0);
            }
            return;
        };
        let (side_by_side, comments) = (diff.shows_side_by_side(self.wide()), diff.chosen_comments());
        let theme = cx.theme().highlight_theme.clone();
        let fresh = self.laid.as_ref().is_some_and(|laid| laid.fresh(diff.chosen(), side_by_side, &comments, &theme));
        if fresh && !self.reread {
            return;
        }
        self.reread = false;
        if self.laid.as_ref().is_some_and(|before| before.same_contents(file)) {
            let same_layout = self
                .laid
                .as_ref()
                .is_some_and(|before| before.side_by_side == side_by_side && before.comments == comments);
            let same_code = self.laid.as_ref().is_some_and(|before| before.has_code(&theme));
            if same_layout && same_code {
                if let Some(before) = &mut self.laid {
                    before.file = diff.chosen();
                }
                return;
            }
            if !same_layout {
                let top = self.change.logical_scroll_top();
                let keep_selecting = self.laid.as_ref().is_some_and(|before| before.selects_in(file, side_by_side));
                let new_selecting = (!keep_selecting).then(|| rows::selecting(file, cx));
                if let Some(before) = &mut self.laid {
                    if let Some(selecting) = new_selecting {
                        before.selecting = selecting;
                    }
                    before.relayout(file, diff.chosen(), side_by_side, comments);
                    let count = before.rows.len();
                    self.change.reset(count);
                    if count > 0 {
                        self.change.scroll_to(ListOffset { item_ix: top.item_ix.min(count - 1), ..top });
                    }
                }
            } else if let Some(before) = &mut self.laid {
                before.file = diff.chosen();
            }
            if !same_code {
                if let Some(before) = &mut self.laid {
                    before.reset_code(theme.clone());
                }
                self.spawn_coloring(rows::color_job(file, theme), cx);
            }
            return;
        }
        let before = self.laid.take().map(|before| (before.path, self.change.logical_scroll_top()));
        let selecting = rows::selecting(file, cx);
        let (laid, job) = Laid::uncolored(file, diff.chosen(), side_by_side, comments, selecting, theme);
        let kept = before.or_else(|| self.kept.take());
        let count = laid.rows.len();
        self.change.reset(count);
        if let Some((path, top)) = kept
            && path == laid.path
            && count > 0
        {
            self.change.scroll_to(ListOffset { item_ix: top.item_ix.min(count - 1), ..top });
        }
        self.laid = Some(laid);
        self.spawn_coloring(job, cx);
    }

    pub fn scroll(&mut self, scrolled: Scrolled) {
        let page = self.change.viewport_bounds().size.height.max(LINE);
        let last = self.change.item_count().saturating_sub(1);
        let first = ListOffset { item_ix: 0, offset_in_item: px(0.) };
        match scrolled {
            Scrolled::Up => self.change.scroll_by(-LINE),
            Scrolled::Down => self.change.scroll_by(LINE),
            Scrolled::PageUp => self.change.scroll_by(-page),
            Scrolled::PageDown => self.change.scroll_by(page),
            Scrolled::Home | Scrolled::ToFirst => self.change.scroll_to(first),
            Scrolled::End => self.change.scroll_to_reveal_item(last),
            Scrolled::Afresh => {
                self.change.scroll_to(first);
                self.files.scroll_to_item(0, ScrollStrategy::Top);
            }
        }
    }

    /// How many lines a page of the change is.
    pub fn page(&self) -> usize {
        (self.change.viewport_bounds().size.height / LINE).floor().max(1.) as usize
    }

    /// The first line of the change in sight.
    pub fn top(&self) -> Option<usize> {
        let in_sight = |row: usize| self.change.item_is_below_viewport(row) != Some(true);
        self.laid.as_ref().and_then(|laid| laid.line_in_sight(self.change.logical_scroll_top().item_ix, in_sight))
    }

    /// The line marked stays in sight as the mark moves.
    pub fn reveal_mark<V: ShowsDiff>(&mut self, diff: &DiffState, cx: &mut Context<V>) {
        self.lay_out(diff, cx);
        let row = diff.marked_at().and_then(|at| self.laid.as_ref()?.row_of(at));
        if let Some(row) = row {
            self.change.scroll_to_reveal_item(row);
        }
    }

    pub fn reveal_file(&self, diff: &DiffState) {
        self.files.scroll_to_item(diff.chosen(), ScrollStrategy::Nearest);
    }

    /// The diff's own keys, for a pane whose diff takes no comment: a file, the way it shows, and scrolling. Says
    /// whether the key was taken.
    pub fn key(&mut self, diff: &mut DiffState, press: &Press) -> bool {
        let moved = diff.key(press, self.wide());
        if let Moved::Scroll(scrolled) = moved {
            self.scroll(scrolled);
        }
        self.reveal_file(diff);
        moved != Moved::Not
    }

    /// What `V` shows of its diff, laid out first.
    pub fn draw<V: ShowsDiff>(&mut self, diff: &DiffState, window: &mut Window, cx: &mut Context<V>) -> AnyElement {
        self.lay_out(diff, cx);
        let look = Look::global(cx);
        let (colors, tones, sans, mono) = (look.colors, look.tones, look.sans.clone(), look.mono.clone());
        let column = window
            .text_system()
            .advance(window.text_system().resolve_font(&font(mono.clone())), CODE, 'm')
            .map_or(self.column, |size| size.width);
        let this = cx.entity();
        // Where it is laid out, which says whether two sides fit and how many files are listed, and whether the change
        // runs past its room, which the keys line names. Both are known only as it paints, when the change's list has
        // been laid out, and GPUI does not hear a notice to draw again while it draws, so it is sent once it is done.
        let measure = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                this.update(cx, |shows, cx| {
                    let (view, diff) = shows.diff_parts();
                    let scrolls = view.laid.is_some() && view.change.max_offset_for_scrollbar().y > px(0.);
                    let measured = (bounds, column, scrolls);
                    if (view.room, view.column, view.scrolls) != measured {
                        (view.room, view.column, view.scrolls) = measured;
                        // Fewer files are listed in less room, and the chosen one is to be among them.
                        view.reveal_file(diff);
                        cx.defer_in(window, |_, _, cx| cx.notify());
                    }
                })
            },
        )
        .absolute()
        .size_full();
        let wide = self.wide();
        let notes: Vec<String> = diff.partial().into_iter().chain(diff.narrow(wide)).collect();
        let notes = (!notes.is_empty()).then(|| {
            let notes = notes.into_iter().map(|said| div().child(said));
            div()
                .flex_none()
                .px(MARGIN)
                .py(UNIT * 2.)
                .border_b(HAIRLINE)
                .border_color(tones.line)
                .font_family(sans)
                .text_size(SMALL)
                .line_height(SMALL_LINE)
                .text_color(colors.warning)
                .children(notes)
        });
        // What is said is read as prose, in the face the rest of the app is read in; paths and code are monospace.
        let body = match diff.instead() {
            Some((said, tone)) => {
                let said = parts::instead(said, tone == Tone::Fault, cx);
                // While the diff is read again its selection stays in the window, which forgets one that a frame leaves
                // out.
                match &self.laid {
                    Some(laid) => laid.selecting.over(said, &self.change),
                    None => said.into_any_element(),
                }
            }
            None => self.files_and_change(diff, cx).into_any_element(),
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family(mono)
            .text_size(CODE)
            .line_height(LINE)
            .child(measure)
            .children(notes)
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
            .into_any_element()
    }

    /// The files, a third of the room at most, a hairline, and the chosen file's change.
    fn files_and_change<V: ShowsDiff>(&self, diff: &DiffState, cx: &mut Context<V>) -> impl IntoElement {
        let files = diff.files_read();
        let most = ((self.room.size.height / ROW / 3.).floor() as usize).max(1);
        let listed = uniform_list(
            "changed files",
            files,
            cx.processor(|shows: &mut V, shown: std::ops::Range<usize>, _window, cx| {
                let (_, diff) = shows.diff_parts();
                let chosen = diff.chosen();
                shown
                    .filter_map(|at| {
                        let file = diff.files().get(at)?;
                        let row = rows::file_row(file, at == chosen, cx).id(("file", at)).cursor_pointer();
                        Some(row.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |shows, _, window, cx| shows.click_file(at, window, cx)),
                        ))
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.files)
        .h(ROW * files.min(most) as f32)
        .flex_none();
        let row = cx.processor(move |shows: &mut V, at: usize, _window, cx| {
            let entity = cx.entity();
            let (view, diff) = shows.diff_parts();
            let Some(laid) = view.laid.as_ref() else { return div().into_any_element() };
            let click = |line: usize| -> OnClick {
                let entity = entity.clone();
                Box::new(move |_, window, cx| {
                    entity.update(cx, |shows, cx| {
                        if shows.diff_parts().0.selected(cx).is_none() {
                            shows.click_line(line, window, cx);
                        }
                    });
                })
            };
            laid.draw(at, diff.marked().as_ref(), &click, cx)
        });
        let rows = list(self.change.clone(), move |at, window, cx| row(at, window, cx)).size_full();
        let rows = self.laid.as_ref().map(|laid| laid.selecting.over(rows, &self.change));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_none().p(UNIT * 1.5).child(listed))
            .child(parts::rule(cx))
            .children(rows)
    }
}
