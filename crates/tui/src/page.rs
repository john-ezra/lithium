//! A page's rows are shared out here from numbers alone, rather than left to the layout, so that what shows is the same
//! on every terminal and the keys that answer a request can know that they are on screen.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WantedRows {
    pub session: bool,
    pub request: Option<RequestRows>,
    pub refusal: u16,
    pub choice: u16,
    pub notice: bool,
    pub cue: bool,
    /// At least one.
    pub message: u16,
    pub footer: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RequestRows {
    pub line: u16,
    pub glance: u16,
    /// None while they cannot act.
    pub keys: u16,
}

/// A part given none is not drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rows {
    pub bar: u16,
    pub session: u16,
    pub conversation: u16,
    pub gap: u16,
    pub line: u16,
    pub glance: u16,
    pub keys: u16,
    pub choice: u16,
    pub refusal: u16,
    pub notice: u16,
    pub cue: u16,
    /// Shown only with at least one line, and then with the [`BOX_ROWS`] around them.
    pub message: u16,
    /// None, or [`FOOTER_ROWS`] with the row that sets it off from the text.
    pub footer: u16,
}

/// The space above and below the text.
pub const BOX_ROWS: u16 = 2;

/// An empty row between the footer and the text, and the footer's own.
pub const FOOTER_ROWS: u16 = 2;

pub const CONVERSATION_LEAST: u16 = 5;

pub const CONVERSATION_BESIDE_SESSION: u16 = 3;

/// Each part takes its rows in turn, so the order of the steps is their order of priority.
pub fn share(height: u16, wants: WantedRows) -> Rows {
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

/// The bar and the session row.
pub const OVER_COMPANION: u16 = 2;

pub fn over_companion(height: u16) -> Rows {
    let mut left = Left(height);
    Rows { bar: left.take(1), session: left.take(OVER_COMPANION - 1), ..Rows::default() }
}

pub fn has_room_for_session(given: Rows) -> bool {
    given.session > 0 || given.conversation > CONVERSATION_BESIDE_SESSION
}

struct Left(u16);

impl Left {
    fn take(&mut self, want: u16) -> u16 {
        let given = want.min(self.0);
        self.0 -= given;
        given
    }

    fn take_whole(&mut self, want: u16) -> u16 {
        if want <= self.0 { self.take(want) } else { 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rows_given_never_come_to_more_than_the_page_has() {
        let asks = |line, glance, keys| Some(RequestRows { line, glance, keys });
        let little = WantedRows { message: 1, ..WantedRows::default() };
        let much = WantedRows {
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
            for wants in [WantedRows { request, ..little }, WantedRows { request, ..much }] {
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

    #[test]
    fn the_session_row_shows_only_where_the_conversation_keeps_three_rows_of_its_own() {
        let page = |request, notice| WantedRows { session: true, request, notice, message: 1, ..WantedRows::default() };
        let pages = [
            page(None, false),
            page(Some(RequestRows { line: 2, glance: 3, keys: 1 }), false),
            page(Some(RequestRows { line: 3, glance: 0, keys: 4 }), false),
            page(None, true),
            page(Some(RequestRows { line: 1, glance: 6, keys: 1 }), true),
        ];
        for wants in pages {
            for height in 0..=24 {
                let (given, without) = (share(height, wants), share(height, WantedRows { session: false, ..wants }));

                let rows = |given: Rows| Rows { session: 0, conversation: 0, ..given };
                assert_eq!(rows(given), rows(without), "{height} rows for {wants:?}");
                let shows = without.conversation > CONVERSATION_BESIDE_SESSION;
                assert_eq!(given.session, u16::from(shows), "{height} rows for {wants:?}: {without:?}");
                assert_eq!(given.conversation + given.session, without.conversation, "{height} rows for {wants:?}");
            }
        }
    }
}
