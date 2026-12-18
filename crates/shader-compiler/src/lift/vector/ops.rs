use super::super::context::Lifter;
use crate::ir::{FloatOp, IntOp, Value};

/// A vector instruction with one result, computed from its sources.
#[derive(Clone, Copy)]
pub enum Kind {
    Float(FloatOp),
    /// a - b, or b - a when reversed
    FloatSub { reversed: bool },
    /// The destination's old value is the third operand.
    FloatAccumulate(FloatOp),
    Min3F,
    Max3F,
    /// A byte of the source as an unsigned float.
    UnsignedByte(u32),
    /// Two f32 to f16, rounded toward zero, packed low then high.
    PackToF16,
    Int(IntOp),
    /// (b, a): the operation takes its sources reversed (shifts by src0, `subrev`).
    IntReversed(IntOp),
    Int3(IntOp, IntOp),
    Min3(IntOp),
    Max3(IntOp),
    Mov,
    /// Count of set bits in a, plus b.
    CountOnesAdd,
    /// a × b (24-bit) + c
    MulAdd24 { signed: bool },
    /// Two f16 values' bits, from the halves op_sel names, packed low then high.
    PackHalves,
    Xnor,
}

impl Kind {
    pub fn of(name: &str) -> Option<Kind> {
        use FloatOp as F;
        use IntOp as I;
        use Kind::*;
        Some(match name {
            "v_add_f32" => Float(F::Add),
            "v_sub_f32" => FloatSub { reversed: false },
            "v_subrev_f32" => FloatSub { reversed: true },
            "v_mul_f32" => Float(F::Mul),
            "v_mul_legacy_f32" => Float(F::MulLegacy),
            "v_min_f32" => Float(F::Min),
            "v_max_f32" => Float(F::Max),
            "v_fma_f32" | "v_fmaak_f32" | "v_fmamk_f32" => Float(F::Fma),
            "v_mad_f32" | "v_madak_f32" | "v_madmk_f32" => Float(F::Mad),
            "v_mad_legacy_f32" => Float(F::MadLegacy),
            "v_fmac_f32" => FloatAccumulate(F::Fma),
            "v_mac_f32" => FloatAccumulate(F::Mad),
            "v_mac_legacy_f32" => FloatAccumulate(F::MadLegacy),
            "v_med3_f32" => Float(F::Med3),
            "v_min3_f32" => Min3F,
            "v_max3_f32" => Max3F,
            "v_cubema_f32" => Float(F::CubeMajor),
            "v_cubesc_f32" => Float(F::CubeS),
            "v_cubetc_f32" => Float(F::CubeT),
            "v_cubeid_f32" => Float(F::CubeFace),
            "v_floor_f32" => Float(F::Floor),
            "v_ceil_f32" => Float(F::Ceil),
            "v_trunc_f32" => Float(F::Trunc),
            "v_rndne_f32" => Float(F::RoundEven),
            "v_fract_f32" => Float(F::Fract),
            "v_rcp_f32" | "v_rcp_iflag_f32" => Float(F::Rcp),
            "v_rsq_f32" => Float(F::Rsq),
            "v_sqrt_f32" => Float(F::Sqrt),
            "v_exp_f32" => Float(F::Exp2),
            "v_log_f32" => Float(F::Log2),
            "v_sin_f32" => Float(F::SinTurns),
            "v_cos_f32" => Float(F::CosTurns),
            "v_ldexp_f32" => Float(F::Ldexp),
            "v_cvt_f32_i32" => Float(F::FromI32),
            "v_cvt_f32_u32" => Float(F::FromU32),
            "v_cvt_i32_f32" => Float(F::ToI32),
            "v_cvt_u32_f32" => Float(F::ToU32),
            "v_cvt_f32_ubyte0" => UnsignedByte(0),
            "v_cvt_f32_ubyte1" => UnsignedByte(1),
            "v_cvt_f32_ubyte2" => UnsignedByte(2),
            "v_cvt_f32_ubyte3" => UnsignedByte(3),
            "v_cvt_pkrtz_f16_f32" => PackToF16,
            "v_mov_b32" => Mov,
            "v_add_nc_u32" => Int(I::Add),
            "v_sub_nc_u32" => Int(I::Sub),
            "v_subrev_nc_u32" => IntReversed(I::Sub),
            "v_and_b32" => Int(I::And),
            "v_or_b32" => Int(I::Or),
            "v_xor_b32" => Int(I::Xor),
            "v_xnor_b32" => Xnor,
            "v_xor3_b32" => Int3(I::Xor, I::Xor),
            "v_not_b32" => Int(I::Not),
            "v_lshlrev_b32" => IntReversed(I::Shl),
            "v_lshrrev_b32" => IntReversed(I::ShrU),
            "v_ashrrev_i32" => IntReversed(I::ShrS),
            "v_mul_lo_u32" => Int(I::Mul),
            "v_mul_hi_u32" => Int(I::MulHiU),
            "v_mul_hi_i32" => Int(I::MulHiI),
            "v_mul_u32_u24" => Int(I::MulU24),
            "v_mul_i32_i24" => Int(I::MulI24),
            "v_min_u32" => Int(I::MinU),
            "v_min_i32" => Int(I::MinI),
            "v_max_u32" => Int(I::MaxU),
            "v_max_i32" => Int(I::MaxI),
            "v_med3_u32" => Int(I::Med3U),
            "v_med3_i32" => Int(I::Med3I),
            "v_min3_u32" => Min3(I::MinU),
            "v_min3_i32" => Min3(I::MinI),
            "v_max3_u32" => Max3(I::MaxU),
            "v_max3_i32" => Max3(I::MaxI),
            "v_bfrev_b32" => Int(I::Reverse),
            "v_ffbh_u32" => Int(I::LeadingZeros),
            "v_ffbl_b32" => Int(I::TrailingZeros),
            "v_ffbh_i32" => Int(I::LeadingSignBits),
            "v_bfm_b32" => Int(I::Bfm),
            "v_bfi_b32" => Int(I::Bfi),
            "v_bfe_u32" => Int(I::BfeU),
            "v_bfe_i32" => Int(I::BfeI),
            "v_lshl_add_u32" => Int3(I::Shl, I::Add),
            "v_add_lshl_u32" => Int3(I::Add, I::Shl),
            "v_lshl_or_b32" => Int3(I::Shl, I::Or),
            "v_and_or_b32" => Int3(I::And, I::Or),
            "v_or3_b32" => Int3(I::Or, I::Or),
            "v_add3_u32" => Int3(I::Add, I::Add),
            "v_xad_u32" => Int3(I::Xor, I::Add),
            "v_mad_u32_u24" => MulAdd24 { signed: false },
            "v_mad_i32_i24" => MulAdd24 { signed: true },
            "v_bcnt_u32_b32" => CountOnesAdd,
            "v_pack_b32_f16" => PackHalves,
            _ => return None,
        })
    }

