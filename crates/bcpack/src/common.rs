//! Pieces every block stage shares: the two back references of a block record, the history they point into, the
//! residual codings and a block bit writer.

/// Blocks a back reference reaches.
pub const RING: usize = 256;

/// Signed value of a zigzag code (0, -1, 1, -2, ...), wrapped to 8 bits.
#[inline]
pub fn unzig8(v: u8) -> u8 {
    (v >> 1) ^ 0u8.wrapping_sub(v & 1)
}

/// Signed value of a zigzag code, wrapped to 16 bits.
#[inline]
pub fn unzig16(v: u16) -> u16 {
    (v >> 1) ^ 0u16.wrapping_sub(v & 1)
}

/// Bit-interleaves two symbols: `a` on the even bits, `b` on the odd bits (8 bits of each).
#[inline]
pub fn weave(a: u8, b: u8) -> u16 {
    let spread = |v: u8| {
        let mut v = u16::from(v);
        v = (v | v << 4) & 0x0F0F;
        v = (v | v << 2) & 0x3333;
        (v | v << 1) & 0x5555
    };
    spread(a) | spread(b) << 1
}

/// The reverse of [`weave`] for one byte: its even bits and its odd bits, each as a 4-bit zigzag code decoded to
/// a signed value.
#[inline]
pub fn unweave_signed(byte: u8) -> (i16, i16) {
    let gather = |v: u8| {
        let mut v = v & 0x55;
        v = (v | v >> 1) & 0x33;
        (v | v >> 2) & 0x0F
    };
    let signed = |c: u8| i16::from(c >> 1) ^ -i16::from(c & 1);
    (signed(gather(byte)), signed(gather(byte >> 1)))
}

/// The record's back references `(endpoints, indices)`: 0 for none, otherwise how many blocks back. The index
/// reference is coded directly, the endpoint one as a zigzag difference from it. With two symbols per lane, each
/// is woven from the two symbols of its lane (lanes 0 and 1).
#[inline]
pub fn references(record: &[u8], paired: bool) -> (usize, usize) {
    let (diff, index) = if paired {
        (
            weave(record[0], record[1]) as u8,
            weave(record[2], record[3]) as u8,
        )
    } else {
        (record[0], record[1])
    };
    (
        usize::from(index.wrapping_add(unzig8(diff))),
        usize::from(index),
    )
}

/// Decoded blocks a reference can reach: the last [`RING`] blocks, and before the first block the format's
/// dictionary, whose entry `k` stands for block `-1 - k`.
pub struct History<'d, T> {
    ring: Vec<T>,
    dictionary: &'d [T],
    blank: T,
}

impl<'d, T: Copy> History<'d, T> {
    pub fn new(dictionary: &'d [T], blank: T) -> Self {
        History {
            ring: vec![blank; RING],
            dictionary,
            blank,
        }
    }

    /// What block `block` sees `back` blocks back.
    #[inline]
    pub fn get(&self, block: usize, back: usize) -> &T {
        if back == 0 {
            &self.blank
        } else if back <= block {
            &self.ring[(block - back) % RING]
        } else {
            // back <= 255, so the entry exists.
            &self.dictionary[back - block - 1]
        }
    }

    #[inline]
    pub fn set(&mut self, block: usize, value: T) {
        self.ring[block % RING] = value;
    }
}

/// Signed index residual plus the reference's index. Both are aligned to the top of 16 bits at their own widths
/// before the sum, which is then brought back to `bits` bits (signed).
#[inline]
pub fn add_index(residual: i16, bits: u8, reference: i16, reference_bits: u8) -> i16 {
    let top = |v: i16, w: u8| match w {
        1..=16 => (v as u16) << (16 - w),
        _ => 0,
    };
    if bits == 0 {
        return 0;
    }
    (top(residual, bits).wrapping_add(top(reference, reference_bits)) as i16) >> (16 - bits)
}

/// Builds a 128-bit block from the least significant bit up.
#[derive(Default)]
pub struct BlockBits {
    value: u128,
    at: u32,
}

impl BlockBits {
    /// Appends the low `n` bits of `v`.
    #[inline]
    pub fn push(&mut self, v: u64, n: u32) {
        if n > 0 && self.at < 128 {
            let masked = u128::from(v) & ((1u128 << n) - 1);
            self.value |= masked << self.at;
        }
        self.at += n;
    }

    pub fn bytes(&self) -> [u8; 16] {
        self.value.to_le_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zigzag() {
        assert_eq!([0u8, 1, 2, 3, 4, 255].map(unzig8), [0, 255, 1, 254, 2, 128]);
        assert_eq!(unzig16(3), 0xFFFE);
    }

    #[test]
    fn weaving() {
        assert_eq!(weave(0xF, 0), 0x55);
        assert_eq!(weave(0, 0xF), 0xAA);
        assert_eq!(weave(0xFF, 0), 0x5555);
        assert_eq!(weave(0b10, 0b01), 0b0110);
        // 0x16 = even bits 0b0110 -> zigzag 3, odd bits 0b0001 -> zigzag -1.
        assert_eq!(unweave_signed(0b0001_0110), (3, -1));
    }

    #[test]
    fn index_sums_wrap_at_their_width() {
        assert_eq!(add_index(1, 2, 1, 2), -2);
        assert_eq!(add_index(-1, 3, 0, 0), -1);
        // A 4-bit reference seen at 2 bits keeps its top bits.
        assert_eq!(add_index(0, 2, 0b0111, 4), 1);
        assert_eq!(add_index(5, 0, 5, 3), 0);
    }

    #[test]
    fn references_reach_the_dictionary_before_the_first_block() {
        let dict = [10u32, 11, 12];
        let mut h = History::new(&dict, 0);
        h.set(0, 100);
        assert_eq!(*h.get(1, 1), 100);
        assert_eq!(*h.get(1, 2), 10);
        assert_eq!(*h.get(0, 3), 12);
        assert_eq!(*h.get(5, 0), 0);
    }
}
