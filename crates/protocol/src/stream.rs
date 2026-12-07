//! What keeps arriving after a request: a stream, named by the request that opened it. The request is a [`Call`] like
//! any other, replied to once, with nothing on success; only then come the stream's items, the first of them what the
//! stream opens on, each numbered one more than the last, and at last its end, after which nothing more comes of it.
//! Only a [`Streamer`], which only the request itself gives, makes a stream's lines, so the items a stream carries are
//! of the type its request names, and its end is made once.

use crate::{Call, DaemonLine, Failure, RequestId};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::marker::PhantomData;

/// A request that opens a stream.
pub trait Subscription: Call<Reply = ()> {
    type Item: Serialize + DeserializeOwned;
    /// What a stream that comes to its own end came to: `()` where it says nothing.
    type Outcome: Serialize + DeserializeOwned;

    /// What makes the lines of the stream the request sent under `request` opens.
    fn streamer(&self, request: RequestId) -> Streamer<Self::Item, Self::Outcome> {
        Streamer { stream: request, number: 0, carries: PhantomData }
    }
}

/// Numbers each item of one stream, and ends it.
#[must_use = "every stream is ended"]
pub struct Streamer<I, O> {
    stream: RequestId,
    number: u64,
    carries: PhantomData<fn(I, O)>,
}

impl<I: Serialize, O: Serialize> Streamer<I, O> {
    pub fn item(&mut self, item: &I) -> DaemonLine {
        self.number += 1;
        let line = StreamLine::Item { number: self.number, value: raw(item) };
        DaemonLine::Stream { stream: self.stream, line }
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
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamLine {
    /// The first is numbered 1.
    Item {
        number: u64,
        value: Box<RawValue>,
    },
    End(End),
}

impl StreamLine {
    /// An item that is not an `I` is a failure of the daemon's.
    pub fn read<I: DeserializeOwned, O: DeserializeOwned>(&self) -> Result<Streamed<I, O>, Failure> {
        match self {
            Self::Item { value, .. } => read(value).map(Streamed::Item),
            Self::End(end) => Ok(Streamed::End(end.read())),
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
            Self::Completed(outcome) => read(outcome).map_or_else(Ended::Failed, Ended::Completed),
            Self::Failed(failure) => Ended::Failed(failure.clone()),
        }
    }
}

fn read<T: DeserializeOwned>(value: &RawValue) -> Result<T, Failure> {
    serde_json::from_str(value.get()).map_err(|error| {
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
