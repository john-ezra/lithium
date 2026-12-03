//! How a thread's page shares out the terminal's rows among what it shows, or keeps over a companion that covers it.
//!
//! The share is decided here, from numbers alone, rather than left to the layout, so that what shows is the same on
//! every terminal and the keys that answer a request can know that they are on screen.

/// What the page has to show, each in the rows it would take at the terminal's width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wants {
    /// Whether there is a thread for the session row to say what it runs on and its limits.
    pub session: bool,
    /// The request that asks, pinned above the message box.
    pub request: Option<Request>,
    /// What the page says of the daemon, under the bar: why the link to it is down, or that it does not yet follow
    /// the thread shown; and what is in the message box that was not sent, or was given back, and why.
    pub refusal: u16,
    /// The choice of a worktree for the new thread shown, while it is to start in one, a row above the message box;
    /// or the find line of the thread shown, while find is open, its rows above the conversation.
    pub choice: u16,
    /// Whether other threads ask, which the notice above the message box says.
    pub notice: bool,
    /// Whether the page is in the middle of something with keys of its own, which the row above the message box names.
    pub cue: bool,
    /// The lines of the message box's text, at least one.
    pub message: u16,
    /// Whether the message box has its footer under its text, as every box but that of a subagent's child does.
    pub footer: bool,
}

/// What the request or the question that asks would take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Request {
    /// Its line, which says what it asks.
    pub line: u16,
    /// The glance at the input a request would run with.
    pub glance: u16,
    /// The keys that answer it, with a question's choices, which they choose among; none while they cannot act.
    pub keys: u16,
}

/// The rows each part of the page gets. A part given none is not drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rows {
    pub bar: u16,
    /// The session row, under the bar.
    pub session: u16,
    pub conversation: u16,
    /// The row that sets the request off from the conversation above it.
    pub gap: u16,
    pub line: u16,
    pub glance: u16,
    pub keys: u16,
    pub choice: u16,
    pub refusal: u16,
    pub notice: u16,
    pub cue: u16,
    /// The lines of the message box's text, which show only with a line, and with the [`BOX_ROWS`] around them.
    pub message: u16,
    /// The footer under the message box's text, with the row that sets it off from the text, [`FOOTER_ROWS`] in all,
    /// which shows with the box if it wants one.
    pub footer: u16,
}

/// The rows the message box takes besides the lines of its text: the space above and below them.
pub const BOX_ROWS: u16 = 2;

/// The rows a footer takes in the message box: an empty one between it and the text, as opencode's prompt has, and
/// its own.
pub const FOOTER_ROWS: u16 = 2;

/// The rows the conversation keeps before the glance at a request's input takes any.
pub const CONVERSATION_LEAST: u16 = 5;

/// The rows the conversation keeps of its own before the session row takes one.
pub const CONVERSATION_BESIDE_SESSION: u16 = 3;

/// The rows of a page `height` rows high that each part of `wants` gets. Kept first, in this order: the bar; the
/// message box with one line, the rows around it, and its footer; and the keys that answer the request with the first row of its
/// line, which says what they answer, whole or not at all. Then, as far as the rows go: the rest of the request's
/// line; the choice of a worktree for a new thread, or find's line; what the page says of the daemon; the notice; the
/// cue; the message box's further lines; the conversation, to [`CONVERSATION_LEAST`]; the glance; and the conversation all that is left.
/// The conversation gives the request its gap once it has a row besides, and then the session row its row while it
/// keeps [`CONVERSATION_BESIDE_SESSION`] of its own.
pub fn share(height: u16, wants: Wants) -> Rows {
    let mut left = Left(height);
    let mut rows = Rows { bar: left.take(1), ..Rows::default() };
    let footer = if wants.footer { FOOTER_ROWS } else { 0 };
    rows.message = left.take_whole(BOX_ROWS + footer + 1).min(1);
    rows.footer = if rows.message > 0 { footer } else { 0 };
    if let Some(request) = wants.request.filter(|request| request.keys > 0)
        && left.take_whole(request.keys.saturating_add(1)) > 0
    {
        rows.keys = request.keys;
        rows.line = 1;
    }
    if let Some(request) = wants.request {
        rows.line += left.take(request.line.saturating_sub(rows.line));
    }
    rows.choice = left.take(wants.choice);
    rows.refusal = left.take(wants.refusal);
    rows.notice = left.take(u16::from(wants.notice));
    rows.cue = left.take(u16::from(wants.cue));
    if rows.message > 0 {
        rows.message += left.take(wants.message.saturating_sub(1));
    }
    rows.conversation = left.take(CONVERSATION_LEAST);
    rows.glance = left.take(wants.request.map_or(0, |request| request.glance));
    rows.conversation += left.take(u16::MAX);
    if rows.line > 0 && rows.conversation > 1 {
        rows.gap = 1;
        rows.conversation -= 1;
    }
    if wants.session && has_room_for_session(rows) {
        rows.session = 1;
        rows.conversation -= 1;
    }
    rows
}

