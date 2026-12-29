//! What keeps arriving after a request: a stream, named by the request that opened it. The request is a [`Call`] like
//! any other, replied to once, with nothing on success; only then come the stream's items, the first of them what the
//! stream opens on, and at last its end, after which nothing more comes of it. Only a [`Streamer`], which only the
//! request itself gives, makes a stream's lines, so the items a stream carries are of the type its request names, and
//! its end is made once.
//!
//! A stream is numbered one of two ways. One that counts its own items numbers the first 1 and each after one more.
//! One that follows something the daemon counts the changes of, such as a thread or the workspace, numbers each item as
//! that count stands, the same on every connection, so that a number names a point in what it follows: it opens on the
//! whole of it as it stands, or on all but what its client said it holds, at the count it was read at, and each change
//! after is one more. Only an item that restates the whole may skip ahead, as one sent in place of changes a connection
//! fell too far behind for does, so a change that goes missing is always noticed.

use crate::packed::Packed;
use crate::{Call, DaemonLine, Failure, Hello, PACKED_WHOLES, RequestId, ThreadId};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::HashMap;
use std::marker::PhantomData;

/// A request that opens a stream.
pub trait Subscription: Call<Reply = (), Kind = crate::Reads> {
    /// [`Sourced`] where the stream is numbered by what it follows.
    type Item: Serialize + DeserializeOwned;
    /// What a stream that comes to its own end came to: `()` where it says nothing.
    type Outcome: Serialize + DeserializeOwned;

    /// What makes the lines of the stream the request sent under `request` opens.
    fn streamer(&self, request: RequestId) -> Streamer<Self::Item, Self::Outcome> {
        Streamer { stream: request, number: 0, packs: false, carries: PhantomData }
    }
}

/// An item of a stream numbered by what it follows.
pub trait Sourced {
    /// Whether it restates the whole of what the stream follows, in place of everything before it, but for what the
    /// client said it holds.
    fn whole(&self) -> bool;
}

/// Numbers each item of one stream, and ends it.
#[must_use = "every stream is ended"]
pub struct Streamer<I, O> {
    stream: RequestId,
    number: u64,
    packs: bool,
    carries: PhantomData<fn(I, O)>,
}

impl<I: Serialize, O: Serialize> Streamer<I, O> {
    /// Compresses each item worth it of a stream that counts its own, and each whole worth it of another, where
    /// `reader` offered to take it so.
    pub fn packing_for(self, reader: &Hello) -> Self {
        Self { packs: reader.offers(PACKED_WHOLES), ..self }
    }

    /// Of a stream that counts its own items.
    pub fn item(&mut self, item: &I) -> DaemonLine {
        self.number += 1;
        let (number, value) = (self.number, raw(item));
        let line = match self.packed(&value) {
            Some(value) => StreamLine::Packed { number, change: true, value },
            None => StreamLine::Item { number, value },
        };
        DaemonLine::Stream { stream: self.stream, line }
    }

    /// Of a stream numbered by what it follows: `number` is where the item stands in it.
    pub fn at(&mut self, number: u64, item: &I) -> DaemonLine
    where
        I: Sourced,
    {
        let value = raw(item);
        let line = if item.whole() {
            debug_assert!(number >= self.number, "a stream went back from {} to {number}", self.number);
            match self.packed(&value) {
                Some(value) => StreamLine::Packed { number, change: false, value },
                None => StreamLine::Whole { number, value },
            }
        } else {
            debug_assert_eq!(number, self.number + 1, "a stream skipped a change");
            StreamLine::Item { number, value }
        };
        self.number = number;
        DaemonLine::Stream { stream: self.stream, line }
    }

    /// `None` where it goes as it is.
    fn packed(&self, value: &RawValue) -> Option<Packed> {
        self.packs.then(|| Packed::of(value.get())).flatten()
    }

    pub fn end(self, end: Ended<O>) -> DaemonLine {
        let end = match end {
            Ended::Left => End::Left,
            Ended::Deleted => End::Deleted,
            Ended::Completed(outcome) => End::Completed(raw(&outcome)),
            Ended::Failed(failure) => End::Failed(failure),
        };
        DaemonLine::Stream { stream: self.stream, line: StreamLine::End(end) }
    }

    pub fn stream(&self) -> RequestId {
        self.stream
    }
}

fn raw(value: &impl Serialize) -> Box<RawValue> {
    serde_json::value::to_raw_value(value).expect("protocol messages have string keys and always encode")
}

/// One line of a stream, its values still to be read as the types its request names.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamLine {
    /// Numbered one more than the item before it, or 1 where none came before.
    Item {
        number: u64,
        value: Box<RawValue>,
    },
    /// What the stream follows, as it stands at `number`, which is never short of the item before it. It is whole but
    /// for what the reader said it holds.
    Whole {
        number: u64,
        value: Box<RawValue>,
    },
    /// As `Whole`, or as `Item` where it is a `change`, only to a reader that offered [`PACKED_WHOLES`].
    Packed {
        number: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        change: bool,
        value: Packed,
    },
    End(End),
}

