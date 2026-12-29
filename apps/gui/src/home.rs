//! Home, which the page shows with no thread open: a new thread, which asks what to build above the message box, as
//! the terminal interface's page asks. Where nothing placed the new thread, as when the app opens, home places it in
//! the project the client library says, [`lithium_client::home`], once the daemons have said enough to know it, and
//! stops once it is in a project or the user has placed it. A project that goes with the new thread in it gives it back
//! to home.

use crate::daemons::Daemons;
use crate::feature::{Ask, Heard, View};
use crate::keys::{self, Command, guide};
use crate::look::{EMPHASIS, HEADLINE, HEADLINE_LINE, LANE, Look, MARGIN, SMALL_LINE, UNIT};
use crate::parts;
use crate::preferences;
use crate::shown::Showing;
use gpui::{
    App, Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Pixels, Render,
    StatefulInteractiveElement, Styled, Window, div,
};
use lithium_client::client::MachineState;
use lithium_client::client::{Notice, Part, Snapshot};
use lithium_client::daemons::{MachinesListed, Page};
use lithium_client::group::{self, Group, GroupKey};
use lithium_client::home::{Aside, BUILD_IN, Finding, Headline, NewPage, controller_setup};
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::search::capitalized;
use lithium_client::unsent::DraftOf;
use lithium_client::welcome::Setup;

/// Allow room for the headline, the project action and the first-use invitation.
pub fn prompt_height() -> Pixels {
    UNIT * 3. + HEADLINE_LINE + (PROMPT_GAP + SMALL_LINE) * 2. + BELOW_PROMPT
}

const PROMPT_GAP: Pixels = gpui::px(8.);
const BELOW_PROMPT: Pixels = gpui::px(24.);

pub struct Home {
    /// Whether the new thread is home's to place.
    homing: bool,
    /// Where home last placed it, by which a place the user chose is told from home's own.
    placed: Option<(Machine, String)>,
    /// The project the new thread is in, which tells whether a project gone took it.
    within: Option<ProjectAt>,
}

impl EventEmitter<Ask> for Home {}

impl Home {
    pub fn new() -> Self {
        Self { homing: true, placed: None, within: None }
    }

    /// Places the new thread the page shows where it is home's to, and notes whether the user has placed it.
    fn place(&mut self, cx: &mut Context<Self>) {
        let Page::New(machine) = Showing::global(cx).page() else { return };
        let daemons = Daemons::global(cx);
        if daemons.client().is_none() {
            return;
        }
        let snapshot = daemons.snapshot();
        let list = snapshot.list();
        let folder = snapshot.new_thread().choices.folder;
        let here = (machine, folder.clone());
        let project = list.project_in(machine, &folder).map(|project| ProjectAt::new(machine, project.id));
        let gone = self.within.is_some() && project.is_none() && list.listed.contains(&machine);
        if gone {
            self.homing = true;
        } else if !folder.is_empty() && self.placed.as_ref() != Some(&here) {
            self.homing = false;
        }
        self.within = project;
        // Whether a machine is one a new thread goes to is not known until its daemon has said its kind.
        if !self.homing || !snapshot.draft(DraftOf::New).is_empty() || snapshot.reachability().is_none() {
            return;
        }
        // An unfinished setup places its own draft, even when home would pick a different machine.
        if !gone && matches!(preferences::setup(cx), Some(Setup::Workspace(_) | Setup::Permissions(_))) {
            return;
        }
        let (groups, roster, avoided) = (groups(snapshot, &list), snapshot.roster(), snapshot.avoided());
        let scratch = |machine| snapshot.offer(machine).and_then(|offer| offer.scratch);
        let last = preferences::last_project(cx);
        let finding = Finding {
            groups: &groups,
            last: last.as_ref().and_then(|last| last.at(&roster)),
            avoided: &avoided,
            unlisted: unlisted(snapshot),
            alone: snapshot.new_thread().starts_alone.and_then(|machine| Some((machine, scratch(machine)?))),
            placed: !gone && !folder.is_empty() && !avoided.contains(&machine),
        };
        // A new thread whose project went goes home, or else to no folder at all.
        let found = finding.found().or_else(|| gone.then(|| (Machine::HERE, String::new())));
        // Asked once: the library moves the new thread on its own thread, so the snapshot may not show it moved yet.
        let Some(found) = found.filter(|found| *found != here && self.placed.as_ref() != Some(found)) else { return };
        self.homing = found.1.is_empty() || scratch(found.0).as_deref() == Some(found.1.as_str());
        self.placed = Some(found.clone());
        cx.emit(Ask::MoveNew { machine: found.0, folder: found.1 });
    }

