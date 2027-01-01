//! The shape a script names for an agent's answer, and whether what the agent handed in has it. It is written as the
//! answer itself would be, with what may stand in each place where the value would.

use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// In characters, of what an agent is told is wrong with an answer.
const TOLD: usize = 2_000;

/// An answer, whose fields are named at its top. The digest of a call holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Shape(pub(super) BTreeMap<String, Part>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Part {
    String,
    Number,
    Boolean,
    OneOf(Vec<String>),
    List(Box<Part>),
    Table(BTreeMap<String, Part>),
}

impl Shape {
    /// The error is all that is wrong, in words for the agent.
    pub(super) fn check(&self, answer: &Map<String, Value>) -> Result<(), String> {
        let mut wrong = Vec::new();
        fields(&self.0, answer, "", &mut wrong);
        if wrong.is_empty() {
            return Ok(());
        }
        let wrong = wrong.join("\n");
        Err(match wrong.char_indices().nth(TOLD) {
            Some((cut, _)) => format!("{}…", &wrong[..cut]),
            None => wrong,
        })
    }

    /// For the agent, as JSON with a description where each value goes.
    pub(super) fn told(&self) -> String {
        let fields = self.0.iter().map(|(name, part)| (name.clone(), part.told())).collect();
        format!("{:#}", Value::Object(fields))
    }
}

impl Part {
    fn told(&self) -> Value {
        match self {
            Self::String | Self::Number | Self::Boolean | Self::OneOf(_) => Value::String(self.named()),
            Self::List(each) => Value::Array(vec![each.told()]),
            Self::Table(fields) => {
                Value::Object(fields.iter().map(|(name, part)| (name.clone(), part.told())).collect())
            }
        }
    }

    fn named(&self) -> String {
        match self {
            Self::String => "a string".to_owned(),
            Self::Number => "a number".to_owned(),
            Self::Boolean => "true or false".to_owned(),
            Self::OneOf(choices) => {
                let choices: Vec<String> =
                    choices.iter().map(|choice| Value::from(choice.as_str()).to_string()).collect();
                format!("one of {}", choices.join(", "))
            }
            Self::List(_) => "a list".to_owned(),
            Self::Table(_) => "an object".to_owned(),
        }
    }

    fn check(&self, value: &Value, at: &str, wrong: &mut Vec<String>) {
        match (self, value) {
            (Self::String, Value::String(_)) | (Self::Number, Value::Number(_)) | (Self::Boolean, Value::Bool(_)) => {}
            (Self::OneOf(choices), Value::String(chosen)) if choices.contains(chosen) => {}
            (Self::List(each), Value::Array(values)) => {
                // Numbered from 0, as the JSON the agent wrote is.
                for (number, value) in values.iter().enumerate() {
                    each.check(value, &format!("{at}[{number}]"), wrong);
                }
            }
            (Self::Table(shape), Value::Object(given)) => fields(shape, given, at, wrong),
            _ => wrong.push(format!("`{at}` must be {}, not {}.", self.named(), given(value))),
        }
    }
}

/// Every field is needed, and one the shape does not name is refused, since a misspelled one would otherwise be lost.
fn fields(shape: &BTreeMap<String, Part>, given: &Map<String, Value>, at: &str, wrong: &mut Vec<String>) {
    let place = |name: &str| if at.is_empty() { name.to_owned() } else { format!("{at}.{name}") };
    for (name, part) in shape {
        match given.get(name) {
            Some(value) => part.check(value, &place(name), wrong),
            None => wrong.push(format!("`{}` is missing. It must be {}.", place(name), part.named())),
        }
    }
    for name in given.keys().filter(|name| !shape.contains_key(*name)) {
        wrong.push(format!("`{}` is not in the shape.", place(name)));
    }
}

fn given(value: &Value) -> String {
    const SHOWN: usize = 60;
    match value {
        Value::Array(_) => "a list".to_owned(),
        Value::Object(_) => "an object".to_owned(),
        value => {
            let value = value.to_string();
            match value.char_indices().nth(SHOWN) {
                Some((cut, _)) => format!("{}…", &value[..cut]),
                None => value,
            }
        }
    }
}
