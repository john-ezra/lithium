//! Only the requesting connection has the screen and its input. Nothing here is a thread or an agent tool.
//! The provider's CLI handles the entire sign-in, including saving the result in its own home.

use super::streams::Source;
use super::{Connection, Replying};
use crate::accounts::{LaunchSetup, required_program};
use crate::child::group::{Groups, OutputLimits};
use crate::daemon::Daemon;
use crate::terminal::{self, PrivateTerminal};
use lithium_protocol::{
    Call, Ended, Failure, LoginScreen, LoginStatus, RequestId, SendId, SignIn, Streamed, Subscription, request,
};
use serde::Deserialize;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::{OwnedMutexGuard, watch};

impl<W> Connection<'_, W> {
    pub(super) fn login(&mut self, request: RequestId, asked: request::ProviderLogin) -> Replying {
        let source = self.open_login(request, &asked.agent);
        Replying::Now(self.open_stream(asked.replier(request), asked.streamer(request), source))
    }

    fn open_login(&mut self, request: RequestId, agent: &str) -> Result<Login, Failure> {
        let (provider, launching, _) = target(self.daemon, agent)?;
        let claim =
            launching.claim_sign_in().ok_or_else(|| Failure::refused("A sign-in is already open for this account."))?;
        let enabled = launching.follow();
        let mut command = cli(&provider, &launching)?;
        match provider.as_str() {
            "claude" => command.args(["auth", "login"]).env("BROWSER", "false"),
            "codex" => command.args(["login", "--device-auth"]),
            _ => unreachable!("only Claude and Codex have a login"),
        };
        let session = SendId::new().map_err(|_| Failure::failed("Could not open a private session."))?;
        let (input, terminal) = self
            .daemon
            .terminals()
            .private(command)
            .map_err(|_| Failure::failed("Could not start the provider's sign-in."))?;
        self.logins.insert(session, (input, request));
        Ok(Login {
            daemon: self.daemon.clone(),
            agent: agent.to_owned(),
            provider,
            launching,
            enabled,
            session,
            terminal,
            _claim: claim,
        })
    }

    pub(super) fn type_in(&self, asked: request::ProviderLoginInput) -> Result<(), Failure> {
        let (input, _) = self.logins.get(&asked.session).ok_or_else(|| Failure::not_found("No such sign-in."))?;
        input.type_in(asked.bytes).then_some(()).ok_or_else(|| Failure::failed("Sign-in could not take the input."))
    }
}

struct Login {
    daemon: Arc<Daemon>,
    agent: String,
    provider: String,
    launching: LaunchSetup,
    enabled: watch::Receiver<bool>,
    session: SendId,
    terminal: PrivateTerminal,
    _claim: OwnedMutexGuard<()>,
}

impl Source<LoginScreen, LoginStatus> for Login {
    async fn next(&mut self) -> Streamed<LoginScreen, LoginStatus> {
        let result = tokio::select! {
            biased;
            _ = self.enabled.wait_for(|enabled| !*enabled) => {
                return Streamed::End(Ended::Failed(Failure::refused("The provider is disabled.")));
            }
            result = self.terminal.next() => result,
        };
        match result {
            Ok(Some(text)) => {
                let link = text.split_whitespace().find(|part| part.starts_with("https://")).map(str::to_owned);
                Streamed::Item(LoginScreen { session: self.session, text, link })
            }
            Ok(None) => {
                let home = self.launching.home();
                self.daemon.accounts().signed_in(self.daemon.agents(), &self.provider, home.as_deref());
                Streamed::End(match status(&self.daemon, &self.agent).await {
                    Ok(status) => Ended::Completed(status),
                    Err(failure) => Ended::Failed(failure),
                })
            }
            Err(_) => Streamed::End(Ended::Failed(Failure::failed("The provider did not complete sign-in."))),
        }
    }
}

/// The provider, the account that signs in, and the account itself.
fn target(daemon: &Daemon, agent: &str) -> Result<(String, LaunchSetup, LaunchSetup), Failure> {
    daemon.machines.standing().require_work().map_err(Failure::refused)?;
    daemon
        .accounts()
        .login(agent)
        .filter(|(provider, ..)| matches!(provider.as_str(), "claude" | "codex"))
        .ok_or_else(|| Failure::refused("Choose an enabled, installed provider account."))
}

/// Never give a login command the preset's arbitrary arguments or the daemon's working directory.
fn cli(provider: &str, launching: &LaunchSetup) -> Result<Command, Failure> {
    let program = required_program(provider, provider).map_err(Failure::failed)?;
    let home = lithium_protocol::home().ok_or_else(|| Failure::failed("The user has no home folder."))?;
    let mut command = Command::new(program);
    command.current_dir(home).env_clear().envs(terminal::environment(std::env::vars_os()));
    if provider == "claude" {
        crate::claude::launch::private_environment(&mut command);
    }
    launching.kept().map_err(Failure::failed)?.apply(&mut command);
    Ok(command)
}

/// Checked as the account itself starts its programs, so that it says what the account's threads will use: a preset
/// shares the first account's folder, and has variables of its own.
pub(super) async fn status(daemon: &Daemon, agent: &str) -> Result<LoginStatus, Failure> {
    let (provider, _, launching) = target(daemon, agent)?;
    let since = launching.generation();
    let result = if provider == "claude" {
        claude_status(cli(&provider, &launching)?)
            .await
            .unwrap_or(LoginStatus { sign_in: SignIn::Unavailable, expires_at: None })
    } else {
        let sign_in = match daemon.agents().sign_in(agent).await {
            SignIn::Email(_) => SignIn::SignedIn,
            other => other,
        };
        LoginStatus { sign_in, expires_at: None }
    };
    if !since.current() || !launching.enabled() {
        return Err(Failure::refused("The provider changed during the sign-in check."));
    }
    Ok(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeStatus {
    logged_in: bool,
    auth_method: Option<String>,
    api_provider: Option<String>,
    login_expires_at: Option<String>,
}

async fn claude_status(mut command: Command) -> Option<LoginStatus> {
    command.args(["auth", "status"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let process = Groups::default().start_alone("a Claude sign-in check", &mut command).ok()?;
    let kept = OutputLimits { stdout: 65536, stderr: 0 };
    let read = process.output_when(tokio::time::sleep(Duration::from_secs(15)), kept).await.ok()?;
    let status: ClaudeStatus = serde_json::from_slice(&read.stdout).ok()?;
    if read.cut || read.status.code() != Some(if status.logged_in { 0 } else { 1 }) {
        return None;
    }
    let sign_in = match (status.logged_in, status.auth_method.as_deref(), status.api_provider.as_deref()) {
        (false, ..) => SignIn::SignedOut,
        (true, Some("api_key" | "api_key_helper"), _) => SignIn::ApiKey,
        (true, _, Some("bedrock")) => SignIn::AmazonBedrock,
        (true, _, Some("vertex")) => SignIn::GoogleCloud,
        (true, Some("third_party"), _) => SignIn::CloudProvider,
        _ => SignIn::SignedIn,
    };
    let expires_at = status
        .login_expires_at
        .and_then(|value| value.parse::<jiff::Timestamp>().ok())
        .filter(|_| sign_in == SignIn::SignedIn)
        .map(|time| time.as_second());
    Some(LoginStatus { sign_in, expires_at })
}
