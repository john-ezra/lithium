//! Which columns show beside the middle of an app's window, and how wide each is: the same rule in every app, in whatever
//! unit it measures by, a terminal's cells or a window's pixels. Which the user has shown is kept in [`kept`].

pub mod kept;

/// How wide each column is, and the least the middle keeps, in the app's unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Widths {
    pub threads: u32,
    pub details: u32,
    /// The page's least, where the panes do not need more.
    pub page: u32,
}

/// A column the user has hidden is `false`, as if there were nothing to show in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WantedColumns {
    pub threads: bool,
    pub details: bool,
    /// Without a column of their own, the threads having the keyboard makes them the view over the page.
    pub listing: bool,
    /// What the panes keep side by side, where more than one is to show so.
    pub panes: Option<u32>,
}

/// One given none does not show beside the middle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Columns {
    pub threads: u32,
    /// The panes', or those of the view in their place.
    pub middle: u32,
    pub details: u32,
}

/// The threads' column gives way first, so that the page keeps its least beside it, and the details' column then gives
/// way to whatever the panes need side by side.
pub fn share(width: u32, wants: WantedColumns, widths: Widths) -> Columns {
    let mut middle = width;
    let threads = take(&mut middle, wants.threads, widths.threads, widths.page);
    let covered = wants.listing && threads == 0;
    let least = wants.panes.filter(|panes| middle >= *panes).map_or(widths.page, |panes| panes.max(widths.page));
    let details = take(&mut middle, wants.details && !covered, widths.details, least);
    Columns { threads, middle, details }
}

fn take(middle: &mut u32, wanted: bool, columns: u32, least: u32) -> u32 {
    match middle.checked_sub(columns) {
        Some(left) if wanted && left >= least => {
            *middle = left;
            columns
        }
        _ => 0,
    }
}
