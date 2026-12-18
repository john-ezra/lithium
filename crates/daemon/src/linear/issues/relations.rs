use super::{Api, Refusal, team_issue};
use crate::linear::api::applied;
use serde_json::{Value, json};

pub(crate) fn list(api: &Api, id: &str) -> Result<Vec<Value>, Refusal> {
    let mut links = Vec::new();
    for (field, other, inverse) in [("relations", "relatedIssue", false), ("inverseRelations", "issue", true)] {
        let query = format!(
            "query IssueRelations($id: String!, $after: String) {{
            issue(id: $id) {{ links: {field}(first: 50, after: $after) {{
                nodes {{ id type other: {other} {{ id identifier title url }} }}
                pageInfo {{ hasNextPage endCursor }}
            }} }}
        }}"
        );
        let mut after = None::<String>;
        loop {
            let data = api.call(&query, json!({"id":id,"after":after}))?;
            let page = &data["issue"]["links"];
            let incomplete = || Refusal::failed("Linear returned an incomplete list of issue links.");
            for link in page["nodes"].as_array().ok_or_else(incomplete)? {
                let kind = link["type"].as_str().ok_or_else(incomplete)?;
                let relation = match (kind, inverse) {
                    ("blocks", true) => "blockedBy",
                    ("duplicate", true) => "duplicatedBy",
                    _ => kind,
                };
                let other = &link["other"];
                other["id"].as_str().ok_or_else(incomplete)?;
                links.push(json!({"id":link["id"],"relation":relation,"other":other}));
            }
            match page["pageInfo"]["hasNextPage"].as_bool() {
                Some(false) => break,
                Some(true) => {
                    let cursor = page["pageInfo"]["endCursor"].as_str().ok_or_else(incomplete)?;
                    if after.as_deref() == Some(cursor) {
                        return Err(incomplete());
                    }
                    after = Some(cursor.to_owned());
                }
                None => return Err(incomplete()),
            }
        }
    }
    Ok(links)
}

pub(crate) fn change(
    api: &Api,
    source: (&str, &str),
    target: (&str, &str),
    relation: &str,
    add: bool,
) -> Result<bool, Refusal> {
    let resolve = |(team, key)| {
        let issue = team_issue(api, team, key)?;
        issue["id"].as_str().map(str::to_owned).ok_or_else(Refusal::not_found)
    };
    let source = resolve(source)?;
    let target = resolve(target)?;
    if source == target {
        return Err(Refusal::failed("Choose two different issues."));
    }
    // Inspect the issue Linear will close, even for a request made from the original.
    let (source, target, relation) = match relation {
        "blockedBy" => (target, source, "blocks"),
        "duplicatedBy" => (target, source, "duplicate"),
        _ => (source, target, relation),
    };
    // Linear replaces a conflicting relation on create, including one in the opposite direction.
    let links = list(api, &source)?;
    let existing = links.iter().find(|link| link["other"]["id"] == target);
    if let Some(link) = existing {
        if link["relation"] != relation {
            return Err(Refusal::failed("These issues have a different link. Check list_issue_relations first."));
        }
        if add {
            return Ok(false);
        }
        let query = "mutation IssueRelationDelete($id: String!) { issueRelationDelete(id: $id) { success } }";
        let id = link["id"].as_str().ok_or_else(Refusal::not_found)?;
        let data = api.call(query, json!({"id":id}))?;
        applied(&data["issueRelationDelete"])?;
    } else if add {
        if relation == "duplicate" && links.iter().any(|link| link["relation"] == "duplicate") {
            return Err(Refusal::failed("This issue already duplicates another issue. Remove that link first."));
        }
        let query = "mutation IssueRelationCreate($input: IssueRelationCreateInput!) {
            issueRelationCreate(input: $input) { success }
        }";
        let input = json!({"issueId":source, "relatedIssueId":target, "type":relation});
        let data = api.call(query, json!({"input":input}))?;
        applied(&data["issueRelationCreate"])?;
    } else {
        return Ok(false);
    }
    Ok(true)
}
