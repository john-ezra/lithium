//! Tailscale is asked only through its own command; Lithium reads none of its files. What Tailscale says is never
//! logged or quoted, since its errors can hold keys and the names of devices, so a failure is told only by its kind, in
//! fixed words.

use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

const ANSWERED_WITHIN: Duration = Duration::from_millis(3_500);

/// The app does not put the command on `PATH`.
const MAC_APP: &str = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";

/// Shown to the user in fixed words, never in Tailscale's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unavailable {
    NotInstalled,
    NotRunning,
    SignedOut,
    NoAddress,
    Unanswered,
    /// Tailscale would not answer this user, or answered with what cannot be read.
    Failed,
}

impl fmt::Display for Unavailable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NotInstalled => "Tailscale is not installed on this machine",
            Self::NotRunning => "Tailscale is not running on this machine",
            Self::SignedOut => "Tailscale on this machine is signed out",
            Self::NoAddress => "Tailscale has yet to give this machine an address",
            Self::Unanswered => "Tailscale on this machine did not answer within a few seconds",
            Self::Failed => "Tailscale on this machine could not be asked",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Owner {
    /// Signed in as the same Tailscale user as this machine, neither tagged nor shared in.
    Own,
    OtherUser,
    Tagged,
    Shared,
    /// Tailscale names no user for it, or none for this machine.
    Unknown,
}

impl fmt::Display for Owner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Own => "signed in to Tailscale as this machine's user",
            Self::OtherUser => "signed in to Tailscale as another user",
            Self::Tagged => "tagged, so no user's own",
            Self::Shared => "shared in from another tailnet",
            Self::Unknown => "of no user Tailscale names",
        })
    }
}

impl Owner {
    /// A tagged device is no user's, whatever user Tailscale files it under, and two users Tailscale does not name are
    /// not the same user.
    fn of(user: Option<i64>, tagged: bool, shared: bool, own: Option<i64>) -> Self {
        match (user, own) {
            _ if tagged => Self::Tagged,
            _ if shared => Self::Shared,
            (Some(user), Some(own)) if user == own => Self::Own,
            (Some(_), Some(_)) => Self::OtherUser,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Status {
    pub own_id: Option<String>,
    pub addresses: Vec<IpAddr>,
    /// In the order of their names.
    pub devices: Vec<Device>,
    user: Option<i64>,
}

#[derive(Debug)]
pub(crate) struct Device {
    pub id: Option<String>,
    pub name: String,
    /// IPv4 only.
    pub addresses: Vec<IpAddr>,
    pub online: bool,
    pub owner: Owner,
}

/// Asks Tailscale nothing.
pub(crate) fn installed() -> bool {
    program().is_some()
}

pub(crate) async fn status() -> Result<Status, Unavailable> {
    let printed = match ask(&["status", "--json"]).await? {
        Answer::Printed(printed) => printed,
        Answer::Failed(said) => return Err(diagnosed(&said).unwrap_or(Unavailable::Failed)),
    };
    let status: StatusJson = serde_json::from_slice(&printed).map_err(|_| Unavailable::Failed)?;
    // `tailscale down` keeps the last network map, so a status with this machine in it says nothing of whether the
    // tailnet is up.
    match status.backend_state.as_deref() {
        Some("Running") => {}
        Some("NeedsLogin" | "NeedsMachineAuth") => return Err(Unavailable::SignedOut),
        _ => return Err(Unavailable::NotRunning),
    }
    let own = status.own.ok_or(Unavailable::Failed)?;
    let mut devices: Vec<Device> = status
        .peers
        .into_values()
        .map(|peer| {
            let addresses = ipv4(&peer.addresses);
            Device {
                name: name_of(peer.dns_name.as_deref(), peer.host_name.as_deref(), &addresses),
                online: peer.online,
                owner: Owner::of(peer.user(), !peer.tags.is_empty(), peer.shared(), own.user()),
                id: peer.id.filter(|id| !id.is_empty()),
                addresses,
            }
        })
        .collect();
    devices.sort_by(|one, other| one.name.cmp(&other.name));
    Ok(Status { user: own.user(), addresses: own.addresses, own_id: own.id.filter(|id| !id.is_empty()), devices })
}

impl Status {
    /// Only a device on this user's tailnet can be associated with a paired machine.
    pub(crate) fn device_at(&self, address: IpAddr) -> Option<&str> {
        self.devices
            .iter()
            .find(|peer| peer.owner == Owner::Own && peer.addresses.contains(&address.to_canonical()))?
            .id
            .as_deref()
    }

    /// `None` where Tailscale places no device there, or names one that does not hold `source`'s address.
    pub(crate) async fn whois(&self, source: SocketAddr) -> Result<Option<(String, Owner)>, Unavailable> {
        let source_given = source.to_string();
        let printed = match ask(&["whois", "--proto", "tcp", "--json", &source_given]).await? {
            Answer::Printed(printed) => printed,
            Answer::Failed(said) => return diagnosed(&said).map_or(Ok(None), Err),
        };
        let whois: WhoisJson = serde_json::from_slice(&printed).map_err(|_| Unavailable::Failed)?;
        let Some(node) = whois.node else { return Ok(None) };
        // Each address is a prefix, as `100.64.0.7/32`.
        let addresses: Vec<IpAddr> =
            node.addresses.iter().filter_map(|prefix| prefix.split('/').next()?.parse().ok()).collect();
        if !addresses.contains(&source.ip()) {
            return Ok(None);
        }
        let host = node.host_info.as_ref().and_then(|host| host.host_name.as_deref());
        let name = name_of(node.name.as_deref(), host, &ipv4(&addresses));
        let shared = node.sharer.is_some_and(|sharer| sharer != 0) || node.host_info.is_some_and(|host| host.sharee);
        let user = node.user.filter(|&user| user != 0);
        Ok(Some((name, Owner::of(user, !node.tags.is_empty(), shared, self.user))))
    }
}

enum Answer {
    Printed(Vec<u8>),
    Failed(String),
}

async fn ask(args: &[&str]) -> Result<Answer, Unavailable> {
    let program = program().ok_or(Unavailable::NotInstalled)?;
    let mut command = tokio::process::Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    // The macOS app's binary is the app and the command both, and takes itself for the app where no shell started it,
    // as under a login service, unless told so.
    command.env("TAILSCALE_BE_CLI", "1");
    let output = tokio::time::timeout(ANSWERED_WITHIN, command.output())
        .await
        .map_err(|_| Unavailable::Unanswered)?
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => Unavailable::NotInstalled,
            _ => Unavailable::Failed,
        })?;
    Ok(match output.status.success() {
        true => Answer::Printed(output.stdout),
        false => Answer::Failed(String::from_utf8_lossy(&output.stderr).to_lowercase()),
    })
}

fn diagnosed(said: &str) -> Option<Unavailable> {
    let any = |words: &[&str]| words.iter().any(|word| said.contains(word));
    if any(&["not logged in", "logged out", "need login", "needs login"]) {
        Some(Unavailable::SignedOut)
    } else if any(&["doesn't appear to be running", "tailscaled.service not running", "tailscale is stopped"])
        || (said.contains("failed to connect to local tailscale")
            && any(&["connection refused", "no such file or directory"]))
    {
        Some(Unavailable::NotRunning)
    } else if any(&["permission denied", "access denied", "must be root", "operation not permitted"]) {
        Some(Unavailable::Failed)
    } else {
        None
    }
}

fn program() -> Option<PathBuf> {
    let on_path = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path).map(|folder| folder.join("tailscale")).find(|path| executable(path))
    });
    on_path.or_else(|| {
        let app = Path::new(MAC_APP);
        (cfg!(target_os = "macos") && executable(app)).then(|| app.to_owned())
    })
}

