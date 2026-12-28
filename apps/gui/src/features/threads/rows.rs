//! How the list draws, from the look's parts: its head, its rows as [`lithium_client::listing::ordered`] gives them
//! with what each says, and the status line at its foot. A click on a row chooses it and does what enter does.
//!
//! A row is a mark, its words, and at its right what else it says, quiet and small, with how a thread stands last
//! of all. The words give way where room runs out, so that what is at the right still shows: a row's title is cut
//! first, down to its least. Past that a project's row cuts the name beside it, and a thread's row, which says more,
//! leaves out from its right end what it says quietly, each whole or not there, and says whole how the thread stands.

use super::{Threads, WORDS_FROM, current_draft};
use crate::daemons::Daemons;
use crate::feature::Ask;
use crate::keys::{self, Command, entry_of};
use crate::listing::Listed;
use crate::look::{self, EMPHASIS, Look, ROW, SMALL, SMALL_LINE, UNIT, one_line};
use crate::parts::{self, Icon, Lit};
use crate::shown::Showing;
use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, ListOffset, MouseButton, ParentElement, Pixels,
    Stateful, Styled, Window, div, list, prelude::*, px,
};
use lithium_client::data::ThreadState;
use lithium_client::group::GroupKey;
use lithium_client::listing::{self, DraftId, NO_ARCHIVED, NO_THREADS, Row, Spot};
use lithium_client::machine::ThreadAt;
use lithium_client::models::provider_name;
use lithium_client::palette::Tone;
use lithium_client::standing::{ThreadStanding, pull_requests_word, running_badge};
use lithium_client::thread_list::branch_named;
use lithium_client::unsent::DraftOf;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Layout fingerprint of the virtualized rows list so height-preserving updates skip `ListState::reset`.
#[derive(Clone, Default, PartialEq)]
pub(super) struct RowsShape {
    count: usize,
    apart: Vec<usize>,
    pub(super) settled: Option<usize>,
    settled_spacer: Pixels,
}

enum RowEntry {
    Draft(DraftId),
    Project { key: GroupKey, title: String, on: String, removing: bool },
    Settled { count: usize, open: bool },
    Thread { at: ThreadAt, project: Option<String> },
}

impl RowEntry {
    fn spot(&self) -> Spot {
        match self {
            Self::Draft(id) => Spot::Draft(*id),
            Self::Project { key, .. } => Spot::Project(*key),
            Self::Settled { .. } => Spot::Settled,
            Self::Thread { at, .. } => Spot::Thread(*at),
        }
    }
}

struct RenderedRows {
    read: Rc<Listed>,
    entries: Vec<RowEntry>,
    open: Option<Spot>,
    chosen: Option<Spot>,
    narrow: bool,
    now: u64,
    settled_spacer: Pixels,
}

/// The least of a row's title that shows, however much stands at its right: about eight letters.
const TITLE_LEAST: gpui::Pixels = gpui::px(56.);

/// The most a name beside a thread's title takes, so that a long one does not crowd out the short ones beside it.
const NAME_MOST: gpui::Pixels = gpui::px(96.);

/// Between one group of rows and the next.
const APART: gpui::Pixels = gpui::px(14.);

/// What the icon of a thread whose terminal is open stands for.
const TERMINAL_OPEN: &str = "terminal open";

/// A row's words: they take the room the rest of the row leaves, and are cut where that runs out.
fn title(text: String) -> Div {
    div().flex_1().min_w(TITLE_LEAST).truncate().child(text)
}

/// A word of the list's own at a row's right, which never gives way to the title or to a name.
fn word(text: String, ink: gpui::Hsla, cx: &App) -> Div {
    parts::aside(text, cx).flex_none().text_color(ink)
}

/// A name at a row's right, which its user chose the length of, so it is cut where it has less room than it asks.
fn name(text: String, ink: gpui::Hsla, cx: &App) -> Div {
    parts::aside(text, cx).min_w_0().truncate().text_color(ink)
}

