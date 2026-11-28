//! How a thread's page shares out the terminal's rows among what it shows.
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
    /// The menu that opens above the message box as a command, a skill, or a file is typed, while one does.
    pub menu: u16,
    /// The choice of a worktree for the new thread shown, while it is to start in one, or the find line of the
    /// thread shown, while find is open: the row above the message box that a page of each kind has.
    pub choice: u16,
    /// Whether other threads ask, which the notice above the message box says.
    pub notice: bool,
    /// The lines of the message box's text, at least one.
    pub message: u16,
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
    pub menu: u16,
    pub choice: u16,
    pub refusal: u16,
    pub notice: u16,
    /// The lines of the message box's text, inside its two borders, which show only with a line.
    pub message: u16,
}

/// The rows the conversation keeps before the glance at a request's input takes any.
pub const CONVERSATION_LEAST: u16 = 5;

/// The rows the conversation keeps of its own before the session row takes one.
pub const CONVERSATION_BESIDE_SESSION: u16 = 3;

/// The rows of a page `height` rows high that each part of `wants` gets. Kept first, in this order: the bar; the
/// message box with one line; and the keys that answer the request with the first row of its line, which says what
/// they answer, whole or not at all. Then, as far as the rows go: the rest of the request's line; the menu; the choice
/// of a worktree for a new thread, or find's line; what the page says of the daemon; the notice; the message box's further lines; the
/// conversation, to [`CONVERSATION_LEAST`]; the glance; and the conversation all that is left. The conversation gives
/// the request its gap once it has a row besides, and then the session row its row while it keeps
/// [`CONVERSATION_BESIDE_SESSION`] of its own.
pub fn share(height: u16, wants: Wants) -> Rows {
    let mut left = Left(height);
    let mut rows = Rows { bar: left.take(1), ..Rows::default() };
    rows.message = left.take_whole(3).min(1);
    if let Some(request) = wants.request.filter(|request| request.keys > 0)
        && left.take_whole(request.keys.saturating_add(1)) > 0
    {
        rows.keys = request.keys;
        rows.line = 1;
    }
    if let Some(request) = wants.request {
        rows.line += left.take(request.line.saturating_sub(rows.line));
    }
    rows.menu = left.take(wants.menu);
    rows.choice = left.take(wants.choice);
    rows.refusal = left.take(wants.refusal);
    rows.notice = left.take(u16::from(wants.notice));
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

    /// The parts of a page, each row of the table one: its height, what it wants, and what each part gets.
    #[test]
    fn the_rows_go_to_what_is_kept_first_then_in_order_and_the_conversation_takes_what_is_left() {
        let asks = |line, glance, keys| Some(Request { line, glance, keys });
        let wants = |request, refusal, notice, message| Wants {
            request,
            refusal,
            notice,
            message,
            menu: 0,
            choice: 0,
            session: false,
        };
        let rows = |bar, conversation, gap, line, glance, keys, refusal, notice, message| Rows {
            bar,
            conversation,
            gap,
            line,
            glance,
            keys,
            refusal,
            notice,
            message,
            menu: 0,
            choice: 0,
            session: 0,
        };
        #[rustfmt::skip]
        let table = [
            // A thread that asks nothing, on a page of any height.
            (24, wants(None, 0, false, 1), rows(1, 20, 0, 0, 0, 0, 0, 0, 1)),
            (4, wants(None, 0, true, 1), rows(1, 0, 0, 0, 0, 0, 0, 0, 1)),
            (3, wants(None, 0, false, 1), rows(1, 2, 0, 0, 0, 0, 0, 0, 0)),
            (0, wants(None, 0, false, 1), rows(0, 0, 0, 0, 0, 0, 0, 0, 0)),
            // The message box grows as far as the rows go, after the notice.
            (24, wants(None, 0, true, 8), rows(1, 12, 0, 0, 0, 0, 0, 1, 8)),
            (8, wants(None, 0, true, 8), rows(1, 0, 0, 0, 0, 0, 0, 1, 4)),
            // The request of the Mac's frame, at 30x9, as another thread asks.
            (9, wants(asks(2, 1, 2), 0, true, 1), rows(1, 0, 0, 2, 0, 2, 0, 1, 1)),
            // ... and with a draft three lines long: its first line stays, and the keys.
            (9, wants(asks(2, 1, 2), 0, true, 3), rows(1, 0, 0, 2, 0, 2, 0, 1, 1)),
            (10, wants(asks(2, 1, 2), 0, true, 3), rows(1, 0, 0, 2, 0, 2, 0, 1, 2)),
            // At 30x6 the keys and the first row of the line do not fit whole, so the keys take no rows and the
            // line takes those there are; a row more and the keys and the line's first row stay.
            (6, wants(asks(3, 1, 2), 0, true, 1), rows(1, 0, 0, 2, 0, 0, 0, 0, 1)),
            (7, wants(asks(3, 1, 2), 0, true, 1), rows(1, 0, 0, 1, 0, 2, 0, 0, 1)),
            (8, wants(asks(3, 1, 2), 0, true, 1), rows(1, 0, 0, 2, 0, 2, 0, 0, 1)),
            // Too few rows for the keys whole: they and the line's first row go together, and the line takes rows
            // after them.
            (5, wants(asks(3, 1, 2), 0, false, 1), rows(1, 0, 0, 1, 0, 0, 0, 0, 1)),
            // Once the keys cannot act they take no rows.
            (7, wants(asks(3, 1, 0), 0, false, 1), rows(1, 0, 0, 3, 0, 0, 0, 0, 1)),
            // The conversation keeps its least before the glance, which takes rows before the conversation's rest,
            // and gives the request its gap.
            (14, wants(asks(1, 6, 1), 0, false, 1), rows(1, 4, 1, 1, 3, 1, 0, 0, 1)),
            (24, wants(asks(1, 6, 1), 0, false, 1), rows(1, 11, 1, 1, 6, 1, 0, 0, 1)),
            // A new thread the daemon would not start.
            (24, wants(None, 2, false, 1), rows(1, 18, 0, 0, 0, 0, 2, 0, 1)),
            (5, wants(None, 3, false, 1), rows(1, 0, 0, 0, 0, 0, 1, 0, 1)),
            // A new thread to start in a worktree, whose choice takes its row before why it would not start.
            (24, Wants { choice: 1, ..wants(None, 0, false, 1) }, Rows { choice: 1, ..rows(1, 19, 0, 0, 0, 0, 0, 0, 1) }),
            (24, Wants { choice: 1, ..wants(None, 2, false, 1) }, Rows { choice: 1, ..rows(1, 17, 0, 0, 0, 0, 2, 0, 1) }),
            (5, Wants { choice: 1, ..wants(None, 3, false, 1) }, Rows { choice: 1, ..rows(1, 0, 0, 0, 0, 0, 0, 0, 1) }),
            (4, Wants { choice: 1, ..wants(None, 0, false, 1) }, rows(1, 0, 0, 0, 0, 0, 0, 0, 1)),
            // A thread's session row, which takes a row of the conversation while it keeps three of its own: from 8
            // rows on a page that shows nothing else, and later as more shows.
            (24, Wants { session: true, ..wants(None, 0, false, 1) }, Rows { session: 1, ..rows(1, 19, 0, 0, 0, 0, 0, 0, 1) }),
            (8, Wants { session: true, ..wants(None, 0, false, 1) }, Rows { session: 1, ..rows(1, 3, 0, 0, 0, 0, 0, 0, 1) }),
            (7, Wants { session: true, ..wants(None, 0, false, 1) }, rows(1, 3, 0, 0, 0, 0, 0, 0, 1)),
            (14, Wants { session: true, ..wants(asks(1, 6, 1), 0, false, 1) }, Rows { session: 1, ..rows(1, 3, 1, 1, 3, 1, 0, 0, 1) }),
            (13, Wants { session: true, ..wants(asks(1, 6, 1), 0, false, 1) }, Rows { session: 1, ..rows(1, 3, 1, 1, 2, 1, 0, 0, 1) }),
            (9, Wants { session: true, ..wants(asks(1, 6, 1), 0, false, 1) }, rows(1, 2, 1, 1, 0, 1, 0, 0, 1)),
        ];
        for (height, wants, expected) in table {
            let given = share(height, wants);
            assert_eq!(given, expected, "{height} rows for {wants:?}");
            let message = if given.message > 0 { given.message + 2 } else { 0 };
            let parts = [given.bar, given.session, given.conversation, given.gap, given.line, given.glance, given.keys];
            let total: u16 =
                parts.iter().sum::<u16>() + given.menu + given.choice + given.refusal + given.notice + message;
            assert!(total <= height, "{height} rows for {wants:?}: {total} given");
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
