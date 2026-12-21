//! The page's bar, in the client library's words and order ([`lithium_client::page_bar`]): the thread's title, its
//! project, its branch and its agent at the left, and how it stands at the right. Where the bar is too narrow, parts
//! drop as the terminal interface drops them, measured here in the window's pixels.

use crate::daemons::Daemons;
use crate::listing::Listed;
use crate::look::{self, LINE, Look, TEXT, UNIT};
use crate::shown::Showing;
use gpui::{App, Div, FontWeight, ParentElement, Pixels, SharedString, Styled, TextRun, Window, div, font};
use lithium_client::daemons::Page;
use lithium_client::machine::{ProjectAt, ThreadAt};
use lithium_client::page_bar::{self, Measure, Parts, Status};
use lithium_client::search::Listing;
use lithium_client::standing::ThreadStanding;
use lithium_client::thread_list::branch_named;

/// What the app says before its client has started, while it first tries to reach the daemon.
const LINKING: &str = "linking";

/// What the bar says, before it is fitted.
#[derive(Default)]
struct Said {
    title: String,
    project: String,
    branch: String,
    agent: String,
    state: String,
    commands: u32,
    standing: Option<ThreadStanding>,
    catching_up: bool,
}

/// Of the page's thread, or its new thread, as the terminal interface's bar says them.
fn said(cx: &App) -> Said {
    let listed = Listed::of(cx);
    let (snapshot, list) = (listed.snapshot(), listed.list());
    let machine = Showing::global(cx).machine();
    let offer = snapshot.offer(machine);
    let named = |agent: &str| offer.as_ref().map_or_else(|| agent.to_owned(), |offer| offer.name_of(agent));
    match Showing::global(cx).page() {
        Page::Thread(at) => {
            // Not yet held, as while the app catches up: the list still names it.
            let Some(of) = snapshot.thread(at) else {
                let title = list.threads.get(&at).map(|thread| thread.title.clone()).unwrap_or_default();
                return Said { title, catching_up: true, ..Said::default() };
            };
            let thread = of.thread();
            let parent = thread.delegated_from.as_ref().map(|from| ThreadAt::new(at.machine, from.thread));
            let parent = parent.and_then(|parent| list.threads.get(&parent)).map(|parent| parent.title.as_str());
            let rewinding = of.rewinding();
            let child = listed.family().children_activity(list, at).source.and_then(|(child, kind)| {
                Some((child.machine, page_bar::child_said(kind, list.threads.get(&child)?)?))
            });
            let state = match rewinding {
                true => page_bar::REWINDING.to_owned(),
                false => page_bar::activity(&thread, child.as_ref(), machine, |machine| listed.name(machine)),
            };
            Said {
                title: look::one_line(&page_bar::titled(&thread.title(), parent)),
                project: listed.project_title(ProjectAt::new(at.machine, thread.project)).unwrap_or_default(),
                branch: page_bar::branch(branch_named(thread.head.as_ref(), thread.worktree), &thread.issues),
                agent: named(&thread.agent),
                state: look::one_line(&state),
                commands: thread.commands_running(),
                standing: (!rewinding).then(|| ThreadStanding::of(&thread)),
                catching_up: !of.follows(),
            }
        }
        Page::New(_) => {
            let new = snapshot.new_thread();
            let project = list.project_in(machine, &new.choices.folder).map(|project| project.id);
            Said {
                project: project.and_then(|id| listed.project_title(ProjectAt::new(machine, id))).unwrap_or_default(),
                agent: new.agent.as_deref().map(named).unwrap_or_default(),
                state: page_bar::new_thread_state(new.starting).to_owned(),
                ..Said::default()
            }
        }
    }
}

/// The window measures the bar's text in whole pixels, all of it at the title's weight, which nothing on the bar is
/// drawn heavier than, so what is fitted is never wider than its room.
struct Shaped<'a> {
    window: &'a Window,
    cx: &'a App,
}

impl Measure for Shaped<'_> {
    fn width(&self, text: &str) -> usize {
        let mut face = font(Look::global(self.cx).sans.clone());
        face.weight = FontWeight::SEMIBOLD;
        let run = TextRun {
            len: text.len(),
            font: face,
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = self.window.text_system().shape_line(SharedString::from(text.to_owned()), TEXT, &[run], None);
        f32::from(line.width).ceil() as usize
    }

    fn cut(&self, text: &str, room: usize) -> String {
        if self.width(text) <= room {
            return text.to_owned();
        }
        let Some(beside) = room.checked_sub(self.width("…")) else { return String::new() };
        let ends: Vec<usize> = text.char_indices().map(|(at, _)| at).skip(1).collect();
        // A start only grows wider as it grows longer, so the longest that fits is found by halving.
        let fits = ends.partition_point(|&end| self.width(&text[..end]) <= beside);
        match fits {
            0 => "…".to_owned(),
            fits => format!("{}…", text[..ends[fits - 1]].trim_end()),
        }
    }

    fn chars(&self, count: usize) -> usize {
        count * self.width("n")
    }
}

/// The bar, `wide` across: the title in the foreground's color and at the heading's weight, the rest muted, and how
/// the thread stands in its tone.
pub fn bar(wide: Pixels, window: &Window, cx: &App) -> Div {
    let daemons = Daemons::global(cx);
    let machine = Showing::global(cx).machine();
    let Said { title, project, branch, agent, state, commands, standing, catching_up } = said(cx);
    let down = daemons.down_word(machine, cx).map(|(word, _)| word);
    let down = down.or_else(|| daemons.client().is_none().then_some(LINKING));
    let snapshot = daemons.snapshot();
    let name = snapshot.several_machines().then(|| look::one_line(&snapshot.roster().name(machine)));
    let status = Status { down, catching_up, state: &state, commands, machine: name.as_deref() };
    let measure = Shaped { window, cx };
    let room = f32::from(wide) as usize;
    let tone = look::tone(status.tone(standing), cx);
    let status = status.fitted(room, &measure);
    let gap = UNIT * 4.;
    let room = room.saturating_sub(measure.width(&status) + f32::from(gap).ceil() as usize);
    let title = if title.is_empty() { page_bar::NEW_THREAD } else { &title };
    let parts = Parts { title, project: &look::one_line(&project), branch: &look::one_line(&branch), agent: &agent };
    let (title, rest) = parts.fit(room, &measure);
    let muted = Look::global(cx).colors.muted;
    let left = div()
        .flex()
        .overflow_hidden()
        .whitespace_nowrap()
        .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(div().flex_none().text_color(muted).child(rest));
    let right = div().flex_none().whitespace_nowrap().text_color(tone).child(status);
    div().w_full().flex().justify_between().gap(gap).line_height(LINE).child(left).child(right)
}
