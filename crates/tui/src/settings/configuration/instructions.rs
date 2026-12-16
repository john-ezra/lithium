use super::{Action, Line, choice};
use crate::accounts::provider_name;
use crate::fit::{one_line, pre_wrapped, wrapped};
use lithium_client::data::{InstructionPreview, InstructionState};
use opentui::prelude::App;

pub(super) fn choices(app: &App, lines: &mut Vec<Line>, width: usize, previews: &[InstructionPreview]) {
    if previews.is_empty() {
        return;
    }
    lines.push(Line::Heading("Native instructions".into()));
    let note = "Selecting a document leaves links in place. Review each harness to change its link.";
    lines.extend(wrapped(app, note, width).into_iter().map(Line::Said));
    for (i, preview) in previews.iter().enumerate() {
        let (label, linked) = match &preview.state {
            InstructionState::Available { .. } => ("Not linked", false),
            InstructionState::Existing { .. } => ("Linked · Manual", true),
            InstructionState::Blocked(_) | InstructionState::Managed { blocked_by: Some(_), .. } => {
                ("Blocked · Review", false)
            }
            InstructionState::Managed { document, .. } if Some(document) == preview.selected.as_ref() => {
                ("Linked · Managed", true)
            }
            InstructionState::Managed { .. } => ("Previous document", false),
        };
        lines.push(choice(Action::ReviewInstructions(i), provider_name(preview.harness.id()), label, linked));
    }
}

pub(super) fn review(app: &App, lines: &mut Vec<Line>, width: usize, i: usize, preview: &InstructionPreview) {
    let say = |lines: &mut Vec<Line>, text: &str| {
        lines.extend(pre_wrapped(app, &one_line(app, text), width).into_iter().map(Line::Said));
    };
    lines.push(Line::Heading(format!("{} instructions", provider_name(preview.harness.id()))));
    lines.push(choice(Action::ReviewInstructions(i), "Back", "Keep as is", false));
    if let Some(selected) = &preview.selected {
        say(lines, &format!("Selected · {selected}"));
    } else {
        say(lines, "Select a Markdown document to share.");
    }
    let (location, action) = match &preview.state {
        InstructionState::Available { location } => (location, Some("Link instructions")),
        InstructionState::Existing { location } => {
            say(
                lines,
                "Your existing link works as is. If you let Lithium manage it, switching or removing the link still requires your approval.",
            );
            (location, Some("Manage existing link"))
        }
        InstructionState::Managed { location, document, blocked_by } => {
            if let Some(path) = blocked_by {
                say(lines, &format!("Another native file blocks sharing · {path}"));
                say(lines, &format!("Managed link · {location} → {document}"));
                lines.push(choice(Action::NativeInstructions(false), "Remove link", "Keep both documents", false));
                return;
            }
            if Some(document) == preview.selected.as_ref() {
                (location, None)
            } else {
                say(lines, &format!("Current link · {document}"));
                (location, Some("Switch to selected document"))
            }
        }
        InstructionState::Blocked(reason) => {
            say(lines, reason);
            return;
        }
    };
    let label = if action.is_none() { "Linked" } else { "Native file" };
    say(lines, &format!("{label} · {location}"));
    say(
        lines,
        "Edits through this link change the shared document for every harness using it. The link keeps working after you disconnect or remove Lithium.",
    );
    if let Some(label) = action.filter(|_| preview.selected.is_some()) {
        let detail = match preview.state {
            InstructionState::Existing { .. } => "Keep current link",
            _ => "Use in new sessions",
        };
        lines.push(choice(Action::NativeInstructions(true), label, detail, false));
    }
    if matches!(preview.state, InstructionState::Managed { .. }) {
        lines.push(choice(Action::NativeInstructions(false), "Remove link", "Keep the document", false));
    }
}
