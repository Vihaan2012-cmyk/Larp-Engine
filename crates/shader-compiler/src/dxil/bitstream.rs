//! LLVM's bitstream container: fixed-width and VBR fields, nested blocks, abbreviated and plain records.

pub const END_BLOCK: u64 = 0;
pub const ENTER_SUBBLOCK: u64 = 1;
pub const DEFINE_ABBREV: u64 = 2;
pub const UNABBREVIATED_RECORD: u64 = 3;
const BLOCKINFO: u32 = 0;
const SETBID: u32 = 1;

/// One operand of an abbreviation; an array must come last and covers the record's remaining operands.
#[derive(Clone, Debug)]
pub enum AbbrevOp {
    Literal(u64),
    Fixed(u32),
    Vbr(u32),
    Array(Box<AbbrevOp>),
    /// [a-zA-Z0-9._] in six bits.
    Char6,
}

fn char6(c: u64) -> Option<u64> {
    let c = c as u8;
    Some(match c {
        b'a'..=b'z' => c - b'a',
        b'A'..=b'Z' => c - b'A' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'.' => 62,
        b'_' => 63,
        _ => return None,
    } as u64)
}

#[derive(Clone, Debug)]
pub struct Abbrev(pub Vec<AbbrevOp>);

impl Abbrev {
    /// Whether `record` (code first) can be written with this abbreviation.
    pub fn fits(&self, record: &[u64]) -> bool {
        let scalar = |op: &AbbrevOp, v: u64| match op {
            AbbrevOp::Literal(x) => *x == v,
            AbbrevOp::Fixed(w) => *w == 64 || v >> w == 0,
            AbbrevOp::Vbr(_) => true,
            AbbrevOp::Char6 => char6(v).is_some(),
            AbbrevOp::Array(_) => false,
        };
        let mut i = 0;
        for op in &self.0 {
            match op {
                AbbrevOp::Array(element) => return record[i..].iter().all(|&v| scalar(element, v)),
                op => {
                    let Some(&v) = record.get(i) else { return false };
                    if !scalar(op, v) {
                        return false;
                    }
                    i += 1;
                }
            }
        }
        i == record.len()
    }
}

pub struct BitWriter {
    bytes: Vec<u8>,
    current: u64,
    filled: u32,
    /// Per open block: the abbreviation width outside it, and where its length word sits.
    blocks: Vec<(u32, usize)>,
    width: u32,
}

impl BitWriter {
    pub fn new() -> Self {
        Self { bytes: Vec::new(), current: 0, filled: 0, blocks: Vec::new(), width: 2 }
    }

    pub fn bits(&self) -> u64 {
        self.bytes.len() as u64 * 8 + self.filled as u64
    }

    pub fn fixed(&mut self, value: u64, bits: u32) {
        debug_assert!(bits == 64 || value >> bits == 0, "{value} does not fit {bits} bits");
        let mut value = value;
        let mut bits = bits;
        while bits > 0 {
            let take = bits.min(32 - self.filled);
            self.current |= (value & ((1u64 << take) - 1)) << self.filled;
            self.filled += take;
            value >>= take;
            bits -= take;
            if self.filled == 32 {
                self.bytes.extend_from_slice(&(self.current as u32).to_le_bytes());
                self.current = 0;
                self.filled = 0;
            }
        }
    }

    pub fn vbr(&mut self, mut value: u64, bits: u32) {
        let high = 1u64 << (bits - 1);
        while value >= high {
            self.fixed((value & (high - 1)) | high, bits);
            value >>= bits - 1;
        }
        self.fixed(value, bits);
    }

    pub fn align32(&mut self) {
        if self.filled > 0 {
            self.fixed(0, 32 - self.filled);
        }
    }

    pub fn enter(&mut self, block: u32, width: u32) {
        self.fixed(ENTER_SUBBLOCK, self.width);
        self.vbr(block as u64, 8);
        self.vbr(width as u64, 4);
        self.align32();
        let length_at = self.bytes.len();
        self.fixed(0, 32);
        self.blocks.push((self.width, length_at));
        self.width = width;
    }

    pub fn exit(&mut self) {
        self.fixed(END_BLOCK, self.width);
        self.align32();
        let (outer, length_at) = self.blocks.pop().expect("open block");
        let words = ((self.bytes.len() - length_at) / 4 - 1) as u32;
        self.bytes[length_at..length_at + 4].copy_from_slice(&words.to_le_bytes());
        self.width = outer;
    }

