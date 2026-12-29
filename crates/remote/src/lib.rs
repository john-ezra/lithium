//! The encrypted connection to a daemon over the network: how its bytes are framed and sealed, how each end proves its
//! key, how a daemon is reached at the addresses it may have, and how one connection carries many streams. Daemons use
//! it to link to each other, and a phone, which has no daemon of its own, to reach the one it is paired with. The
//! formats are the ones [`lithium_protocol::machines`] describes.
//!
//! A phone's app builds this crate too, so nothing here starts a program or needs a local socket.

pub mod dial;
pub mod noise;
pub mod phone;
pub mod qr;
pub mod streams;