    /// Whether source `i` is an f32 the float modifiers (abs, neg) apply to.
    pub fn float_source(self, i: usize) -> bool {
        match self {
            Kind::Float(FloatOp::FromI32 | FloatOp::FromU32 | FloatOp::FromF16) => false,
            Kind::Float(FloatOp::Ldexp) => i == 0,
            Kind::Float(_) | Kind::FloatSub { .. } | Kind::FloatAccumulate(_) | Kind::Min3F | Kind::Max3F | Kind::PackToF16 => true,
            _ => false,
        }
    }

    /// Whether the result is an f32 the output modifiers (omod, clamp) apply to.
    pub fn float_result(self) -> bool {
        match self {
            Kind::Float(FloatOp::ToI32 | FloatOp::ToU32 | FloatOp::ToF16) => false,
            Kind::Float(_) | Kind::FloatSub { .. } | Kind::FloatAccumulate(_) | Kind::Min3F | Kind::Max3F | Kind::UnsignedByte(_) => true,
            _ => false,
        }
    }

    pub fn compute(self, cx: &mut Lifter, a: &[Value], old: impl FnOnce(&mut Lifter) -> Option<Value>, op_sel: u32) -> Option<Value> {
        let arg = |i: usize| a.get(i).copied();
        Some(match self {
            Kind::Float(FloatOp::Ldexp) => cx.float(FloatOp::Ldexp, &[arg(0)?, arg(1)?]),
            Kind::Float(op) => cx.float(op, a),
            Kind::FloatSub { reversed } => {
                let (x, y) = if reversed { (arg(1)?, arg(0)?) } else { (arg(0)?, arg(1)?) };
                let negated = cx.float(FloatOp::Neg, &[y]);
                cx.float(FloatOp::Add, &[x, negated])
            }
            Kind::FloatAccumulate(op) => {
                let accumulator = old(cx)?;
                cx.float(op, &[arg(0)?, arg(1)?, accumulator])
            }
            Kind::Min3F | Kind::Max3F => {
                let op = if matches!(self, Kind::Min3F) { FloatOp::Min } else { FloatOp::Max };
                let first = cx.float(op, &[arg(0)?, arg(1)?]);
                cx.float(op, &[first, arg(2)?])
            }
            Kind::UnsignedByte(byte) => {
                let (offset, width) = (cx.constant(8 * byte), cx.constant(8));
                let b = cx.int(IntOp::BfeU, &[arg(0)?, offset, width]);
                cx.float(FloatOp::FromU32, &[b])
            }
            Kind::PackToF16 => {
                let lo = cx.float(FloatOp::ToF16TowardZero, &[arg(0)?]);
                let hi = cx.float(FloatOp::ToF16TowardZero, &[arg(1)?]);
                pack(cx, lo, hi)
            }
            Kind::PackHalves => {
                let lo = half(cx, arg(0)?, op_sel & 1 == 1);
                let hi = half(cx, arg(1)?, op_sel & 2 == 2);
                pack(cx, lo, hi)
            }
            Kind::Mov => arg(0)?,
            Kind::Xnor => {
                let x = cx.int(IntOp::Xor, &[arg(0)?, arg(1)?]);
                cx.int(IntOp::Not, &[x])
            }
            Kind::Int(op @ (IntOp::BfeU | IntOp::BfeI)) => {
                let thirty_one = cx.constant(31);
                let width = cx.int(IntOp::And, &[arg(2)?, thirty_one]);
                cx.int(op, &[arg(0)?, arg(1)?, width])
            }
            Kind::Int(op) => cx.int(op, a),
            Kind::IntReversed(op) => cx.int(op, &[arg(1)?, arg(0)?]),
            Kind::Int3(first, second) => {
                let x = cx.int(first, &[arg(0)?, arg(1)?]);
                cx.int(second, &[x, arg(2)?])
            }
            Kind::Min3(op) | Kind::Max3(op) => {
                let x = cx.int(op, &[arg(0)?, arg(1)?]);
                cx.int(op, &[x, arg(2)?])
            }
            Kind::CountOnesAdd => {
                let count = cx.int(IntOp::CountOnes, &[arg(0)?]);
                cx.int(IntOp::Add, &[count, arg(1)?])
            }
            Kind::MulAdd24 { signed } => {
                let product = cx.int(if signed { IntOp::MulI24 } else { IntOp::MulU24 }, &[arg(0)?, arg(1)?]);
                cx.int(IntOp::Add, &[product, arg(2)?])
            }
        })
    }
}

