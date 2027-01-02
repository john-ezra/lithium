//! These messages can carry private files and secrets. They travel only on a work
//! stream between the two participants, never inside a management request to the hub.

use super::{EnvironmentAction, Machines, ProjectEnvironment, ProjectId, PublicKey, Sharing, sync::Transfer};
use crate::connection::Lines;
use crate::machines::broker::PROJECT;
use lithium_protocol::machines::{ANSWERED_WITHIN, MachinesAnswer};
use lithium_protocol::{Bytes, decode, encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

#[derive(Serialize, Deserialize)]
pub(super) enum Request {
    EnvironmentStatus { project: ProjectId, expected: Box<Sharing> },
    Environment { project: ProjectId, action: Box<EnvironmentAction> },
    PrivateFile { request: Box<Transfer> },
}

#[derive(Serialize, Deserialize)]
pub(super) enum Answer {
    EnvironmentStatus { result: Result<BTreeMap<String, String>, String> },
    Environment { result: Result<Box<ProjectEnvironment>, String> },
    PrivateFile { bytes: Option<Bytes> },
}

async fn read<T: DeserializeOwned>(stream: &mut DuplexStream) -> io::Result<T> {
    let mut lines = Lines::new(stream.take(32 * 1024 * 1024));
    let line = lines.next_line().await?.ok_or(io::ErrorKind::UnexpectedEof)?;
    decode(&line).map_err(|_| io::ErrorKind::InvalidData.into())
}

impl Machines {
    pub(in crate::machines) async fn remote_environment(
        self: &Arc<Self>,
        name: &str,
        project: ProjectId,
        action: Box<EnvironmentAction>,
    ) -> Result<MachinesAnswer, String> {
        let (key, _) = self.settings_target(name)?;
        // A local alias can be assigned to another member while the entry dialog is open.
        if let EnvironmentAction::Secret { checkout, .. } = &*action
            && (checkout.member != key.member_id() || checkout.project != project)
        {
            return Err("The checkout changed. Reopen its project environment.".into());
        }
        match self.ask_project(key, &Request::Environment { project, action }).await {
            Ok(Answer::Environment { result }) => result.map(|status| MachinesAnswer::Environment { status }),
            _ => Ok(MachinesAnswer::Unreachable {
                reason: "No reply. Refresh to check the configuration before trying again.".into(),
            }),
        }
    }

    pub(super) async fn ask_project(self: &Arc<Self>, key: PublicKey, request: &Request) -> io::Result<Answer> {
        let mut stream = self.work_stream(key, PROJECT).await.map_err(|_| io::ErrorKind::NotConnected)?;
        tokio::time::timeout(ANSWERED_WITHIN, async {
            stream.write_all(&encode(request)).await?;
            read(&mut stream).await
        })
        .await?
    }

    pub(in crate::machines) async fn serve_project(
        self: &Arc<Self>,
        caller: PublicKey,
        mut stream: DuplexStream,
    ) -> io::Result<()> {
        let request = tokio::time::timeout(ANSWERED_WITHIN, read(&mut stream)).await??;
        let roster = self.roster().map_err(io::Error::other)?;
        // A machine with limited access may fetch the private files a machine with full access chose for its
        // checkout, and nothing else. The source
        // checks the caller, checkout, file and revision again before handing over any bytes.
        let fetching = matches!(request, Request::PrivateFile { .. })
            && roster.limited(caller)
            && self.key().is_ok_and(|own| roster.full(own.public()));
        if !roster.full(caller) && !fetching {
            return Ok(());
        }
        let answer = match request {
            Request::EnvironmentStatus { project, expected } => {
                Answer::EnvironmentStatus { result: self.shared_status(project, &expected).await }
            }
            Request::Environment { project, action } => {
                Answer::Environment { result: self.environment(project, *action).await.map(Box::new) }
            }
            Request::PrivateFile { request } => {
                Answer::PrivateFile { bytes: self.private_file(caller, *request).await.ok() }
            }
        };
        stream.write_all(&encode(&answer)).await
    }
}
