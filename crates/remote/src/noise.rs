use lithium_protocol::machines::{CODE_LABEL, HANDSHAKE_FRAME, PROLOGUE, PairingCode};
use lithium_protocol::{MemberId, decode, encode};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use snow::params::{DHChoice, HashChoice};
use snow::resolvers::{CryptoResolver, DefaultResolver};
use std::fmt;
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const PAIRING_PATTERN: &str = "Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s";

/// For links and connections between members, in which each side proves the key the other holds of it.
const KNOWN_PATTERN: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";

const TAILNET_PATTERN: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";

/// The tag every transport message carries.
const TAG: usize = 16;

/// Its `Debug` shows nothing of it.
#[derive(Clone, PartialEq, Eq)]
pub struct PrivateKey(pub [u8; 32]);

impl fmt::Debug for PrivateKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PrivateKey(..)")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PublicKey(pub [u8; 32]);

impl PrivateKey {
    pub fn generate() -> io::Result<Self> {
        let pair = snow::Builder::new(pattern()).generate_keypair().map_err(failed)?;
        Ok(Self(pair.private.as_slice().try_into().expect("an X25519 private key is 32 bytes")))
    }

    pub fn public(&self) -> PublicKey {
        let mut dh = DefaultResolver.resolve_dh(&DHChoice::Curve25519).expect("the build resolves X25519");
        dh.set(&self.0);
        PublicKey(dh.pubkey().try_into().expect("an X25519 public key is 32 bytes"))
    }
}

impl PublicKey {
    /// Names a machine to the other members. A local alias is private and may point to a different member on the
    /// receiver.
    pub fn member_id(self) -> MemberId {
        let hash = Sha256::new().chain_update(b"lithium child owner").chain_update(self.0).finalize();
        MemberId(hex(&hash.into()))
    }
}

/// Must match the derivation the protocol crate's documentation gives.
pub fn pre_shared_key(code: &PairingCode) -> [u8; 32] {
    let mut hash = DefaultResolver.resolve_hash(&HashChoice::Blake2s).expect("the build resolves BLAKE2s");
    hash.input(CODE_LABEL.as_bytes());
    hash.input(code.bytes());
    let mut out = [0; 64];
    hash.result(&mut out);
    out[..32].try_into().expect("BLAKE2s gives 32 bytes")
}

pub fn new_code() -> io::Result<PairingCode> {
    random_id().map(PairingCode::from_bytes)
}

pub fn random_id() -> io::Result<[u8; 16]> {
    let mut bytes = [0; 16];
    let mut random = DefaultResolver.resolve_rng().expect("the build resolves a source of randomness");
    random.try_fill_bytes(&mut bytes).map_err(failed)?;
    Ok(bytes)
}

fn pattern() -> snow::params::NoiseParams {
    PAIRING_PATTERN.parse().expect("the pairing pattern parses")
}

fn prologue(first: u8) -> Vec<u8> {
    [PROLOGUE.as_bytes(), &[first]].concat()
}

pub fn handshake(first: u8, own: &PrivateKey, psk: &[u8; 32], initiator: bool) -> io::Result<snow::HandshakeState> {
    let prologue = prologue(first);
    let builder = snow::Builder::new(pattern())
        .local_private_key(&own.0)
        .and_then(|builder| builder.prologue(&prologue))
        .and_then(|builder| builder.psk(0, psk))
        .map_err(failed)?;
    if initiator { builder.build_initiator() } else { builder.build_responder() }.map_err(failed)
}

/// With a `target`, this side is the caller; with none, the one called.
pub fn known_handshake(first: u8, own: &PrivateKey, target: Option<&PublicKey>) -> io::Result<snow::HandshakeState> {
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

pub fn tailnet_handshake(first: u8, own: &PrivateKey, initiator: bool) -> io::Result<snow::HandshakeState> {
    let prologue = prologue(first);
    let builder = snow::Builder::new(TAILNET_PATTERN.parse().expect("the pattern of a pairing over Tailscale parses"))
        .local_private_key(&own.0)
        .and_then(|builder| builder.prologue(&prologue))
        .map_err(failed)?;
    if initiator { builder.build_initiator() } else { builder.build_responder() }.map_err(failed)
}

pub fn remote(handshake: &snow::HandshakeState) -> io::Result<PublicKey> {
    let key = handshake.get_remote_static().and_then(|key| <[u8; 32]>::try_from(key).ok());
    key.map(PublicKey).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the far machine sent no key"))
}

pub fn failed(error: snow::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the Noise exchange failed: {error}"))
}

/// A peer can close on the first byte, so either write can report the same refusal as the read.
/// Only a close gives `None`. An invalid reply must still fail the handshake.
pub async fn first_reply(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    first: u8,
    handshake: &mut snow::HandshakeState,
) -> io::Result<Option<Vec<u8>>> {
    use io::ErrorKind::{BrokenPipe, ConnectionReset, UnexpectedEof};

    let exchange = async {
        stream.write_u8(first).await?;
        write_handshake(stream, handshake).await?;
        read_frame(stream, HANDSHAKE_FRAME).await
    };
    match exchange.await {
        Err(error) if matches!(error.kind(), UnexpectedEof | BrokenPipe | ConnectionReset) => Ok(None),
        reply => reply.map(Some),
    }
}

pub async fn write_handshake(
    writer: &mut (impl AsyncWrite + Unpin),
    handshake: &mut snow::HandshakeState,
) -> io::Result<()> {
    let mut message = [0; HANDSHAKE_FRAME];
    let length = handshake.write_message(&[], &mut message).map_err(failed)?;
    write_frame(writer, &message[..length]).await
}

/// None of this format's handshake messages carries a payload.
pub fn read_handshake(handshake: &mut snow::HandshakeState, message: &[u8]) -> io::Result<()> {
    match handshake.read_message(message, &mut [0; HANDSHAKE_FRAME]).map_err(failed)? {
        0 => Ok(()),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "a pairing's handshake message carries a payload")),
    }
}

