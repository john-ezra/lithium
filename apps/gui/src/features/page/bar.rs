//! The page's bar, which is the head of its pane, in the client library's words and order
//! ([`lithium_client::page_bar`]): the thread's title, then its project, its branch and its agent as quiet crumbs, and
//! at the right how it stands, in a pill with its mark. Where the head is too narrow, parts drop as the terminal
//! interface drops them, measured here in the window's pixels.

use crate::daemons::Daemons;
use crate::listing::Listed;
use crate::look::{self, Look, SMALL, TITLE_WEIGHT, UNIT};
use crate::measure::Shaped;
use crate::parts::{self, Icon};
use gpui::{App, Div, ParentElement, Pixels, Styled, Window, div, px};
use lithium_client::daemons::Page;
use lithium_client::machine::ProjectAt;
use lithium_client::measure::Measure;
use lithium_client::page_bar::{self, Parts, Status};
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
    activity: page_bar::Activity,
    /// How the thread stands, where the page has one held.
    stands: Option<ThreadStanding>,
    commands: u32,
    catching_up: bool,
}

/// Of the page's thread, or its new thread, as the terminal interface's bar says them.
fn said(page: Page, cx: &App) -> Said {
    let listed = Listed::of(cx);
    let (snapshot, list) = (listed.snapshot(), listed.list());
    let machine = page.machine();
    let offer = snapshot.offer(machine);
    let named = |agent: &str| offer.as_ref().map_or_else(|| agent.to_owned(), |offer| offer.name_of(agent));
    match page {
        Page::Thread(at) => {
            let head = snapshot.page_head(at);
            let said = Said {
                title: head.title,
                project: head.project,
                activity: head.activity,
                stands: head.stands,
                catching_up: head.catching_up,
                ..Said::default()
            };
            let Some(of) = snapshot.thread(at) else { return said };
            let thread = of.thread();
            Said {
                branch: page_bar::branch(branch_named(thread.head.as_ref(), thread.worktree), &thread.issues),
                agent: named(&thread.agent),
                commands: thread.commands_running(),
                ..said
            }
        }
        Page::New(_) => {
            let new = snapshot.new_thread();
            let project = list.project_in(machine, &new.choices.folder).map(|project| project.id);
            Said {
                project: project.and_then(|id| listed.project_title(ProjectAt::new(machine, id))).unwrap_or_default(),
                agent: new.agent.as_deref().map(named).unwrap_or_default(),
                activity: page_bar::new_thread(new.starting),
                ..Said::default()
            }
        }
    }
}

/// What the head keeps beside its words, which the words fitted give way to: the room at its sides and between its
/// title and its state, the pill about the state's words with its mark, and the crumbs' icon and the room about
/// their dots.
const BESIDE: Pixels = px(112.);

/// The crumbs after a title: the parts that show, a dot between two, the branch behind its icon.
fn crumbs(project: String, branch: String, agent: String, cx: &App) -> Div {
    let look = Look::global(cx);
    let note = look.tones.note;
    let branch = (!branch.is_empty())
        .then(|| div().flex().items_center().gap(UNIT).child(parts::small_icon(Icon::Branch, note)).child(branch));
    let shown =
        [(!project.is_empty()).then(|| div().child(project)), branch, (!agent.is_empty()).then(|| div().child(agent))];
    let mut crumbs =
        div().flex_none().flex().items_center().gap(UNIT * 1.75).text_size(SMALL).text_color(look.colors.muted);
    for (at, crumb) in shown.into_iter().flatten().enumerate() {
        if at > 0 {
            crumbs = crumbs.child(div().text_color(note).child("·"));
        }
        crumbs = crumbs.child(crumb);
    }
    crumbs
}

/// The head of `page`, the window's or a side chat's, `wide` across: a side chat's icon, the title at the weight of
/// one, the crumbs quiet after it, and how the thread stands in its tone, in a pill with its mark.
pub fn bar(page: Page, side_chat: bool, wide: Pixels, window: &Window, cx: &App) -> Div {
    let daemons = Daemons::global(cx);
    let machine = page.machine();
    let Said { title, project, branch, agent, activity, stands, commands, catching_up } = said(page, cx);
    let down = daemons.down_word(machine, cx).map(|(word, _)| word);
    let down = down.or_else(|| daemons.client().is_none().then_some(LINKING));
    let snapshot = daemons.snapshot();
    let name = snapshot.several_machines().then(|| look::one_line(&snapshot.roster().name(machine)));
    let status = Status { down, catching_up, activity: &activity, commands, machine: name.as_deref() };
    let stands = page_bar::marked(&activity, stands, down.is_none() && !catching_up);
    // All of it at the title's size and weight, which nothing on the head is drawn larger or heavier than, so what is
    // fitted is never wider than its room.
    let measure = Shaped::new(TITLE_WEIGHT, window, cx);
    let icon = if side_chat { look::ICON + UNIT * 2.5 } else { px(0.) };
    let room = f32::from((wide - BESIDE - icon).max(px(0.))) as usize;
    let tone = look::tone(status.tone(), cx);
    let status = status.fitted(room, &measure, look::one_line);
    let room = room.saturating_sub(measure.width(&status));
    let title = if title.is_empty() { page_bar::NEW_THREAD } else { &title };
    let whole = Parts { title, project: &look::one_line(&project), branch: &look::one_line(&branch), agent: &agent };
    let fitted = whole.fit(room, &measure);
    let colors = Look::global(cx).colors;
    let named = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(UNIT * 2.5)
        .child(div().flex_none().font_weight(TITLE_WEIGHT).child(fitted.title))
        .child(crumbs(fitted.project, fitted.branch, fitted.agent, cx));
    let state = parts::pill(cx)
        .children(stands.map(|stands| parts::small_mark(stands, cx)))
        .child(div().text_color(tone).child(status));
    parts::head(cx).children(side_chat.then(|| parts::icon(Icon::Chat, colors.muted))).child(named).child(state)
}
