//! Linear's GraphQL API, reached at the address the daemon was given, `https://api.linear.app/graphql` unless a test
//! gives another, signed with the user's personal API key as it is, since `Bearer` is for OAuth tokens. Each call
//! blocks until Linear answers, as T3 Code's wait for theirs, so it is made off the runtime's threads.
//!
//! Linear's own words in a refusal are written for people and reach the user or the agent that asked; nothing of
//! what Linear says reaches the daemon's log.

use serde_json::{Value, json};

/// Why a call came to nothing, as T3 Code tells them apart, with words for whoever asked.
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

    pub(crate) fn not_found() -> Self {
        let detail = "Linear has no issue by that identifier, or this account cannot see it.".to_owned();
        Self { reason: Reason::NotFound, detail }
    }
}

/// Linear's API at `endpoint`, with the key each call is signed with.
pub(crate) struct Api<'a> {
    pub agent: &'a ureq::Agent,
    pub endpoint: &'a str,
    pub key: &'a str,
}

const USER: &str = "id name displayName email";
const STATE: &str = "id name type position";
const ISSUE: &str = "id identifier number title url createdAt updatedAt completedAt canceledAt \
                     state { id name type position } team { key } creator { id name displayName email } \
                     botActor { name userDisplayName } assignee { id name displayName email } labels { nodes { name } }";

impl Api<'_> {
    /// What Linear answers `query` with `variables`, its `data`, or why not.
    fn call(&self, query: &str, variables: Value) -> Result<Value, Refusal> {
        let body = json!({"query": query, "variables": variables}).to_string();
        let sent = self
            .agent
            .post(self.endpoint)
            .header("authorization", self.key)
            .header("content-type", "application/json")
            .send(body.as_str());
        let mut response = sent.map_err(|_| Refusal::failed("Linear could not be reached."))?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().ok();
        let answer: Option<Value> = text.as_deref().and_then(|text| serde_json::from_str(text).ok());
        let errors: &[Value] = answer
            .as_ref()
            .and_then(|answer| answer.get("errors"))
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice);
        let has_code = |code: &str| errors.iter().any(|error| error["extensions"]["code"] == code);
        if status == 429 || has_code("RATELIMITED") {
            return Err(Refusal { reason: Reason::RateLimited, detail: "Linear's rate limit was reached.".to_owned() });
        }
        if status == 401 || status == 403 || has_code("AUTHENTICATION_ERROR") {
            return Err(Refusal { reason: Reason::Unauthenticated, detail: "Linear rejected the API key.".to_owned() });
        }
        if let Some(first) = errors.first() {
            let said = first["message"].as_str().map(str::trim).filter(|said| !said.is_empty());
            return Err(Refusal::failed(said.unwrap_or("Linear refused the request.")));
        }
        match answer.and_then(|mut answer| answer.get_mut("data").map(Value::take)) {
            Some(data) if (200..300).contains(&status) && data.is_object() => Ok(data),
            _ if (200..300).contains(&status) => Err(Refusal::failed("Linear returned an unexpected body.")),
            _ => Err(Refusal::failed(format!("Linear returned HTTP {status} with an unexpected body."))),
        }
    }

    /// Who the key is, the workspace it reaches, and the teams it reaches.
    pub(crate) fn viewer(&self) -> Result<Value, Refusal> {
        let query = format!(
            "query Viewer {{ viewer {{ {USER} }} organization {{ urlKey }} teams(first: 250) {{ nodes {{ id key name }} }} }}"
        );
        self.call(&query, json!({}))
    }

    /// A page of the issues `filter` matches, newest updated first, from where `after` says.
    pub(crate) fn issues(&self, filter: Value, first: u32, after: Option<&str>) -> Result<Value, Refusal> {
        let query = format!(
            "query Issues($first: Int!, $after: String, $filter: IssueFilter!) {{ \
             issues(first: $first, after: $after, filter: $filter, orderBy: updatedAt) {{ \
             nodes {{ {ISSUE} }} pageInfo {{ hasNextPage endCursor }} }} }}"
        );
        let data = self.call(&query, json!({"first": first, "after": after, "filter": filter}))?;
        Ok(data["issues"].clone())
    }

    /// The issue `identifier`, with its first `comments` comments, or `None` where Linear has none by it that the key
    /// can see.
    pub(crate) fn issue(&self, identifier: &str, comments: u32) -> Result<Option<Value>, Refusal> {
        let query = format!(
            "query Issue($id: String!, $comments: Int!) {{ issue(id: $id) {{ {ISSUE} description \
             team {{ key states(first: 100) {{ nodes {{ {STATE} }} }} }} \
             comments(first: $comments, orderBy: createdAt) {{ nodes {{ id body createdAt user {{ {USER} }} \
             botActor {{ name userDisplayName }} }} pageInfo {{ hasNextPage endCursor }} }} \
             attachments(first: 50) {{ nodes {{ url title metadata }} }} }} }}"
        );
        match self.call(&query, json!({"id": identifier, "comments": comments})) {
            Ok(mut data) => Ok(Some(data["issue"].take()).filter(|issue| issue.is_object())),
            // Linear answers an identifier it does not know with an error and no data.
            Err(refusal) if refusal.reason == Reason::Failed && refusal.detail.to_lowercase().contains("not found") => {
                Ok(None)
            }
            Err(refusal) => Err(refusal),
        }
    }

    /// The team whose key is `key`, with its states, labels, and members, and the workspace's own labels, or `None`
    /// where no team has it.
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

    /// Files an issue as `input` says, and gives its identifier and address.
    pub(crate) fn create(&self, input: Value) -> Result<(String, String), Refusal> {
        let query = "mutation IssueCreate($input: IssueCreateInput!) { issueCreate(input: $input) { success issue { identifier url } } }";
        let data = self.call(query, json!({"input": input}))?;
        let created = &data["issueCreate"];
        match (&created["success"], created["issue"]["identifier"].as_str(), created["issue"]["url"].as_str()) {
            (Value::Bool(true), Some(identifier), Some(url)) => Ok((identifier.to_owned(), url.to_owned())),
            _ => Err(Refusal::failed("Linear did not create the issue.")),
        }
    }

    /// Comments `body` on the issue whose id is `issue`.
    pub(crate) fn comment(&self, issue: &str, body: &str) -> Result<(), Refusal> {
        let query = "mutation CommentCreate($input: CommentCreateInput!) { commentCreate(input: $input) { success } }";
        let data = self.call(query, json!({"input": {"issueId": issue, "body": body}}))?;
        applied(&data["commentCreate"])
    }

    /// Changes the issue `identifier` as `input` says.
    pub(crate) fn update(&self, identifier: &str, input: Value) -> Result<(), Refusal> {
        let query = "mutation IssueUpdate($id: String!, $input: IssueUpdateInput!) { issueUpdate(id: $id, input: $input) { success } }";
        let data = self.call(query, json!({"id": identifier, "input": input}))?;
        applied(&data["issueUpdate"])
    }
}

fn applied(result: &Value) -> Result<(), Refusal> {
    match result["success"] {
        Value::Bool(true) => Ok(()),
        _ => Err(Refusal::failed("Linear did not apply the change.")),
    }
}
