//! What did not take, as the library tells it: a send, an edit or a new thread the daemon refused or never showed it
//! took, whose words the library put back, and a thread it no longer has. Each is said where the user will see it, as
//! the terminal says it, and a page that showed a thread gone turns to a new thread in its place.

use super::Shell;
use super::asks::project_folder;
use crate::daemons::Daemons;
use crate::look::one_line;
use crate::shown::{PaneOf, Showing};
use gpui::{App, Context, Window};
use lithium_client::agents::thread_title;
use lithium_client::client::Notice;
use lithium_client::daemons::{NotReopened, Page};
use lithium_client::data::Thread;
use lithium_client::gone;
use lithium_client::local::{folder_as_shown, home};
use lithium_client::machine::{ProjectAt, ThreadAt};
use lithium_client::message_box::not_taken;
use lithium_client::unsent::DraftOf;

impl Shell {
    pub(super) fn not_taken(&mut self, notice: &Notice, window: &mut Window, cx: &mut Context<Self>) {
        match notice {
            Notice::NotKept { at, reason, .. } => {
                let said = not_taken::not_kept(&shown_reason(reason), refused(DraftOf::Thread(*at), cx).as_deref());
                self.showing(|showing| showing.tell(*at, said), window, cx);
            }
            Notice::NotChanged { at, why, .. } => {
                let said = not_taken::not_changed(why, shown_reason);
                self.showing(|showing| showing.tell(*at, said), window, cx);
            }
            Notice::NotResumed { at, reason } => {
                let said = shown_reason(reason);
                self.showing(|showing| showing.tell(*at, said), window, cx);
            }
            Notice::NotStarted { reason } => {
                let said = not_taken::not_started(&shown_reason(reason), refused(DraftOf::New, cx).as_deref());
                self.showing(|showing| showing.note(said), window, cx);
            }
            Notice::Dropped { machine, given_back, start_given_back, .. } => {
                for thread in given_back {
                    let at = ThreadAt::new(*machine, *thread);
                    let said = not_taken::given_up(refused(DraftOf::Thread(at), cx).as_deref());
                    self.showing(|showing| showing.tell(at, said), window, cx);
                }
                if *start_given_back {
                    let said = not_taken::given_up(refused(DraftOf::New, cx).as_deref());
                    self.showing(|showing| showing.note(said), window, cx);
                }
            }
            Notice::Gone { at, last } => self.no_longer_has(*at, last.as_deref(), gone::DELETED.to_owned(), window, cx),
            Notice::NotReopened { at, why, last } => {
                let why = match why {
                    NotReopened::Refused(reason) => shown_reason(reason),
                    NotReopened::Another(another) => {
                        let home = home().map(|home| home.to_string_lossy().into_owned());
                        let folder = one_line(&folder_as_shown(&another.folder, home.as_deref()));
                        gone::another(at.id, &folder)
                    }
                };
                self.no_longer_has(*at, last.as_deref(), why, window, cx);
            }
            _ => {}
        }
    }

    /// The page that showed the thread shows a new thread in its place, and a pane that showed it closes, each saying
    /// `why` the daemon no longer has it.
    fn no_longer_has(
        &mut self,
        at: ThreadAt,
        last: Option<&Thread>,
        why: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let showing = Showing::global(cx);
        if showing.page() == Page::Thread(at) {
            if let (Some(thread), Some(client)) = (last, Daemons::global(cx).client()) {
                let project = project_folder(ProjectAt::new(at.machine, thread.project), cx);
                client.open_new_thread(gone::in_place_of(thread, project.as_deref()));
            }
            self.turn_to(Page::New(at.machine), None, false, window, cx);
            self.showing(|showing| showing.note(gone::on_page(&why)), window, cx);
        } else if showing.panes().companions().contains(&PaneOf::Child(at)) {
            let title = last.map(|thread| one_line(&thread_title(thread))).unwrap_or_default();
            self.close_pane(PaneOf::Child(at), window, cx);
            self.showing(|showing| showing.note(gone::of_pane(&title, &why)), window, cx);
        }
    }
}

/// The box's refused command, which a `/goal` objective may be.
fn refused(of: DraftOf, cx: &App) -> Option<String> {
    Daemons::global(cx).snapshot().refused_action(of)
}

fn shown_reason(reason: &str) -> String {
    not_taken::reason(one_line(reason))
}
