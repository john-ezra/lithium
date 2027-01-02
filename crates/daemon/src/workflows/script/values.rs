//! Plain data between a script and Lithium: what an agent answered, and the named values one workflow hands another.

use super::super::record::Values;
use super::{DEEPEST, said};
use mlua::{Lua, Table, Value};
use serde_json::{Number, Value as Json};
use std::collections::BTreeMap;

/// In bytes of the JSON they are kept as: that of a file a script reads, since either is held by the run's record.
const MOST: usize = 256 << 10;

const NAMED: &str = "values must be a table of named values, as {pull = 1052, left = {\"docs\"}}";

/// Takes nothing it would have to change or leave out, since the other script would then be given something else than
/// this one wrote, and nothing would say so. The error says which value is wrong, by its place.
pub(super) fn read(given: Value) -> Result<Option<Values>, String> {
    let given = match given {
        Value::Nil => return Ok(None),
        Value::Table(given) => given,
        other => return Err(format!("{NAMED}, not a {}", other.type_name())),
    };
    match (Reading { left: MOST }).table(&given, "values", 0)? {
        Json::Object(values) => Ok(Some(values)),
        Json::Array(list) if list.is_empty() => Ok(Some(Values::new())),
        _ => Err(format!("{NAMED}, not a list")),
    }
}

/// As the script holds it.
pub(super) fn plain(lua: &Lua, value: Json) -> mlua::Result<Value> {
    Ok(match value {
        Json::Null => Value::Nil,
        Json::Bool(value) => Value::Boolean(value),
        Json::Number(number) => match number.as_i64() {
            Some(whole) => Value::Integer(whole),
            None => Value::Number(number.as_f64().unwrap_or(f64::NAN)),
        },
        Json::String(text) => Value::String(lua.create_string(text)?),
        Json::Array(values) => {
            let list = lua.create_table()?;
            for value in values {
                list.raw_push(plain(lua, value)?)?;
            }
            Value::Table(list)
        }
        Json::Object(fields) => {
            let table = lua.create_table()?;
            for (name, value) in fields {
                table.raw_set(name, plain(lua, value)?)?;
            }
            Value::Table(table)
        }
    })
}

struct Reading {
    /// Of [`MOST`]. Counted as it reads, since a few tables that hold each other many times over are small in Lua and
    /// without end here.
    left: usize,
}

impl Reading {
    /// `at` names the value's place, for the error.
    fn value(&mut self, value: Value, at: &str, depth: usize) -> Result<Json, String> {
        let plain = match value {
            Value::Boolean(value) => Json::Bool(value),
            Value::Integer(number) => Json::from(number),
            Value::Number(number) => Number::from_f64(number)
                .map(Json::Number)
                .ok_or_else(|| format!("{at} is {number}, and a number here must be finite"))?,
            Value::String(text) => match text.to_str() {
                Ok(text) => Json::from(&*text),
                Err(_) => return Err(format!("{at} is not text, as its bytes are not UTF-8")),
            },
            Value::Table(table) => return self.table(&table, at, depth),
            other => {
                return Err(format!(
                    "{at} is a {}. Values are text, numbers, true and false, and lists and tables of those",
                    other.type_name()
                ));
            }
        };
        self.count(plain.to_string().len())?;
        Ok(plain)
    }

    fn table(&mut self, table: &Table, at: &str, depth: usize) -> Result<Json, String> {
        if depth == DEEPEST {
            return Err(format!("{at} is more than {DEEPEST} tables deep"));
        }
        self.count(2)?;
        let pairs: Vec<(Value, Value)> = table.pairs().collect::<mlua::Result<_>>().map_err(|error| said(&error))?;
        let listed: Vec<Value> = table.sequence_values().collect::<mlua::Result<_>>().map_err(|error| said(&error))?;
        if listed.len() == pairs.len() {
            let values =
                (1..).zip(listed).map(|(number, value)| self.value(value, &format!("{at}[{number}]"), depth + 1));
            return values.collect::<Result<_, _>>().map(Json::Array);
        }
        let named = pairs.into_iter().map(|(name, value)| Some((name.as_string()?.to_str().ok()?.to_owned(), value)));
        // In the order of their names, so that of two mistakes the same one is told each time.
        let Some(named) = named.collect::<Option<BTreeMap<String, Value>>>() else {
            return Err(match depth {
                0 => format!("{NAMED}, and every name in it text"),
                _ => format!("{at} must be a list with no nil in it, or a table whose every name is text"),
            });
        };
        let mut values = Values::new();
        for (name, value) in named {
            self.count(name.len() + 3)?;
            let value = self.value(value, &format!("{at}.{name}"), depth + 1)?;
            values.insert(name, value);
        }
        Ok(Json::Object(values))
    }

    /// With the comma after it.
    fn count(&mut self, bytes: usize) -> Result<(), String> {
        self.left = self.left.checked_sub(bytes + 1).ok_or_else(|| {
            format!("values hold more than {} KB. Write what is long to a file and give its path", MOST >> 10)
        })?;
        Ok(())
    }
}
