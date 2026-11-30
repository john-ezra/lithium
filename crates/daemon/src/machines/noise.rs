//! The Noise protocol as the link format uses it, through `snow`: a machine's keys, the pre-shared key a code gives,
//! the handshakes, and frames.

use lithium_protocol::machines::{CODE_LABEL, PROLOGUE, PairingCode, TAILNET_PAIRING};
use snow::params::{DHChoice, HashChoice};
use snow::resolvers::{CryptoResolver, DefaultResolver};
use std::fmt;
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The pairing handshake.
const PAIRING_PATTERN: &str = "Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s";

/// The handshake of a link, and of a connection between members.
const KNOWN_PATTERN: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";

/// The handshake of a pairing over Tailscale.
const TAILNET_PATTERN: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";

/// The tag every transport message carries.
const TAG: usize = 16;

/// A machine's X25519 private key, whose `Debug` shows nothing of it.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct PrivateKey(pub(super) [u8; 32]);

impl fmt::Debug for PrivateKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PrivateKey(..)")
    }
}

/// A machine's X25519 public key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct PublicKey(pub(super) [u8; 32]);

impl PrivateKey {
    /// A new key, from the system's source of randomness.
    pub(super) fn generate() -> io::Result<Self> {
        let pair = snow::Builder::new(pattern()).generate_keypair().map_err(failed)?;
        Ok(Self(pair.private.as_slice().try_into().expect("an X25519 private key is 32 bytes")))
    }

    pub(super) fn public(&self) -> PublicKey {
        let mut dh = DefaultResolver.resolve_dh(&DHChoice::Curve25519).expect("the build resolves X25519");
        dh.set(&self.0);
        PublicKey(dh.pubkey().try_into().expect("an X25519 public key is 32 bytes"))
    }
}

/// The pre-shared key a pairing handshake proves `code` with, as the protocol crate's documentation says.
pub(super) fn pre_shared_key(code: &PairingCode) -> [u8; 32] {
    let mut hash = DefaultResolver.resolve_hash(&HashChoice::Blake2s).expect("the build resolves BLAKE2s");
    hash.input(CODE_LABEL.as_bytes());
    hash.input(code.bytes());
    let mut out = [0; 64];
    hash.result(&mut out);
    out[..32].try_into().expect("BLAKE2s gives 32 bytes")
}

/// A new pairing code, from the system's source of randomness.
pub(super) fn new_code() -> io::Result<PairingCode> {
    let mut bytes = [0; 16];
    let mut random = DefaultResolver.resolve_rng().expect("the build resolves a source of randomness");
    random.try_fill_bytes(&mut bytes).map_err(failed)?;
    Ok(PairingCode::from_bytes(bytes))
}

fn pattern() -> snow::params::NoiseParams {
    PAIRING_PATTERN.parse().expect("the pairing pattern parses")
}

/// The prologue of the connection whose first byte is `first`.
fn prologue(first: u8) -> Vec<u8> {
    [PROLOGUE.as_bytes(), &[first]].concat()
}

/// A pairing handshake for the connection whose first byte is `first`, as the machine whose key is `own`, proving
/// `psk`, as the caller if `initiator`.
pub(super) fn handshake(
    first: u8,
    own: &PrivateKey,
    psk: &[u8; 32],
    initiator: bool,
) -> io::Result<snow::HandshakeState> {
    let prologue = prologue(first);
    let builder = snow::Builder::new(pattern())
        .local_private_key(&own.0)
        .and_then(|builder| builder.prologue(&prologue))
        .and_then(|builder| builder.psk(0, psk))
        .map_err(failed)?;
    if initiator { builder.build_initiator() } else { builder.build_responder() }.map_err(failed)
}

/// The handshake of a connection whose first byte is `first`, a link or one between members, in which each side
/// proves the key the other holds of it, as the machine whose key is `own`: the caller's, to the machine whose key is
/// `target`, or, with none, the target's.
pub(super) fn known_handshake(
    first: u8,
    own: &PrivateKey,
    target: Option<&PublicKey>,
) -> io::Result<snow::HandshakeState> {
    let prologue = prologue(first);
    let builder = snow::Builder::new(KNOWN_PATTERN.parse().expect("the link pattern parses"))
        .local_private_key(&own.0)
        .and_then(|builder| builder.prologue(&prologue));
    match target {
        Some(target) => builder.and_then(|builder| builder.remote_public_key(&target.0)?.build_initiator()),
        None => builder.and_then(snow::Builder::build_responder),
    }
    .map_err(failed)
}

