use super::*;
use crate::linear::planning;
use Kind::{Initiative, Project};

const STATES: [&str; 5] = ["Proposed", "Planned", "Active", "Completed", "Canceled"];

#[derive(Clone, Copy)]
enum Kind {
    Project,
    Initiative,
}

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Project => "linearProjectId",
            Initiative => "initiativeId",
        }
    }

    fn properties(self) -> Map<String, Value> {
        let mut properties = scoped();
        if matches!(self, Initiative) {
            properties.remove("scope");
        }
        properties
    }

    fn team(self, team: &str) -> Option<&str> {
        match self {
            Project => Some(team),
            Initiative => None,
        }
    }
}

fn required(args: &Map<String, Value>, name: &str) -> Result<String, Failure> {
    trimmed(args, name, 128)?.ok_or_else(|| invalid(format!("Pass {name}.")))
}

fn selected(context: &Context, args: &Map<String, Value>) -> Result<String, Failure> {
    let scope = trimmed(args, "scope", usize::MAX)?;
    Ok(context.scope(scope.as_deref(), None)?.1)
}

fn page(kind: Kind, read: bool) -> Value {
    let mut props = kind.properties();
    props.insert("cursor".into(), json!({"type":"string","minLength":1}));
    if read {
        props.insert(kind.id().into(), json!({"type":"string","minLength":1}));
        object(props, &[kind.id()])
    } else {
        object(props, &[])
    }
}

fn fetch(caller: Caller, args: Map<String, Value>, kind: Kind, read: bool) -> CallFuture {
    calling(caller, args, move |linear, context, args| {
        let team = selected(context, args)?;
        let api = linear.api(&context.connected()?.key);
        let cursor = trimmed(args, "cursor", usize::MAX)?;
        if read {
            let id = required(args, kind.id())?;
            planning::read(&api, kind.team(&team), &id, cursor.as_deref()).map_err(|r| refused("read", r))
        } else {
            planning::list(&api, matches!(kind, Project), cursor.as_deref()).map_err(|r| refused("list", r))
        }
    })
}

fn edit(kind: Kind, create: bool) -> Value {
    let mut props = kind.properties();
    props.insert("name".into(), json!({"type":"string","minLength":1,"maxLength":TITLE_LIMIT}));
    props.insert(
        "description".into(),
        json!({"type":"string","description":"Short summary. An empty string clears it."}),
    );
    props.insert("content".into(), json!({"type":"string","minLength":1,"maxLength":BODY_LIMIT,"description":"Full replacement Markdown overview. Linear ignores empty overviews."}));
    props.insert("priority".into(), json!({"type":"string","enum":PRIORITIES}));
    match kind {
        Project => props.insert(
            "statusId".into(),
            json!({"type":"string","minLength":1,"description":"ID from list_linear_project_statuses."}),
        ),
        Initiative => props.insert("status".into(), json!({"type":"string","enum":STATES})),
    };
    if create {
        object(props, &["name"])
    } else {
        props.insert(kind.id().into(), json!({"type":"string","minLength":1}));
        object(props, &[kind.id()])
    }
}

fn save(caller: Caller, args: Map<String, Value>, kind: Kind, create: bool) -> CallFuture {
    calling(caller, args, move |linear, context, args| {
        let team = selected(context, args)?;
        let api = linear.api(&context.connected()?.key);
        let id = if create { None } else { Some(required(args, kind.id())?) };
        let mut input = json!({});
        if let Some(name) = trimmed(args, "name", TITLE_LIMIT)? {
            input["name"] = json!(name);
        } else if create {
            return Err(invalid("Pass a name."));
        }
        for field in ["description", "content"] {
            if let Some(text) = body(args, field, BODY_LIMIT)? {
                if field == "content" && text.trim().is_empty() {
                    return Err(invalid("Linear ignores empty overviews. Supply Markdown or omit content."));
                }
                input[field] = json!(text);
            }
        }
        if let Some(priority) = priority(args)? {
            input["priority"] = json!(priority);
        }
        match kind {
            Project => {
                if let Some(status) = trimmed(args, "statusId", 128)? {
                    input["statusId"] = json!(status);
                }
            }
            Initiative => {
                if let Some(status) = trimmed(args, "status", 32)? {
                    if !STATES.contains(&status.as_str()) {
                        return Err(invalid("Choose a valid initiative status."));
                    }
                    input["status"] = json!(status);
                }
            }
        }
        if input == json!({}) {
            return Err(invalid("Choose at least one field to change."));
        }
        planning::save(&api, kind.team(&team), id.as_deref(), input).map_err(|r| refused("save", r))
    })
}

