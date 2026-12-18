//! The lane array: 12 or 16 rANS decoders sharing one byte stream.
//!
//! Every lane decodes its own run of fragments. A fragment is a header byte `[shrink:2][long:1][clear:1][q:4]`,
//! a payload length (one byte `n` for `n + 1` bytes, or with `long` two bytes little-endian for `n + 257`), and
//! the payload, which feeds the lane's rANS state. The header selects one of the static models: the alphabet is
//! the lane's full width minus `shrink` bits, `q` the probability shape. With `clear` set the state restarts at 0
//! after the fragment, otherwise it carries into the next one.
//!
//! The stream has no per-lane offsets: which lane gets the next byte follows from replaying the hardware's clock.
//! Each round visits the lanes in order. A visited lane first runs one step (take its buffered byte as header or
//! length, or merge it into the state and decode at most one symbol), then, if it wants a byte, takes the next
//! stream byte, as long as fewer than [`ROUND_BYTES`] have been handed out this round. A lane that wanted a byte
//! but found the round's budget spent sits out the next round's step; so does a lane holding a symbol for a block
//! position it has already delivered (it waits for the slowest lane). Delivered symbols land in the block records:
//! a position is complete, and the next one starts, once every lane has delivered.

use super::model::{L, Model, model};
use thiserror::Error;

/// Stream bytes handed out per round, across all lanes.
pub const ROUND_BYTES: usize = 8;
/// Rounds without any byte or symbol moving after which the stream is declared stuck.
const STUCK_ROUNDS: u32 = 4;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum LaneError {
    #[error(
        "the lanes stalled at block position {position} of {positions} after {consumed} bytes (stream ends early or is corrupt)"
    )]
    Stalled {
        position: usize,
        positions: usize,
        consumed: usize,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Header,
    LengthLow,
    LengthHigh,
    Payload,
}

#[derive(Clone, Copy)]
struct Lane {
    /// Alphabet bits minus one at the lane's full width.
    full: u8,
    phase: Phase,
    long_length: bool,
    clear_at_end: bool,
    model: &'static Model,
    /// Asks for a stream byte this round.
    hungry: bool,
    /// One-byte input buffer.
    inbox: Option<u8>,
    /// Decoded symbol not yet delivered.
    pending: Option<u8>,
    /// Skips its step this round.
    held: bool,
    state: u32,
    /// Payload bytes of the fragment not yet merged.
    remaining: u32,
}

impl Lane {
    fn new(full: u8) -> Lane {
        Lane {
            full,
            phase: Phase::Header,
            long_length: false,
            clear_at_end: false,
            model: model(0, 0),
            hungry: true,
            inbox: None,
            pending: None,
            held: false,
            state: 0,
            remaining: 0,
        }
    }

    #[inline(always)]
    fn step(&mut self) {
        if self.phase == Phase::Payload {
            self.payload_step();
        } else if let Some(byte) = self.inbox.take() {
            self.hungry = true;
            self.header_byte(byte);
        }
    }

    fn header_byte(&mut self, byte: u8) {
        match self.phase {
            Phase::Header => {
                // Lane widths are at least 4 bits, so the shrink never goes below a 1-bit alphabet.
                let eab = self.full.saturating_sub(byte >> 6);
                self.model = model(usize::from(eab), usize::from(byte & 0x0F));
                self.clear_at_end = byte & 0x10 != 0;
                self.long_length = byte & 0x20 != 0;
                self.remaining = 0;
                self.phase = Phase::LengthLow;
            }
            Phase::LengthLow if self.long_length => {
                self.remaining = u32::from(byte);
                self.phase = Phase::LengthHigh;
            }
            Phase::LengthLow => {
                self.remaining = u32::from(byte) + 1;
                self.phase = Phase::Payload;
            }
            Phase::LengthHigh => {
                self.remaining = (u32::from(byte) << 8 | self.remaining) + 257;
                self.phase = Phase::Payload;
            }
            Phase::Payload => unreachable!(),
        }
    }

    #[inline(always)]
    fn payload_step(&mut self) {
        let mut x = self.state;
        if x < L
            && let Some(byte) = self.inbox.take()
        {
            self.remaining = self.remaining.wrapping_sub(1);
            x = x << 8 | u32::from(byte);
        }
        self.hungry = self.remaining != 0 && self.inbox.is_none();
        if x > L {
            let (symbol, next) = self.model.decode(x);
            self.state = next;
            self.pending = Some(symbol);
        } else if self.remaining != 0 {
            // Below the bound with payload left: wait for the next byte.
            self.state = x;
        } else {
            // The fragment is over. A byte merged in this very step is dropped: the state carried into the next
            // fragment (when it is not cleared) is the one from before it.
            self.phase = Phase::Header;
            self.hungry = self.inbox.is_none();
            if self.clear_at_end {
                self.state = 0;
            }
        }
    }
}

/// Decodes `per_block` symbols per block on every lane for `blocks` blocks into `records`, one record of
/// `lanes * per_block` symbols per block, symbol `e` of lane `j` at `j * per_block + e`. `full` gives each lane's
/// alphabet bits minus one; `next(lane)` hands out the next stream byte (to that lane), `None` at the end.
/// Returns the stream bytes consumed.
pub fn run(
    full: &[u8],
    per_block: usize,
    blocks: usize,
    mut next: impl FnMut(usize) -> Option<u8>,
    records: &mut [u8],
) -> Result<usize, LaneError> {
    let count = full.len();
    debug_assert!(count <= 16 && records.len() == blocks * count * per_block);
    let mut all = [Lane::new(0); 16];
    for (lane, &w) in all.iter_mut().zip(full) {
        lane.full = w;
    }
    let lanes = &mut all[..count];
    let everyone = (1u32 << count) - 1;
    let positions = blocks * per_block;
    let stride = count * per_block;
    let (mut position, mut delivered, mut quiet, mut consumed) = (0usize, 0u32, 0u32, 0usize);
    // Record slot of lane 0's symbol for the current position.
    let mut base = 0usize;
    while position < positions {
        let mut handed = 0usize;
        let mut moved = false;
        for (j, lane) in lanes.iter_mut().enumerate() {
            let bit = 1u32 << j;
            let budget_left = handed < ROUND_BYTES;
            if !lane.held {
                lane.step();
            }
            let waiting = lane.pending.is_some() && delivered & bit != 0;
            if lane.hungry
                && !waiting
                && budget_left
                && let Some(byte) = next(j)
            {
                lane.inbox = Some(byte);
                handed += 1;
            }
            lane.held = waiting || (lane.hungry && !budget_left);
            if !lane.held
                && let Some(symbol) = lane.pending.take()
            {
                records[base + j * per_block] = symbol;
                delivered |= bit;
                moved = true;
            }
        }
        consumed += handed;
        if delivered == everyone {
            delivered = 0;
            moved = true;
            position += 1;
            base = (position / per_block) * stride + position % per_block;
        }
        if handed == 0 && !moved {
            quiet += 1;
            if quiet >= STUCK_ROUNDS {
                return Err(LaneError::Stalled {
                    position,
                    positions,
                    consumed,
                });
            }
        } else {
            quiet = 0;
        }
    }
    Ok(consumed)
}

/// [`run`] over a byte slice; bytes after the last one the lanes take are ignored.
pub fn decode(
    stream: &[u8],
    full: &[u8],
    per_block: usize,
    blocks: usize,
    records: &mut [u8],
) -> Result<usize, LaneError> {
    let mut bytes = stream.iter().copied();
    run(full, per_block, blocks, |_| bytes.next(), records)
}
