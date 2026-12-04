//! A form `agy` asks the user to fill in, through the protocol's elicitation, put to the user as questions. Its
//! `ask_question` tool sends each question as a field `qN`, of one choice or several, its question in the field's
//! title, beside a text field `qN_other` for an answer in the user's own words.

use agent_client_protocol_schema::v1::{
    CreateElicitationResponse, ElicitationAcceptAction, ElicitationAction, ElicitationContentValue,
};
use lithium_protocol::{Choice, Question, Reply};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// Each question's field, in the order the questions are asked.
#[derive(Debug)]
pub(crate) struct Form(Vec<Field>);

#[derive(Debug)]
struct Field {
    key: String,
    kind: Kind,
    /// What each choice gives the field, in the order of the question's choices.
    values: Vec<String>,
    /// The field that takes the user's own words in place of a choice, where the form has one.
    other: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Text,
    Number,
    Integer,
    Boolean,
    Choice,
    Several,
}

/// `None` for a form Lithium cannot put as questions: a page to visit, or a field of a kind the protocol does not name.
pub(crate) fn read(params: &Value) -> Option<(Vec<Question>, Form)> {
    if params["mode"] != "form" {
        return None;
    }
    let message = text(&params["message"]).unwrap_or_default();
    let properties = params["requestedSchema"]["properties"].as_object()?;
    let required = |key: &str| {
        let listed = params["requestedSchema"]["required"].as_array();
        listed.is_some_and(|required| required.iter().any(|listed| listed == key))
    };
    let mut fields = Vec::new();
    for (key, property) in properties {
        let (kind, choices) = field(property)?;
        fields.push((key.clone(), property, kind, choices));
    }
    let other_of = |key: &str| {
        let words_go_to = [format!("{key}__other"), format!("{key}_other")];
        words_go_to.into_iter().find(|other| {
            !required(other) && fields.iter().any(|(key, _, kind, _)| key == other && *kind == Kind::Text)
        })
    };
    // A choice the form requires takes no words in its place.
    let mut others: HashMap<String, String> = (fields.iter())
        .filter(|(key, _, kind, _)| matches!(kind, Kind::Choice | Kind::Several) && !required(key))
        .filter_map(|(key, ..)| Some((key.clone(), other_of(key)?)))
        .collect();
    let mut asked: Vec<_> = fields.into_iter().filter(|(key, ..)| !others.values().any(|other| other == key)).collect();
    // `agy` names its fields q1, q2, and on; a map may hold them as q1, q10, q2.
    let numbered = |key: &str| key.strip_prefix('q').and_then(|number| number.parse::<u32>().ok());
    if asked.iter().all(|(key, ..)| numbered(key).is_some()) {
        asked.sort_by_key(|(key, ..)| numbered(key));
    }
    let mut questions = Vec::new();
    let mut form = Vec::new();
    for (at, (key, property, kind, choices)) in asked.into_iter().enumerate() {
        let (title, description) = (text(&property["title"]), text(&property["description"]));
        questions.push(Question {
            header: match (&title, &description) {
                (Some(title), Some(_)) => title.clone(),
                _ => format!("Question {}", at + 1),
            },
            text: description.or(title).unwrap_or_else(|| message.clone()),
            choices: choices
                .iter()
                .map(|(label, _)| Choice { label: label.clone(), description: String::new() })
                .collect(),
            several: kind == Kind::Several,
        });
        let (values, other) = (choices.into_iter().map(|(_, value)| value).collect(), others.remove(&key));
        form.push(Field { key, kind, values, other });
    }
    Some((questions, Form(form)))
}

/// The field's kind, and its choices' labels and values.
fn field(property: &Value) -> Option<(Kind, Vec<(String, String)>)> {
    let choices =
        |property: &Value| match (property["enum"].as_array(), property.get("oneOf").or(property.get("anyOf"))) {
            (Some(values), _) => {
                values.iter().map(|value| value.as_str().map(|value| (value.to_owned(), value.to_owned()))).collect()
            }
            (None, Some(Value::Array(titled))) => titled
                .iter()
                .map(|choice| {
                    let value = choice["const"].as_str()?.to_owned();
                    Some((text(&choice["title"]).unwrap_or_else(|| value.clone()), value))
                })
                .collect(),
            _ => Some(Vec::new()),
        };
    let kind = property["type"].as_str()?;
    Some(match kind {
        "string" => match choices(property)? {
            choices if choices.is_empty() => (Kind::Text, choices),
            choices => (Kind::Choice, choices),
        },
        "array" => match choices(&property["items"])? {
            choices if choices.is_empty() => return None,
            choices => (Kind::Several, choices),
        },
        "boolean" => {
            (Kind::Boolean, vec![("Yes".to_owned(), "true".to_owned()), ("No".to_owned(), "false".to_owned())])
        }
        "number" => (Kind::Number, Vec::new()),
        "integer" => (Kind::Integer, Vec::new()),
        _ => return None,
    })
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

impl Form {
    /// One reply for each question, in their order. Words in reply to a question with choices go to the field the form
    /// keeps for them, where it has one, and otherwise as the field's own answer, as typed.
    pub(crate) fn filled(&self, replies: &[Reply]) -> CreateElicitationResponse {
        let mut content = BTreeMap::new();
        for (field, reply) in self.0.iter().zip(replies) {
            let (key, value) = match reply {
                Reply::Chose(chosen) => {
                    let mut values = chosen.iter().filter_map(|&at| field.values.get(at as usize).cloned());
                    let value = match field.kind {
                        Kind::Several => ElicitationContentValue::StringArray(values.collect()),
                        Kind::Boolean => ElicitationContentValue::Boolean(values.next().as_deref() == Some("true")),
                        _ => ElicitationContentValue::String(values.next().unwrap_or_default()),
                    };
                    (&field.key, value)
                }
                Reply::Wrote(words) => (field.other.as_ref().unwrap_or(&field.key), field.typed(words)),
            };
            content.insert(key.clone(), value);
        }
        let accepted = ElicitationAcceptAction::new().content(content);
        CreateElicitationResponse::new(ElicitationAction::Accept(accepted))
    }

    /// For a form left unanswered, as when the turn is interrupted.
    pub(crate) fn cancelled() -> CreateElicitationResponse {
        CreateElicitationResponse::new(ElicitationAction::Cancel)
    }

    /// For a form that cannot be put to the user.
    pub(crate) fn declined() -> CreateElicitationResponse {
        CreateElicitationResponse::new(ElicitationAction::Decline)
    }
}

impl Field {
    /// A number where the field asks for one and the words are one, and otherwise the words as typed.
    fn typed(&self, words: &str) -> ElicitationContentValue {
        let number = words.trim();
        match self.kind {
            Kind::Integer => number.parse().map(ElicitationContentValue::Integer).ok(),
            Kind::Number => number.parse().map(ElicitationContentValue::Number).ok(),
            _ => None,
        }
        .unwrap_or_else(|| ElicitationContentValue::String(words.to_owned()))
    }
}
