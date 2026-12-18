use super::access::{Export, Image, Interp, Memory};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Op {
    Const(u32),
    Bool(bool),
    /// A register the hardware leaves uninitialised: any value will do.
    Undef,
    Input(Input),
    Phi,
    Extract(u8),
    Int(IntOp),
    Float(FloatOp),
    Compare(Compare),
    Logic(LogicOp),
    /// (condition, if true, if false)
    Select,
    Wave(WaveOp),
    Memory(Memory),
    Image(Image),
    Export(Export),
    Interp(Interp),
    /// All lanes of the workgroup wait here.
    Barrier,
    /// (m0): `s_sendmsg`, a message to the hardware (emit or cut a primitive, end the wave) by its immediate.
    Message(u16),
    /// (value): writes bits of a hardware register (the float mode, for one), as `s_setreg` does.
    SetRegister(HardwareField),
    GetRegister(HardwareField),
    Float64(Float64Op),
    /// (fetch address lo, hi, v0-v3): the fetch routine a vertex shader calls with `s_swappc`, built by the
    /// runtime from the input layout. Returns v4-v67 as the routine leaves them (input r in v[4+4r..7+4r]).
    VertexFetch,
    /// The program's instruction at this index, without finer semantics yet:
    /// arguments are the registers it reads (then `exec`), the result is a tuple of what it writes.
    Machine(u32),
}

