//! The DSP (`chad.dll`, `XDsp*`) on the CPU: convolution reverb, forward and inverse FFTs, one block per command.
//!
//! A convolution stream holds its impulse response in the frequency domain (complex pairs, `XDspActivation
//! Parameters`), cut into partitions of the block's FFT (`2 * blockFrameCount` points). Each command convolves
//! one block of input by uniformly partitioned overlap-save: the block and the one before it are transformed,
//! kept in a delay line of spectra, multiplied by the partitions and summed, transformed back, and the last block
//! of the result (wet only) scaled from `beginScale` to `endScale` (times the envelope when there is one).
//!
//! How the console packs a partition is not documented: one is `2B` complex bins (the whole spectrum), `B + 1`
//! (the real signal's half), or `B` (the half with the Nyquist bin's real part beside the DC bin's). The packing
//! is taken from the response's length, and logged with each partition's energy so the choice can be checked.

use std::collections::HashMap;
use std::f32::consts::PI;
use std::sync::atomic::{AtomicUsize, Ordering};

use base::sync::Lock;
use base::{guard, log};

const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const CONVOLUTION: u32 = 1;
const FORWARD: u32 = 2;
const INVERSE: u32 = 3;
const DEINTERLEAVED: u32 = 2;
const POLAR: u32 = 4;
const STEREO_RESPONSE: u32 = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Complex {
    pub re: f32,
    pub im: f32,
}

impl Complex {
    fn mul(self, o: Complex) -> Complex {
        Complex { re: self.re * o.re - self.im * o.im, im: self.re * o.im + self.im * o.re }
    }
}