    pub fn record(&mut self, code: u32, operands: &[u64]) {
        self.fixed(UNABBREVIATED_RECORD, self.width);
        self.vbr(code as u64, 6);
        self.vbr(operands.len() as u64, 6);
        for &op in operands {
            self.vbr(op, 6);
        }
    }

    /// Defines abbreviations in the open block (ids 4, 5, ...) for `emit`.
    pub fn define_all(&mut self, abbrevs: &[Abbrev]) {
        abbrevs.iter().for_each(|a| self.define(a));
    }

    /// Writes a record with the first of `abbrevs` (defined from id 4) that fits it, or plainly.
    pub fn emit(&mut self, abbrevs: &[Abbrev], code: u32, ops: &[u64]) {
        let mut record = Vec::with_capacity(ops.len() + 1);
        record.push(code as u64);
        record.extend_from_slice(ops);
        match abbrevs.iter().position(|a| a.fits(&record)) {
            Some(k) => self.abbreviated(4 + k as u32, &abbrevs[k], &record),
            None => self.record(code, ops),
        }
    }

    fn define(&mut self, abbrev: &Abbrev) {
        self.fixed(DEFINE_ABBREV, self.width);
        self.vbr(abbrev.0.len() as u64 + abbrev.0.iter().filter(|o| matches!(o, AbbrevOp::Array(_))).count() as u64, 5);
        let put = |w: &mut Self, op: &AbbrevOp| match op {
            AbbrevOp::Literal(v) => {
                w.fixed(1, 1);
                w.vbr(*v, 8);
            }
            AbbrevOp::Fixed(n) => {
                w.fixed(0, 1);
                w.fixed(1, 3);
                w.vbr(*n as u64, 5);
            }
            AbbrevOp::Vbr(n) => {
                w.fixed(0, 1);
                w.fixed(2, 3);
                w.vbr(*n as u64, 5);
            }
            AbbrevOp::Array(_) => {
                w.fixed(0, 1);
                w.fixed(3, 3);
            }
            AbbrevOp::Char6 => {
                w.fixed(0, 1);
                w.fixed(4, 3);
            }
        };
        for op in &abbrev.0 {
            put(self, op);
            if let AbbrevOp::Array(element) = op {
                put(self, element);
            }
        }
    }

    /// A BLOCKINFO block giving every `block` these abbreviations (ids 4, 5, ...).
    pub fn blockinfo(&mut self, block: u32, abbrevs: &[Abbrev]) {
        self.enter(BLOCKINFO, 2);
        self.record(SETBID, &[block as u64]);
        for a in abbrevs {
            self.define(a);
        }
        self.exit();
    }

    pub fn abbreviated(&mut self, id: u32, abbrev: &Abbrev, record: &[u64]) {
        self.fixed(id as u64, self.width);
        let scalar = |w: &mut Self, op: &AbbrevOp, v: u64| match op {
            AbbrevOp::Literal(_) => {}
            AbbrevOp::Fixed(n) => w.fixed(v, *n),
            AbbrevOp::Vbr(n) => w.vbr(v, *n),
            AbbrevOp::Char6 => w.fixed(char6(v).unwrap_or(0), 6),
            AbbrevOp::Array(_) => unreachable!(),
        };
        let mut i = 0;
        for op in &abbrev.0 {
            match op {
                AbbrevOp::Array(element) => {
                    self.vbr((record.len() - i) as u64, 6);
                    for &v in &record[i..] {
                        scalar(self, element, v);
                    }
                    return;
                }
                op => {
                    scalar(self, op, record[i]);
                    i += 1;
                }
            }
        }
    }

    pub fn finish(mut self) -> Vec<u8> {
        assert!(self.blocks.is_empty(), "unclosed block");
        self.align32();
        self.bytes
    }
}

impl Default for BitWriter {
    fn default() -> Self {
        Self::new()
    }
}

/// Signed values as LLVM stores them in VBR: magnitude shifted left, sign in the low bit.
pub fn signed(v: i64) -> u64 {
    if v >= 0 { (v as u64) << 1 } else { ((-v) as u64) << 1 | 1 }
}