fn half(cx: &mut Lifter, v: Value, high: bool) -> Value {
    if high {
        let sixteen = cx.constant(16);
        cx.int(IntOp::ShrU, &[v, sixteen])
    } else {
        v
    }
}

/// `lo`'s low 16 bits, then `hi`'s, in one dword.
pub fn pack(cx: &mut Lifter, lo: Value, hi: Value) -> Value {
    let (mask, sixteen) = (cx.constant(0xffff), cx.constant(16));
    let low = cx.int(IntOp::And, &[lo, mask]);
    let high = cx.int(IntOp::Shl, &[hi, sixteen]);
    cx.int(IntOp::Or, &[low, high])
}

impl Kind {
    /// With VOP3 clamp, unsigned adds and subtracts saturate instead of wrapping.
    pub fn saturating(self) -> Option<(IntOp, bool)> {
        match self {
            Kind::Int(IntOp::Add) => Some((IntOp::Add, false)),
            Kind::Int(IntOp::Sub) => Some((IntOp::Sub, false)),
            Kind::IntReversed(IntOp::Sub) => Some((IntOp::Sub, true)),
            _ => None,
        }
    }
}

/// a + b or a - b, held at the unsigned limit instead of wrapping.
pub fn saturate(cx: &mut Lifter, op: IntOp, a: Value, b: Value) -> Value {
    let no = cx.boolean(false);
    let (r, (out, limit)) = if op == IntOp::Add {
        (cx.int(IntOp::Add, &[a, b]), (IntOp::CarryOut, u32::MAX))
    } else {
        (cx.int(IntOp::Sub, &[a, b]), (IntOp::BorrowOut, 0))
    };
    let overflow = cx.add(crate::ir::Op::Int(out), crate::ir::Type::Bool, &[a, b, no]);
    let limit = cx.constant(limit);
    cx.select(overflow, limit, r)
}