pub(in crate::tools) const ASSOCIATE: Tool = Tool {
    name: "set_linear_project_initiative",
    title: "Change a Linear project’s initiative link",
    description: "Add a team project to a workspace initiative or remove that association. Other memberships stay intact.",
    input: || {
        let mut props = scoped();
        for name in [Project.id(), Initiative.id()] {
            props.insert(name.into(), json!({"type":"string","minLength":1}));
        }
        props.insert("action".into(), json!({"type":"string","enum":["add","remove"]}));
        object(props, &[Project.id(), Initiative.id(), "action"])
    },
    access: Access::Acts,
    open_world: true,
    call: |caller, args| {
        calling(caller, args, |linear, context, args| {
            let team = selected(context, args)?;
            let api = linear.api(&context.connected()?.key);
            let project = required(args, Project.id())?;
            let initiative = required(args, Initiative.id())?;
            let action = required(args, "action")?;
            let add = match action.as_str() {
                "add" => true,
                "remove" => false,
                _ => return Err(invalid("Choose add or remove.")),
            };
            planning::associate(&api, &team, &project, &initiative, add).map_err(|r| refused("associate", r))?;
            Ok(json!({"linearProjectId":project,"initiativeId":initiative,"action":action}))
        })
    },
};

pub(in crate::tools) const STATUSES: Tool = Tool {
    name: "list_linear_project_statuses",
    title: "List Linear project statuses",
    description: "List project statuses and their IDs. Pass nextCursor as cursor for another page.",
    input: || page(Project, false),
    access: Access::Reads,
    open_world: true,
    call: |caller, args| fetch(caller, args, Project, false),
};

pub(in crate::tools) const READ_PROJECT: Tool = Tool {
    name: "read_linear_project",
    title: "Read Linear project",
    description: "Read a bound team’s project and its links. Pass the link page’s endCursor as cursor when hasNextPage is true.",
    input: || page(Project, true),
    access: Access::Reads,
    open_world: true,
    call: |caller, args| fetch(caller, args, Project, true),
};

pub(in crate::tools) const CREATE_PROJECT: Tool = Tool {
    name: "create_linear_project",
    title: "Create Linear project",
    description: "Create a bound team’s project. Returns its ID and URL.",
    input: || edit(Project, true),
    access: Access::Acts,
    open_world: true,
    call: |caller, args| save(caller, args, Project, true),
};

pub(in crate::tools) const UPDATE_PROJECT: Tool = Tool {
    name: "update_linear_project",
    title: "Update Linear project",
    description: "Edit a bound team’s project by UUID. Only supplied fields change. Read before replacing content.",
    input: || edit(Project, false),
    access: Access::Acts,
    open_world: true,
    call: |caller, args| save(caller, args, Project, false),
};

pub(in crate::tools) const INITIATIVES: Tool = Tool {
    name: "list_linear_initiatives",
    title: "List Linear initiatives",
    description: "List workspace-wide initiatives. Pass nextCursor as cursor for another page.",
    input: || page(Initiative, false),
    access: Access::Reads,
    open_world: true,
    call: |caller, args| fetch(caller, args, Initiative, false),
};

pub(in crate::tools) const READ_INITIATIVE: Tool = Tool {
    name: "read_linear_initiative",
    title: "Read Linear initiative",
    description: "Read a workspace-wide initiative and its links. Pass the link page’s endCursor as cursor when hasNextPage is true.",
    input: || page(Initiative, true),
    access: Access::Reads,
    open_world: true,
    call: |caller, args| fetch(caller, args, Initiative, true),
};

pub(in crate::tools) const CREATE_INITIATIVE: Tool = Tool {
    name: "create_linear_initiative",
    title: "Create Linear initiative",
    description: "Create a workspace-wide initiative. Returns its ID and URL.",
    input: || edit(Initiative, true),
    access: Access::Acts,
    open_world: true,
    call: |caller, args| save(caller, args, Initiative, true),
};

pub(in crate::tools) const UPDATE_INITIATIVE: Tool = Tool {
    name: "update_linear_initiative",
    title: "Update Linear initiative",
    description: "Edit a workspace-wide initiative by UUID. Only supplied fields change. Read before replacing content.",
    input: || edit(Initiative, false),
    access: Access::Acts,
    open_world: true,
    call: |caller, args| save(caller, args, Initiative, false),
};