/// A frame longer than `limit` is refused before any of it is read.
pub async fn read_frame(reader: &mut (impl AsyncRead + Unpin), limit: usize) -> io::Result<Vec<u8>> {
    let length = usize::from(reader.read_u16().await?);
    if length > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "a frame is longer than allowed"));
    }
    let mut frame = vec![0; length];
    reader.read_exact(&mut frame).await?;
    Ok(frame)
}

pub async fn write_frame(writer: &mut (impl AsyncWrite + Unpin), message: &[u8]) -> io::Result<()> {
    let length = u16::try_from(message.len()).expect("a Noise message is at most 65,535 bytes");
    writer.write_all(&[&length.to_be_bytes()[..], message].concat()).await?;
    writer.flush().await
}

pub async fn read_transport(
    reader: &mut (impl AsyncRead + Unpin),
    transport: &mut snow::TransportState,
    limit: usize,
) -> io::Result<Vec<u8>> {
    open(transport, &read_frame(reader, limit).await?)
}

pub async fn write_transport(
    writer: &mut (impl AsyncWrite + Unpin),
    transport: &mut snow::TransportState,
    plain: &[u8],
) -> io::Result<()> {
    write_frame(writer, &seal(transport, plain)?).await
}

pub fn open(transport: &mut snow::TransportState, frame: &[u8]) -> io::Result<Vec<u8>> {
    if frame.len() < TAG {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "a frame is shorter than a transport message's tag"));
    }
    let mut plain = vec![0; frame.len()];
    let length = transport.read_message(frame, &mut plain).map_err(failed)?;
    plain.truncate(length);
    Ok(plain)
}

pub fn seal(transport: &mut snow::TransportState, plain: &[u8]) -> io::Result<Vec<u8>> {
    let mut sealed = vec![0; plain.len() + TAG];
    let length = transport.write_message(plain, &mut sealed).map_err(failed)?;
    sealed.truncate(length);
    Ok(sealed)
}

/// Sends one JSON message, in as many frames as it takes.
pub async fn send(
    stream: &mut (impl AsyncWrite + Unpin),
    transport: &mut snow::TransportState,
    message: &impl Serialize,
) -> io::Result<()> {
    let bytes = encode(message);
    // JSON contains no raw zero. Prefix only nonfinal chunks so short messages keep their wire format.
    let mut rest = bytes.as_slice();
    while rest.len() > 65519 {
        let (chunk, tail) = rest.split_at(60000);
        let mut frame = Vec::with_capacity(chunk.len() + 1);
        frame.push(0);
        frame.extend_from_slice(chunk);
        write_transport(stream, transport, &frame).await?;
        rest = tail;
    }
    write_transport(stream, transport, rest).await
}

/// `None` where it is not a `T`, as a request of a later Lithium.
pub async fn receive<T: for<'de> Deserialize<'de>>(
    stream: &mut (impl AsyncRead + Unpin),
    transport: &mut snow::TransportState,
) -> io::Result<Option<T>> {
    let mut plain = Vec::new();
    loop {
        let next = open(transport, &read_frame(stream, usize::from(u16::MAX)).await?)?;
        if plain.len() + next.len() > 32 * 1024 * 1024 {
            return Err(io::Error::other("Group message too large."));
        }
        if let Some(part) = next.strip_prefix(&[0]) {
            plain.extend_from_slice(part);
        } else {
            plain.extend(next);
            break;
        }
    }
    let text = std::str::from_utf8(&plain).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8 text"))?;
    Ok(decode(text).ok())
}

/// Lowercase, the one form a key is written in.
pub fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn parse_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut bytes = [0; 32];
    for (byte, at) in bytes.iter_mut().zip((0..64).step_by(2)) {
        *byte = u8::from_str_radix(&text[at..at + 2], 16).ok()?;
    }
    Some(bytes)
}

impl Serialize for PublicKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex(&self.0))
    }
}

impl<'de> Deserialize<'de> for PublicKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse_hex(&text).map(Self).ok_or_else(|| serde::de::Error::custom("not a key"))
    }
}
