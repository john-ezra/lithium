//! The agent proposes a project setup. Only a connected user can accept it or supply a value.
use super::Caller;
use super::arguments::{flag, invalid, number, text};
use super::mcp::{Access, CallFuture, Failure, Tool};
use crate::private_files;
use crate::private_prompt::{PrivatePrompt, ask};
use crate::setup::AskedBy;
use crate::thread::Thread;
use lithium_protocol::environment::{
    EnvironmentAction, EnvironmentCheckout, EnvironmentChoices, ProjectEnvironment, suggested_file,
};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::Arc;

pub(super) const ENVIRONMENT: Tool = Tool {
    name: "project_environment",
    title: "Inspect or propose a project environment",
    description: "With no arguments, lists this project's private file candidates, checkouts and sync status. Give files to propose adding them to new worktrees, plus environmentId to include a linked checkout in the shared project environment. The user reviews the complete file and machine list. Check statusThere before setup, repeat the same call if pending. No file contents. Use request_secret for a missing value.",
    input: || {
        json!({
            "type":"object",
            "properties":{
                "files":{"type":"array","items":{"type":"string"},"maxItems":200,"description":"Relative paths to add. In a repository Git must ignore them. For first-time sharing, omit to propose common environment files. Without a linked checkout, new files stay local."},
                "environmentId":{"type":"string","description":"Also include this machine from environment_links. Use project_checkout first if missing."},
                "projectId":{"type":"integer","description":"The checkout there, required if several match."}
            },
            "additionalProperties":false
        })
    },
    access: Access::Acts,
    open_world: true,
    call: propose,
};

pub(super) const SECRET: Tool = Tool {
    name: "request_secret",
    title: "Ask for a project secret",
    description: "Ask the user to enter one secret in a masked dialog. Lithium saves it in a private project file and the requesting worktree. Returns status only. Never put a secret in a message, command, or tool argument.",
    input: || {
        json!({
            "type":"object",
            "properties":{
                "name":{"type":"string","description":"Environment variable name."},
                "replace":{"type":"boolean","description":"Ask to replace an existing value. Otherwise returns alreadySet without asking."},
                "file":{"type":"string","description":"Relative .env, .env.*, or .dev.vars path. Defaults to .env."},
                "reason":{"type":"string","description":"Why the project needs this value."}
            },
            "required":["name","reason"],"additionalProperties":false
        })
    },
    access: Access::Acts,
    open_world: false,
    call: secret,
};

fn failed(message: String) -> Failure {
    Failure { code: "project_environment", message }
}

fn active(caller: &Caller) -> Result<Arc<Thread>, Failure> {
    let thread = caller.thread(caller.thread)?;
    if !thread.turn_running() || !AskedBy::agent(&caller.held()?).runs_setup() {
        return Err(Failure {
            code: "capability_denied",
            message: "Project setup requires a full access turn outside plan mode.".into(),
        });
    }
    let project = caller.daemon.project(thread.project()).ok_or_else(|| failed("Choose a project first.".into()))?;
    if project.folder != thread.folder()
        && !caller.daemon.served(caller.thread).is_some_and(|here| here.origin.worktree.is_some())
    {
        return Err(failed("Open a project or one of its worktrees first.".into()));
    }
    Ok(thread)
}

fn label(at: &EnvironmentCheckout) -> String {
    format!("{} (project {})", at.machine.as_deref().unwrap_or("This machine"), at.id.project.0)
}