// Untyped values bypass the original type's Debug implementation, including a private login screen's.
impl std::fmt::Debug for StreamLine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Item { number, .. } => formatter.debug_struct("Item").field("number", number).finish_non_exhaustive(),
            Self::Whole { number, .. } => {
                formatter.debug_struct("Whole").field("number", number).finish_non_exhaustive()
            }
            Self::Packed { number, .. } => {
                formatter.debug_struct("Packed").field("number", number).finish_non_exhaustive()
            }
            Self::End(_) => formatter.debug_struct("End").finish_non_exhaustive(),
        }
    }
}

/// Of each stream a connection carries, the number of its last item. An item that cannot follow it means a line was
/// lost, which would leave what the stream keeps up to date silently wrong, so the reader gives up the connection and
/// the next one opens each stream afresh.
#[derive(Default)]
pub struct StreamNumbers(HashMap<RequestId, u64>);

impl StreamNumbers {
    /// Says why where the line cannot follow what came before it on its stream.
    pub fn check(&mut self, line: &DaemonLine) -> Result<(), String> {
        let DaemonLine::Stream { stream, line } = line else { return Ok(()) };
        line.follows(self.0.get(stream).copied().unwrap_or(0))?;
        match line.number() {
            Some(number) => _ = self.0.insert(*stream, number),
            None => _ = self.0.remove(stream),
        }
        Ok(())
    }
}

impl StreamLine {
    /// An item that is not an `I` is a failure of the daemon's.
    pub fn read<I: DeserializeOwned, O: DeserializeOwned>(&self) -> Result<Streamed<I, O>, Failure> {
        match self {
            Self::Item { value, .. } | Self::Whole { value, .. } => read(value.get()).map(Streamed::Item),
            Self::Packed { value, .. } => read(&value.json()?).map(Streamed::Item),
            Self::End(end) => Ok(Streamed::End(end.read())),
        }
    }

    /// `None` of the end.
    pub fn number(&self) -> Option<u64> {
        match *self {
            Self::Item { number, .. } | Self::Whole { number, .. } | Self::Packed { number, .. } => Some(number),
            Self::End(_) => None,
        }
    }

    /// Whether it may come after the item numbered `last`, where `0` is none; one that may not says a line was lost.
    pub fn follows(&self, last: u64) -> Result<(), String> {
        match *self {
            Self::Item { number, .. } | Self::Packed { number, change: true, .. } if number != last + 1 => {
                Err(format!("the daemon skipped part of a stream: its item {number} came after {last}"))
            }
            Self::Whole { number, .. } | Self::Packed { number, .. } if number < last => {
                Err(format!("the daemon went back in a stream: its item {number} came after {last}"))
            }
            _ => Ok(()),
        }
    }
}

impl PartialEq for StreamLine {
    fn eq(&self, other: &Self) -> bool {
        serde_json::to_string(self).ok() == serde_json::to_string(other).ok()
    }
}

impl Eq for StreamLine {}

/// Why a stream ended, as it comes over the wire.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Left,
    Deleted,
    Completed(Box<RawValue>),
    Failed(Failure),
}

impl End {
    /// An outcome that is not an `O` is a failure of the daemon's.
    pub fn read<O: DeserializeOwned>(&self) -> Ended<O> {
        match self {
            Self::Left => Ended::Left,
            Self::Deleted => Ended::Deleted,
            Self::Completed(outcome) => read(outcome.get()).map_or_else(Ended::Failed, Ended::Completed),
            Self::Failed(failure) => Ended::Failed(failure.clone()),
        }
    }
}

fn read<T: DeserializeOwned>(value: &str) -> Result<T, Failure> {
    serde_json::from_str(value).map_err(|error| {
        let error = crate::frame::described(&error);
        Failure::failed(format!("the daemon answered with what was not asked: it sent {error}"))
    })
}

/// Why a stream ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended<O> {
    /// The client left it.
    Left,
    /// What it follows was deleted.
    Deleted,
    /// It came to its own end.
    Completed(O),
    Failed(Failure),
}

/// What a stream says, read as the types its request names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Streamed<I, O> {
    Item(I),
    End(Ended<O>),
}

/// What the daemon counts the changes of, each counted on its own, and followed by a stream numbered by that count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "source", content = "id", rename_all = "snake_case")]
pub enum Source {
    Workspace,
    Thread(ThreadId),
    Schedules,
}

/// A change of a source, by its number there: a copy that has folded the item so numbered holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    #[serde(flatten)]
    pub source: Source,
    pub number: u64,
}

/// Where a request's change took effect: each source it changed before its reply, or holding what its answer names,
/// at a number no earlier than its own last change there, or the change that made what it names, and no later than
/// that source's count as the reply is made, so that a copy that has folded each number in holds everything the
/// request changed or named. A thread's change that changes its summary changes the workspace's list too, so it names
/// both. What the request sets going and changes after its reply is not named.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct At(Vec<Point>);

impl At {
    pub fn of(source: Source, number: u64) -> Self {
        Self(vec![Point { source, number }])
    }

    /// Both, the later where they name the same source.
    #[must_use]
    pub fn and(mut self, other: Self) -> Self {
        for point in other.0 {
            match self.0.iter_mut().find(|held| held.source == point.source) {
                Some(held) => held.number = held.number.max(point.number),
                None => self.0.push(point),
            }
        }
        self
    }

    pub fn points(&self) -> &[Point] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
