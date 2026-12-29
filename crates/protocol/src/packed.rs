//! The whole of what a stream follows, or what the group's stream says, compressed. Each is compressed alone, with
//! nothing carried from one to the next, so that how small one comes out tells nothing of what else the connection
//! carries: another conversation, or a private login, whose terminal is never compressed.

use crate::{Bytes, Failure};
use serde::{Deserialize, Serialize};
use zlib_rs::{DeflateConfig, InflateConfig, ReturnCode, compress_bound, compress_slice, decompress_slice};

/// From here up, compressing takes less time than it saves on any link slower than about 750 Mbit/s. Below, that falls
/// off fast, for a packet or two.
const SMALLEST: usize = 4 * 1024;

/// The most a reader makes room for, on the word of whoever sent it. What is larger goes as it is.
const LARGEST: usize = 64 * 1024 * 1024;

/// Higher levels take twice the time for a few percent.
const LEVEL: i32 = 4;

/// JSON in zlib's format, whose checksum the reader checks. Base64 keeps it a line of text, which any daemon between the
/// two passes on, whatever its version.
#[derive(Clone, Serialize, Deserialize)]
pub struct Packed {
    /// Once unpacked, in bytes.
    size: usize,
    zlib: Bytes,
}

impl Packed {
    /// `None` where it is better sent as it is.
    pub(crate) fn of(json: &str) -> Option<Self> {
        if !(SMALLEST..=LARGEST).contains(&json.len()) {
            return None;
        }
        let mut zlib = vec![0; compress_bound(json.len())];
        let (written, done) = compress_slice(&mut zlib, json.as_bytes(), DeflateConfig::new(LEVEL));
        let written = written.len();
        zlib.truncate(written);
        let as_text = written.div_ceil(3) * 4;
        (done == ReturnCode::Ok && as_text < json.len()).then_some(Self { size: json.len(), zlib: Bytes(zlib) })
    }

    pub(crate) fn json(&self) -> Result<String, Failure> {
        let unreadable = || Failure::failed("the daemon sent something compressed that cannot be read");
        if self.size > LARGEST {
            return Err(unreadable());
        }
        let mut json = vec![0; self.size];
        let (read, done) = decompress_slice(&mut json, &self.zlib.0, InflateConfig::default());
        if done != ReturnCode::Ok || read.len() != self.size {
            return Err(unreadable());
        }
        String::from_utf8(json).map_err(|_| unreadable())
    }
}