/// The rows of a page over a companion that covers it: its bar and its session row, which keep what the thread is and
/// the limits in view.
pub const OVER_COMPANION: u16 = 2;

/// The rows of a page `height` rows high over a companion that covers it: those of [`OVER_COMPANION`], as far as they
/// go, and none for anything else.
pub fn over_companion(height: u16) -> Rows {
    let mut left = Left(height);
    Rows { bar: left.take(1), session: left.take(OVER_COMPANION - 1), ..Rows::default() }
}

/// Whether a page given `given` has room for the session row, whether it was wanted or not.
pub fn has_room_for_session(given: Rows) -> bool {
    given.session > 0 || given.conversation > CONVERSATION_BESIDE_SESSION
}

/// The rows not yet given.
struct Left(u16);

impl Left {
    /// As many of `want` rows as are left.
    fn take(&mut self, want: u16) -> u16 {
        let given = want.min(self.0);
        self.0 -= given;
        given
    }

    /// `want` rows if as many are left, else none.
    fn take_whole(&mut self, want: u16) -> u16 {
        if want <= self.0 { self.take(want) } else { 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever a page wants, the rows its parts are given come to no more than it has, so that none is drawn over
    /// another or off the screen.
    #[test]
    fn the_rows_given_never_come_to_more_than_the_page_has() {
        let asks = |line, glance, keys| Some(Request { line, glance, keys });
        let little = Wants { message: 1, ..Wants::default() };
        let much = Wants {
            session: true,
            refusal: 3,
            choice: 1,
            notice: true,
            cue: true,
            message: 8,
            footer: true,
            request: None,
        };
        for request in [None, asks(2, 1, 2), asks(3, 0, 4), asks(1, 6, 1)] {
            for wants in [Wants { request, ..little }, Wants { request, ..much }] {
                for height in 0..=40 {
                    let given = share(height, wants);

                    let message = if given.message > 0 { given.message + BOX_ROWS + given.footer } else { 0 };
                    let parts = [given.bar, given.session, given.conversation, given.gap, given.line, given.glance];
                    let below = [given.keys, given.choice, given.refusal, given.notice, given.cue, message];
                    let total: u16 = parts.iter().chain(&below).sum();
                    assert!(total <= height, "{height} rows for {wants:?}: {total} given");
                }
            }
        }
    }

    /// Wherever the session row shows, the conversation keeps three rows of its own beside it, whatever else the page
    /// shows; and the row shows wherever the conversation would keep three without it, taking only a row of the
    /// conversation's.
    #[test]
    fn the_session_row_shows_only_where_the_conversation_keeps_three_rows_of_its_own() {
        let page = |request, notice| Wants { session: true, request, notice, message: 1, ..Wants::default() };
        let pages = [
            page(None, false),
            page(Some(Request { line: 2, glance: 3, keys: 1 }), false),
            page(Some(Request { line: 3, glance: 0, keys: 4 }), false),
            page(None, true),
            page(Some(Request { line: 1, glance: 6, keys: 1 }), true),
        ];
        for wants in pages {
            for height in 0..=24 {
                let (given, without) = (share(height, wants), share(height, Wants { session: false, ..wants }));

                let rows = |given: Rows| Rows { session: 0, conversation: 0, ..given };
                assert_eq!(rows(given), rows(without), "{height} rows for {wants:?}");
                let shows = without.conversation > CONVERSATION_BESIDE_SESSION;
                assert_eq!(given.session, u16::from(shows), "{height} rows for {wants:?}: {without:?}");
                assert_eq!(given.conversation + given.session, without.conversation, "{height} rows for {wants:?}");
            }
        }
    }
}
