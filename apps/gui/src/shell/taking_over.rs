//! The Mac app takes over an installation another owner holds, as it opens
//! ([`lithium_client::local::set_up_installation`]). Where that would end running work, the shell asks first, in the
//! client library's words, with leaving all as it is chosen first: the app then works with that installation's daemon,
//! and asks again when it next opens. The app looks for its daemon only once this is settled, so that it holds no link
//! to a daemon the move stops and starts none while the move is under way.

use super::{Asker, Shell};
use crate::feature::Confirmation;
use gpui::{AppContext, Context, Window};
use lithium_client::local::{SetUp, TAKE_OVER, TAKE_OVER_CHOICES, TAKE_OVER_SAYS, set_up_installation};

impl Shell {
    /// What setting the app up came to: it is settled, with what went wrong said on the page, unless the person is
    /// to be asked first.
    pub(super) fn settle(&mut self, set_up: SetUp, window: &mut Window, cx: &mut Context<Self>) {
        match set_up {
            SetUp::Done => {}
            SetUp::Failed(why) => self.showing(|showing| showing.note(why), window, cx),
            SetUp::Asks(ends) => {
                let asked = Confirmation::new(TAKE_OVER, TAKE_OVER_SAYS, TAKE_OVER_CHOICES).warning(Some(ends));
                return self.confirm(Asker::TakeOver, asked, window, cx);
            }
        }
        self.settles = None;
    }

    /// The person answered. The move is made away from the app's thread, as it waits for a daemon to end.
    pub(super) fn take_over(&mut self, agreed: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !agreed {
            return self.settle(SetUp::Done, window, cx);
        }
        let moving = cx.background_spawn(async { set_up_installation(true) });
        cx.spawn_in(window, async move |shell, cx| {
            let moved = moving.await;
            shell.update_in(cx, |shell, window, cx| shell.settle(moved, window, cx))
        })
        .detach();
    }
}