/// A handshake of a pairing over Tailscale, as the machine whose key is `own`, as the caller if `initiator`.
pub(super) fn tailnet_handshake(own: &PrivateKey, initiator: bool) -> io::Result<snow::HandshakeState> {
    let prologue = prologue(TAILNET_PAIRING);
    let builder = snow::Builder::new(TAILNET_PATTERN.parse().expect("the pattern of a pairing over Tailscale parses"))
        .local_private_key(&own.0)
        .and_then(|builder| builder.prologue(&prologue))
        .map_err(failed)?;
    if initiator { builder.build_initiator() } else { builder.build_responder() }.map_err(failed)
}

/// The far side's key, once the handshake has it.
pub(super) fn remote(handshake: &snow::HandshakeState) -> io::Result<PublicKey> {
    let key = handshake.get_remote_static().and_then(|key| <[u8; 32]>::try_from(key).ok());
    key.map(PublicKey).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the far machine sent no key"))
}

/// A failure of `snow`'s, in its own fixed words.
pub(super) fn failed(error: snow::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the Noise exchange failed: {error}"))
}

/// Writes the next handshake message, with no payload, as one frame.
pub(super) async fn write_handshake(
    writer: &mut (impl AsyncWrite + Unpin),
    handshake: &mut snow::HandshakeState,
) -> io::Result<()> {
    let mut message = [0; lithium_protocol::machines::HANDSHAKE_FRAME];
    let length = handshake.write_message(&[], &mut message).map_err(failed)?;
    write_frame(writer, &message[..length]).await
}

/// Reads `message`, a handshake message, refusing one with a payload, as none of this format's has.
pub(super) fn read_handshake(handshake: &mut snow::HandshakeState, message: &[u8]) -> io::Result<()> {
    match handshake.read_message(message, &mut [0; lithium_protocol::machines::HANDSHAKE_FRAME]).map_err(failed)? {
        0 => Ok(()),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "a pairing's handshake message carries a payload")),
    }
}

/// Reads one frame of at most `limit` bytes. A frame longer is refused before any of it is read.
pub(super) async fn read_frame(reader: &mut (impl AsyncRead + Unpin), limit: usize) -> io::Result<Vec<u8>> {
    let length = usize::from(reader.read_u16().await?);
    if length > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "a frame is longer than allowed"));
    }
    let mut frame = vec![0; length];
    reader.read_exact(&mut frame).await?;
    Ok(frame)
}

/// Writes `message` as one frame.
pub(super) async fn write_frame(writer: &mut (impl AsyncWrite + Unpin), message: &[u8]) -> io::Result<()> {
    let length = u16::try_from(message.len()).expect("a Noise message is at most 65,535 bytes");
    writer.write_all(&[&length.to_be_bytes()[..], message].concat()).await?;
    writer.flush().await
}

/// Reads one transport frame of at most `limit` bytes and opens it.
pub(super) async fn read_transport(
    reader: &mut (impl AsyncRead + Unpin),
    transport: &mut snow::TransportState,
    limit: usize,
) -> io::Result<Vec<u8>> {
    open(transport, &read_frame(reader, limit).await?)
}

/// Seals `plain` and writes it as one frame.
pub(super) async fn write_transport(
    writer: &mut (impl AsyncWrite + Unpin),
    transport: &mut snow::TransportState,
    plain: &[u8],
) -> io::Result<()> {
    write_frame(writer, &seal(transport, plain)?).await
}

/// The transport message `frame` holds, opened.
pub(super) fn open(transport: &mut snow::TransportState, frame: &[u8]) -> io::Result<Vec<u8>> {
    if frame.len() < TAG {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "a frame is shorter than a transport message's tag"));
    }
    let mut plain = vec![0; frame.len()];
    let length = transport.read_message(frame, &mut plain).map_err(failed)?;
    plain.truncate(length);
    Ok(plain)
}

/// `plain`, sealed as the next transport message.
pub(super) fn seal(transport: &mut snow::TransportState, plain: &[u8]) -> io::Result<Vec<u8>> {
    let mut sealed = vec![0; plain.len() + TAG];
    let length = transport.write_message(plain, &mut sealed).map_err(failed)?;
    sealed.truncate(length);
    Ok(sealed)
}