/// What a lane holds before the program runs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Input {
    Scalar(u8),
    Vector(u8),
    Scc,
    /// The byte address of the program's first instruction (`s_getpc` is relative to it), low and high dword.
    CodeBase,
    CodeBaseHigh,
    /// A hardware source such as an aperture base, by its operand code.
    Hardware(u8),
    /// Whether this thread is a pixel shader's helper lane (there only to complete a 2×2 quad).
    Helper,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum IntOp {
    Add,
    Sub,
    /// (a, b, carry in) → a + b + carry
    AddCarry,
    /// (a, b, carry in) → carry out
    CarryOut,
    /// (a, b, borrow in) → a - b - borrow
    SubBorrow,
    /// (a, b, borrow in) → borrow out
    BorrowOut,
    Mul,
    MulHiU,
    MulHiI,
    MulU24,
    MulI24,
    And,
    Or,
    Xor,
    Not,
    /// Shift amounts use their low five bits.
    Shl,
    ShrU,
    ShrS,
    MinU,
    MinI,
    MaxU,
    MaxI,
    /// The middle of three values.
    Med3U,
    Med3I,
    /// (value, offset, width): the offset uses its low five bits; a width of 32 or more keeps every bit above it.
    BfeU,
    BfeI,
    /// (mask, insert, base) → (insert & mask) | (base & !mask)
    Bfi,
    /// (width, offset) → a mask of `width` ones at `offset`, both using their low five bits.
    Bfm,
    Reverse,
    CountOnes,
    /// Index of the highest set bit counted from the top, or -1.
    LeadingZeros,
    /// Index of the lowest set bit, or -1.
    TrailingZeros,
    /// Index of the first bit that differs from the sign bit, counted from the top, or -1.
    LeadingSignBits,
    /// (a, b, selector) → each result byte picked by a selector byte: 0-3 from b, 4-7 from a,
    /// 8-11 the sign of b's byte 1 or 3 or a's byte 1 or 3 spread over the byte, 12 → 0x00, 13+ → 0xff.
    BytePermute,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FloatOp {
    Add,
    Mul,
    /// x * 0 = 0 for any x, including infinities and NaN.
    MulLegacy,
    /// Fused: one rounding.
    Fma,
    /// Unfused: multiply, round, add, round.
    Mad,
    MadLegacy,
    Min,
    Max,
    /// The middle of three values, with the hardware's NaN rules.
    Med3,
    /// (a, b, c) → a × b + c rounded once, straight to f16 bits in the low half.
    FmaToF16,
    Abs,
    Neg,
    /// Saturate to [0, 1].
    Clamp,
    Floor,
    Ceil,
    Trunc,
    RoundEven,
    Fract,
    Rcp,
    Rsq,
    Sqrt,
    Exp2,
    Log2,
    /// Sine of a value in turns (the hardware multiplies by 2π itself).
    SinTurns,
    CosTurns,
    Ldexp,
    ToI32,
    ToU32,
    FromI32,
    FromU32,
    /// f32 to f16 bits in the low half.
    ToF16,
    /// The same, rounding toward zero.
    ToF16TowardZero,
    /// f16 bits in the low half to f32.
    FromF16,
    /// f32 to an unsigned byte, saturating.
    ToU8,
    /// (x, y, z) → the cube face's major axis ×2, its s and t coordinates, and the face index.
    CubeMajor,
    CubeS,
    CubeT,
    CubeFace,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Compare {
    pub test: Test,
    pub ty: Number,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Test {
    False,
    Lt,
    Eq,
    Le,
    Gt,
    Ne,
    Ge,
    /// Neither is NaN.
    Ordered,
    /// Either is NaN.
    Unordered,
    NotGe,
    NotLg,
    NotGt,
    NotLe,
    NotEq,
    NotLt,
    True,
    /// (value, class mask) → whether the value's float class is in the mask.
    Class,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Number {
    F16,
    F32,
    F64,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum LogicOp {
    And,
    Or,
    Xor,
    Not,
}

/// Operations that look at other lanes of the console wave.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum WaveOp {
    /// Bool → the wave's mask as data: (low dword, high dword).
    Ballot,
    /// (low dword, high dword) → this lane's bit.
    LaneBit,
    /// Bool → whether any lane holds true.
    Any,
    /// Bool → how many lanes hold true.
    Count,
    /// Bool → the lowest lane holding true, or -1.
    FirstTrue,
    /// Bool → whether any lane of this lane's 2×2 quad holds true.
    QuadAny,
    /// (value, active): the value in the lowest lane whose `active` holds, or lane 0's if none does.
    ReadFirstLane,
    /// (value, lane)
    ReadLane,
    /// (old, value, lane): `value` in that lane, `old` elsewhere.
    WriteLane,
    /// (value, active): another lane's value by a DPP pattern; 0 where out of bounds and `bound_ctrl` is set.
    DppRead(Dpp),
    /// (active): whether this lane writes its result: its row and bank are enabled, and its source lane
    /// is valid (in range, and active unless fetching inactive lanes) or `bound_ctrl` is set.
    DppWrites(Dpp),
    /// (value, active): the value from the lane each group of 8 picks (3 bits per lane in the pattern).
    Dpp8Read { lanes: u32, fetch_inactive: bool },
    /// (value, active): `ds_swizzle` by its offset pattern.
    Swizzle(u16),
    /// (old, value, lane selects low, lane selects high, active): `v_permlane16` (within each row of 16) or
    /// `v_permlanex16` (from the other row of each 32); `old` stays where the source lane is inactive and
    /// `bound_ctrl` is clear.
    Permute16 { cross: bool, fetch_inactive: bool, bound_ctrl: bool },
    /// (byte address, value, active): `ds_bpermute`, each lane reads the lane its address names.
    Gather,
    /// (byte address, value, active): `ds_permute`, each lane writes to the lane its address names.
    Scatter,
    /// (mask dword, add): set bits of the mask for lanes 0-31 below this lane, plus `add`.
    CountBelowLow,
    /// (mask dword, add): set bits of the mask for lanes 32-63 below this lane, plus `add`.
    CountBelowHigh,
    LaneIndex,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Dpp {
    pub control: u16,
    pub row_mask: u8,
    pub bank_mask: u8,
    pub bound_ctrl: bool,
    pub fetch_inactive: bool,
}

/// A bit range of a hardware register, as `s_setreg`/`s_getreg` name it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct HardwareField {
    pub register: u8,
    pub offset: u8,
    pub size: u8,
}

/// f64 operations on (low, high) dword pairs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Float64Op {
    /// (a lo, a hi, b lo, b hi) → the sum as a pair.
    Add,
    /// (lo, hi) → f32.
    ToF32,
}
