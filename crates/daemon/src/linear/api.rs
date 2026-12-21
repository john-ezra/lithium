//! Signed with the user's personal API key as it is, since `Bearer` is for OAuth tokens. Each call blocks until Linear
//! answers or a minute passes, so it is made off the runtime's threads. Nothing Linear says reaches the daemon's log.

use serde_json::{Value, json};

#[derive(Debug)]
pub(crate) struct Refusal {
    pub reason: Reason,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// Linear refused the key, or none is kept.
    Unauthenticated,
    RateLimited,
    NotFound,
    Failed,
}

impl Refusal {
    pub(crate) fn failed(detail: impl Into<String>) -> Self {
        Self { reason: Reason::Failed, detail: detail.into() }
    }

    fn timeout(query: &str) -> Self {
        if query.trim_start().starts_with("mutation") {
            Self::failed("The Linear request timed out. Check whether the change took effect before retrying.")
        } else {
            Self::failed("The Linear request timed out.")
        }
    }

    pub(crate) fn not_found() -> Self {
        let detail = "Linear has no issue by that identifier, or this account cannot see it.".to_owned();
        Self { reason: Reason::NotFound, detail }
    }
}

pub(crate) struct Api<'a> {
    pub agent: &'a ureq::Agent,
    pub endpoint: &'a str,
    pub key: &'a str,
}

#[derive(Default)]
pub(super) struct TeamFields {
    pub states: bool,
    pub labels: bool,
    pub members: bool,
    pub email: bool,
}

#[derive(Default)]
pub(super) struct Team {
    pub id: String,
    pub name: String,
    pub states: Vec<Value>,
    pub labels: Vec<Value>,
    pub members: Vec<Value>,
}

const TEAM: &str = "query Team($key: String!, $states: Boolean!, $labels: Boolean!, $workspace: Boolean!,
    $members: Boolean!, $email: Boolean!, $statesAfter: String, $labelsAfter: String, $workspaceAfter: String,
    $membersAfter: String) {
    teams(first: 1, filter: { key: { eq: $key } }) { nodes {
        id name
        states(first: 250, after: $statesAfter) @include(if: $states) {
            nodes { id name type position } pageInfo { hasNextPage endCursor }
        }
        labels(first: 250, after: $labelsAfter, filter: { isGroup: { eq: false } }) @include(if: $labels) {
            nodes { id name } pageInfo { hasNextPage endCursor }
        }
        members(first: 250, after: $membersAfter) @include(if: $members) {
            nodes { id displayName email @include(if: $email) } pageInfo { hasNextPage endCursor }
        }
    } }
    issueLabels(first: 250, after: $workspaceAfter, filter: { team: { null: true }, isGroup: { eq: false } })
        @include(if: $workspace) { nodes { id name } pageInfo { hasNextPage endCursor } }
}";

const USER: &str = "id name displayName email";
const STATE: &str = "id name type position";
const ISSUE: &str = "id identifier number title url priorityLabel project { id name url } parent { key: identifier title url } \
                     createdAt updatedAt completedAt canceledAt archivedAt \
                     state { id name type position } team { key } creator { id name displayName email } \
                     botActor { name userDisplayName } assignee { id name displayName email } labels { nodes { name } }";

