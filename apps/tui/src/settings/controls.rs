//! The page and search read all values. Only the control being edited needs a row for each one.
use super::{Act, Choice, Line, Mark};

pub(super) struct Control {
    pub first: Act,
    pub selected: Act,
    pub name: String,
    pub source: Option<String>,
    pub help: String,
}

impl Control {
    pub fn toggle(&self) -> Option<Act> {
        match self.selected {
            Act::Chose(Choice::AgentsStartFast(on)) => Some(Act::Chose(Choice::AgentsStartFast(!on))),
            _ => None,
        }
    }

    pub fn verb(&self) -> &'static str {
        if self.toggle().is_some() { "toggle" } else { "edit" }
    }
}

pub(super) fn compact(lines: &[Line], editing: Option<Act>) -> (Vec<Line>, Vec<Control>) {
    let mut shown = Vec::new();
    let mut controls = Vec::new();
    for block in Line::blocks(lines) {
        let Some(Line::Setting { name, source }) = block.first() else {
            if editing.is_none() {
                shown.extend_from_slice(block);
            }
            continue;
        };
        let values = || {
            block.iter().filter_map(|line| match line {
                Line::Choice { mark: Mark::Act(act), name, chosen, said } => Some((*act, name, *chosen, said)),
                _ => None,
            })
        };
        let Some(first) = values().next() else { continue };
        let (selected, value, _, description) = values().find(|(_, _, chosen, _)| *chosen).unwrap_or(first);
        let help = block
            .iter()
            .filter_map(|line| match line {
                Line::Said(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        let help = if help.is_empty() && editing.is_none() { description.clone() } else { help };
        controls.push(Control { first: first.0, selected, name: name.clone(), source: source.clone(), help });
        if editing == Some(first.0) {
            shown.extend(block.iter().filter(|line| matches!(line, Line::Choice { .. })).cloned());
        } else if editing.is_none() {
            shown.push(Line::Choice {
                mark: Mark::Act(first.0),
                name: name.clone(),
                said: value.clone(),
                chosen: false,
            });
        }
    }
    (shown, controls)
}