fn executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
}

fn ipv4(addresses: &[IpAddr]) -> Vec<IpAddr> {
    addresses.iter().copied().filter(IpAddr::is_ipv4).collect()
}

/// The tailnet name comes first because it follows a rename there.
fn name_of(dns_name: Option<&str>, host_name: Option<&str>, addresses: &[IpAddr]) -> String {
    let label = dns_name.and_then(|name| name.split('.').next()).map(str::trim).filter(|label| !label.is_empty());
    let host = host_name.map(str::trim).filter(|host| !host.is_empty());
    label.or(host).map_or_else(|| addresses.first().map(IpAddr::to_string).unwrap_or_default(), str::to_owned)
}

#[derive(Deserialize)]
struct StatusJson {
    #[serde(rename = "BackendState")]
    backend_state: Option<String>,
    #[serde(rename = "Self")]
    own: Option<PeerJson>,
    #[serde(rename = "Peer", default, deserialize_with = "null_as_empty")]
    peers: BTreeMap<String, PeerJson>,
}

// Each user is a number Tailscale leaves out, or writes as 0, where it names none, and anything else is not read.
#[derive(Deserialize)]
struct PeerJson {
    #[serde(rename = "ID")]
    id: Option<String>,
    #[serde(rename = "UserID")]
    user: Option<i64>,
    #[serde(rename = "DNSName")]
    dns_name: Option<String>,
    #[serde(rename = "HostName")]
    host_name: Option<String>,
    #[serde(rename = "TailscaleIPs", default, deserialize_with = "null_as_empty")]
    addresses: Vec<IpAddr>,
    #[serde(rename = "Online", default)]
    online: bool,
    #[serde(rename = "Tags", default, deserialize_with = "null_as_empty")]
    tags: Vec<String>,
    #[serde(rename = "ShareeNode", default)]
    sharee: bool,
    #[serde(rename = "AltSharerUserID")]
    sharer: Option<i64>,
}

impl PeerJson {
    fn user(&self) -> Option<i64> {
        self.user.filter(|&user| user != 0)
    }

    fn shared(&self) -> bool {
        self.sharee || self.sharer.is_some_and(|sharer| sharer != 0)
    }
}

#[derive(Deserialize)]
struct WhoisJson {
    #[serde(rename = "Node")]
    node: Option<NodeJson>,
}

#[derive(Deserialize)]
struct NodeJson {
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "User")]
    user: Option<i64>,
    #[serde(rename = "Addresses", default, deserialize_with = "null_as_empty")]
    addresses: Vec<String>,
    #[serde(rename = "Tags", default, deserialize_with = "null_as_empty")]
    tags: Vec<String>,
    #[serde(rename = "Sharer")]
    sharer: Option<i64>,
    #[serde(rename = "Hostinfo")]
    host_info: Option<HostInfoJson>,
}

#[derive(Deserialize)]
struct HostInfoJson {
    #[serde(rename = "Hostname")]
    host_name: Option<String>,
    #[serde(rename = "ShareeNode", default)]
    sharee: bool,
}

/// Tailscale writes an empty list or map as `null`, as Go writes an empty slice or map.
fn null_as_empty<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(deserializer: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}
