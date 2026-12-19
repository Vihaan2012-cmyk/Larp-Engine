//! The playing movie's picture for the presenter, independent of the game's
//! own movie draw: each frame the player installs is converted to RGBA on
//! a thread of its own (the BT.709 limited-range conversion the game's
//! movie shader is given, see `ffi`), and the presenter shows the newest
//! one while it is fresh. Only full-screen movies (1280 pixels wide and
//! up): the small ones are parts of menus.
//!
//! Off unless `LARP_MOVIE_OVERLAY=1`: the game draws its movies itself (the boot movie plays once the start
//! screen is left, drawn by the session's render phases).

use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::decoder::DecodedFrame;

/// A converted frame: RGBA8 rows of `width * 4` bytes.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub index: u32,
    at: Instant,
}

struct Shared {
    pending: Mutex<Option<DecodedFrame>>,
    ready: Condvar,
    latest: Mutex<Option<Arc<Picture>>>,
}

static SHARED: Shared = Shared { pending: Mutex::new(None), ready: Condvar::new(), latest: Mutex::new(None) };

impl graphics::present::Picture for Picture {
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn rgba(&self) -> &[u8] {
        &self.rgba
    }
}

fn shown() -> Option<Arc<dyn graphics::present::Picture>> {
    current().or_else(hold_black).map(|p| p as Arc<dyn graphics::present::Picture>)
}

fn shared() -> &'static Shared {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        graphics::present::set_overlay(shown);
        std::thread::Builder::new().name("movie picture".into()).spawn(convert_loop).expect("movie picture thread");
    });
    &SHARED
}

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_MOVIE_OVERLAY").is_ok_and(|v| v == "1"))
}

/// A frame the player just installed (called on the game's thread: only a
/// copy is taken here).
pub fn publish(frame: &DecodedFrame) {
    if !enabled() {
        return;
    }
    let Some(y) = frame.planes.first() else { return };
    if y.width < 1280 || frame.planes.len() < 3 {
        return;
    }
    // A frame of empty buffers (a movie's first one before anything was
    // decoded into them): zero chroma, which no real picture has (neutral
    // is 128), shows as flat dark green. Skipped; the last picture stays.
    let empty = |p: &crate::decoder::Plane| {
        let n = p.data.len();
        n == 0 || (0..256).all(|i| p.data[i * n / 256] == 0)
    };
    if empty(&frame.planes[1]) && empty(&frame.planes[2]) {
        return;
    }
    // A real picture: the screen need not be held black any more.
    *STARTING.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let s = shared();
    *s.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(frame.clone());
    s.ready.notify_one();
}

/// A full-screen movie just opened, before its first real picture: when.
static STARTING: Mutex<Option<Instant>> = Mutex::new(None);

/// A full-screen movie opened (called by the open shim): until its first
/// picture is decoded, the game's own movie draw would show its empty
/// buffers, which are flat green (zero chroma), so the screen is held black
/// instead (at most 1.5 s).
pub fn starting() {
    if enabled() {
        *STARTING.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
}

/// A black picture while a full-screen movie is starting (see `starting`).
pub fn hold_black() -> Option<Arc<Picture>> {
    let mut g = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    let at = (*g)?;
    if at.elapsed() > Duration::from_millis(1500) {
        *g = None;
        return None;
    }
    static BLACK: OnceLock<Arc<Picture>> = OnceLock::new();
    Some(BLACK.get_or_init(|| Arc::new(Picture { width: 16, height: 16, rgba: vec![0; 16 * 16 * 4], index: 0, at: Instant::now() })).clone())
}

/// The newest picture, while it is fresh (a movie playing now).
pub fn current() -> Option<Arc<Picture>> {
    if !enabled() {
        return None;
    }
    let s = shared();
    let p = s.latest.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    (p.at.elapsed() < Duration::from_millis(300)).then_some(p)
}

fn convert_loop() {
    let s = &SHARED;
    loop {
        let frame = {
            let mut g = s.pending.lock().unwrap_or_else(|e| e.into_inner());
            while g.is_none() {
                g = s.ready.wait(g).unwrap_or_else(|e| e.into_inner());
            }
            g.take().unwrap()
        };
        if let Some(p) = convert(&frame) {
            *s.latest.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(p));
        }
    }
}

/// YCrCb (planes Y, Cr, Cb; chroma at half size) to RGBA8.
pub fn convert(frame: &DecodedFrame) -> Option<Picture> {
    use rayon::prelude::*;
    let (y, cr, cb) = (frame.planes.first()?, frame.planes.get(1)?, frame.planes.get(2)?);
    let (w, h) = (y.width, y.height);
    if w == 0 || h == 0 {
        return None;
    }
    let mut rgba = vec![0u8; w * h * 4];
    rgba.par_chunks_mut(w * 4).enumerate().for_each(|(row, out)| {
        let cy = (row / 2).min(cr.height.saturating_sub(1));
        let yl = &y.data[row * y.stride..];
        let crl = &cr.data[cy * cr.stride..];
        let cbl = &cb.data[cy * cb.stride..];
        for x in 0..w {
            let cx = (x / 2).min(cr.width.saturating_sub(1));
            let yv = f32::from(yl[x]) / 255.0;
            let rv = f32::from(crl[cx]) / 255.0;
            let bv = f32::from(cbl[cx]) / 255.0;
            let r = 1.792_741 * rv - 0.972_942 + 1.164_383 * yv;
            let g = -0.532_909 * rv - 0.213_249 * bv + 0.301_484 + 1.164_383 * yv;
            let b = 2.112_402 * bv - 1.133_402 + 1.164_383 * yv;
            let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            out[x * 4..x * 4 + 4].copy_from_slice(&[q(r), q(g), q(b), 255]);
        }
    });
    Some(Picture { width: w as u32, height: h as u32, rgba, index: frame.index, at: Instant::now() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoder::Plane;

    #[test]
    fn grey_and_white_convert_as_bt709_limited() {
        let plane = |v: u8, w: usize, h: usize| Plane { data: vec![v; w * h], stride: w, width: w, height: h };
        let f = DecodedFrame { index: 0, planes: vec![plane(235, 4, 2), plane(128, 2, 1), plane(128, 2, 1)] };
        let p = convert(&f).unwrap();
        assert!(p.rgba[..3].iter().all(|&c| c >= 253), "{:?}", &p.rgba[..4]);
        let f = DecodedFrame { index: 0, planes: vec![plane(16, 4, 2), plane(128, 2, 1), plane(128, 2, 1)] };
        let p = convert(&f).unwrap();
        assert!(p.rgba[..3].iter().all(|&c| c <= 2), "{:?}", &p.rgba[..4]);
    }
}