/// One of the things a thread's row says, in a cell as high as the row, so that those that wrap under the row are
/// out of sight whole.
fn cell(said: impl IntoElement) -> Div {
    div().h(ROW).min_w_0().flex().items_center().child(said)
}

/// A figure at a row's right, its digits as wide as each other.
fn figure(count: impl ToString, ink: gpui::Hsla, cx: &App) -> Div {
    word(count.to_string(), ink, cx).font_features(look::tabular())
}

/// How many of something a thread has running: its icon, small, and the figure.
fn running(drawn: Icon, count: u32, ink: gpui::Hsla, cx: &App) -> Div {
    let drawn = parts::small_icon(drawn, ink);
    div().flex_none().flex().items_center().gap(UNIT * 0.75).child(drawn).child(figure(count, ink, cx))
}

impl Threads {
    /// The head: the title, how many rows ask that the page does not show, and its buttons. Under them, where a
    /// machine is down, each that is and how, on as many lines as they take: a machine is named as long as its user
    /// named it.
    pub(super) fn head(&self, read: &Listed, cx: &mut Context<Self>) -> impl IntoElement {
        let title = if self.archive { "Archived threads" } else { "Projects" };
        let roster = read.snapshot().roster();
        let down = Daemons::global(cx).down_words(cx).into_iter().map(|(machine, word, tone)| {
            let said = roster.paired_name(machine).map_or_else(|| word.to_owned(), |name| format!("{name} {word}"));
            parts::tag(tone, cx).flex_shrink(1.).min_w_0().child(div().min_w_0().truncate().child(said))
        });
        let down: Vec<Div> = down.collect();
        let asking = listing::asking_besides(read.list(), read.family(), None);
        let asking = (asking > 0).then(|| parts::tag(Tone::Warning, cx).child(format!("{asking} asking")));
        let buttons = [(Icon::Search, Command::Palette), (Icon::New, Command::NewThread)]
            .map(|(drawn, command)| self.button(drawn, command, cx));
        let line = div()
            .h(ROW + UNIT * 2.)
            .pl(UNIT * 2.)
            .pr(UNIT / 2.)
            .flex()
            .items_center()
            .gap(UNIT * 2.)
            .child(look::heading(title).flex_none())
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
        let key = keys::bindings(cx).key_of(command, |other| other == command);
        parts::icon_button(entry.hint, drawn, entry.hint, key, cx)
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Run(command))))
    }

    /// The status line, where it says something, while the list has the keys, as the terminal interface shows it.
    pub(super) fn foot(&self, keyed: bool, cx: &App) -> Option<impl IntoElement> {
        // While it asks, the question says it.
        let said = self.said.as_ref().filter(|_| keyed && !self.questioning())?;
        Some(div().flex_none().px(UNIT * 2.).py(UNIT * 2.).child(self.said_line(&said.text, said.refusing, cx)))
    }

    /// What the list says of what it did, or would not do: small, and a refusal in the color of one.
    pub(super) fn said_line(&self, text: &str, refusing: bool, cx: &App) -> Div {
        let look = Look::global(cx);
        let ink = if refusing { look.colors.error } else { look.colors.muted };
        div().text_size(SMALL).line_height(SMALL_LINE).text_color(ink).child(text.to_owned())
    }

    pub(super) fn rows(
        &mut self,
        read: Rc<Listed>,
        keyed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self.ordered(&read, self.listing(&read, cx), cx);
        let empty: Option<&[&str]> = match () {
            () if self.archive && rows.is_empty() => Some(&NO_ARCHIVED),
            () if read.list().projects.is_empty() && !self.archive => {
                Some(listing::empty_projects(read.snapshot().machines_listed().as_ref()))
            }
            () if rows.is_empty() => Some(&[NO_THREADS]),
            () => None,
        };
        if let Some(empty) = empty {
            if self.rows_shape.count != 0 {
                self.rows_list.reset(0);
                self.rows_shape = RowsShape::default();
            }
            // What an empty list says: a line in a row's own ink, and under it what follows from it, as a note.
            let rest = Look::global(cx).tones.rest;
            let lines = empty.iter().enumerate().map(|(at, said)| match at {
                0 => div().h(ROW).flex().items_center().text_color(rest).child(*said),
                _ => parts::aside(*said, cx),
            });
            return div().px(UNIT * 2.).children(lines).into_any_element();
        }
        let roster = read.snapshot().roster();
        let mut entries = Vec::with_capacity(rows.len());
        let mut apart = Vec::new();
        let mut settled = None;
        for (at, row) in rows.into_iter().enumerate() {
            match row {
                Row::Draft(id) => entries.push(RowEntry::Draft(id)),
                Row::Project(group) => {
                    if at > 0 {
                        apart.push(at);
                    }
                    let removing = group.members().any(|(at, _)| read.snapshot().removing(at));
                    let on = group.placed(&roster);
                    entries.push(RowEntry::Project {
                        key: group.key,
                        title: one_line(group.title()),
                        on: one_line(&on),
                        removing,
                    });
                }
                Row::Settled { count, open } => {
                    settled = Some(at);
                    entries.push(RowEntry::Settled { count, open });
                }
                Row::Thread { machine, thread, project } => entries.push(RowEntry::Thread {
                    at: ThreadAt::new(machine, thread.id),
                    project: project.map(str::to_owned),
                }),
            }
        }
        let apart_count = apart.len() + usize::from(settled.is_some());
        let natural_height = ROW * entries.len() as f32 + APART * apart_count as f32;
        let measured = self.rows_list.viewport_bounds().size.height;
        let viewport = if measured > px(0.) { measured } else { self.rows_height };
        let settled_spacer = if settled.is_some() && viewport > natural_height {
            px(f32::from(viewport - natural_height).floor().max(0.))
        } else {
            px(0.)
        };
        let next_shape = RowsShape { count: entries.len(), apart, settled, settled_spacer };
        let mut list_reset = false;
        if next_shape != self.rows_shape {
            let only_spacer_changed = next_shape.count == self.rows_shape.count
                && next_shape.apart == self.rows_shape.apart
                && next_shape.settled == self.rows_shape.settled;
            if only_spacer_changed && let Some(settled_ix) = next_shape.settled {
                self.rows_list.remeasure_items(settled_ix..settled_ix + 1);
            } else {
                let top = self.rows_list.logical_scroll_top();
                self.rows_list.reset_with_uniform_height(next_shape.count, ROW);
                if next_shape.count > 0 {
                    self.rows_list.scroll_to(ListOffset { item_ix: top.item_ix.min(next_shape.count - 1), ..top });
                }
                list_reset = true;
            }
            self.rows_shape = next_shape;
        }
        if self.follow {
            let target = self.cursor.and_then(|cursor| entries.iter().position(|entry| entry.spot() == cursor));
            match target {
                None => self.follow = false,
                Some(_) if list_reset || self.rows_list.viewport_bounds().size.height <= px(0.) => {
                    cx.on_next_frame(window, |_, _, cx| cx.notify());
                }
                Some(at) => {
                    self.follow = false;
                    if at > self.rows_list.logical_scroll_top().item_ix && self.rows_list.bounds_for_item(at).is_none()
                    {
                        self.rows_list.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.) });
                    } else {
                        self.rows_list.scroll_to_reveal_item(at);
                    }
                }
            }
        }
        let narrow = self.wide < WORDS_FROM;
        let page = Showing::global(cx).page();
        let open = listing::row_shown(read.list(), read.family(), page.thread())
            .map(Spot::Thread)
            .or_else(|| self.drafted(&read, cx).map(|_| Spot::Draft(current_draft(&read))));
        let chosen = self.cursor.filter(|_| keyed && !self.adding());
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
        let rendered = Rc::new(RenderedRows { read, entries, open, chosen, narrow, now, settled_spacer });
        let row =
            cx.processor(move |threads: &mut Threads, at: usize, _window, cx| threads.draw_row(&rendered, at, cx));
        div()
            .flex_1()
            .min_h_0()
            .size_full()
            .child(list(self.rows_list.clone(), move |at, window, cx| row(at, window, cx)).size_full())
            .into_any_element()
    }

    fn draw_row(&self, rendered: &RenderedRows, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = rendered.entries.get(at) else { return div().into_any_element() };
        let spot = entry.spot();
        // The row the keys are on is told from the page's, which it may also be.
        let lit = match () {
            () if Some(spot) == rendered.chosen => Lit::Marked,
            () if Some(spot) == rendered.open => Lit::Chosen,
            () => Lit::No,
        };
        let said =
            self.row(&rendered.read, entry, at, lit, Some(spot) == rendered.open, rendered.narrow, rendered.now, cx);
        let line = parts::row(lit, cx)
            .id(("row", at))
            .flex_none()
            .relative()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |threads, _, window, cx| {
                    threads.asking = None;
                    window.focus(&threads.focus, cx);
                    threads.cursor = Some(spot);
                    threads.said = None;
                    threads.enter(window, cx);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |threads, _, window, cx| threads.right_clicked(spot, window, cx)),
            )
            .child(said)
            .children(self.menu(spot, cx));
        match entry {
            // The shelf and the rows after it sit at the foot of the column where there is room.
            RowEntry::Settled { .. } => {
                div().w_full().pt(APART + rendered.settled_spacer).child(line).into_any_element()
            }
            RowEntry::Project { .. } if at > 0 => div().w_full().pt(APART).child(line).into_any_element(),
            _ => line.into_any_element(),
        }
    }

    /// What a row says, laid in the row's line: it is the `nth` of the rows, and `lit` says how it stands among them.
    #[expect(clippy::too_many_arguments, reason = "what a row says follows from each of these, and from nothing else")]
    fn row(
        &self,
        read: &Listed,
        row: &RowEntry,
        nth: usize,
        lit: Lit,
        is_open: bool,
        narrow: bool,
        now: u64,
        cx: &App,
    ) -> Div {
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
            RowEntry::Draft(id) => {
                let aside = read.snapshot().new_thread().aside;
                let typed = match aside.get(*id) {
                    Some(parked) => one_line(&parked.input.text),
                    None => one_line(&read.snapshot().draft(DraftOf::New).text),
                };
                let named = if typed.is_empty() { "New thread".to_owned() } else { typed };
                line.child(parts::icon(Icon::Draft, quiet))
                    .child(title(named).when(is_open, |named| named.font_weight(EMPHASIS)))
                    .when(!narrow, |line| line.child(parts::tag(Tone::Muted, cx).child("draft")))
            }
            RowEntry::Project { title: project_title, on, removing, .. } => line
                .child(parts::icon(Icon::Folder, quiet))
                .child(label(project_title.clone()))
                .when(!on.is_empty(), |line| line.child(name(on.clone(), quiet, cx)))
                .when(*removing, |line| line.child(parts::tag(Tone::Muted, cx).child("removing"))),
            RowEntry::Settled { count, open } => {
                let fold = if *open { Icon::Unfolded } else { Icon::Folded };
                line.child(parts::icon(fold, quiet)).child(label("Settled".to_owned())).child(figure(count, quiet, cx))
            }
            RowEntry::Thread { at, project } => {
                let Some(thread) = read.list().threads.get(at) else { return line };
                let at = *at;
                let activity = read.family().activity(read.list(), at);
                let stands = ThreadStanding::listed(
                    thread,
                    &activity,
                    read.list().activity_current(at.machine),
                    self.deleting.contains(&at),
                );
                // The one mark a row has is how it stands. What only still runs beside the thread is told at the right
                // too, its commands and the agents it waits on, so a reply not yet read comes before it, and a
                // terminal left open, which is no news of the thread, leaves the mark's place empty.
                let beside = matches!(
                    stands,
                    ThreadStanding::Running
                        | ThreadStanding::TerminalOpen
                        | ThreadStanding::In(ThreadState::Working | ThreadState::Waiting)
                );
                let mark = match stands {
                    _ if beside && thread.unseen => ThreadStanding::Done,
                    ThreadStanding::TerminalOpen => ThreadStanding::In(ThreadState::Idle),
                    stands => stands,
                };
                let terminal = (stands == ThreadStanding::TerminalOpen).then(|| {
                    let open = div().id(("terminal", nth)).flex_none().child(parts::small_icon(Icon::Terminal, quiet));
                    open.tooltip(parts::tip(TERMINAL_OPEN, None::<String>))
                });
                // How it stands in a word too, where there is room for words, and always of a thread that asks.
                let asks = stands == ThreadStanding::In(ThreadState::Asking);
                let tells = stands != ThreadStanding::In(ThreadState::Idle);
                let stood = (asks || (!narrow && tells)).then(|| parts::tag(stands.tone(), cx).child(stands.word()));
                let counts = [(Icon::Agents, activity.tasks), (Icon::Command, activity.commands)];
                let counts: Vec<Div> = counts
                    .into_iter()
                    .filter(|(_, count)| *count > 0)
                    .map(|(drawn, count)| running(drawn, count, quiet, cx))
                    .collect();
                // With the words the icons stand in for.
                let counts = (!counts.is_empty()).then(|| {
                    let words = running_badge(activity.tasks, activity.commands, false);
                    let run = div().id(("running", nth)).flex_none().flex().items_center().gap(UNIT * 1.5);
                    run.children(counts).tooltip(parts::tip(words, None::<String>))
                });
                let kept = listing::kept(&thread.place, now);
                let pulls = thread.pull_request.map(pull_requests_word);
                let branch = one_line(&branch_named(thread.head.as_ref(), thread.worktree));
                let named = one_line(&thread.title);
                let named = match named.is_empty() {
                    true => title("new thread".to_owned()).text_color(quiet),
                    false => title(named),
                };
                // A reply not yet read is drawn in the full ink, as the page's own row is.
                let named = named.when(thread.unseen && lit == Lit::No, |named| named.text_color(colors.foreground));
                let named = cell(named.when(is_open, |named| named.font_weight(EMPHASIS))).flex_1().min_w(TITLE_LEAST);
                let project = project.as_deref().map(|project| name(one_line(project), quiet, cx).max_w(NAME_MOST));
                let kept = (!kept.is_empty()).then(|| word(kept, quiet, cx));
                let pulls = pulls.map(|(said, tone)| word(said, look::tone(tone, cx), cx));
                let branch = (!narrow && !branch.is_empty()).then(|| name(branch, quiet, cx).max_w(NAME_MOST));
                let agent = (!narrow).then(|| word(one_line(provider_name(&thread.agent)), quiet, cx));
                let quietly = [
                    project.map(cell),
                    terminal.map(cell),
                    counts.map(cell),
                    kept.map(cell),
                    pulls.map(cell),
                    branch.map(cell),
                    agent.map(cell),
                ];
                // The title and what is said quietly after it are one line that wraps: what does not fit beside the
                // title at its least goes under the row, from the last, and the title has the room that leaves.
                let said = div().flex_1().min_w_0().h(ROW).overflow_hidden().flex().flex_wrap().gap_x(UNIT * 2.);
                let said = said.child(named).children(quietly.into_iter().flatten());
                line.child(parts::mark(mark, cx)).child(said).children(stood)
            }
        }
    }
}
