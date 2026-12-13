use super::{Api, Refusal, api::applied, projects};
use serde_json::{Value, json};

fn missing() -> Refusal {
    Refusal::failed("Linear did not return the requested planning record.")
}

const STATUSES: &str = "query ProjectStatuses($after: String) {
    projectStatuses(first: 50, after: $after) { nodes { id name type } pageInfo { hasNextPage endCursor } }
}";
const INITIATIVES: &str = "query Initiatives($after: String, $filter: InitiativeFilter!) {
    initiatives(first: 50, after: $after, filter: $filter) { nodes { id name url status priority } pageInfo { hasNextPage endCursor } }
}";

fn initiatives(api: &Api, id: Option<&str>, cursor: Option<&str>) -> Result<Value, Refusal> {
    let mut filter = json!({"leadTeam":{"null":true}});
    if let Some(id) = id {
        filter["id"] = json!({"eq":id});
    }
    api.call(INITIATIVES, json!({"after":cursor,"filter":filter}))
}

fn require_initiative(api: &Api, id: &str) -> Result<(), Refusal> {
    if initiatives(api, Some(id), None)?["initiatives"]["nodes"][0]["id"] != id {
        return Err(Refusal::failed("Choose a workspace initiative from list_linear_initiatives."));
    }
    Ok(())
}

pub(crate) fn list(api: &Api, statuses: bool, cursor: Option<&str>) -> Result<Value, Refusal> {
    let (data, field, name) = if statuses {
        (api.call(STATUSES, json!({"after":cursor}))?, "projectStatuses", "statuses")
    } else {
        (initiatives(api, None, cursor)?, "initiatives", "initiatives")
    };
    let page = &data[field];
    if !page["nodes"].is_array() {
        return Err(Refusal::failed("Linear did not return the requested list."));
    }
    let next = (page["pageInfo"]["hasNextPage"] == true).then(|| &page["pageInfo"]["endCursor"]);
    Ok(json!({(name):page["nodes"],"nextCursor":next}))
}

const PROJECT: &str = "query Project($id: String!, $after: String) {
    project(id: $id) { id name url description content priorityLabel status { id name }
        initiativeToProjects(first: 50, after: $after) {
            nodes { id initiative { id name url } } pageInfo { hasNextPage endCursor }
        }
    }
}";
const INITIATIVE: &str = "query Initiative($id: String!, $after: String) {
    initiative(id: $id) { id name url description content priority status
        projects(first: 50, after: $after) {
            nodes { id name url status { id name } } pageInfo { hasNextPage endCursor }
        }
    }
}";

pub(crate) fn read(api: &Api, team: Option<&str>, id: &str, cursor: Option<&str>) -> Result<Value, Refusal> {
    let (query, field) = if let Some(team) = team {
        projects::require(api, team, id)?;
        (PROJECT, "project")
    } else {
        require_initiative(api, id)?;
        (INITIATIVE, "initiative")
    };
    let mut data = api.call(query, json!({"id":id,"after":cursor}))?;
    if data[field]["id"] != id {
        return Err(missing());
    }
    Ok(data[field].take())
}

const CREATE_PROJECT: &str = "mutation ProjectCreate($input: ProjectCreateInput!) {
    projectCreate(input: $input) { success project { id name url } }
}";
const UPDATE_PROJECT: &str = "mutation ProjectUpdate($id: String!, $input: ProjectUpdateInput!) {
    projectUpdate(id: $id, input: $input) { success project { id name url } }
}";
const CREATE_INITIATIVE: &str = "mutation InitiativeCreate($input: InitiativeCreateInput!) {
    initiativeCreate(input: $input) { success initiative { id name url } }
}";
const UPDATE_INITIATIVE: &str = "mutation InitiativeUpdate($id: String!, $input: InitiativeUpdateInput!) {
    initiativeUpdate(id: $id, input: $input) { success initiative { id name url } }
}";

pub(crate) fn save(api: &Api, team: Option<&str>, id: Option<&str>, mut input: Value) -> Result<Value, Refusal> {
    let (query, mutation, field) = match (team, id) {
        (Some(team), None) => {
            let (team, _) = api.team(team)?.ok_or_else(missing)?;
            let team_id = team["id"].as_str().ok_or_else(missing)?;
            input["teamIds"] = json!([team_id]);
            (CREATE_PROJECT, "projectCreate", "project")
        }
        (Some(team), Some(id)) => {
            projects::require(api, team, id)?;
            (UPDATE_PROJECT, "projectUpdate", "project")
        }
        (None, None) => (CREATE_INITIATIVE, "initiativeCreate", "initiative"),
        (None, Some(id)) => {
            require_initiative(api, id)?;
            (UPDATE_INITIATIVE, "initiativeUpdate", "initiative")
        }
    };
    let mut variables = json!({"input":input});
    if let Some(id) = id {
        variables["id"] = json!(id);
    }
    let mut data = api.call(query, variables)?;
    applied(&data[mutation])?;
    let saved = data[mutation][field].take();
    if !saved["id"].is_string() {
        return Err(Refusal::failed("Linear applied the change but did not return its ID."));
    }
    Ok(saved)
}

const LINK: &str = "mutation InitiativeLink($input: InitiativeToProjectCreateInput!) {
    initiativeToProjectCreate(input: $input) { success }
}";
const UNLINK: &str = "mutation InitiativeUnlink($id: String!) { initiativeToProjectDelete(id: $id) { success } }";

pub(crate) fn associate(api: &Api, team: &str, project: &str, initiative: &str, add: bool) -> Result<(), Refusal> {
    projects::require(api, team, project)?;
    require_initiative(api, initiative)?;
    if add {
        let input = json!({"projectId":project, "initiativeId":initiative});
        let data = api.call(LINK, json!({"input":input}))?;
        return applied(&data["initiativeToProjectCreate"]);
    }
    // The delete mutation takes the join's ID. Resolve it from this project's own memberships.
    let mut after = None::<String>;
    loop {
        let data = api.call(PROJECT, json!({"id":project,"after":after}))?;
        let memberships = &data["project"]["initiativeToProjects"];
        let links = memberships["nodes"].as_array().ok_or_else(missing)?;
        if let Some(link) = links.iter().find(|link| link["initiative"]["id"] == initiative) {
            let id = link["id"].as_str().ok_or_else(missing)?;
            let data = api.call(UNLINK, json!({"id":id}))?;
            return applied(&data["initiativeToProjectDelete"]);
        }
        if memberships["pageInfo"]["hasNextPage"] != true {
            return Err(Refusal::failed("This project has no link to that initiative."));
        }
        let next = memberships["pageInfo"]["endCursor"].as_str().ok_or_else(missing)?;
        if Some(next) == after.as_deref() {
            return Err(Refusal::failed("Linear returned the same page again."));
        }
        after = Some(next.to_owned());
    }
}
