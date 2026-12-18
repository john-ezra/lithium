use super::*;
use crate::linear::issues::relations;

const KINDS: &[&str] = &["blocks", "blockedBy", "related", "duplicate", "duplicatedBy"];

pub(in crate::tools) const RELATIONS: Tool = Tool {
    name: "list_issue_relations",
    title: "List issue links",
    description: "List incoming and outgoing Linear issue links. A duplicate link points to the original issue. \
                  A duplicatedBy link points to a duplicate.",
    input: || object(target_properties(), &[]),
    access: Access::Reads,
    open_world: true,
    call: |caller, arguments| {
        calling(caller, arguments, |linear, context, args| {
            let target = resolve(linear, context, args)?;
            let key = issues::identifier(&target.key).ok_or_else(|| invalid("Pass a Linear issue key."))?;
            let api = linear.api(&context.connected()?.key);
            let links = relations::list(&api, &key).map_err(|r| refused("relations", r))?;
            Ok(json!({"key":key, "relations":links}))
        })
    },
};

pub(in crate::tools) const SET_RELATION: Tool = Tool {
    name: "set_issue_relation",
    title: "Change an issue link",
    description: "Add or remove a link relative to key. Both teams must be selected for this project. \
                  Remove conflicting links first. \
                  Adding duplicate closes key as a duplicate of otherKey. With duplicatedBy, otherKey closes instead. \
                  Linear can move attachments, customer requests, synced Slack threads and related links to the \
                  original. Removing the duplicate link restores the previous status.",
    input: || {
        let mut properties = target_properties();
        properties.remove("url");
        properties.insert("otherKey".into(), json!({"type":"string","minLength":1}));
        properties.insert("action".into(), json!({"type":"string","enum":["add","remove"]}));
        properties.insert("relation".into(), json!({"type":"string","enum":KINDS}));
        object(properties, &["key", "otherKey", "action", "relation"])
    },
    access: Access::Acts,
    open_world: true,
    call: |caller, arguments| {
        calling(caller, arguments, |linear, context, args| {
            let issue = |name| {
                let key = args
                    .get(name)
                    .and_then(Value::as_str)
                    .and_then(issues::identifier)
                    .ok_or_else(|| invalid(format!("Pass a Linear issue key for {name}.")))?;
                let (_, team) = context.scope(None, Some(&key))?;
                Ok::<_, Failure>((team, key))
            };
            let (team, key) = issue("key")?;
            let (other_team, other) = issue("otherKey")?;
            let add = match args.get("action").and_then(Value::as_str) {
                Some("add") => true,
                Some("remove") => false,
                _ => return Err(invalid("Choose add or remove.")),
            };
            let relation = args
                .get("relation")
                .and_then(Value::as_str)
                .filter(|kind| KINDS.contains(kind))
                .ok_or_else(|| invalid(format!("Choose a relation from {}.", KINDS.join(", "))))?;
            let api = linear.api(&context.connected()?.key);
            let changed = relations::change(&api, (&team, &key), (&other_team, &other), relation, add)
                .map_err(|r| refused("relation", r))?;
            Ok(json!({"key":key, "otherKey":other, "relation":relation, "changed":changed}))
        })
    },
};
