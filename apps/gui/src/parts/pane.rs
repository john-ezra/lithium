//! A pane of the workspace: a panel set into the window's base tone, and the row along its top.

use crate::look::{HAIRLINE, HEAD, Look, MARGIN, UNIT, round};
use gpui::{App, Div, ExternalPaths, InteractiveElement, IntoElement, ParentElement, Pixels, Styled, Window, div, px};

/// What the edge of a pane tells of it, or that of a field.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// A hairline, as any panel's.
    Rest,
    /// It has the keys: a pane among several, or a field.
    Keyed,
    /// Something in it waits on the user.
    Asking,
}

/// How far past a corner's curve the panel covers it: more than the 4.2 pixels a square corner reaches beyond a
/// curve of the pane's radius.
const COVER: Pixels = px(5.);

/// A pane's panel, as large as it is placed: the pane tone, rounded, within a hairline edge that tells where the keys
/// are and what asks, and holding `holds`, which fills it.
///
/// What a pane holds may fill it edge to edge and rounds nothing itself: a head's fill, a diff's tinted rows, a
/// terminal's screen. GPUI clips to the panel's rectangle and not to its curve, so the panel draws its own corners
/// last, over whatever it holds: the base tone outside each curve, then its edge. That holds for everything drawn in
/// the pane's own turn. The one thing drawn after it is what a view defers, a menu or a list anchored in the pane,
/// which floats over the window and has a shape of its own ([`super::float`]).
///
/// The panel stands on the window's base tone, which is what its corners are covered in.
pub fn pane(holds: impl IntoElement, edge: Edge, cx: &App) -> Div {
    let look = Look::global(cx);
    let (tones, round) = (look.tones, round::PANE);
    let line = match edge {
        Edge::Rest => tones.line,
        Edge::Keyed => tones.keyed,
        Edge::Asking => look.colors.warning,
    };
    // A ring about the curve's center, as thick as the cover, of which only the part in the corner's square shows.
    let corner = |right: bool, bottom: bool| {
        let ring = div().absolute().size((round + COVER) * 2.).rounded(round + COVER).border(COVER);
        let ring = if right { ring.right(-COVER) } else { ring.left(-COVER) };
        let ring = if bottom { ring.bottom(-COVER) } else { ring.top(-COVER) };
        let square = div().absolute().size(round).overflow_hidden().child(ring.border_color(tones.base));
        let square = if right { square.right_0() } else { square.left_0() };
        if bottom { square.bottom_0() } else { square.top_0() }
    };
    div()
        .relative()
        .child(div().absolute().inset_0().rounded(round).bg(tones.pane))
        .child(div().relative().size_full().overflow_hidden().child(holds))
        .children([corner(false, false), corner(true, false), corner(false, true), corner(true, true)])
        .child(div().absolute().inset_0().rounded(round).border(HAIRLINE).border_color(line))
}

/// What makes a pane take the files dropped anywhere on it: nothing to see at rest, and a wash of the accent while
/// files are held over the pane. It is added last to what the pane holds, which is placed `relative`, so that the
/// wash lies over all of it.
pub fn takes_files(dropped: impl Fn(&ExternalPaths, &mut Window, &mut App) + 'static, cx: &App) -> Div {
    let wash = Look::global(cx).tones.glow;
    div().absolute().inset_0().drag_over::<ExternalPaths>(move |held, _, _, _| held.bg(wash)).on_drop(dropped)
}

/// The row along the top of a pane, ruled off from what is under it: an icon for the pane's kind, its title, what is
/// said of it, and at its right how it stands, each added to it by what draws the pane.
pub fn head(cx: &App) -> Div {
    div()
        .flex_none()
        .h(HEAD)
        .pl(MARGIN)
        .pr(UNIT * 3.)
        .flex()
        .items_center()
        .gap(UNIT * 2.5)
        .border_b(HAIRLINE)
        .border_color(Look::global(cx).tones.line)
        .whitespace_nowrap()
}
