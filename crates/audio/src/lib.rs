//! Audio: the console's audio processor libraries done on the CPU. The game decodes its Opus voices on the
//! processor (`xapu.dll`), runs reverb on the DSP (`chad.dll`) and asks the audio core for memory and shape
//! contexts (`AcpHal.dll`); it mixes the decoded voices itself and plays them through Windows' own audio stack.
//! - `apu`: APU memory (real memory, each allocation with a 32-bit APU address both ways) and `IAcpHal`;
//! - `xapu`: the decoder's command set (`xapu::Streams`) behind `XApu*`;
//! - `dsp`: DSP streams, which report failure so the game plays its dry mix (no reverb tail yet).

pub mod apu;
pub mod awc;
pub mod dsp;
pub mod exports;
pub mod opus;
pub mod xapu;
