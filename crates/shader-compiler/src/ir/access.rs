//! Memory, image, export and interpolation operations: what each reads, writes and returns.
//! Argument layouts are given per kind; `active` (the lane's `exec` bit) comes last wherever a lane may skip.

/// A memory access. Arguments:
/// - `Constant`: (address lo, address hi, byte offset)
/// - `ConstantBuffer`: (descriptor ×4, byte offset)
/// - `Buffer`: (descriptor ×4, index, byte offset, scalar offset, data…, active); the scalar offset is kept
///   apart because the descriptor's range check treats it differently
/// - `Global`: (address lo, address hi, data…, active)
/// - `Scratch`: (byte offset, data…, active)
/// - `Shared`: (byte address, data…, active)
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Memory {
    pub space: Space,
    pub action: Action,
    pub dwords: u8,
    pub element: Element,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Space {
    Constant,
    ConstantBuffer,
    Buffer,
    Global,
    Scratch,
    Shared,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Action {
    Load,
    Store,
    /// Returns the old value when `returns` is set. Compare-swap data is (new value, compare value).
    Atomic { op: AtomicOp, returns: bool },
}

/// How each loaded or stored element is laid out in memory.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Element {
    /// Plain dwords.
    Dword,
    /// Bytes or shorts widened to dwords (signed when `signed`).
    Small { bytes: u8, signed: bool },
    /// Converted by the descriptor's own format; `half` packs two 16-bit components per dword.
    DescriptorFormat { components: u8, half: bool },
    /// Converted by a format the instruction names.
    Typed { format: u8, components: u8, half: bool },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum AtomicOp {
    Swap,
    CompareSwap,
    Add,
    Sub,
    MinI,
    MinU,
    MaxI,
    MaxU,
    And,
    Or,
    Xor,
    Inc,
    Dec,
    MinF,
    MaxF,
    AddF,
    /// `ds_append`: one add of the wave's active-lane count; each lane gets the old value plus the
    /// number of active lanes below it.
    Append,
}

/// An image operation. Arguments: (resource ×8, sampler ×4 when sampling, address components…, data…, active).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Image {
    pub action: ImageAction,
    pub dim: u8,
    pub dmask: u8,
    pub flags: ImageFlags,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ImageAction {
    Sample,
    Gather,
    Load,
    Store,
    Atomic { op: AtomicOp, returns: bool },
    Lod,
    Size,
    Intersect,
}

/// Which optional address components a sample takes, and how its data is packed.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ImageFlags(pub u16);

impl ImageFlags {
    pub const OFFSET: u16 = 1;
    pub const BIAS: u16 = 1 << 1;
    pub const COMPARE: u16 = 1 << 2;
    pub const DERIVATIVES: u16 = 1 << 3;
    pub const COARSE: u16 = 1 << 4;
    pub const LOD: u16 = 1 << 5;
    pub const LOD_ZERO: u16 = 1 << 6;
    pub const CLAMP: u16 = 1 << 7;
    pub const MIP: u16 = 1 << 8;
    pub const HALF_GRADIENTS: u16 = 1 << 9;
    pub const HALF_ADDRESS: u16 = 1 << 10;
    pub const HALF_DATA: u16 = 1 << 11;
    pub const ARRAY: u16 = 1 << 12;
    pub const UNNORMALIZED: u16 = 1 << 13;
    pub const RESIDENCY: u16 = 1 << 14;
    /// Ray intersection with 64-bit node pointers.
    pub const WIDE_NODES: u16 = 1 << 15;

    pub fn has(self, flag: u16) -> bool {
        self.0 & flag != 0
    }
}

/// A write to a fixed-function output. Arguments: (four values, active).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Export {
    pub target: u8,
    pub enable: u8,
    pub compressed: bool,
    pub done: bool,
    pub valid_mask: bool,
}

/// Attribute interpolation in a pixel shader. Arguments:
/// - `P1`: (i, m0); `P2`: (partial from P1, j, m0); `Constant`: (m0)
/// The f16 forms read or write the high half when `high` is set.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Interp {
    pub step: InterpStep,
    pub attribute: u8,
    pub channel: u8,
    pub half: bool,
    pub high: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum InterpStep {
    P1,
    P2,
    /// The attribute's value at one of the primitive's vertices: 0 = P10, 1 = P20, 2 = P0.
    Constant(u8),
}
