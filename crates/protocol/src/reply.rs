//! How the daemon answers a request it answers once: with the value its [`Call::Reply`] names, or with a
//! [`Failure`], under the request's id. Only a [`Replier`], which only the request itself gives, makes the reply, so
//! the reply a request gets is the one its type says. A request that changes what a stream carries is one that
//! [`Commits`], and its reply says, as an [`At`], where its change took effect, so that a client holds it until its copy
//! has caught up.

use crate::{At, RequestId};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;
use std::marker::PhantomData;

/// A request the daemon answers once, a call.
pub trait Call: Into<crate::ClientMessage> {
    /// `()` for one whose answer only says it was done.
    type Reply: Serialize + DeserializeOwned;
    /// [`Reads`] or [`Commits`].
    type Kind;

    /// What answers the request sent under `request`.
    fn replier(&self, request: RequestId) -> Replier<Self::Reply, Self::Kind> {
        Replier { request, carries: PhantomData }
    }
}

/// Of a request that changes nothing a stream carries.
pub enum Reads {}

/// Of a request that changes what a stream carries.
pub enum Commits {}

/// The value the call `C` is answered with.
pub type ReplyOf<C> = <C as Call>::Reply;

/// Makes the one reply to a request, of the type the request names.
#[must_use = "every request is answered"]
pub struct Replier<T, K = Reads> {
    request: RequestId,
    carries: PhantomData<fn(T, K)>,
}

impl<T, K> Replier<T, K> {
    pub fn request(&self) -> RequestId {
        self.request
    }
}

/// Makes the reply from what the request came to.
pub trait Replies {
    /// Of one that [`Commits`], with where what it changed took effect, which a request not done may also have changed.
    type Outcome;

    fn reply(self, outcome: Self::Outcome) -> Replied;
}

impl<T: Serialize> Replies for Replier<T, Reads> {
    type Outcome = Result<T, Failure>;

    fn reply(self, outcome: Self::Outcome) -> Replied {
        Replied { request: self.request, result: outcome.map(|value| raw(&value)), at: At::default() }
    }
}

impl<T: Serialize> Replies for Replier<T, Commits> {
    type Outcome = (Result<T, Failure>, At);

    fn reply(self, (outcome, at): Self::Outcome) -> Replied {
        Replied { request: self.request, result: outcome.map(|value| raw(&value)), at }
    }
}

pub(crate) fn raw(value: &impl Serialize) -> Box<RawValue> {
    serde_json::value::to_raw_value(value).expect("protocol messages have string keys and always encode")
}

pub(crate) fn read_raw<T: DeserializeOwned>(value: &RawValue, what: &str) -> Result<T, Failure> {
    serde_json::from_str(value.get()).map_err(|error| {
        let error = crate::frame::described(&error);
        Failure::failed(format!("the daemon answered with what was not asked: {what} {error}"))
    })
}

/// The reply to the request sent under `request`: the value its type names, still to be read as that type, or why it
/// was not done.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Replied {
    pub request: RequestId,
    #[serde(rename = "outcome", with = "outcome")]
    pub result: Result<Box<RawValue>, Failure>,
    /// Where what the request changed took effect; empty where it changed nothing a stream carries.
    #[serde(default, skip_serializing_if = "At::is_empty")]
    pub at: At,
}

impl Replied {
    /// A value that is not a `T` is a failure of the daemon's.
    pub fn read<T: DeserializeOwned>(&self) -> Result<T, Failure> {
        read_raw(self.result.as_ref().map_err(Clone::clone)?, "its reply is")
    }
}

impl PartialEq for Replied {
    fn eq(&self, other: &Self) -> bool {
        let same_result = match (&self.result, &other.result) {
            (Ok(a), Ok(b)) => a.get() == b.get(),
            (Err(a), Err(b)) => a == b,
            _ => false,
        };
        self.request == other.request && same_result && self.at == other.at
    }
}

impl Eq for Replied {}

/// Why the daemon did not do what it was asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub kind: FailureKind,
    /// In words for the user.
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// What it names the daemon does not have: a thread, a project, a stored content, or a terminal the connection
    /// follows.
    NotFound,
    /// The daemon will not do it, as things stand or as asked.
    Refused,
    /// What the daemon tried failed: Git, GitHub, a provider, Linear, or the disk.
    Failed,
    /// A newer request of the same kind on the connection took its place.
    Overtaken,
}

impl Failure {
    pub fn not_found(message: impl Into<String>) -> Self {
        Self { kind: FailureKind::NotFound, message: message.into() }
    }

    pub fn refused(message: impl Into<String>) -> Self {
        Self { kind: FailureKind::Refused, message: message.into() }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self { kind: FailureKind::Failed, message: message.into() }
    }

    pub fn overtaken(message: impl Into<String>) -> Self {
        Self { kind: FailureKind::Overtaken, message: message.into() }
    }
}

/// `{"ok": value}` or `{"err": failure}`, the value kept as the daemon wrote it.
mod outcome {
    use super::*;

    #[derive(Serialize)]
    #[serde(rename_all = "snake_case")]
    enum Written<'a> {
        Ok(&'a RawValue),
        Err(&'a Failure),
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Read {
        Ok(Box<RawValue>),
        Err(Failure),
    }

    pub(super) fn serialize<S: Serializer>(
        result: &Result<Box<RawValue>, Failure>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match result {
            Ok(value) => Written::Ok(value),
            Err(failure) => Written::Err(failure),
        }
        .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Result<Box<RawValue>, Failure>, D::Error> {
        Ok(match Read::deserialize(deserializer)? {
            Read::Ok(value) => Ok(value),
            Read::Err(failure) => Err(failure),
        })
    }
}
