//! Home, which the page shows with no thread open: a new thread, which asks what to build above the message box, as
//! the terminal interface's page asks. Where nothing placed the new thread, as when the app opens, home places it in
//! the project the client library says, [`lithium_client::home`], once the daemons have said enough to know it, and
//! stops once the default is known or the user has placed it. If its project is removed, home places it again.

use crate::daemons::Daemons;
use crate::feature::{Ask, Heard, View};
use crate::keys::{self, Command, guide};
use crate::look::{HEADLINE, HEADLINE_LINE, LANE, Look, MARGIN, SMALL_LINE, TITLE_WEIGHT, UNIT};
use crate::parts;
use crate::preferences;
use crate::shown::Showing;
use gpui::{
    App, Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Pixels, Render,
    StatefulInteractiveElement, Styled, Window, div,
};
use lithium_client::client::{Notice, Part};
use lithium_client::daemons::{MachinesListed, Page};
use lithium_client::home::{Aside, BUILD_IN, Headline, NewPage, Placing, READ_GUIDE, controller_setup};
use lithium_client::machine::ProjectAt;
use lithium_client::search::capitalized;
use lithium_client::unsent::DraftOf;
use lithium_client::welcome::Setup;

/// Allow room for the headline, the project action and the two lines a first use adds: the invitation to the leader
/// and the way to the guide.
pub fn prompt_height() -> Pixels {
    UNIT * 3. + HEADLINE_LINE + (PROMPT_GAP + SMALL_LINE) * 3. + BELOW_PROMPT
}

const PROMPT_GAP: Pixels = gpui::px(8.);
const BELOW_PROMPT: Pixels = gpui::px(24.);

pub struct Home {
    placing: Placing,
    /// When a conversation disappears, its replacement keeps the project if it still exists.
    replacing: Option<ProjectAt>,
}

impl EventEmitter<Ask> for Home {}

impl Home {
    pub fn new() -> Self {
        Self { placing: Placing::default(), replacing: None }
    }

    /// Places the new thread the page shows where it is home's to.
    fn place(&mut self, cx: &mut Context<Self>) {
        let showing = Showing::global(cx);
        let daemons = Daemons::global(cx);
        if daemons.client().is_none() {
            return;
        }
        let snapshot = daemons.snapshot();
        let Page::New(machine) = showing.page() else {
            self.placing = Placing::default();
            if let Some(project) = snapshot.page_project(showing.page()) {
                self.replacing = Some(project);
            }
            return;
        };
        // The snapshot can still pair the last draft's folder with the conversation's machine.
        if let Some(project) = self.replacing {
            if !showing.asked()
                && snapshot.list().projects.contains_key(&project)
                && snapshot.page_project(showing.page()) != Some(project)
            {
                return;
            }
            self.replacing = None;
        }
        let last = preferences::last_project(cx);
        // The window knows the user chose a destination before the client's snapshot can show it.
        let held =
            showing.asked() || matches!(preferences::setup(cx), Some(Setup::Workspace(_) | Setup::Permissions(_)));
        if let Some((machine, folder)) = self.placing.place(snapshot, machine, last.as_ref(), held) {
            cx.emit(Ask::MoveNew { machine, folder });
        }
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
            awaiting: self.placing.homing() && (Daemons::global(cx).client().is_none() || snapshot.unlisted()),
            project,
            pairing,
        })
    }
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
        let project = match Showing::global(cx).page() {
            Page::New(machine) => Daemons::global(cx).snapshot().new_project_title(machine),
            Page::Thread(_) => None,
        };
        let column = div().size_full().flex().flex_col().justify_end().items_center().px(MARGIN * 2.).pb(BELOW_PROMPT);
        let snapshot = Daemons::global(cx).snapshot();
        let (listed, roster) = (snapshot.machines_listed(), snapshot.roster());
        let pairing = controller_setup(listed.as_ref(), &roster);
        let Some(asking) = self.asking(project.as_deref(), pairing, cx) else { return column };
        let (headline, chooses, aside) = (asking.headline(), asking.chooses(), asking.aside());
        let first = !asking.starting
            && !asking.unplaced
            && !snapshot.unlisted()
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
        let line = line.text_color(foreground).font_weight(TITLE_WEIGHT);
        // The project is what the line is about and what a click on it changes, so the words around it step back.
        let line = match (&headline, named) {
            (Headline::BuildIn(_), Some(named)) => line
                .text_color(quiet)
                .child(BUILD_IN)
                .child(choose("project", cx).text_color(foreground).child(named.to_owned()))
                .child("?"),
            (Headline::Unplaced(_), _) => line.child(choose("unplaced", cx).child(words)),
            _ => line.child(words),
        };
        // A quiet line under the headline, which runs its command where it is chosen.
        let offers = |id: &'static str, words: String, run: Command, cx: &mut Context<Self>| {
            parts::aside(words, cx)
                .id(id)
                .cursor_pointer()
                .hover(move |label| label.text_color(foreground))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Run(run))))
        };
        let aside = aside.and_then(|aside| {
            let run = chooses.filter(|_| aside == Aside::Pair).or(aside.command())?;
            Some(offers("aside", capitalized(aside.words()), run, cx))
        });
        let invitation = keys::bindings(cx).leader().filter(|_| first);
        let invitation = invitation.map(|leader| offers("shortcuts", guide::invitation(leader), Command::Leader, cx));
        let read_guide = first.then(|| offers("guide", READ_GUIDE.to_owned(), Command::GettingStarted, cx));
        let prompt = div().flex().flex_col().items_center().gap(PROMPT_GAP).child(line);
        column.child(prompt.children(aside).children(invitation).children(read_guide))
    }
}
