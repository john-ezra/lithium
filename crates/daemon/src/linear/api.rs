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

const USER: &str = "id name displayName email";
const STATE: &str = "id name type position";
const ISSUE: &str = "id identifier number title url priorityLabel project { id name url } createdAt updatedAt completedAt canceledAt archivedAt \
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

    pub(crate) fn issues(&self, filter: Value, first: u32, after: Option<&str>) -> Result<Value, Refusal> {
        let query = format!(
            "query Issues($first: Int!, $after: String, $filter: IssueFilter!) {{ \
             issues(first: $first, after: $after, filter: $filter, orderBy: updatedAt) {{ \
             nodes {{ {ISSUE} }} pageInfo {{ hasNextPage endCursor }} }} }}"
        );
        let data = self.call(&query, json!({"first": first, "after": after, "filter": filter}))?;
        Ok(data["issues"].clone())
    }

    /// `None` where Linear has no issue by it that the key can see.
    pub(crate) fn issue(&self, identifier: &str, comments: u32, after: Option<&str>) -> Result<Option<Value>, Refusal> {
        let query = format!(
            "query Issue($id: String!, $comments: Int!, $after: String) {{ issue(id: $id) {{ {ISSUE} description \
             team {{ key states(first: 100) {{ nodes {{ {STATE} }} }} }} \
             comments(first: $comments, after: $after, orderBy: createdAt) {{ \
             nodes {{ id parentId body quotedText createdAt user {{ id displayName }} botActor {{ name userDisplayName }} }} \
             pageInfo {{ hasNextPage endCursor }} }} \
             attachments(first: 50) {{ nodes {{ url title metadata }} }} }} }}"
        );
        match self.call(&query, json!({"id": identifier, "comments": comments, "after": after})) {
            Ok(mut data) => Ok(Some(data["issue"].take()).filter(|issue| issue.is_object())),
            // Linear answers an identifier it does not know with an error and no data.
            Err(refusal) if refusal.reason == Reason::Failed && refusal.detail.to_lowercase().contains("not found") => {
                Ok(None)
            }
            Err(refusal) => Err(refusal),
        }
    }

    /// The team, with its states, labels, and members, and the workspace's own labels; `None` where no team's key is
    /// `key`.
    pub(crate) fn team(&self, key: &str) -> Result<Option<(Value, Vec<Value>)>, Refusal> {
        let query = format!(
            "query Team($key: String!) {{ teams(first: 1, filter: {{ key: {{ eq: $key }} }}) {{ nodes {{ id key name \
             states(first: 100) {{ nodes {{ {STATE} }} }} labels(first: 250) {{ nodes {{ id name }} }} \
             members(first: 250) {{ nodes {{ {USER} }} }} }} }} \
             issueLabels(first: 250, filter: {{ team: {{ null: true }} }}) {{ nodes {{ id name }} }} }}"
        );
        let mut data = self.call(&query, json!({"key": key}))?;
        let team = data["teams"]["nodes"][0].take();
        let labels = data["issueLabels"]["nodes"].as_array().cloned().unwrap_or_default();
        Ok(team.is_object().then_some((team, labels)))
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
