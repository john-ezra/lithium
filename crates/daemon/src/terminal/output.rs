//! A byte-bounded log of a running terminal's output and resizes. Followers read from their own cursor, coalescing
//! consecutive output bytes into bounded frames without ever crossing a resize boundary. A follower whose cursor falls
//! behind the retained window resyncs from a fresh screen snapshot instead.

use lithium_protocol::TerminalSize;
use std::collections::VecDeque;

/// Output bytes retained for followers before one that falls behind is resynced from the screen. A follower on a slow
/// link is sent all of it before it catches up, so it stays below what a screen with a full history commonly takes.
const OUTPUT_RING_BYTES: usize = 512 * 1024;

/// Maximum raw output bytes coalesced into one `TerminalEvent::Output` frame, keeping multiplexed streams responsive.
const MAX_OUTPUT_FRAME: usize = 16 * 1024;

/// Initial non-empty allocation for a terminal's output ring, avoiding repeated tiny growths during normal typing
/// while keeping idle terminals at zero heap bytes.
const INITIAL_ALLOC_BYTES: usize = 4 * 1024;

/// Maximum resize markers retained at once, bounding memory if a terminal is resized repeatedly without output.
const MAX_RESIZE_MARKERS: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Cursor {
    epoch: u64,
    offset: u64,
    resize: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Next {
    Output(Vec<u8>),
    Resized(TerminalSize),
    /// The screen was replaced out-of-band (history restore); resync at once.
    Reset,
    /// The follower fell behind the retained ring; resync from the screen.
    Lagged,
    /// Caught up to the current frontier.
    Waiting,
}

#[derive(Clone, Copy)]
struct ResizeMarker {
    offset: u64,
    size: TerminalSize,
}

pub(super) struct OutputRing {
    bytes: VecDeque<u8>,
    /// Total stream byte position at the end of `bytes`.
    head: u64,
    /// Earliest byte position still present in `bytes` (`head - bytes.len() as u64`).
    tail: u64,
    /// Resizes at or after `tail`, in order. Element `i` has sequence number `tail_resize + i`.
    resizes: VecDeque<ResizeMarker>,
    /// Sequence number of `resizes.front()`, or `next_resize` when `resizes` is empty.
    tail_resize: u64,
    /// Sequence number assigned to the next recorded resize.
    next_resize: u64,
    /// Incremented whenever the screen is replaced out-of-band, as on history restore.
    epoch: u64,
    capacity: usize,
}

impl OutputRing {
    pub(super) fn new() -> Self {
        Self::with_capacity(OUTPUT_RING_BYTES)
    }

    fn with_capacity(capacity: usize) -> Self {
        assert!(capacity > 0, "an output ring must retain at least one byte");
        Self {
            bytes: VecDeque::new(),
            head: 0,
            tail: 0,
            resizes: VecDeque::new(),
            tail_resize: 0,
            next_resize: 0,
            epoch: 0,
            capacity,
        }
    }

    pub(super) fn cursor(&self) -> Cursor {
        Cursor { epoch: self.epoch, offset: self.head, resize: self.next_resize }
    }

    pub(super) fn push(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.head += data.len() as u64;
        let keep = if data.len() >= self.capacity {
            self.bytes.clear();
            &data[data.len() - self.capacity..]
        } else {
            let overflow = (self.bytes.len() + data.len()).saturating_sub(self.capacity);
            if overflow > 0 {
                self.bytes.drain(..overflow);
            }
            data
        };
        let needed = self.bytes.len() + keep.len();
        if needed > self.bytes.capacity() {
            let doubled = self.bytes.capacity().saturating_mul(2);
            let target = doubled.max(needed).max(INITIAL_ALLOC_BYTES).min(self.capacity);
            self.bytes.reserve_exact(target - self.bytes.len());
        }
        self.bytes.extend(keep);
        self.tail = self.head - self.bytes.len() as u64;
        while self.resizes.front().is_some_and(|marker| marker.offset < self.tail) {
            self.resizes.pop_front();
            self.tail_resize += 1;
        }
    }

    pub(super) fn resize(&mut self, size: TerminalSize) {
        self.resizes.push_back(ResizeMarker { offset: self.head, size });
        self.next_resize += 1;
        if self.resizes.len() > MAX_RESIZE_MARKERS {
            self.resizes.pop_front();
            self.tail_resize += 1;
        }
    }

    pub(super) fn reset(&mut self) {
        self.bytes.clear();
        self.resizes.clear();
        self.tail = self.head;
        self.tail_resize = self.next_resize;
        self.epoch += 1;
    }

    /// Advances `cursor` on `Output` and `Resized`; leaves `cursor` unchanged on `Reset`, `Lagged`, and `Waiting`.
    pub(super) fn next(&self, cursor: &mut Cursor) -> Next {
        self.next_bounded(cursor, MAX_OUTPUT_FRAME)
    }

    fn next_bounded(&self, cursor: &mut Cursor, max_bytes: usize) -> Next {
        if cursor.epoch != self.epoch {
            return Next::Reset;
        }
        if cursor.offset < self.tail || cursor.resize < self.tail_resize {
            return Next::Lagged;
        }
        let next_resize = self.resizes.get((cursor.resize - self.tail_resize) as usize);
        if let Some(marker) = next_resize
            && marker.offset == cursor.offset
        {
            cursor.resize += 1;
            return Next::Resized(marker.size);
        }
        let limit = next_resize.map_or(self.head, |marker| marker.offset);
        if cursor.offset == limit {
            return Next::Waiting;
        }
        let available = (limit - cursor.offset).min(max_bytes.max(1) as u64) as usize;
        let from = (cursor.offset - self.tail) as usize;
        let bytes = self.slice(from, available);
        cursor.offset += available as u64;
        Next::Output(bytes)
    }

    fn slice(&self, from: usize, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        let (front, back) = self.bytes.as_slices();
        if from < front.len() {
            let first = (front.len() - from).min(len);
            out.extend_from_slice(&front[from..from + first]);
            if first < len {
                out.extend_from_slice(&back[..len - first]);
            }
        } else {
            let back_from = from - front.len();
            out.extend_from_slice(&back[back_from..back_from + len]);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: TerminalSize = TerminalSize { cols: 100, rows: 30 };
    const B: TerminalSize = TerminalSize { cols: 120, rows: 40 };

    #[test]
    fn coalesces_output_around_resizes_without_crossing_or_dropping_same_offset_resizes() {
        let mut ring = OutputRing::with_capacity(64);
        let mut before = ring.cursor();
        let mut capped = ring.cursor();
        ring.push(b"ab");
        ring.push(b"cd");
        ring.push(b"ef");
        ring.resize(A);
        let mut between = ring.cursor();
        ring.resize(B);
        ring.push(b"gh");
        ring.push(b"ij");

        assert_eq!(ring.next(&mut before), Next::Output(b"abcdef".to_vec()));
        assert_eq!(ring.next(&mut before), Next::Resized(A));
        assert_eq!(ring.next(&mut before), Next::Resized(B));
        assert_eq!(ring.next(&mut before), Next::Output(b"ghij".to_vec()));
        assert_eq!(ring.next(&mut before), Next::Waiting);

        assert_eq!(ring.next(&mut between), Next::Resized(B));
        assert_eq!(ring.next(&mut between), Next::Output(b"ghij".to_vec()));
        assert_eq!(ring.next(&mut between), Next::Waiting);

        assert_eq!(ring.next_bounded(&mut capped, 4), Next::Output(b"abcd".to_vec()));
        assert_eq!(ring.next_bounded(&mut capped, 4), Next::Output(b"ef".to_vec()));
        assert_eq!(ring.next_bounded(&mut capped, 4), Next::Resized(A));
    }

    #[test]
    fn eviction_wraps_cleanly_keeps_resize_at_tail_and_marks_lagged_cursors() {
        let mut ring = OutputRing::with_capacity(16);
        ring.push(b"0123456789");
        let mut lagged = ring.cursor();
        ring.push(b"abcdef");
        ring.push(b"1234");
        let mut at_tail = ring.cursor();
        ring.resize(A);
        ring.push(b"GHIJKLMNOPQRSTUV");

        assert_eq!(ring.next(&mut lagged), Next::Lagged);
        assert_eq!(ring.next(&mut at_tail), Next::Resized(A));
        assert_eq!(ring.next(&mut at_tail), Next::Output(b"GHIJKLMNOPQRSTUV".to_vec()));
        assert_eq!(ring.next(&mut at_tail), Next::Waiting);

        // Push partial chunks so reads cover both the back-only and straddling `(front, back)` paths.
        let mut back_only = ring.cursor();
        ring.push(b"wxyz012345");
        assert_eq!(ring.next(&mut back_only), Next::Output(b"wxyz012345".to_vec()));

        let mut straddling = ring.cursor();
        ring.push(b"abcdefghij");
        let (front, back) = ring.bytes.as_slices();
        let from = (straddling.offset - ring.tail) as usize;
        let unread = (ring.head - straddling.offset) as usize;
        assert!(!front.is_empty() && !back.is_empty());
        assert!(from < front.len() && from + unread > front.len());
        assert_eq!(ring.next(&mut straddling), Next::Output(b"abcdefghij".to_vec()));

        // Overflowing the resize marker cap without pushing bytes still flags lagged cursors.
        let mut resize_lagged = ring.cursor();
        for _ in 0..=MAX_RESIZE_MARKERS {
            ring.resize(B);
        }
        assert_eq!(ring.next(&mut resize_lagged), Next::Lagged);
    }

    #[test]
    fn reset_resyncs_a_cursor_even_before_any_output_is_pushed() {
        let mut ring = OutputRing::with_capacity(64);
        let mut early = ring.cursor();
        ring.reset();

        assert_eq!(ring.next(&mut early), Next::Reset);
        early = ring.cursor();
        ring.push(b"after");
        assert_eq!(ring.next(&mut early), Next::Output(b"after".to_vec()));
        assert_eq!(ring.next(&mut early), Next::Waiting);
    }
}