/// In-place radix-2 FFT (`inverse`: unscaled inverse) of a power-of-two length.
pub fn fft(x: &mut [Complex], inverse: bool) {
    let n = x.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            x.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = if inverse { 2.0 * PI / len as f32 } else { -2.0 * PI / len as f32 };
        let w = Complex { re: angle.cos(), im: angle.sin() };
        for start in (0..n).step_by(len) {
            let mut t = Complex { re: 1.0, im: 0.0 };
            for k in 0..len / 2 {
                let a = x[start + k];
                let b = x[start + k + len / 2].mul(t);
                x[start + k] = Complex { re: a.re + b.re, im: a.im + b.im };
                x[start + k + len / 2] = Complex { re: a.re - b.re, im: a.im - b.im };
                t = t.mul(w);
            }
        }
        len <<= 1;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Packing {
    /// `2B` bins a partition.
    Full,
    /// `B + 1` bins.
    Half,
    /// `B` bins, the Nyquist bin's real part in the DC bin's imaginary.
    Packed,
}

/// The packing of a response of `complex` complex values a channel for blocks of `block` frames.
pub fn packing(complex: usize, block: usize) -> Option<(Packing, usize)> {
    if block == 0 || complex == 0 {
        return None;
    }
    if complex % (block + 1) == 0 {
        return Some((Packing::Half, complex / (block + 1)));
    }
    if complex % (2 * block) == 0 {
        return Some((Packing::Full, complex / (2 * block)));
    }
    (complex % block == 0).then_some((Packing::Packed, complex / block))
}

/// One partition as its whole `2B`-bin spectrum.
fn spectrum(values: &[Complex], packing: Packing, block: usize) -> Vec<Complex> {
    let n = 2 * block;
    let mut s = vec![Complex::default(); n];
    match packing {
        Packing::Full => s.copy_from_slice(&values[..n]),
        Packing::Half | Packing::Packed => {
            let half = &values[..if packing == Packing::Half { block + 1 } else { block }];
            for k in 0..half.len() {
                s[k] = half[k];
            }
            if packing == Packing::Packed {
                s[0] = Complex { re: half[0].re, im: 0.0 };
                s[block] = Complex { re: half[0].im, im: 0.0 };
            }
            for k in 1..block {
                s[n - k] = Complex { re: s[k].re, im: -s[k].im };
            }
        }
    }
    s
}

struct Channel {
    /// The response's partitions, as whole spectra.
    partitions: Vec<Vec<Complex>>,
    /// The last input spectra, newest first.
    history: Vec<Vec<Complex>>,
    previous: Vec<f32>,
}

struct Stream {
    kind: u32,
    options: u32,
    block: usize,
    channels: Vec<Channel>,
    status: &'static mut [u32; 4],
    sequence: u32,
}

impl Stream {
    fn convolve(&mut self, c: usize, input: &[f32]) -> Vec<f32> {
        let b = self.block;
        let ch = &mut self.channels[c];
        let mut x: Vec<Complex> = ch.previous.iter().chain(input).map(|&re| Complex { re, im: 0.0 }).collect();
        fft(&mut x, false);
        ch.previous.copy_from_slice(input);
        if !ch.partitions.is_empty() {
            ch.history.insert(0, x);
            ch.history.truncate(ch.partitions.len());
        }
        let mut y = vec![Complex::default(); 2 * b];
        for (h, p) in ch.history.iter().zip(&ch.partitions) {
            for k in 0..2 * b {
                let m = h[k].mul(p[k]);
                y[k].re += m.re;
                y[k].im += m.im;
            }
        }
        fft(&mut y, true);
        let scale = 1.0 / (2 * b) as f32;
        y[b..].iter().map(|v| v.re * scale).collect()
    }

    /// One command: the input block in, the output block out.
    fn process(&mut self, input: *const f32, output: *mut f32, begin: f32, end: f32, envelope: *const f32) {
        let (b, n) = (self.block, self.channels.len().max(1));
        if input.is_null() || output.is_null() {
            return;
        }
        // SAFETY: the game's input and output blocks of `block` frames of `n` channels (and its envelope).
        let (inp, out) = unsafe { (std::slice::from_raw_parts(input, b * n), std::slice::from_raw_parts_mut(output, b * n)) };
        let envelope = (!envelope.is_null()).then(|| unsafe { std::slice::from_raw_parts(envelope, b) });
        let deinterleaved = self.options & DEINTERLEAVED != 0;
        let at = |c: usize, f: usize| if deinterleaved { c * b + f } else { f * n + c };
        for c in 0..n {
            let channel: Vec<f32> = (0..b).map(|f| inp[at(c, f)]).collect();
            let result = match self.kind {
                CONVOLUTION => self.convolve(c.min(self.channels.len() - 1), &channel),
                _ => vec![0.0; b],
            };
            for (f, v) in result.iter().enumerate() {
                let gain = begin + (end - begin) * f as f32 / b as f32;
                let e = envelope.map_or(1.0, |e| e[f]);
                out[at(c, f)] = v * gain * e;
            }
        }
    }
}

static STREAMS: Lock<Option<HashMap<usize, Stream>>> = Lock::new(None);
static NEXT: AtomicUsize = AtomicUsize::new(0xD5_1000);

/// `XDspActivationParameters`.
#[repr(C)]
pub struct Activation {
    kind: u32,
    options: u32,
    block: u32,
    channels: u32,
    response_floats: u32,
    response: *const f32,
}

/// `XDspCommand`.
#[repr(C)]
pub struct Command {
    begin: f32,
    end: f32,
    input: *const f32,
    output: *mut f32,
    multiplier: *const f32,
}

fn channels(p: &Activation, block: usize) -> Vec<Channel> {
    let stereo = p.options & STEREO_RESPONSE != 0 && p.channels == 2;
    let per = p.response_floats as usize;
    let complex = per / 2;
    let layout = packing(complex, block);
    (0..p.channels.clamp(1, 2) as usize)
        .map(|c| {
            let partitions = match (layout, p.response.is_null(), p.kind) {
                (Some((packing, count)), false, CONVOLUTION) => {
                    let source = if stereo { c } else { 0 };
                    // SAFETY: the game's response: `response_floats` floats a channel.
                    let raw = unsafe { std::slice::from_raw_parts(p.response.add(source * per), per) };
                    let mut values: Vec<Complex> = raw.chunks_exact(2).map(|v| Complex { re: v[0], im: v[1] }).collect();
                    if p.options & POLAR != 0 {
                        for v in &mut values {
                            *v = Complex { re: v.re * v.im.cos(), im: v.re * v.im.sin() };
                        }
                    }
                    let size = values.len() / count;
                    (0..count).map(|k| spectrum(&values[k * size..], packing, block)).collect()
                }
                _ => Vec::new(),
            };
            Channel { partitions, history: Vec::new(), previous: vec![0.0; block] }
        })
        .collect()
}

#[unsafe(export_name = "XDspConnectWithMaximumStreamLimit")]
extern "system" fn connect(_base: *mut f32, _length: u32, seconds: u32, streams: u32, channels: u32, out: *mut usize) -> i32 {
    guard("XDspConnectWithMaximumStreamLimit", E_INVALIDARG, || {
        log::line(&format!("audio: DSP connected ({seconds} s of responses, {streams} streams, {channels} channels)"));
        // SAFETY: the caller's out pointer.
        if let Some(o) = unsafe { out.as_mut() } {
            *o = NEXT.fetch_add(1, Ordering::Relaxed);
        }
        0
    })
}

#[unsafe(export_name = "XDspActivate")]
extern "system" fn activate(_connection: usize, params: *const Activation, status: *mut *mut u32, stream: *mut usize) -> i32 {
    guard("XDspActivate", E_INVALIDARG, || {
        // SAFETY: the game's parameters.
        let Some(p) = (unsafe { params.as_ref() }) else { return E_INVALIDARG };
        let block = (p.block as usize).next_power_of_two();
        if block == 0 || block > 1 << 14 || block != p.block as usize {
            log::line(&format!("audio: DSP stream with blocks of {} frames refused", p.block));
            return E_INVALIDARG;
        }
        let layout = packing(p.response_floats as usize / 2, block);
        let chans = channels(p, block);
        let energy: Vec<String> = chans.first().map(|c| c.partitions.iter().take(8).map(|s| format!("{:.2e}", s.iter().map(|v| v.re * v.re + v.im * v.im).sum::<f32>())).collect()).unwrap_or_default();
        log::once(&format!("dsp {} {} {:?}", p.kind, block, layout), &format!("audio: DSP stream type {} block {block} channels {} response {} floats -> {layout:?}; first partitions' energy {energy:?}", p.kind, p.channels, p.response_floats));
        let block_status: &'static mut [u32; 4] = Box::leak(Box::new([0u32; 4]));
        let h = NEXT.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's out pointers.
        unsafe {
            if let Some(s) = status.as_mut() {
                *s = block_status.as_mut_ptr();
            }
            if let Some(s) = stream.as_mut() {
                *s = h;
            }
        }
        STREAMS.lock().get_or_insert_with(HashMap::new).insert(h, Stream { kind: p.kind, options: p.options, block, channels: chans, status: block_status, sequence: 0 });
        0
    })
}

#[unsafe(export_name = "XDspSubmitCommand")]
extern "system" fn submit(stream: usize, command: *const Command, sequence: *mut u32) -> i32 {
    guard("XDspSubmitCommand", E_INVALIDARG, || {
        // SAFETY: the game's command.
        let Some(c) = (unsafe { command.as_ref() }) else { return E_INVALIDARG };
        let mut streams = STREAMS.lock();
        let Some(s) = streams.as_mut().and_then(|m| m.get_mut(&stream)) else { return E_INVALIDARG };
        s.sequence += 1;
        s.status[0] = s.sequence;
        if matches!(s.kind, FORWARD | INVERSE) {
            log::once("dsp fft", "audio: DSP FFT streams give silence");
        }
        s.process(c.input, c.output, c.begin, c.end, c.multiplier);
        s.status[1] = s.sequence;
        // SAFETY: the caller's sequence number.
        if let Some(q) = unsafe { sequence.as_mut() } {
            *q = s.sequence;
        }
        0
    })
}

#[unsafe(export_name = "XDspDeactivate")]
extern "system" fn deactivate(stream: usize) -> i32 {
    guard("XDspDeactivate", 0, || {
        STREAMS.lock().as_mut().and_then(|m| m.remove(&stream));
        0
    })
}

#[unsafe(export_name = "XDspDisconnect")]
extern "system" fn disconnect(_connection: usize) -> i32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_round_trips() {
        let mut x: Vec<Complex> = (0..16).map(|k| Complex { re: k as f32, im: 0.0 }).collect();
        let orig = x.clone();
        fft(&mut x, false);
        fft(&mut x, true);
        for (a, b) in x.iter().zip(&orig) {
            assert!((a.re / 16.0 - b.re).abs() < 1e-4);
        }
    }

    /// A response that is one sample at frame 3 delays the input by 3 frames.
    #[test]
    fn convolution_delays_by_a_dirac() {
        let b = 8;
        let mut t = vec![Complex::default(); 2 * b];
        t[3] = Complex { re: 1.0, im: 0.0 };
        fft(&mut t, false);
        let half: Vec<f32> = t[..=b].iter().flat_map(|c| [c.re, c.im]).collect();
        let p = Activation { kind: CONVOLUTION, options: 0, block: b as u32, channels: 1, response_floats: half.len() as u32, response: half.as_ptr() };
        assert_eq!(packing(half.len() / 2, b), Some((Packing::Half, 1)));
        let status: &'static mut [u32; 4] = Box::leak(Box::new([0; 4]));
        let mut s = Stream { kind: CONVOLUTION, options: 0, block: b, channels: channels(&p, b), status, sequence: 0 };
        let input: Vec<f32> = (1..=b).map(|k| k as f32).collect();
        let mut out = vec![0.0f32; b];
        s.process(input.as_ptr(), out.as_mut_ptr(), 1.0, 1.0, std::ptr::null());
        let want: Vec<f32> = (0..b).map(|f| if f >= 3 { (f - 2) as f32 } else { 0.0 }).collect();
        for (a, w) in out.iter().zip(&want) {
            assert!((a - w).abs() < 1e-3, "{out:?} vs {want:?}");
        }
    }
}
