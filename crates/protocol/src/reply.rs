//! How the daemon answers a request it answers once: with the value its [`Call::Reply`] names, or with a
//! [`Failure`], under the request's id. Only a [`Replier`], which only the request itself gives, makes the reply, so
//! the reply a request gets is the one its type says.

use crate::RequestId;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;
use std::marker::PhantomData;

/// A request the daemon answers once, a call.
pub trait Call: Into<crate::ClientMessage> {
    /// `()` for one whose answer only says it was done.
    type Reply: Serialize + DeserializeOwned;

    /// What answers the request sent under `request`.
    fn replier(&self, request: RequestId) -> Replier<Self::Reply> {
        Replier { request, reply: PhantomData }
    }
}

/// The value the call `C` is answered with.
pub type ReplyOf<C> = <C as Call>::Reply;

/// Makes the one reply to a request, of the type the request names.
#[must_use = "every request is answered"]
pub struct Replier<T> {
    request: RequestId,
    reply: PhantomData<fn(T)>,
}

impl<T: Serialize> Replier<T> {
    pub fn reply(self, result: Result<T, Failure>) -> Replied {
        let result = result.map(|value| {
            serde_json::value::to_raw_value(&value).expect("protocol messages have string keys and always encode")
        });
        Replied { request: self.request, result }
    }

    pub fn request(&self) -> RequestId {
        self.request
    }
}

/// The reply to the request sent under `request`: the value its type names, still to be read as that type, or why it
/// was not done.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Replied {
    pub request: RequestId,
    #[serde(rename = "outcome", with = "outcome")]
    pub result: Result<Box<RawValue>, Failure>,
}

impl Replied {
    /// A value that is not a `T` is a failure of the daemon's.
    pub fn read<T: DeserializeOwned>(&self) -> Result<T, Failure> {
        let value = self.result.as_ref().map_err(Clone::clone)?;
        serde_json::from_str(value.get()).map_err(|error| {
            let error = crate::frame::described(&error);
            Failure::failed(format!("the daemon answered with what was not asked: its reply is {error}"))
        })
    }
}

impl PartialEq for Replied {
    fn eq(&self, other: &Self) -> bool {
        let value = |replied: &Self| replied.result.as_ref().map(|value| value.get().to_owned()).map_err(Clone::clone);
        self.request == other.request && value(self) == value(other)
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
