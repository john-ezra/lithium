//! How far each part of what the library holds has moved. A part's revision rises with every change of it, so a view
//! keeps the revision it last drew from and draws again only where that differs, and nothing need tell it what changed.

/// Of one part of what the library holds, which has not changed between two equal revisions of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(u64);

impl Revision {
    pub(crate) fn bump(&mut self) {
        self.0 += 1;
    }

    /// The revision after this one.
    pub(crate) fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

impl Revision {
    /// `by` past this one.
    pub(crate) fn past(self, by: Self) -> Self {
        Self(self.0 + by.0)
    }

    /// How far past `base` this one is, or `None` where it is before it.
    pub(crate) fn beyond(self, base: Self) -> Option<Self> {
        self.0.checked_sub(base.0).map(Self)
    }
}
