//! How the list draws: its bar, its rows as [`lithium_client::listing::ordered`] gives them with what each says, and
//! the status line at its foot. A click on a row chooses it and does what enter does.

use super::{Threads, WORDS_FROM, current_draft};
use crate::daemons::Daemons;
use crate::listing::Listed;
use crate::look::{self, LINE, Look, MARGIN, UNIT, one_line};
use crate::shown::Showing;
use gpui::{
    AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement, Styled, div,
    prelude::*, px,
};
use lithium_client::listing::{self, NO_ARCHIVED, NO_THREADS, Row, Spot};
use lithium_client::machine::ThreadAt;
use lithium_client::models::provider_name;
use lithium_client::standing::{SPIN_EVERY, ThreadStanding, pull_requests_word, running_badge};
use lithium_client::thread_list::branch_named;
use lithium_client::unsent::DraftOf;
use std::time::{SystemTime, UNIX_EPOCH};

/// The line down the left of the page's row, as wide as the terminal's.
const BAR: f32 = 3.;

/// The width of a row's state, a word or a mark.
const STATE_WORD: f32 = 68.;
const STATE_MARK: f32 = 20.;

impl Threads {
    /// The title, and how many rows are asking that the page does not show.
    pub(super) fn bar(&self, keyed: bool, cx: &App) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let read = Listed::of(cx);
        let asking = listing::asking_besides(read.list(), read.family(), None);
        let title = if self.archive { "Archived threads" } else { "Projects" };
        let roster = read.snapshot().roster();
        let down = Daemons::global(cx).down_words(cx).into_iter().map(|(machine, word, tone)| {
            let said = roster.paired_name(machine).map_or_else(|| word.to_owned(), |name| format!("{name} {word}"));
            (said, look::tone(tone, cx))
        });
        let asking = (asking > 0).then(|| (format!("{asking} asking"), colors.warning));
        let status = down.chain(asking).enumerate().flat_map(|(at, (said, color))| {
            let between = (at > 0).then(|| div().text_color(colors.muted).child(" · "));
            between.into_iter().chain([div().text_color(color).child(said)])
        });
        div()
            .px(MARGIN)
            .flex()
            .justify_between()
            .child(look::heading(title).text_color(if keyed { colors.accent } else { colors.foreground }))
            .child(div().flex().children(status))
    }

    /// The status line, where it says something, while the list has the keys, as the terminal interface shows it.
    pub(super) fn foot(&self, keyed: bool, cx: &App) -> Option<impl IntoElement> {
        // While it asks, the question says it.
        let said = self.said.as_ref().filter(|_| keyed && !self.questioning())?;
        let colors = Look::global(cx).colors;
        Some(
            div()
                .px(MARGIN)
                .line_height(LINE)
                .text_color(if said.refusing { colors.error } else { colors.muted })
                .child(said.text.clone()),
        )
    }

    pub(super) fn rows(&mut self, keyed: bool, cx: &mut Context<Self>) -> AnyElement {
        let read = Listed::of(cx);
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
            let colors = Look::global(cx).colors;
            let lines = empty.iter().zip([colors.foreground, colors.muted]);
            let lines = lines.map(|(said, color)| div().text_color(color).line_height(LINE).child(*said));
            return div().px(MARGIN).children(lines).into_any_element();
        }
        let narrow = self.wide < WORDS_FROM;
        let page = Showing::global(cx).page();
        let open = listing::row_shown(read.list(), read.family(), page.thread())
            .map(Spot::Thread)
            .or_else(|| self.drafted(&read, cx).map(|_| Spot::Draft(current_draft(&read))));
        let chosen = self.cursor.filter(|_| keyed);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
        let mut turning = false;
        let mut drawn: Vec<AnyElement> = Vec::with_capacity(rows.len() * 2);
        let mut spots = Vec::with_capacity(rows.len());
        for (at, row) in rows.iter().enumerate() {
            let spot = row.spot();
            if matches!(row, Row::Settled { .. }) {
                // The shelf and the rows after it sit at the foot of the column where there is room.
                drawn.push(div().flex_grow(1.).min_h(UNIT * 2.).into_any_element());
            } else if matches!(row, Row::Project(_)) && at > 0 {
                drawn.push(div().h(UNIT * 2.).flex_none().into_any_element());
            }
            let (said, turns) = self.row(&read, row, Some(spot) == open, narrow, now, cx);
            turning |= turns;
            let colors = Look::global(cx).colors;
            let is_open = Some(spot) == open;
            let line = div()
                .id(("row", at))
                .flex()
                .flex_none()
                .items_center()
                .h(LINE + UNIT)
                .pl(MARGIN - px(BAR))
                .pr(MARGIN)
                .border_l(px(BAR))
                .border_color(if is_open { colors.accent } else { colors.surface.opacity(0.) })
                .when(is_open, |line| line.bg(colors.raised))
                .when(Some(spot) == chosen, |line| line.bg(colors.highlight))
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
            drawn.push(line.into_any_element());
            spots.push(spot);
        }
        self.spin(turning && narrow, cx);
        div()
            .id("rows")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(drawn)
            .into_any_element()
    }

    /// What a row says, and whether its mark turns.
    fn row(&self, read: &Listed, row: &Row, is_open: bool, narrow: bool, now: u64, cx: &App) -> (AnyElement, bool) {
        let look = Look::global(cx);
        let colors = look.colors;
        let muted = |text: String| div().flex_none().pl(UNIT * 2.).text_color(colors.muted).child(text);
        let state = |text: &'static str, color| {
            let wide = if narrow { STATE_MARK } else { STATE_WORD };
            div().w(px(wide)).flex_none().text_color(color).child(text)
        };
        let title = |text: String| {
            div().flex_1().min_w(px(48.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(text)
        };
        match row {
            Row::Draft(id) => {
                let aside = read.snapshot().new_thread().aside;
                let typed = match aside.get(*id) {
                    Some(parked) => one_line(&parked.input.text),
                    None => one_line(&read.snapshot().draft(DraftOf::New).text),
                };
                let named = if typed.is_empty() { "New thread".to_owned() } else { typed };
                let line = div()
                    .flex()
                    .w_full()
                    .child(state(if narrow { "✎" } else { "draft" }, colors.muted))
                    .child(title(named));
                (line.into_any_element(), false)
            }
            Row::Project(group) => {
                let removing = group.members().any(|(at, _)| read.snapshot().removing(at));
                let roster = read.snapshot().roster();
                let on = group.placed(&roster);
                let line = div()
                    .flex()
                    .w_full()
                    .child(title(one_line(group.title())).font_weight(FontWeight::SEMIBOLD))
                    .when(!on.is_empty(), |line| line.child(muted(on)))
                    .when(removing, |line| line.child(muted("removing".to_owned())));
                (line.into_any_element(), false)
            }
            Row::Settled { count, open } => {
                let shelf = format!("{} Settled {count}", if *open { "▾" } else { "▸" });
                (div().text_color(colors.muted).child(shelf).into_any_element(), false)
            }
            Row::Thread { machine, thread, project } => {
                let at = ThreadAt::new(*machine, thread.id);
                let activity = read.family().activity(read.list(), at);
                // Reading a reply reveals whatever still runs. The dot itself never joins the spinner.
                let stands = match narrow && thread.unseen {
                    true => ThreadStanding::Done,
                    false => ThreadStanding::listed(
                        thread,
                        &activity,
                        read.list().activity_current(at.machine),
                        self.deleting.contains(&at),
                    ),
                };
                let (word, tone) = (stands.word(), stands.tone());
                let shown = if narrow { stands.mark(self.turn) } else { word };
                let running = running_badge(activity.tasks, activity.commands, narrow);
                let kept = listing::kept(&thread.place, now);
                let pulls = thread.pull_request.map(pull_requests_word);
                let branch = one_line(&branch_named(thread.head.as_ref(), thread.worktree));
                let named = one_line(&thread.title);
                let named = match named.is_empty() {
                    true => title("new thread".to_owned()).text_color(colors.muted),
                    false => title(named),
                };
                let line = div()
                    .flex()
                    .w_full()
                    .overflow_hidden()
                    .child(state(shown, look::tone(tone, cx)))
                    .child(named.when(is_open, |named| named.font_weight(FontWeight::SEMIBOLD)))
                    .when_some(*project, |line, project| line.child(muted(one_line(project))))
                    .when(!running.is_empty(), |line| line.child(muted(running)))
                    .when(!kept.is_empty(), |line| line.child(muted(kept)))
                    .when_some(pulls, |line, (word, tone)| line.child(muted(word).text_color(look::tone(tone, cx))))
                    .when(!narrow && !branch.is_empty(), |line| line.child(muted(branch)))
                    .when(!narrow, |line| line.child(muted(one_line(provider_name(&thread.agent)))));
                (line.into_any_element(), narrow && stands.turns())
            }
        }
    }

    /// Turns the marks that turn, in step, for as long as one shows.
    fn spin(&mut self, turning: bool, cx: &mut Context<Self>) {
        if turning == self.spinning {
            return;
        }
        self.spinning = turning;
        if !turning {
            self.spinner = None;
            return;
        }
        self.spinner = Some(cx.spawn(async move |threads, cx| {
            loop {
                cx.background_executor().timer(SPIN_EVERY).await;
                let turned = threads.update(cx, |threads, cx| {
                    threads.turn = threads.turn.wrapping_add(1);
                    cx.notify();
                });
                if turned.is_err() {
                    break;
                }
            }
        }));
    }
}
