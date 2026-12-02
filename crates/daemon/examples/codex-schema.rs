//! Prints the part of Codex's app-server schema that Lithium speaks, for `bin/codex-schema`, which gives it the
//! folder `codex app-server generate-json-schema` wrote and what `codex --version` said. Each union of messages
//! keeps only the methods Lithium speaks, the definitions Lithium reads or writes whole are added, and so is every
//! definition those refer to, however deeply.
//!
//! cargo run --example codex-schema -- <folder> <version>
//!
//! It exits 1 only when the schema lacks a method or definition Lithium speaks, which `bin/codex-schema` reports as
//! the types no longer matching; when it cannot read the schema at all it exits 2, which compares nothing.

use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// The unions of messages, each with the methods of it that Lithium speaks.
const UNIONS: &[(&str, &[&str])] = &[
    (
        "ClientRequest",
        &[
            "initialize",
            "account/read",
            "account/rateLimits/read",
            "model/list",
            "thread/start",
            "thread/resume",
            "thread/revert",
            "turn/start",
            "turn/steer",
            "turn/interrupt",
            "thread/compact/start",
            "thread/goal/get",
            "thread/goal/set",
            "thread/goal/clear",
            "skills/list",
        ],
    ),
    ("ClientNotification", &["initialized"]),
    (
        "ServerRequest",
        &[
            "item/commandExecution/requestApproval",
            "item/fileChange/requestApproval",
            "item/permissions/requestApproval",
            "mcpServer/elicitation/request",
        ],
    ),
    (
        "ServerNotification",
        &[
            "turn/started",
            "turn/completed",
            "item/started",
            "item/completed",
            "item/agentMessage/delta",
            "item/reasoning/summaryTextDelta",
            "item/reasoning/summaryPartAdded",
            "error",
            "serverRequest/resolved",
            "account/rateLimits/updated",
            "thread/settings/updated",
            "thread/goal/updated",
            "thread/goal/cleared",
            "thread/tokenUsage/updated",
        ],
    ),
];

/// The answers Lithium reads or writes, which the unions do not name.
const ANSWERS: &[&str] = &[
    "InitializeResponse",
    "v2/GetAccountResponse",
    "v2/GetAccountRateLimitsResponse",
    "v2/ModelListResponse",
    "v2/SkillsListResponse",
    "v2/ThreadGoalGetResponse",
    "v2/ThreadGoalSetResponse",
    "v2/ThreadGoalClearResponse",
    "v2/ThreadStartResponse",
    "v2/ThreadResumeResponse",
    "v2/TurnStartResponse",
    "CommandExecutionRequestApprovalResponse",
    "FileChangeRequestApprovalResponse",
    "PermissionsRequestApprovalResponse",
    "McpServerElicitationRequestResponse",
    "JSONRPCError",
];

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [folder, version] = &arguments[..] else {
        eprintln!("usage: codex-schema <folder codex wrote its schema to> <codex's version>");
        std::process::exit(2);
    };
    let path = std::path::Path::new(folder).join("codex_app_server_protocol.schemas.json");
    let read = std::fs::read_to_string(&path).map_err(|error| error.to_string());
    let bundle: Value =
        read.and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string())).unwrap_or_else(|error| {
            eprintln!("codex-schema: cannot read {}: {error}", path.display());
            std::process::exit(2);
        });

    let mut kept = Map::new();
    let mut wanted: Vec<String> = ANSWERS.iter().map(|name| name.to_string()).collect();
    for (union, methods) in UNIONS {
        let mut definition = find(&bundle, union).clone();
        let branches = definition["oneOf"].as_array_mut().expect("a union of messages is a oneOf");
        branches.retain(|branch| methods.contains(&branch["properties"]["method"]["enum"][0].as_str().unwrap_or("")));
        let found: BTreeSet<_> =
            branches.iter().map(|branch| branch["properties"]["method"]["enum"][0].as_str().unwrap()).collect();
        for method in *methods {
            if !found.contains(method) {
                eprintln!("codex-schema: this Codex has no method {method} in {union}");
                std::process::exit(1);
            }
        }
        wanted.extend(refs(&definition));
        put(&mut kept, union, definition);
    }
    while let Some(name) = wanted.pop() {
        if get(&kept, &name).is_some() {
            continue;
        }
        let definition = find(&bundle, &name).clone();
        wanted.extend(refs(&definition));
        put(&mut kept, &name, definition);
    }
    let mut subset = json!({"codex": version, "definitions": kept});
    sorted(&mut subset);
    println!("{}", serde_json::to_string_pretty(&subset).unwrap());
}

/// Puts every object's members within `value` in name order, so that the same schema is always written the same,
/// whichever order a build of `serde_json` keeps members in.
fn sorted(value: &mut Value) {
    match value {
        Value::Object(members) => {
            members.sort_keys();
            members.values_mut().for_each(sorted);
        }
        Value::Array(values) => values.iter_mut().for_each(sorted),
        _ => {}
    }
}

/// The definition `name`, such as `v2/Thread`, in the bundle, or else the tool stops saying it is missing.
fn find<'a>(bundle: &'a Value, name: &str) -> &'a Value {
    let pointer = format!("/definitions/{name}");
    bundle.pointer(&pointer).unwrap_or_else(|| {
        eprintln!("codex-schema: this Codex's schema has no definition {name}");
        std::process::exit(1);
    })
}

fn get<'a>(kept: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    match name.split_once('/') {
        Some((group, name)) => kept.get(group)?.get(name),
        None => kept.get(name),
    }
}

fn put(kept: &mut Map<String, Value>, name: &str, definition: Value) {
    match name.split_once('/') {
        Some((group, name)) => {
            let group = kept.entry(group).or_insert_with(|| json!({}));
            group.as_object_mut().expect("a group of definitions is an object").insert(name.to_owned(), definition);
        }
        None => {
            kept.insert(name.to_owned(), definition);
        }
    }
}

/// The names of the definitions `schema` refers to, as `v2/Thread` for `#/definitions/v2/Thread`.
fn refs(schema: &Value) -> Vec<String> {
    let mut found = Vec::new();
    let mut looking = vec![schema];
    while let Some(schema) = looking.pop() {
        match schema {
            Value::Object(members) => {
                if let Some(Value::String(target)) = members.get("$ref") {
                    found.push(target.strip_prefix("#/definitions/").expect("refs are to definitions").to_owned());
                }
                looking.extend(members.values());
            }
            Value::Array(values) => looking.extend(values),
            _ => {}
        }
    }
    found
}