impl Api<'_> {
    pub(super) fn call(&self, query: &str, variables: Value) -> Result<Value, Refusal> {
        let body = json!({"query": query, "variables": variables}).to_string();
        let sent = self
            .agent
            .post(self.endpoint)
            .header("authorization", self.key)
            .header("content-type", "application/json")
            .send(body.as_str());
        let mut response = sent.map_err(|error| match error {
            ureq::Error::Timeout(_) => Refusal::timeout(query),
            _ => Refusal::failed("Linear could not be reached."),
        })?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string();
        let answer: Option<Value> = text.as_deref().ok().and_then(|text| serde_json::from_str(text).ok());
        let errors: &[Value] = answer
            .as_ref()
            .and_then(|answer| answer.get("errors"))
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice);
        let has_code = |code: &str| errors.iter().any(|error| error["extensions"]["code"] == code);
        if status == 429 || has_code("RATELIMITED") {
            return Err(Refusal { reason: Reason::RateLimited, detail: "Linear's rate limit was reached.".to_owned() });
        }
        if status == 401 || has_code("AUTHENTICATION_ERROR") {
            return Err(Refusal { reason: Reason::Unauthenticated, detail: "Linear rejected the API key.".to_owned() });
        }
        if matches!(text, Err(ureq::Error::Timeout(_))) {
            return Err(Refusal::timeout(query));
        }
        if let Some(first) = errors.first() {
            let said = first["message"].as_str().map(str::trim).filter(|said| !said.is_empty());
            return Err(Refusal::failed(said.unwrap_or("Linear refused the request.")));
        }
        if status == 403 {
            return Err(Refusal::failed("Linear denied permission for this request."));
        }
        match answer.and_then(|mut answer| answer.get_mut("data").map(Value::take)) {
            Some(data) if (200..300).contains(&status) && data.is_object() => Ok(data),
            _ if (200..300).contains(&status) => Err(Refusal::failed("Linear returned an unexpected body.")),
            _ => Err(Refusal::failed(format!("Linear returned HTTP {status} with an unexpected body."))),
        }
    }

    pub(crate) fn viewer(&self) -> Result<Value, Refusal> {
        let query = format!(
            "query Viewer {{ viewer {{ {USER} }} organization {{ urlKey }} teams(first: 250) {{ nodes {{ id key name }} }} }}"
        );
        self.call(&query, json!({}))
    }

    pub(crate) fn issues(
        &self,
        filter: Value,
        first: u32,
        after: Option<&str>,
        include_archived: bool,
    ) -> Result<Value, Refusal> {
        let query = format!(
            "query Issues($first: Int!, $after: String, $filter: IssueFilter!, $includeArchived: Boolean!) {{ \
             issues(first: $first, after: $after, filter: $filter, includeArchived: $includeArchived, orderBy: updatedAt) {{ \
             nodes {{ {ISSUE} }} pageInfo {{ hasNextPage endCursor }} }} }}"
        );
        let variables = json!({"first": first, "after": after, "filter": filter, "includeArchived": include_archived});
        let data = self.call(&query, variables)?;
        Ok(data["issues"].clone())
    }

    /// `None` where Linear has no issue by it that the key can see.
    pub(crate) fn issue(
        &self,
        identifier: &str,
        teams: &[String],
        after: Option<&str>,
    ) -> Result<Option<Value>, Refusal> {
        let query = format!(
            "query Issue($id: String!, $children: IssueFilter!, $after: String) {{ issue(id: $id) {{ {ISSUE} description \
             team {{ key states(first: 100) {{ nodes {{ {STATE} }} }} }} \
             children(first: 1, filter: $children, includeArchived: true) {{ nodes {{ id }} }} \
             comments(first: 50, after: $after, orderBy: createdAt) {{ \
             nodes {{ id parentId body quotedText createdAt user {{ id displayName }} botActor {{ name userDisplayName }} }} \
             pageInfo {{ hasNextPage endCursor }} }} \
             attachments(first: 50) {{ nodes {{ url title metadata }} }} }} }}"
        );
        let children = json!({"team":{"key":{"in":teams}}});
        match self.call(&query, json!({"id": identifier, "children": children, "after": after})) {
            Ok(mut data) => Ok(Some(data["issue"].take()).filter(|issue| issue.is_object())),
            // Linear answers an identifier it does not know with an error and no data.
            Err(refusal) if refusal.reason == Reason::Failed && refusal.detail.to_lowercase().contains("not found") => {
                Ok(None)
            }
            Err(refusal) => Err(refusal),
        }
    }

    pub(super) fn team(&self, key: &str, fields: TeamFields) -> Result<Team, Refusal> {
        let mut variables = json!({"key":key.to_uppercase(),"states":fields.states,"labels":fields.labels,
            "workspace":fields.labels,"members":fields.members,"email":fields.email});
        let mut team = Team::default();
        let mut workspace = Vec::new();
        loop {
            let data = self.call(TEAM, variables.clone())?;
            let item = &data["teams"]["nodes"][0];
            let Some(id) = item["id"].as_str() else {
                return Err(Refusal::failed(format!("No Linear team has the key \"{key}\".")));
            };
            team.id = id.to_owned();
            team.name = item["name"].as_str().unwrap_or_default().to_owned();
            let mut more = false;
            // The connections advance independently. Leave each one out once its last page has arrived.
            for (field, page, entries) in [
                ("states", &item["states"], &mut team.states),
                ("members", &item["members"], &mut team.members),
                ("labels", &item["labels"], &mut team.labels),
                ("workspace", &data["issueLabels"], &mut workspace),
            ] {
                if variables[field] != true {
                    continue;
                }
                let incomplete = || Refusal::failed("Linear returned incomplete team information.");
                entries.extend(page["nodes"].as_array().ok_or_else(incomplete)?.iter().cloned());
                let info = &page["pageInfo"];
                if info["hasNextPage"].as_bool().ok_or_else(incomplete)? {
                    let after = format!("{field}After");
                    let cursor = info["endCursor"].as_str().ok_or_else(incomplete)?;
                    if variables[&after] == cursor {
                        return Err(incomplete());
                    }
                    variables[after] = json!(cursor);
                    more = true;
                } else {
                    variables[field] = json!(false);
                }
            }
            if !more {
                // A team label takes precedence over a workspace label of the same name.
                team.labels.extend(workspace);
                return Ok(team);
            }
        }
    }

    /// Gives the issue's identifier and address.
    pub(crate) fn create(&self, input: Value) -> Result<(String, String), Refusal> {
        let query = "mutation IssueCreate($input: IssueCreateInput!) { issueCreate(input: $input) { success issue { identifier url } } }";
        let data = self.call(query, json!({"input": input}))?;
        let created = &data["issueCreate"];
        match (&created["success"], created["issue"]["identifier"].as_str(), created["issue"]["url"].as_str()) {
            (Value::Bool(true), Some(identifier), Some(url)) => Ok((identifier.to_owned(), url.to_owned())),
            _ => Err(Refusal::failed("Linear did not create the issue.")),
        }
    }

    pub(crate) fn comment(&self, input: Value) -> Result<String, Refusal> {
        let query = "mutation CommentCreate($input: CommentCreateInput!) {
            commentCreate(input: $input) { success comment { id } }
        }";
        let data = self.call(query, json!({"input": input}))?;
        let created = &data["commentCreate"];
        applied(created)?;
        created["comment"]["id"].as_str().map(str::to_owned).ok_or_else(|| {
            Refusal::failed("Linear posted the comment without returning its ID. Read the issue before retrying.")
        })
    }

    pub(crate) fn update(&self, identifier: &str, input: Value) -> Result<(), Refusal> {
        let query = "mutation IssueUpdate($id: String!, $input: IssueUpdateInput!) { issueUpdate(id: $id, input: $input) { success } }";
        let data = self.call(query, json!({"id": identifier, "input": input}))?;
        applied(&data["issueUpdate"])
    }
}

pub(super) fn applied(result: &Value) -> Result<(), Refusal> {
    match result["success"] {
        Value::Bool(true) => Ok(()),
        _ => Err(Refusal::failed("Linear did not apply the change.")),
    }
}
