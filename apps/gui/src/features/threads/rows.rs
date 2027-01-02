//! How the list draws, from the look's parts: its head, its rows as [`lithium_client::listing::ordered`] gives them
//! with what each says, and the status line at its foot. A click on a row chooses it and does what enter does.

use super::prompts::Asking;
use super::{Threads, WORDS_FROM, current_draft};
use crate::daemons::Daemons;
use crate::feature::{Ask, Remark};
use crate::keys::{Command, entry_of};
use crate::listing::Listed;
use crate::look::{self, EMPHASIS, Look, ROW, SMALL, SMALL_LINE, UNIT, one_line};
use crate::parts::{self, Icon, Lit};
use crate::shown::Showing;
use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Stateful,
    Styled, Window, canvas, div, prelude::*, px,
};
use lithium_client::listing::{self, DRAFT, NEW_THREAD, NO_THREADS, Row, Spot, UNTITLED};
use lithium_client::machine::ThreadAt;
use lithium_client::palette::Tone;
use lithium_client::standing::ThreadStanding;
use lithium_client::unsent::DraftOf;

/// The least of a row's title that shows, however much stands at its right: about eight letters.
const TITLE_LEAST: Pixels = px(56.);

/// Limit the project name alongside a thread listed apart from its project so its title has room.
const PROJECT_MOST: Pixels = px(96.);

/// Between one group of rows and the next.
const APART: Pixels = px(14.);

/// Whether a row, the `nth`, starts a group that stands apart from the rows before it.
fn parted(row: &Row, nth: usize) -> bool {
    match row {
        Row::Shelf { .. } => true,
        Row::Project(_) | Row::Status(_) => nth > 0,
        Row::Draft { .. } | Row::Thread { .. } => false,
    }
}

/// The room of rows that are not built.
fn room(high: Pixels) -> AnyElement {
    div().flex_none().h(high).into_any_element()
}

/// A row's words: they take the room the rest of the row leaves, and are cut where that runs out.
fn title(text: String) -> Div {
    div().flex_1().min_w(TITLE_LEAST).truncate().child(text)
}

/// A name at a row's right, which its user chose the length of, so it is cut where it has less room than it asks.
fn name(text: String, ink: gpui::Hsla, cx: &App) -> Div {
    parts::aside(text, cx).min_w_0().truncate().text_color(ink)
}

impl Threads {
    /// The head: the title, how many rows ask that the page does not show, and its buttons. Under them, where a
    /// machine is down, each that is and how, on as many lines as they take: a machine is named as long as its user
    /// named it.
    pub(super) fn head(&self, read: &Listed, cx: &mut Context<Self>) -> impl IntoElement {
        let roster = read.snapshot().roster();
        let down = Daemons::global(cx).down_words(cx).into_iter().map(|(machine, word, tone)| {
            let said = roster.paired_name(machine).map_or_else(|| word.to_owned(), |name| format!("{name} {word}"));
            parts::tag(tone, cx).flex_shrink(1.).min_w_0().child(div().min_w_0().truncate().child(said))
        });
        let down: Vec<Div> = down.collect();
        let asking = listing::asking_besides(read.list(), read.family(), None);
        let asking = listing::asking_said(asking).map(|said| parts::tag(Tone::Warning, cx).child(said));
        let buttons = [(Icon::Search, Command::Palette), (Icon::New, Command::NewThread)]
            .map(|(drawn, command)| self.button(drawn, command, cx));
        let line = div()
            .h(ROW + UNIT * 2.)
            .pl(UNIT * 2.)
            .pr(UNIT / 2.)
            .flex()
            .items_center()
            .gap(UNIT * 2.)
            .child(look::heading(listing::SIDEBAR_HEADING).flex_none())
            .child(div().flex_1().min_w_0().flex().children(asking))
            .child(div().flex_none().flex().gap(UNIT / 2.).children(buttons));
        div().flex_none().mb(UNIT).child(line).when(!down.is_empty(), |head| {
            head.child(div().px(UNIT * 2.).pb(UNIT).flex().flex_wrap().gap(UNIT).children(down))
        })
    }

