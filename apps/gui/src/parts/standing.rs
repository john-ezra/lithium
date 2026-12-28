//! The mark of how a thread stands, drawn where the terminal interface prints a character: a ring with an arc turning
//! on it while the thread works, three dots that fade and come back while it waits, a dot for a reply not yet read,
//! and a drawing of its own for each standing that wants the user. Which standing a thread is in, and the color it is
//! told in, are the client library's ([`ThreadStanding`]); no two standings share a shape, so that none is told from
//! another by its color alone.
//!
//! The marks that move are moved by GPUI in the scene it has already drawn, on the clock every window shares: the view
//! a mark is in is not drawn again for it, and every mark turns in step with the rest, wherever it is.

use super::icons::{Icon, icon};
use crate::look::{self, ICON, Look, SMALL_ICON};
use gpui::{App, Div, Easing, ParentElement, Pixels, Styled, TimedTransformation, Transformation, div};
use lithium_client::data::ThreadState;
use lithium_client::standing::{SPIN_EVERY, ThreadStanding};
use std::time::Duration;

/// A turn of the working mark, in ten of the steps the library turns its own by, and the slower fade of the waiting
/// one, in sixteen.
const TURN: Duration = SPIN_EVERY.saturating_mul(10);
const FADE: Duration = SPIN_EVERY.saturating_mul(16);

/// How far the waiting mark fades.
const FAINT: f32 = 0.3;

/// A mark moves no more often than the library steps its own, which is as often as the window was drawn for one before.
fn paced(moving: TimedTransformation) -> TimedTransformation {
    moving.with_max_fps(1. / SPIN_EVERY.as_secs_f32())
}

/// How the thread stands, in a square an icon's size, which a thread with nothing to tell leaves empty so that what
/// follows the mark in a list stays in line.
pub fn mark(stands: ThreadStanding, cx: &App) -> Div {
    drawn(stands, ICON, cx)
}

/// [`mark`] set small, beside [`look::SMALL`] text.
pub fn small_mark(stands: ThreadStanding, cx: &App) -> Div {
    drawn(stands, SMALL_ICON, cx)
}

fn drawn(stands: ThreadStanding, side: Pixels, cx: &App) -> Div {
    let look = Look::global(cx);
    let color = look::tone(stands.tone(), cx);
    let slot = || div().flex_none().relative().size(side);
    let one = |drawn: Icon| slot().child(icon(drawn, color).size(side));
    match stands {
        ThreadStanding::In(ThreadState::Idle) => slot(),
        ThreadStanding::In(ThreadState::Working) => {
            let turning = paced(TimedTransformation::rotation(TURN, Transformation::default()));
            let arc = icon(Icon::Arc, look.colors.accent).with_timed_transformation(turning);
            slot().child(icon(Icon::Ring, look.tones.edge).absolute().size(side)).child(arc.absolute().size(side))
        }
        ThreadStanding::Running | ThreadStanding::In(ThreadState::Waiting) => {
            let fading = TimedTransformation::new(FADE)
                .to(Transformation::alpha(FAINT))
                .with_alpha_easing(Easing::EaseInOut)
                .alternate();
            slot().child(icon(Icon::Waiting, color).size(side).with_timed_transformation(paced(fading)))
        }
        ThreadStanding::Done => one(Icon::Unread),
        ThreadStanding::In(ThreadState::Asking) => one(Icon::Asking),
        ThreadStanding::In(ThreadState::Failed) => one(Icon::Failed),
        ThreadStanding::Unconfirmed => one(Icon::Unknown),
        ThreadStanding::TerminalBlocked => one(Icon::Blocked),
        ThreadStanding::TerminalOpen => one(Icon::Terminal),
        ThreadStanding::Deleting => one(Icon::Deleting),
    }
}