    /// How the new thread stands for what it asks, with the name of the project it is in.
    fn asking<'a>(
        &self,
        project: Option<&'a str>,
        pairing: Option<&'a MachinesListed>,
        cx: &App,
    ) -> Option<NewPage<'a>> {
        let Page::New(machine) = Showing::global(cx).page() else { return None };
        let snapshot = Daemons::global(cx).snapshot();
        let new = snapshot.new_thread();
        let scratch = snapshot.offer(machine).and_then(|offer| offer.scratch);
        Some(NewPage {
            starting: new.starting,
            worktree: new.choices.worktree,
            alone: !new.choices.folder.is_empty() && scratch == Some(new.choices.folder.clone()),
            unplaced: new.choices.folder.is_empty(),
            // Nothing is known of the projects before the client starts.
            awaiting: self.homing && (Daemons::global(cx).client().is_none() || unlisted(snapshot)),
            project,
            pairing,
        })
    }
}

/// Whether a machine that is up has yet to list its projects.
fn unlisted(snapshot: &Snapshot) -> bool {
    let list = snapshot.list();
    let waits = |state: &MachineState| state.down.is_none() && !state.dormant && !list.listed.contains(&state.machine);
    snapshot.machines().iter().any(waits)
}

/// Every group of projects, in the list's order, as the library groups them.
fn groups<'a>(snapshot: &Snapshot, list: &'a lithium_client::thread_list::ThreadList) -> Vec<Group<'a>> {
    group::groups(&list.projects, |at, _| snapshot.group_of(at).unwrap_or(GroupKey::Own(at)))
}

/// The name of the project the new thread is in, as the list names its group.
fn project_name(cx: &App) -> Option<String> {
    let Page::New(machine) = Showing::global(cx).page() else { return None };
    let snapshot = Daemons::global(cx).snapshot();
    let list = snapshot.list();
    let folder = snapshot.new_thread().choices.folder;
    let at = ProjectAt::new(machine, list.project_in(machine, &folder)?.id);
    let key = snapshot.group_of(at).unwrap_or(GroupKey::Own(at));
    let groups = groups(snapshot, &list);
    groups.iter().find(|group| group.key == key).map(|group| group.title().to_owned())
}

impl View for Home {
    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        let moved = match heard {
            Heard::Notice(Notice::Changed(part)) => {
                matches!(
                    part,
                    Part::List | Part::Machines | Part::NewThread | Part::Offers | Part::Drafts | Part::Group
                )
            }
            Heard::Link | Heard::Shown => true,
            _ => false,
        };
        if moved {
            self.place(cx);
            cx.notify();
        }
    }
}

impl Render for Home {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (foreground, quiet) = (look.colors.foreground, look.colors.muted);
        let project = project_name(cx);
        let column = div().size_full().flex().flex_col().justify_end().items_center().px(MARGIN * 2.).pb(BELOW_PROMPT);
        let snapshot = Daemons::global(cx).snapshot();
        let (listed, roster) = (snapshot.machines_listed(), snapshot.roster());
        let pairing = controller_setup(listed.as_ref(), &roster);
        let Some(asking) = self.asking(project.as_deref(), pairing, cx) else { return column };
        let (headline, chooses, aside) = (asking.headline(), asking.chooses(), asking.aside());
        let first = !asking.starting
            && !asking.unplaced
            && !unlisted(snapshot)
            && snapshot.list().threads.is_empty()
            && snapshot.draft(DraftOf::New).is_empty();
        let (words, named) = headline.words();
        let choose = |id: &'static str, cx: &mut Context<Self>| {
            div().id(id).cursor_pointer().on_click(cx.listener(move |_, _, _, cx| {
                if let Some(command) = chooses {
                    cx.emit(Ask::Run(command));
                }
            }))
        };
        let line = div().max_w(LANE).flex().flex_row().text_size(HEADLINE).line_height(HEADLINE_LINE);
        let line = line.text_color(foreground);
        // The project is what the line is about and what a click on it changes, so the words around it step back.
        let line = match (&headline, named) {
            (Headline::BuildIn(_), Some(named)) => line
                .text_color(quiet)
                .child(BUILD_IN)
                .child(choose("project", cx).text_color(foreground).font_weight(EMPHASIS).child(named.to_owned()))
                .child("?"),
            (Headline::Unplaced(_), _) => line.child(choose("unplaced", cx).child(words)),
            _ => line.child(words),
        };
        let aside = aside.and_then(|aside| {
            let run = chooses.filter(|_| aside == Aside::Pair).or(aside.command())?;
            Some(
                parts::aside(capitalized(aside.words()), cx)
                    .id("aside")
                    .cursor_pointer()
                    .hover(move |label| label.text_color(foreground))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Run(run)))),
            )
        });
        let invitation = keys::bindings(cx).leader().filter(|_| first).map(|leader| {
            parts::aside(guide::invitation(leader), cx)
                .id("shortcuts")
                .cursor_pointer()
                .hover(move |label| label.text_color(foreground))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::Run(Command::Leader))))
        });
        column.child(
            div().flex().flex_col().items_center().gap(PROMPT_GAP).child(line).children(aside).children(invitation),
        )
    }
}
