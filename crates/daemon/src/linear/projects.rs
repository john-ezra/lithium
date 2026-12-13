use super::{Api, Refusal};
use serde_json::{Value, json};

const PROJECTS: &str = "query TeamProjects($key: String!, $filter: ProjectFilter, $after: String) {
    teams(first: 1, filter: { key: { eq: $key } }) {
        nodes { projects(first: 50, filter: $filter, after: $after) {
            nodes { id name url status { id name } }
            pageInfo { hasNextPage endCursor }
        } }
    }
}";

pub(crate) fn list(api: &Api, team: &str, id: Option<&str>, cursor: Option<&str>) -> Result<Value, Refusal> {
    let filter = id.map(|id| json!({"id":{"eq":id}}));
    let data = api.call(PROJECTS, json!({"key":team,"filter":filter,"after":cursor}))?;
    let page = &data["teams"]["nodes"][0]["projects"];
    if !page["nodes"].is_array() {
        return Err(Refusal::failed("Linear did not return projects for this team."));
    }
    let next = (page["pageInfo"]["hasNextPage"] == true).then(|| &page["pageInfo"]["endCursor"]);
    Ok(json!({"scope":team, "projects":page["nodes"], "nextCursor":next}))
}

pub(super) fn require(api: &Api, team: &str, id: &str) -> Result<(), Refusal> {
    if list(api, team, Some(id), None)?["projects"][0]["id"] != id {
        return Err(Refusal::failed(format!("This Linear project does not belong to team {team}.")));
    }
    Ok(())
}
