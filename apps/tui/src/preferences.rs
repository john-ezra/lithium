use crate::fit::printable_line;
use lithium_client::data::{Preference, PreferenceAction, PreferenceStatus};
use lithium_client::link::Link;
use lithium_client::pairing::{NOT_ASKED, answered};
use lithium_client::response::machines::MachinesResponse;
use std::path::Path;

pub const HELP: &str = "\
Usage: lithium preferences [show [<machine>]]
       lithium preferences group <key> <value>
       lithium preferences preset <name> <key> <value|inherit>
       lithium preferences follow <name> [<machine>]
       lithium preferences detach [<machine>]
       lithium preferences remove <name>
       lithium preferences override <key> <value>
       lithium preferences reset <key>

  tool-calls       show-all, hide-successful, hide-all, zen
  loaded-skills    show, hide
  thread-width     readable, full
  projects         active, all

A preset follows group defaults until you set a value. Editing it updates
every machine using it. Machine overrides take precedence. Override and
reset act here, even with the hub offline. Other changes need the hub.";

pub type Command = (Option<String>, PreferenceAction);

pub fn command(args: &[&str]) -> Result<Command, String> {
    use PreferenceAction::*;
    let here = |action| Ok((None, action));
    match args {
        [] | ["show"] => here(Show),
        ["show", machine] => Ok((Some((*machine).into()), Show)),
        ["group", key, word] => here(Group { key: key.parse()?, value: (*word).into() }),
        ["preset", name, key, word] => here(Preset {
            name: (*name).into(),
            key: key.parse()?,
            value: (*word != "inherit").then(|| (*word).into()),
        }),
        ["follow", name, rest @ ..] if rest.len() <= 1 => {
            Ok((rest.first().map(|m| (*m).into()), Follow { name: Some((*name).into()) }))
        }
        ["detach", rest @ ..] if rest.len() <= 1 => Ok((rest.first().map(|m| (*m).into()), Follow { name: None })),
        ["remove", name] => here(Remove { name: (*name).into() }),
        ["override", key, word] => here(Local { key: key.parse()?, value: Some((*word).into()) }),
        ["reset", key] => here(Local { key: key.parse()?, value: None }),
        _ => Err("Unknown preference or missing argument".into()),
    }
}

pub async fn run((machine, action): Command, path: &Path) -> Result<String, String> {
    let mut link = Link::connect_for_machines(path).await.map_err(|error| error.to_string())?;
    let name = machine.as_deref().map_or_else(|| "This machine".into(), printable_line);
    match answered(link.preferences(machine, action).await)? {
        MachinesResponse::Preferences(status) => Ok(describe(&name, *status)),
        _ => Err(NOT_ASKED.into()),
    }
}

fn describe(name: &str, status: PreferenceStatus) -> String {
    let profile = status.profile;
    let mut lines = vec![match &profile.preset {
        Some((preset, _)) => format!("{name} · Following {}", printable_line(preset)),
        None => format!("{name} · No preset"),
    }];
    let effective = profile.effective();
    for key in Preference::ALL {
        let desired = effective.get(key).unwrap_or_default();
        let report = match profile.confirmed.and_then(|values| values.get(key)) {
            Some(word) if word == desired => "confirmed".into(),
            Some(word) => format!("pending, last confirmed {word}"),
            None => "unconfirmed".into(),
        };
        let source = printable_line(&profile.source(key));
        let group = profile.group.get(key).unwrap_or_default();
        lines.push(format!("{:<15} {desired} · {source} · {report} · group {group}", key.name()));
    }
    if !status.presets.is_empty() {
        lines.push("\nPresets".into());
        for (name, values) in status.presets {
            let set = Preference::ALL
                .into_iter()
                .filter_map(|key| Some(format!("{} {}", key.name(), values.get(key)?)))
                .collect::<Vec<_>>();
            let settings = if set.is_empty() { "Group defaults".into() } else { set.join(", ") };
            lines.push(format!("{} · {settings}", printable_line(&name)));
        }
    }
    lines.join("\n")
}
