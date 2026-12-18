//! Everything outside the program, made up deterministically from a seed: register and memory contents,
//! and what images, interpolation and unmodelled instructions return.

pub struct World {
    pub seed: u64,
    /// The program's own words, for loads relative to its code.
    pub code: Vec<u32>,
    /// Pixel shader helper lanes.
    pub helpers: u64,
    /// Run as the compiled program runs on PC (see `Gpu`), instead of as on the console.
    pub gpu: Option<Gpu>,
}

/// The PC runtime's view of a compute program: memory is `windows` views of `window_bytes` each (a high
/// address dword past the last picks the last, offsets past the end read 0 and drop writes), shared memory
/// starts undefined and wraps at its size, and system values come from one workgroup dispatched alone.
pub struct Gpu {
    pub windows: u32,
    pub window_bytes: u32,
    pub compute: crate::corpus::Compute,
    /// Where each image descriptor's first word was loaded from (`emit::descriptor_addresses`).
    pub descriptors: std::collections::HashMap<crate::ir::Value, crate::ir::Value>,
    /// Texture slots: (console address of slot 0, log2 of a slot's bytes, slots).
    pub slots: (u32, u32, u32),
    /// Each used slot's view, once known (a first run finds the uses; until then slots guess).
    pub formats: Option<std::collections::HashMap<u32, super::texture::Format>>,
    /// A mesh program's group (dispatched alone): its inputs are a mesh group's, not a compute group's.
    pub mesh: Option<crate::corpus::Mesh>,
}

impl Gpu {
    pub fn shared_dwords(&self) -> u32 {
        match self.compute.lds_bytes() {
            0 => 8192,
            b => b / 4,
        }
    }

    /// `wave` counts waves of `lanes` lanes; with `half` it counts the 32-lane halves of console waves.
    #[allow(clippy::too_many_arguments)]
    pub fn input(&self, world: &World, input: crate::ir::Input, wave: u32, lanes: u32, live: u64, l: u32, half: Option<bool>) -> u32 {
        use crate::ir::Input;
        if let Some(m) = self.mesh {
            let flat = wave * lanes + l;
            return match input {
                Input::Scalar(126) => live as u32,
                Input::Scalar(127) => (live >> 32) as u32,
                Input::Scalar(n) if (8..8 + m.user_sgprs).contains(&(n as u32)) => world.word(&[1, n as u64]),
                Input::Scalar(3) => (flat >> 6) << 24,
                Input::Vector(5) => flat,
                Input::CodeBaseHigh => super::memory::CODE_HIGH,
                _ => 0,
            };
        }
        let cs = self.compute;
        let [x, y, _] = cs.threads;
        let flat = wave * lanes + l;
        let (wave, lanes) = if half.is_some() { (wave / 2, 64) } else { (wave, lanes) };
        let live = match half {
            Some(_) => {
                let n = cs.threads.iter().product::<u32>().saturating_sub(wave * 64).min(64);
                if n >= 64 { u64::MAX } else { (1u64 << n) - 1 }
            }
            None => live,
        };
        match input {
            Input::Scalar(126) => live as u32,
            Input::Scalar(127) => (live >> 32) as u32,
            Input::Scalar(n) if (n as u32) < cs.user_sgprs() => world.word(&[1, n as u64]),
            Input::Scalar(n) => {
                let mut next = cs.user_sgprs();
                for on in cs.group_id() {
                    if on {
                        if n as u32 == next {
                            return 0;
                        }
                        next += 1;
                    }
                }
                if cs.group_size() && n as u32 == next {
                    let count = cs.threads.iter().product::<u32>().div_ceil(lanes);
                    return count | wave << 6 | wave << 20;
                }
                0
            }
            Input::Vector(n) if (n as u32) < cs.thread_id_components().min(3) => [flat % x.max(1), flat / x.max(1) % y.max(1), flat / (x * y).max(1)][n as usize],
            Input::CodeBaseHigh => super::memory::CODE_HIGH,
            _ => 0,
        }
    }
}

pub fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

impl World {
    pub fn new(seed: u64, code: Vec<u32>, helpers: bool) -> Self {
        let helpers = if helpers { mix(seed ^ 0x4E1) & mix(seed ^ 0x4E2) & mix(seed ^ 0x4E3) } else { 0 };
        Self { seed, code, helpers, gpu: None }
    }

    pub fn hash(&self, parts: &[u64]) -> u64 {
        parts.iter().fold(mix(self.seed), |h, &p| mix(h ^ p))
    }

    /// A plausible word: mostly small integers and modest floats, so loops end and addresses stay close.
    pub fn word(&self, parts: &[u64]) -> u32 {
        shaped(self.hash(parts))
    }
}

pub fn shaped(h: u64) -> u32 {
    let r = (h >> 8) as u32;
    match h & 15 {
        0 | 1 => 0,
        2 => 1,
        3..=5 => r % 16,
        6 => r % 4096,
        7 => (((r % 64) as f32 - 32.0) / 8.0).to_bits(),
        8 => ((r % 256) as f32 / 255.0).to_bits(),
        9 => 1.0f32.to_bits(),
        10 => r & 0xFFFF_FFF0,
        11 => (r % 1024) * 16,
        _ => r,
    }
}

/// Spaces memory is keyed by.
pub const GLOBAL: u8 = 0;
pub const SHARED: u8 = 1;
pub const SCRATCH: u8 = 2;
pub const IMAGE: u8 = 3;
pub const REGISTER: u8 = 4;
