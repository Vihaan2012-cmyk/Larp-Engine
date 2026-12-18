use super::module::{Attrs, Module};
use super::types::{Type, TypeId};

#[derive(Clone, Copy, Debug)]
pub struct Op {
    pub code: u32,
    pub name: &'static str,
    pub attrs: Attrs,
}

const PURE: Attrs = Attrs::NOUNWIND.with(Attrs::READNONE);
const READS: Attrs = Attrs::NOUNWIND.with(Attrs::READONLY);
const WRITES: Attrs = Attrs::NOUNWIND;
const BARRIER: Attrs = Attrs::NOUNWIND.with(Attrs::NODUPLICATE);

macro_rules! ops {
    ($($id:ident = $code:literal $name:literal $attrs:ident;)*) => {
        $(pub const $id: Op = Op { code: $code, name: $name, attrs: $attrs };)*
    };
}

ops! {
    LOAD_INPUT = 4 "loadInput" PURE;
    STORE_OUTPUT = 5 "storeOutput" WRITES;
    FABS = 6 "unary" PURE;
    SATURATE = 7 "unary" PURE;
    IS_NAN = 8 "isSpecialFloat" PURE;
    IS_INF = 9 "isSpecialFloat" PURE;
    IS_FINITE = 10 "isSpecialFloat" PURE;
    COS = 12 "unary" PURE;
    SIN = 13 "unary" PURE;
    EXP = 21 "unary" PURE;
    FRC = 22 "unary" PURE;
    LOG = 23 "unary" PURE;
    SQRT = 24 "unary" PURE;
    RSQRT = 25 "unary" PURE;
    ROUND_NE = 26 "unary" PURE;
    ROUND_NI = 27 "unary" PURE;
    ROUND_PI = 28 "unary" PURE;
    ROUND_Z = 29 "unary" PURE;
    BFREV = 30 "unary" PURE;
    COUNTBITS = 31 "unaryBits" PURE;
    FIRSTBIT_LO = 32 "unaryBits" PURE;
    FIRSTBIT_HI = 33 "unaryBits" PURE;
    FIRSTBIT_SHI = 34 "unaryBits" PURE;
    FMAX = 35 "binary" PURE;
    FMIN = 36 "binary" PURE;
    IMAX = 37 "binary" PURE;
    IMIN = 38 "binary" PURE;
    UMAX = 39 "binary" PURE;
    UMIN = 40 "binary" PURE;
    IMUL = 41 "binaryWithTwoOuts" PURE;
    UMUL = 42 "binaryWithTwoOuts" PURE;
    UADDC = 44 "binaryWithCarryOrBorrow" PURE;
    USUBB = 45 "binaryWithCarryOrBorrow" PURE;
    FMAD = 46 "tertiary" PURE;
    FMA = 47 "tertiary" PURE;
    IMAD = 48 "tertiary" PURE;
    UMAD = 49 "tertiary" PURE;
    MSAD = 50 "tertiary" PURE;
    IBFE = 51 "tertiary" PURE;
    UBFE = 52 "tertiary" PURE;
    BFI = 53 "quaternary" PURE;
    CBUFFER_LOAD_LEGACY = 59 "cbufferLoadLegacy" READS;
    SAMPLE = 60 "sample" READS;
    SAMPLE_BIAS = 61 "sampleBias" READS;
    SAMPLE_LEVEL = 62 "sampleLevel" READS;
    SAMPLE_GRAD = 63 "sampleGrad" READS;
    SAMPLE_CMP = 64 "sampleCmp" READS;
    SAMPLE_CMP_LEVEL_ZERO = 65 "sampleCmpLevelZero" READS;
    TEXTURE_LOAD = 66 "textureLoad" READS;
    TEXTURE_STORE = 67 "textureStore" WRITES;
    BUFFER_LOAD = 68 "bufferLoad" READS;
    BUFFER_STORE = 69 "bufferStore" WRITES;
    GET_DIMENSIONS = 72 "getDimensions" READS;
    TEXTURE_GATHER = 73 "textureGather" READS;
    TEXTURE_GATHER_CMP = 74 "textureGatherCmp" READS;
    ATOMIC_BINOP = 78 "atomicBinOp" WRITES;
    ATOMIC_COMPARE_EXCHANGE = 79 "atomicCompareExchange" WRITES;
    BARRIER_OP = 80 "barrier" BARRIER;
    CALCULATE_LOD = 81 "calculateLOD" READS;
    DISCARD = 82 "discard" WRITES;
    DERIV_COARSE_X = 83 "unary" PURE;
    DERIV_COARSE_Y = 84 "unary" PURE;
    DERIV_FINE_X = 85 "unary" PURE;
    DERIV_FINE_Y = 86 "unary" PURE;
    THREAD_ID = 93 "threadId" PURE;
    GROUP_ID = 94 "groupId" PURE;
    THREAD_ID_IN_GROUP = 95 "threadIdInGroup" PURE;
    FLATTENED_THREAD_ID_IN_GROUP = 96 "flattenedThreadIdInGroup" PURE;
    MAKE_DOUBLE = 101 "makeDouble" PURE;
    SPLIT_DOUBLE = 102 "splitDouble" PURE;
    WAVE_IS_FIRST_LANE = 110 "waveIsFirstLane" READS;
    WAVE_GET_LANE_INDEX = 111 "waveGetLaneIndex" PURE;
    WAVE_GET_LANE_COUNT = 112 "waveGetLaneCount" PURE;
    WAVE_ANY_TRUE = 113 "waveAnyTrue" WRITES;
    WAVE_ALL_TRUE = 114 "waveAllTrue" WRITES;
    WAVE_ACTIVE_BALLOT = 116 "waveActiveBallot" WRITES;
    WAVE_READ_LANE_AT = 117 "waveReadLaneAt" WRITES;
    WAVE_READ_LANE_FIRST = 118 "waveReadLaneFirst" WRITES;
    WAVE_ACTIVE_OP = 119 "waveActiveOp" WRITES;
    WAVE_ACTIVE_BIT = 120 "waveActiveBit" WRITES;
    WAVE_PREFIX_OP = 121 "wavePrefixOp" WRITES;
    QUAD_READ_LANE_AT = 122 "quadReadLaneAt" WRITES;
    QUAD_OP = 123 "quadOp" WRITES;
    LEGACY_F32_TO_F16 = 130 "legacyF32ToF16" PURE;
    LEGACY_F16_TO_F32 = 131 "legacyF16ToF32" PURE;
    WAVE_ALL_BIT_COUNT = 135 "waveAllOp" WRITES;
    WAVE_PREFIX_BIT_COUNT = 136 "wavePrefixOp" WRITES;
    RAW_BUFFER_LOAD = 139 "rawBufferLoad" READS;
    RAW_BUFFER_STORE = 140 "rawBufferStore" WRITES;
    ATTRIBUTE_AT_VERTEX = 137 "attributeAtVertex" PURE;
    COVERAGE = 91 "coverage" PURE;
    SET_MESH_OUTPUT_COUNTS = 168 "setMeshOutputCounts" WRITES;
    EMIT_INDICES = 169 "emitIndices" WRITES;
    STORE_VERTEX_OUTPUT = 171 "storeVertexOutput" WRITES;
    STORE_PRIMITIVE_OUTPUT = 172 "storePrimitiveOutput" WRITES;
    EMIT_STREAM = 97 "emitStream" WRITES;
    CUT_STREAM = 98 "cutStream" WRITES;
    EMIT_THEN_CUT_STREAM = 99 "emitThenCutStream" WRITES;
    ANNOTATE_HANDLE = 216 "annotateHandle" PURE;
    CREATE_HANDLE_FROM_BINDING = 217 "createHandleFromBinding" PURE;
    CREATE_HANDLE_FROM_HEAP = 218 "createHandleFromHeap" PURE;
    IS_HELPER_LANE = 221 "isHelperLane" READS;
}

pub fn overload_name(module: &Module, ty: TypeId) -> String {
    match module.types.of(ty) {
        Type::Int(bits) => format!("i{bits}"),
        Type::Half => "f16".into(),
        Type::Float => "f32".into(),
        Type::Double => "f64".into(),
        other => panic!("{other:?} is not an overload"),
    }
}

/// Declares `dx.op.<name>[.<overload>]`; the opcode is always the first parameter.
pub fn declare(module: &mut Module, op: Op, overload: Option<TypeId>, ret: TypeId, mut params: Vec<TypeId>) -> u32 {
    let name = match overload {
        Some(t) => format!("dx.op.{}.{}", op.name, overload_name(module, t)),
        None => format!("dx.op.{}", op.name),
    };
    params.insert(0, module.types.i32());
    module.declare(&name, ret, params, op.attrs)
}