fn recipients(view: &ProjectEnvironment, choices: &EnvironmentChoices) -> Result<String, Failure> {
    choices
        .shared
        .participants
        .iter()
        .map(|id| {
            view.checkouts
                .iter()
                .find(|at| at.id == *id)
                .map(label)
                .ok_or_else(|| failed("Refresh the group before sharing these files.".into()))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|names| names.join(", "))
}

fn report(view: &ProjectEnvironment) -> Value {
    let checkouts = view.checkouts.iter().map(|at| json!({
        "environmentId": at.machine, "projectId": at.id.project, "here": at.id == view.here, "enabled": at.available,
        "participating": view.choices.shared.participants.contains(&at.id),
    })).collect::<Vec<_>>();
    json!({
        "folder": view.folder, "registeredWithHub":view.grouped, "checkouts": checkouts, "ignoredFiles":view.candidates,
        "sharedFiles":view.choices.shared.files, "localOnly":view.choices.local, "statusHere":view.status,
    })
}

async fn with_destination(
    caller: &Caller,
    view: &ProjectEnvironment,
    destination: Option<&EnvironmentCheckout>,
) -> Value {
    let mut result = report(view);
    if let Some(project) = caller.daemon.project(view.here.project) {
        result["project"] = json!({
            "name": project.title,
            "projectId": project.id,
            "worktreeSetup":project.setup().map(|action|json!({"name":action.name,"agentWaits":action.agent_waits})),
        });
    }
    if let Some(at) = destination {
        match caller.daemon.machines.destination_status(at, view).await {
            Ok(status) => result["statusThere"] = json!(status),
            Err(why) => result["pending"] = json!(why),
        }
    }
    result
}

fn propose(caller: Caller, args: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let thread = active(&caller)?;
        let machines = &caller.daemon.machines;
        let project = thread.project();
        let target = text(&args, "environmentId", 256)?;
        let project_id = number(&args, "projectId", 0)?;
        if target.is_none() && project_id.is_some() {
            return Err(invalid("Choose an environmentId for the checkout.".into()));
        }
        let mut files = args
            .get("files")
            .map(|v| serde_json::from_value::<Vec<String>>(v.clone()))
            .transpose()
            .map_err(|_| invalid("Choose a list of relative file paths.".into()))?
            .unwrap_or_default();
        if files.len() > 200 {
            return Err(invalid("Choose up to 200 paths.".into()));
        }
        for file in &files {
            private_files::validate(file).map_err(invalid)?;
        }
        let view = machines.environment(project, EnvironmentAction::Inspect).await.map_err(failed)?;
        let mut choices = view.choices.clone();
        let mut destination = None;
        if let Some(machine) = target {
            machines
                .agents_may_work(&machine)
                .map_err(failed)?
                .map_err(|_| failed("This machine cannot start work there.".into()))?;
            let matches = view
                .checkouts
                .iter()
                .filter(|at| {
                    at.machine.as_ref() == Some(&machine)
                        && at.available
                        && project_id.is_none_or(|id| at.id.project.0 == id as u64)
                })
                .collect::<Vec<_>>();
            let at = match matches.as_slice() {
                [at] => at,
                [] => return Err(failed("The hub has no matching enabled checkout yet. Check project_checkout and refresh after registration.".into())),
                _ => return Err(invalid("Several checkouts match. Supply the projectId there.".into())),
            };
            if !args.contains_key("files") && choices.shared.files.is_empty() {
                files.extend(
                    view.candidates
                        .iter()
                        .filter(|file| suggested_file(file) && !choices.local.contains(*file))
                        .cloned(),
                );
            }
            if files.is_empty() && choices.shared.files.is_empty() {
                return Ok(with_destination(&caller, &view, None).await);
            }
            destination = Some(*at);
            choices.shared.participants.extend([at.id.clone(), view.here.clone()]);
            for file in files {
                choices.local.remove(&file);
                choices.shared.files.insert(file);
            }
        } else {
            for file in files {
                if !choices.shares(&view.here, &file) {
                    choices.local.insert(file);
                }
            }
        }
        if choices == view.choices {
            return Ok(with_destination(&caller, &view, destination).await);
        }
        let mut description = format!("Checkout\n{}\n", view.folder);
        if !choices.shared.participants.is_empty() {
            description
                .push_str(&format!("\nShare current and future changes between {}\n", recipients(&view, &choices)?));
            for file in &choices.shared.files {
                description.push_str(&format!("  {file}\n"));
            }
        }
        if !choices.local.is_empty() {
            description.push_str("\nKeep only in this checkout and its new worktrees\n");
            for file in &choices.local {
                description.push_str(&format!("  {file}\n"));
            }
        }
        description
            .push_str("\nNew worktrees receive copies before setup. Commands and agents there can read these files.");
        let prompt = PrivatePrompt { title: "Set up project environment".into(), description, secret: false };
        if ask(&thread, prompt).await.map_err(failed)?.is_none() {
            return Ok(json!({"approved":false}));
        }
        active(&caller)?;
        let action = EnvironmentAction::Save { expected: view.choices, choices };
        let saved = machines.environment(project, action).await.map_err(failed)?;
        let mut result = with_destination(&caller, &saved, destination).await;
        result["approved"] = json!(true);
        Ok(result)
    })
}

fn secret(caller: Caller, args: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let thread = active(&caller)?;
        if args.keys().any(|key| !matches!(key.as_str(), "name" | "file" | "reason" | "replace")) {
            return Err(invalid(
                "Supply only name, file, reason and optional replace. The user enters the value privately.".into(),
            ));
        }
        let file = text(&args, "file", 4095)?.unwrap_or_else(|| ".env".into());
        let name = text(&args, "name", 256)?.ok_or_else(|| invalid("Supply the variable name.".into()))?;
        private_files::validate_secret(&file, &name).map_err(invalid)?;
        let reason = text(&args, "reason", 512)?
            .filter(|s| !s.trim().is_empty() && !s.contains(char::is_control))
            .ok_or_else(|| invalid("Explain why this key is needed in one line.".into()))?;
        let project = thread.project();
        let machines = &caller.daemon.machines;
        let view = machines.environment(project, EnvironmentAction::Inspect).await.map_err(failed)?;
        let folder = thread.folder();
        let worktree = (folder != view.folder).then_some(Path::new(&folder));
        let git = caller.daemon.git();
        let mut replacing = false;
        for root in [Some(Path::new(&view.folder)), worktree].into_iter().flatten() {
            if let Some(bytes) = private_files::read(git, root, &file).await.map_err(failed)? {
                replacing |= private_files::has_secret(&bytes, &name).map_err(failed)?;
            }
        }
        if replacing && !flag(&args, "replace")? {
            return Ok(json!({"alreadySet":true,"saved":false,"file":file,"name":name}));
        }
        let sharing = if view.choices.shares(&view.here, &file) {
            format!("This file is shared with {}.", recipients(&view, &view.choices)?)
        } else {
            "Local to this checkout and its worktrees.".into()
        };
        let mut description = format!("Agent’s reason\n{reason}\n\nSave {name} in {}/{file}\n", view.folder);
        if worktree.is_some() {
            description.push_str(&format!("Also update {folder}/{file}\n"));
        }
        description.push_str(&format!(
            "{sharing}\nNew worktrees receive a copy. Commands and agents with file access can read the value."
        ));
        let title = if replacing { format!("Replace {name}") } else { format!("Enter {name}") };
        let prompt = PrivatePrompt { title, description, secret: true };
        let Some(value) = ask(&thread, prompt).await.map_err(failed)? else {
            return Ok(json!({"saved":false}));
        };
        active(&caller)?;
        machines.supply_secret(project, view.choices, &file, &name, &value, worktree).await.map_err(failed)?;
        Ok(json!({"saved":true, "file":file, "name":name}))
    })
}
