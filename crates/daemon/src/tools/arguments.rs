//! A refusal here is in words for the model.

use super::mcp::Failure;
use crate::delegation::mode_name;
use lithium_protocol::{ItemId, RuntimeMode, ThreadId};
use serde_json::{Map, Value};
use std::time::Duration;

pub(super) fn invalid(message: impl Into<String>) -> Failure {
    Failure { code: "invalid_request", message: message.into() }
}

pub(super) fn text(arguments: &Map<String, Value>, name: &str, limit: usize) -> Result<Option<String>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.chars().count() <= limit => Ok(Some(text.clone())),
        Some(_) => Err(invalid(format!("`{name}` must be a string of at most {limit} characters."))),
    }
}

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

pub(super) fn number(arguments: &Map<String, Value>, name: &str, least: i64) -> Result<Option<i64>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_i64() {
            Some(number) if number >= least => Ok(Some(number)),
            _ => Err(invalid(format!("`{name}` must be a whole number of at least {least}."))),
        },
    }
}

/// A larger count is cut rather than refused, since some programs hide a maximum from the model.
pub(super) fn count(arguments: &Map<String, Value>, name: &str, default: usize, most: usize) -> Result<usize, Failure> {
    Ok(number(arguments, name, 1)?.map_or(default, |count| usize::try_from(count).unwrap_or(most).min(most)))
}

pub(super) fn thread(arguments: &Map<String, Value>, name: &str) -> Result<Option<ThreadId>, Failure> {
    let id = number(arguments, name, 0).map_err(|_| invalid(format!("`{name}` must be the number of a thread.")))?;
    Ok(id.map(|id| ThreadId(id as u64)))
}

/// A run or a request is named by the item that opened it.
pub(super) fn item(arguments: &Map<String, Value>, name: &str) -> Result<Option<ItemId>, Failure> {
    let id = number(arguments, name, 0).map_err(|_| invalid(format!("`{name}` must be the number of an item.")))?;
    Ok(id.map(|id| ItemId(id as u64)))
}

pub(super) fn opt_flag(arguments: &Map<String, Value>, name: &str) -> Result<Option<bool>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(invalid(format!("`{name}` must be true or false."))),
    }
}

pub(super) fn flag(arguments: &Map<String, Value>, name: &str) -> Result<bool, Failure> {
    Ok(opt_flag(arguments, name)?.unwrap_or(false))
}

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

pub(super) fn timeout(arguments: &Map<String, Value>, default: Duration, most: Duration) -> Duration {
    match arguments.get("timeoutMs").and_then(Value::as_f64) {
        Some(millis) if millis.is_finite() => Duration::from_millis(millis.clamp(1.0, most.as_millis() as f64) as u64),
        _ => default,
    }
}

pub(super) fn runtime_mode(arguments: &Map<String, Value>) -> Result<Option<RuntimeMode>, Failure> {
    let modes: Vec<&str> = std::iter::once("inherit").chain(RuntimeMode::ALL.map(mode_name)).collect();
    let mode = one_of(arguments, "runtimeMode", &modes)?;
    Ok(RuntimeMode::ALL.into_iter().find(|known| Some(mode_name(*known)) == mode))
}

pub(super) fn interaction_mode(arguments: &Map<String, Value>) -> Result<Option<bool>, Failure> {
    Ok(match one_of(arguments, "interactionMode", &["inherit", "default", "plan"])? {
        Some("plan") => Some(true),
        Some("default") => Some(false),
        _ => None,
    })
}

pub(super) fn needed<T>(given: Option<T>, name: &str) -> Result<T, Failure> {
    given.ok_or_else(|| invalid(format!("This action needs `{name}`.")))
}
