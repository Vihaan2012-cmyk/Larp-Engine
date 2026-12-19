//! The game's button icons in its vector UI: shapes the UI's fill pipeline draws as triangles, several shapes a
//! draw (each vertex names its shape's transform). `LARP_ICONS=survey` logs each shape once, to find the icons.

use std::sync::OnceLock;

use base::log;

/// The UI fill vertex program: vertices of 16 bytes, colour at 0, factors at 4 (shape index in byte 6, four
/// entries a shape), position at 8; entries `shape + 2` and `shape + 3` of its buffer are the position rows.
pub const FILL: &str = "vs 28d887aa04ffa15a";

pub fn survey_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_ICONS").is_ok_and(|v| v == "survey"))
}

#[derive(Clone, Copy)]
pub struct Vertex {
    pub color: u32,
    pub factors: u32,
    pub x: f32,
    pub y: f32,
}

impl Vertex {
    pub fn read(b: &[u8]) -> Vertex {
        let u = |k: usize| u32::from_le_bytes([b[k], b[k + 1], b[k + 2], b[k + 3]]);
        Vertex { color: u(0), factors: u(4), x: f32::from_bits(u(8)), y: f32::from_bits(u(12)) }
    }

    pub fn shape(&self) -> u32 {
        (self.factors >> 16) & 0xFF
    }
}

/// Logs each shape of a draw once: its triangles' vertices, local and screen bounds, colours and a hash.
/// `rows(shape)` gives the shape's two position rows when its transform buffer is readable.
pub fn survey(triangles: &[Vertex], rows: impl Fn(u32) -> Option<[[f32; 4]; 2]>) {
    let mut shapes: Vec<u32> = triangles.iter().map(Vertex::shape).collect();
    shapes.sort_unstable();
    shapes.dedup();
    for s in shapes {
        let v: Vec<&Vertex> = triangles.iter().filter(|v| v.shape() == s).collect();
        let mut hash = 0xcbf29ce484222325u64;
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        let mut colors: Vec<u32> = Vec::new();
        for p in &v {
            for w in [p.x.to_bits(), p.y.to_bits(), p.color] {
                hash = (hash ^ w as u64).wrapping_mul(0x100000001b3);
            }
            lo = [lo[0].min(p.x), lo[1].min(p.y)];
            hi = [hi[0].max(p.x), hi[1].max(p.y)];
            if !colors.contains(&p.color) && colors.len() < 4 {
                colors.push(p.color);
            }
        }
        let screen = rows(s).map(|m| {
            let at = |x: f32, y: f32| {
                let cx = x * m[0][0] + y * m[0][1] + m[0][3];
                let cy = x * m[1][0] + y * m[1][1] + m[1][3];
                ((cx + 1.0) * 1920.0, (1.0 - cy) * 1080.0)
            };
            let (a, b) = (at(lo[0], lo[1]), at(hi[0], hi[1]));
            format!("{:.0},{:.0}-{:.0},{:.0}", a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
        });
        let art = grid(&v, 24).chunks(24).map(|r| r.iter().map(|&b| if b { '#' } else { '.' }).collect::<String>()).collect::<Vec<_>>().join("\n    ");
        log::once(
            &format!("icon {hash:x}"),
            &format!("icons: shape {hash:016x}: {} vertices, local {:.1},{:.1}-{:.1},{:.1}, screen {screen:?}, colours {colors:08x?}\n    {art}", v.len(), lo[0], lo[1], hi[0], hi[1]),
        );
    }
}

/// Which cells of an `n` x `n` grid over the shape's bounds its triangles cover (row by row, top first).
pub fn grid(v: &[&Vertex], n: usize) -> Vec<bool> {
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for p in v {
        lo = [lo[0].min(p.x), lo[1].min(p.y)];
        hi = [hi[0].max(p.x), hi[1].max(p.y)];
    }
    let mut out = vec![false; n * n];
    let side = |a: &Vertex, b: &Vertex, x: f32, y: f32| (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x);
    for t in v.chunks_exact(3) {
        for (k, cell) in out.iter_mut().enumerate() {
            if *cell {
                continue;
            }
            let x = lo[0] + (hi[0] - lo[0]) * ((k % n) as f32 + 0.5) / n as f32;
            let y = lo[1] + (hi[1] - lo[1]) * ((k / n) as f32 + 0.5) / n as f32;
            let (d0, d1, d2) = (side(t[0], t[1], x, y), side(t[1], t[2], x, y), side(t[2], t[0], x, y));
            *cell = (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0) || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0);
        }
    }
    out
}