    /// One of the head's buttons. A click runs its command where the keys are, as its key would, and leaves the keys
    /// there: a new thread started from the page starts in the page's project, as its key starts it.
    fn button(&self, drawn: Icon, command: Command, cx: &mut Context<Self>) -> Stateful<Div> {
        let entry = entry_of(command);
        parts::icon_button(entry.name, drawn, entry.title, cx)
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Run(command))))
    }

    /// The status line, where it says something, while the list has the keys, as the terminal interface shows it.
    pub(super) fn foot(&self, keyed: bool, cx: &App) -> Option<impl IntoElement> {
        // While it asks, the question says it.
        let said = self.said.as_ref().filter(|_| keyed && !self.typing())?;
        Some(div().flex_none().px(UNIT * 2.).py(UNIT * 2.).child(self.said_line(said, cx)))
    }

    /// What the list says of what it did, or would not do: small, and a refusal in the color of one.
    pub(super) fn said_line(&self, remark: &Remark, cx: &App) -> Div {
        div()
            .text_size(SMALL)
            .line_height(SMALL_LINE)
            .text_color(look::tone(remark.tone, cx))
            .child(remark.said.clone())
    }

    /// The rows, of which only those that can be in sight are built, with room left for the rest: a list may hold
    /// thousands, and each costs a frame its share.
    pub(super) fn rows(&mut self, read: &Listed, keyed: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let listing = self.listing(read, cx);
        let rows = self.ordered(read, listing, cx);
        let empty: Option<&[&str]> = match () {
            () if read.list().projects.is_empty() => {
                Some(listing::empty_projects(read.snapshot().machines_listed().as_ref()))
            }
            () if rows.is_empty() => Some(&[NO_THREADS]),
            () => None,
        };
        if let Some(empty) = empty {
            // What an empty list says: a line in a row's own ink, and under it what follows from it, as a note.
            let rest = Look::global(cx).tones.rest;
            let lines = empty.iter().enumerate().map(|(at, said)| match at {
                0 => div().h(ROW).flex().items_center().text_color(rest).child(*said),
                _ => parts::aside(*said, cx),
            });
            return div().px(UNIT * 2.).children(lines).into_any_element();
        }
        let narrow = self.size.width < WORDS_FROM;
        let page = Showing::global(cx).page();
        let open = listing::row_shown(read.list(), read.family(), page.thread())
            .map(Spot::Thread)
            .or_else(|| self.drafted(read, cx).map(|_| Spot::Draft(current_draft(read))));
        let chosen = self.cursor.filter(|_| keyed);
        // Where each row starts, counting what parts it from the one before, in the whole device pixels it is laid in.
        let (high, apart) = (window.pixel_snap(ROW), window.pixel_snap(APART));
        let mut all = px(0.);
        let reach = window.viewport_size().height;
        let footer = listing.footer(&rows, ((self.size.height - apart) / high) as usize);
        let mut tops: Vec<Pixels> = Vec::with_capacity(footer);
        for (at, row) in rows[..footer].iter().enumerate() {
            tops.push(all);
            all += if parted(row, at) { apart + high } else { high };
        }
        // How far the list scrolls is settled only as it is laid out, by how high it then is, which is never as high as
        // the window. So it builds what a list that high could show: about the row to bring into view, or from where
        // it was scrolled to, held to the list's start and end, which a turn of the wheel may have gone past.
        let followed = std::mem::take(&mut self.follow)
            .then(|| self.cursor.and_then(|cursor| rows[..footer].iter().position(|row| row.spot() == Some(cursor))))
            .flatten();
        let (from, to) = match followed {
            Some(at) => (tops[at] - reach, tops[at] + reach),
            None => {
                let top = (-self.scroll.offset().y).min(all - reach).max(px(0.));
                (top, top + reach)
            }
        };
        let mut drawn: Vec<AnyElement> = Vec::new();
        let mut fixed = Vec::new();
        let mut skipped = px(0.);
        for (at, row) in rows.iter().enumerate() {
            let spot = row.spot();
            let ends = tops.get(at + 1).copied().unwrap_or(all);
            // The row a menu is open on holds the menu, which stays in the window wherever the row is scrolled to.
            let holds = matches!(self.asking, Some(Asking::Actions(on, _)) if Some(on) == spot);
            if at < footer && !holds && (ends < from || tops[at] > to) {
                skipped += ends - tops[at];
                continue;
            }
            if skipped > px(0.) {
                drawn.push(room(std::mem::take(&mut skipped)));
            }
            // A heading is no row to choose: nothing lights it, and a click on it does nothing.
            let Some(spot) = spot else {
                let said = self.row(read, row, Lit::No, false, narrow, cx);
                let line = parts::row(Lit::Off, cx).flex_none().child(said);
                drawn.push(if parted(row, at) { line.mt(APART) } else { line }.into_any_element());
                continue;
            };
            // The row the keys are on is told from the page's, which it may also be.
            let lit = match () {
                () if Some(spot) == chosen => Lit::Marked,
                () if Some(spot) == open => Lit::Chosen,
                () => Lit::No,
            };
            let said = self.row(read, row, lit, Some(spot) == open, narrow, cx);
            let line = parts::row(lit, cx)
                .id(("row", at))
                .flex_none()
                .relative()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |threads, _, window, cx| {
                        threads.asking = None;
                        // The click has chosen a row before the focus callback picks a default.
                        if matches!(spot, Spot::Shelf(_)) {
                            threads.keyed = true;
                        }
                        window.focus(&threads.focus, cx);
                        threads.cursor = Some(spot);
                        threads.said = None;
                        threads.enter(cx);
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |threads, _, window, cx| threads.right_clicked(spot, window, cx)),
                )
                .child(said)
                .children(self.menu(spot, cx));
            if at >= footer {
                fixed.push(line);
                continue;
            }
            let line = match row {
                // The shelf and the rows after it sit at the foot of the column where there is room.
                Row::Shelf { .. } if !rows[..at].iter().any(|r| matches!(r, Row::Shelf { .. })) => {
                    div().flex_none().mt_auto().pt(APART).child(line).into_any_element()
                }
                _ if parted(row, at) => line.mt(APART).into_any_element(),
                _ => line.into_any_element(),
            };
            if followed != Some(at) {
                drawn.push(line);
                continue;
            }
            // The keys never reach a heading to bring it into view, so the one over this row comes with it, as one
            // element to scroll to.
            let heading = match at.checked_sub(1).map(|above| &rows[above]) {
                Some(Row::Status(_)) => drawn.pop(),
                _ => None,
            };
            if matches!(row, Row::Shelf { open: true, .. }) {
                self.scroll.scroll_to_top_of_item(drawn.len());
            } else {
                self.scroll.scroll_to_item(drawn.len());
            }
            drawn.push(match heading {
                Some(heading) => div().flex_none().flex().flex_col().child(heading).child(line).into_any_element(),
                None => line,
            });
        }
        if skipped > px(0.) {
            drawn.push(room(skipped));
        }
        let scrolling = div()
            .id("rows")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(drawn);
        let measured = cx.entity().downgrade();
        // GPUI does not hear a notice to draw again while it draws, so the rows are drawn again once it is done.
        let measure = canvas(
            move |bounds, window, cx| {
                _ = measured.update(cx, |threads, cx| {
                    if threads.size != bounds.size {
                        threads.size = bounds.size;
                        cx.defer_in(window, |_, _, cx| cx.notify());
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(measure)
            .child(scrolling)
            .when(!fixed.is_empty(), |list| list.child(div().flex_none().pt(APART).children(fixed)))
            .into_any_element()
    }

    fn row(&self, read: &Listed, row: &Row, lit: Lit, is_open: bool, narrow: bool, cx: &App) -> Div {
        let look = Look::global(cx);
        let (colors, quiet) = (look.colors, lit.note(cx));
        // In the row's own line, an icon's gap apart, cut where the row ends.
        let line = div().flex_1().min_w_0().h_full().flex().items_center().gap(UNIT * 2.).overflow_hidden();
        // The head of a group of rows: its name smaller and in the medium weight, as a label is.
        let label = |name: String| {
            let ink = if lit == Lit::No { colors.muted } else { lit.ink(cx) };
            title(name).text_size(SMALL).font_weight(EMPHASIS).text_color(ink)
        };
        match row {
            Row::Draft { id, project } => {
                let aside = read.snapshot().new_thread().aside;
                let typed = match aside.get(*id) {
                    Some(parked) => one_line(&parked.input.text),
                    None => one_line(&read.snapshot().draft(DraftOf::New).text),
                };
                let named = if typed.is_empty() { NEW_THREAD.to_owned() } else { typed };
                let project = project.map(|project| name(one_line(project), quiet, cx).max_w(PROJECT_MOST));
                line.child(parts::icon(Icon::Draft, quiet))
                    .child(title(named).when(is_open, |named| named.font_weight(EMPHASIS)))
                    .children(project)
                    .when(!narrow, |line| line.child(parts::tag(Tone::Muted, cx).child(DRAFT)))
            }
            Row::Status(status) => line.child(label(status.title().to_owned())),
            Row::Project(group) => {
                let says = listing::project_says(group, |at| read.snapshot().removing(at));
                let roster = read.snapshot().roster();
                let on = group.placed(&roster);
                line.child(parts::icon(Icon::Folder, quiet))
                    .child(label(one_line(group.title())))
                    .when(!on.is_empty(), |line| line.child(name(one_line(&on), quiet, cx)))
                    .when_some(says, |line, (says, tone)| line.child(parts::tag(tone, cx).child(says)))
            }
            Row::Shelf { shelf, count, open } => {
                let fold = if *open { Icon::Unfolded } else { Icon::Folded };
                let count =
                    parts::aside(count.to_string(), cx).flex_none().text_color(quiet).font_features(look::tabular());
                line.child(parts::icon(fold, quiet)).child(label(shelf.title().to_owned())).child(count)
            }
            Row::Thread { machine, thread, project } => {
                let at = ThreadAt::new(*machine, thread.id);
                let activity = read.family().activity(read.list(), at);
                let unseen = self.listing(read, cx).unseen(at, thread);
                let current = read.list().activity_current(at.machine);
                let stands =
                    ThreadStanding::listed(thread.state, unseen, &activity, current, self.deleting.contains(&at));
                let mark = stands.marked(unseen);
                let stood = stands.said(!narrow).then(|| parts::tag(stands.tone(), cx).child(stands.word()));
                let named = one_line(&thread.title);
                let named = match named.is_empty() {
                    true => title(UNTITLED.to_owned()).text_color(quiet),
                    false => title(named),
                };
                // A reply not yet read is drawn in the full ink, as the page's own row is.
                let named = named.when(unseen && lit == Lit::No, |named| named.text_color(colors.foreground));
                let named = named.when(is_open, |named| named.font_weight(EMPHASIS));
                let project = project.map(|project| name(one_line(project), quiet, cx).max_w(PROJECT_MOST));
                line.child(parts::mark(mark, cx)).child(named).children(project).children(stood)
            }
        }
    }
}
