//! Reading the arguments of a call of a tool, each refused, in words for the model, where it is not what the tool's
//! schema says.

use super::mcp::Failure;
use crate::delegation::mode_name;
use nullcode_protocol::{ItemId, RuntimeMode, ThreadId};
use serde_json::{Map, Value};
use std::time::Duration;

pub(super) fn invalid(message: String) -> Failure {
    Failure { code: "invalid_request", message }
}

/// A call's argument `name` as a string, if given, no longer than `limit` characters.
pub(super) fn text(arguments: &Map<String, Value>, name: &str, limit: usize) -> Result<Option<String>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.chars().count() <= limit => Ok(Some(text.clone())),
        Some(_) => Err(invalid(format!("`{name}` must be a string of at most {limit} characters."))),
    }
}

/// A call's argument `name` as one of `allowed`, if given.
pub(super) fn one_of<'a>(
    arguments: &Map<String, Value>,
    name: &str,
    allowed: &[&'a str],
) -> Result<Option<&'a str>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(given)) => match allowed.iter().find(|allowed| *allowed == given) {
            Some(allowed) => Ok(Some(allowed)),
            None => Err(invalid(format!("`{name}` must be one of {}.", allowed.join(", ")))),
        },
        Some(_) => Err(invalid(format!("`{name}` must be a string."))),
    }
}

/// A call's argument `name` as a whole number no less than `least`, if given.
pub(super) fn number(arguments: &Map<String, Value>, name: &str, least: i64) -> Result<Option<i64>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_i64() {
            Some(number) if number >= least => Ok(Some(number)),
            _ => Err(invalid(format!("`{name}` must be a whole number of at least {least}."))),
        },
    }
}

/// A call's argument `name` as a count of at least 1, `default` if not given, and at most `most`, to which a larger one
/// is cut, as T3 Code cuts one, since some programs hide a maximum from the model.
pub(super) fn count(arguments: &Map<String, Value>, name: &str, default: usize, most: usize) -> Result<usize, Failure> {
    Ok(number(arguments, name, 1)?.map_or(default, |count| usize::try_from(count).unwrap_or(most).min(most)))
}

/// A call's argument `name` as a thread's number, if given.
pub(super) fn thread(arguments: &Map<String, Value>, name: &str) -> Result<Option<ThreadId>, Failure> {
    let id = number(arguments, name, 0).map_err(|_| invalid(format!("`{name}` must be the number of a thread.")))?;
    Ok(id.map(|id| ThreadId(id as u64)))
}

/// A call's argument `name` as an item's number, if given, as a run or a request is named by the item that opened it.
pub(super) fn item(arguments: &Map<String, Value>, name: &str) -> Result<Option<ItemId>, Failure> {
    let id = number(arguments, name, 0).map_err(|_| invalid(format!("`{name}` must be the number of an item.")))?;
    Ok(id.map(|id| ItemId(id as u64)))
}

/// A call's argument `name` as a boolean, false if not given.
pub(super) fn flag(arguments: &Map<String, Value>, name: &str) -> Result<bool, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(invalid(format!("`{name}` must be true or false."))),
    }
}

/// A call's argument `name` as an object, empty if not given.
pub(super) fn object(arguments: &Map<String, Value>, name: &str) -> Result<Map<String, Value>, Failure> {
    let not_one = || invalid(format!("`{name}` must be an object."));
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(object)) => Ok(object.clone()),
        // Some programs send an object argument as its JSON text.
        Some(Value::String(text)) => serde_json::from_str(text).map_err(|_| not_one()),
        Some(_) => Err(not_one()),
    }
}

/// How long a call that waits waits: its argument `timeoutMs`, from 1 to `most`, or `default` if not given.
pub(super) fn timeout(arguments: &Map<String, Value>, default: Duration, most: Duration) -> Duration {
    match arguments.get("timeoutMs").and_then(Value::as_f64) {
        Some(millis) if millis.is_finite() => Duration::from_millis(millis.clamp(1.0, most.as_millis() as f64) as u64),
        _ => default,
    }
}

/// A call's argument `runtimeMode`, if given and not `inherit`.
pub(super) fn runtime_mode(arguments: &Map<String, Value>) -> Result<Option<RuntimeMode>, Failure> {
    let modes: Vec<&str> = std::iter::once("inherit").chain(RuntimeMode::ALL.map(mode_name)).collect();
    let mode = one_of(arguments, "runtimeMode", &modes)?;
    Ok(RuntimeMode::ALL.into_iter().find(|known| Some(mode_name(*known)) == mode))
}

/// A call's argument `interactionMode` as whether to plan first, if given and not `inherit`.
pub(super) fn interaction_mode(arguments: &Map<String, Value>) -> Result<Option<bool>, Failure> {
    Ok(match one_of(arguments, "interactionMode", &["inherit", "default", "plan"])? {
        Some("plan") => Some(true),
        Some("default") => Some(false),
        _ => None,
    })
}

/// What the action a call names needs: its argument `name`, which it lacks, as T3 Code says.
pub(super) fn needed<T>(given: Option<T>, name: &str) -> Result<T, Failure> {
    given.ok_or_else(|| invalid(format!("This action needs `{name}`.")))
}
