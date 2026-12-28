//! The fixed line under the conversation, which says what the agent is doing, as the library's activity rule says it:
//! thinking while a turn runs and nothing of it shows yet, compacting context, or what the thread waits on between
//! turns, led by the mark of how the thread stands and followed, a step quieter, by how long the turn has run. It keeps
//! its row when there is nothing to say, so that the message box never moves. Under Zen, which hides the work, the
//! opening of what the agent last thought or said shows above it. A side chat's pane has a line of its own, made by
//! [`Activity::of`].

use crate::conversation::{now_ms, tool_calls};
use crate::daemons::Daemons;
use crate::feature::{Ask, Feature, Heard, Place, View, Word};
use crate::look::{self, INSET, LINE, Look, MARGIN, ROW, UNIT};
use crate::parts::{self, Icon};
use crate::preferences;
use crate::shown::Showing;
use gpui::{App, Context, EventEmitter, IntoElement, ParentElement, Render, Styled, Task, Window, div};
use lithium_client::client::{Notice, Part};
use lithium_client::conversation::activity::{self, Activity as Now, Seen};
use lithium_client::conversation::steps;
use lithium_client::conversation::words::elapsed;
use lithium_client::machine::ThreadAt;
use std::time::Duration;

pub struct Activity {
    /// The side chat it is of, or else the page's thread.
    of: Option<ThreadAt>,
    now: Option<Now>,
    /// While the time counts, a tick as each second of it ends. The mark needs none: it is moved where it is drawn.
    ticking: Option<Task<()>>,
}

impl EventEmitter<Ask> for Activity {}

impl Activity {
    /// A side chat's, in its pane.
    pub fn of(at: ThreadAt, cx: &mut Context<Self>) -> Self {
        Self::following(Some(at), cx)
    }

    fn following(of: Option<ThreadAt>, cx: &mut Context<Self>) -> Self {
        let mut activity = Self { of, now: None, ticking: None };
        activity.follow(cx);
        activity
    }

    fn thread(&self, cx: &App) -> Option<ThreadAt> {
        self.of.or_else(|| Showing::global(cx).page().thread())
    }

    /// What the line says of its thread now.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let of = self.thread(cx).and_then(|at| Daemons::global(cx).snapshot().thread(at));
        let now = of.and_then(|of| {
            let thread = of.thread();
            let visibility = tool_calls(cx);
            let left_out = steps::left_out_by(&thread, visibility);
            let seen = Seen {
                reachable: of.follows(),
                submitting_compaction: of.submitting_compaction(),
                visibility,
                left_out: &left_out,
            };
            activity::now(&thread, &seen)
        });
        if now == self.now {
            return;
        }
        let counts = now.as_ref().is_some_and(|now| now.since.is_some());
        match (counts, self.ticking.is_some()) {
            (true, false) => {
                self.ticking = Some(cx.spawn(async move |activity, cx| {
                    while let Ok(wait) = activity.update(cx, |activity, _| activity.until_next_second()) {
                        cx.background_executor().timer(wait).await;
                        if activity.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                }));
            }
            (false, true) => self.ticking = None,
            _ => {}
        }
        self.now = now;
        cx.notify();
    }

    /// How long until the time the line says changes: to the end of the second the turn is in.
    fn until_next_second(&self) -> Duration {
        let since = self.now.as_ref().and_then(|now| now.since);
        let into = since.map_or(0, |since| now_ms().saturating_sub(since) % 1000);
        Duration::from_millis(1000 - into)
    }
}

impl View for Activity {
    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Thread(at)) if self.thread(cx) == Some(*at) => self.follow(cx),
            Heard::Notice(Notice::Changed(Part::Machines | Part::Group))
            | Heard::Word(Word::Preferences)
            | Heard::Shown
            | Heard::Link => self.follow(cx),
            _ => {}
        }
    }
}

impl Feature for Activity {
    const PLACE: Place = Place::Activity;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::following(None, cx)
    }
}

impl Render for Activity {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (muted, quiet) = (look.colors.muted, look.tones.note);
        let lane = div().w_full().max_w(preferences::lane(cx)).flex().flex_col().px(INSET).line_height(LINE);
        let preview = self.now.as_ref().and_then(|now| now.preview.clone());
        let preview = preview.map(|preview| {
            let opening = div().min_w_0().line_clamp(THOUGHT_ROWS).child(look::one_line(&preview));
            let thought = div().flex_none().h(LINE).flex().items_center().child(parts::icon(Icon::Thought, muted));
            div().flex().gap(UNIT * 2.).child(thought).child(opening)
        });
        let line = self.now.as_ref().map(|now| {
            let time = now.since.map(|since| elapsed(now_ms().saturating_sub(since)));
            let between =
                (now.said.is_some() && time.is_some()).then(|| div().flex_none().text_color(quiet).child("·"));
            let time = time.map(|time| div().flex_none().font_features(look::tabular()).text_color(quiet).child(time));
            div()
                .h_full()
                .flex()
                .items_center()
                .gap(UNIT * 2.)
                .child(parts::mark(now.stands, cx))
                .children(now.said.clone().map(|said| div().min_w_0().truncate().child(said)))
                .children(between)
                .children(time)
        });
        let line = div().h(ROW).children(line);
        let lane = lane.text_color(muted).children(preview).child(line);
        div().w_full().flex().justify_center().px(MARGIN * 2.).pb(UNIT).child(lane)
    }
}

/// As many rows of what the agent last said as Zen shows.
const THOUGHT_ROWS: usize = 2;
