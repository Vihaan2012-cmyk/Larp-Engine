//! The game's button icons in its vector UI, and key caps in their place while the keyboard and mouse are in use.
//!
//! The UI's fill pipeline draws shapes the CPU tessellated, several a draw (each vertex names its shape). An icon
//! is a white disc with shapes inside it: a ring, a letter, arrows for a stick. Its letter and arrows say which
//! button it is; its triangles are left out of the draw and one quad of ours draws the key's cap with the disc's
//! own transform (`shaders/caps.hlsl`), so it moves, scales and fades with the game's prompt.
//!
//! `LARP_ICONS=pad` keeps the game's icons; `LARP_ICONS=probe` logs each disc and what is inside it.

use std::collections::HashMap;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_TYPELESS;

use base::log;
use base::sync::Lock;

/// The UI fill vertex program: vertices of 16 bytes, colour at 0, factors at 4 (shape index in byte 6), position
/// at 8. A shape has four entries in its buffer from `4 * shape`: colour add, colour multiply, two position rows.
pub const FILL: &str = "vs 28d887aa04ffa15a";

/// Local coordinates of every shape span its own bounds, +-this.
const SPAN: f32 = 32765.0;

pub fn probe_on() -> bool {
    mode() == "probe"
}

/// Whether caps replace the icons now.
pub fn active() -> bool {
    mode().is_empty() && base::device::keyboard()
}

fn mode() -> &'static str {
    static ON: OnceLock<String> = OnceLock::new();
    ON.get_or_init(|| std::env::var("LARP_ICONS").unwrap_or_default())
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

/// A shape's four entries: colour add, colour multiply, position rows.
pub type Entries = [[f32; 4]; 4];

/// A cap to draw: the art's cell (byte offset, width over height), the icon's transform and the quad's half
/// height in local units.
pub struct Placed {
    pub cell: (u32, f32),
    pub entries: Entries,
    pub scale: f32,
}

/// A draw with icons: the vertex ranges still drawn (start, count), and the caps.
pub struct Plan {
    pub keep: Vec<(u32, u32)>,
    pub caps: Vec<Placed>,
}

/// What the prompts show for the pad's buttons: their keys (`input::pad`).
const CAPS: &[(Button, Glyph)] = &[
    (Button::A, Glyph::Key("ENTER")),
    (Button::B, Glyph::Key("BKSP")),
    (Button::X, Glyph::Key("SPACE")),
    (Button::Y, Glyph::Key("F")),
    (Button::LeftClick, Glyph::Key("CTRL")),
    (Button::RightClick, Glyph::Key("C")),
    (Button::LeftUpDown, Glyph::Key("W/S")),
    (Button::LeftSides, Glyph::Key("A/D")),
    (Button::LeftAll, Glyph::Key("WASD")),
    (Button::RightUpDown, Glyph::Mouse(Mouse::Wheel)),
    (Button::RightSides, Glyph::Mouse(Mouse::Move)),
    (Button::RightAll, Glyph::Mouse(Mouse::Move)),
];

#[derive(Clone, Copy)]
enum Glyph {
    /// A key cap with the key's name, as wide as the name needs.
    Key(&'static str),
    Mouse(Mouse),
}

#[derive(Clone, Copy, PartialEq)]
enum Mouse {
    /// The wheel, rolled up or down.
    Wheel,
    /// The mouse moved.
    Move,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    A,
    B,
    X,
    Y,
    LeftClick,
    RightClick,
    LeftUpDown,
    LeftSides,
    LeftAll,
    RightUpDown,
    RightSides,
    RightAll,
}

/// Which button an icon is, from its letter and the arrows around it.
fn button(letter: char, vertical: bool, sideways: bool) -> Option<Button> {
    let stick = |click, up_down, sides, all| match (vertical, sideways) {
        (false, false) => click,
        (true, false) => up_down,
        (false, true) => sides,
        (true, true) => all,
    };
    match letter {
        'A' => Some(Button::A),
        'B' => Some(Button::B),
        'X' => Some(Button::X),
        'Y' => Some(Button::Y),
        'L' => Some(stick(Button::LeftClick, Button::LeftUpDown, Button::LeftSides, Button::LeftAll)),
        'R' => Some(stick(Button::RightClick, Button::RightUpDown, Button::RightSides, Button::RightAll)),
        _ => None,
    }
}

fn hash(v: &[&Vertex]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for p in v {
        for w in [p.x.to_bits(), p.y.to_bits(), p.color] {
            hash = (hash ^ w as u64).wrapping_mul(0x100000001b3);
        }
    }
    hash
}

/// Which cells of an `n` x `n` grid over the shape's bounds its triangles cover (row by row, top first).
fn grid(v: &[&Vertex], n: usize) -> Vec<bool> {
    let mut out = vec![false; n * n];
    let side = |a: &Vertex, b: &Vertex, x: f32, y: f32| (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x);
    for t in v.chunks_exact(3) {
        for (k, cell) in out.iter_mut().enumerate() {
            if *cell {
                continue;
            }
            let x = -SPAN + 2.0 * SPAN * ((k % n) as f32 + 0.5) / n as f32;
            let y = -SPAN + 2.0 * SPAN * ((k / n) as f32 + 0.5) / n as f32;
            let (d0, d1, d2) = (side(t[0], t[1], x, y), side(t[1], t[2], x, y), side(t[2], t[0], x, y));
            *cell = (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0) || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0);
        }
    }
    out
}

/// Whether a shape is a filled disc: its coverage grid a circle's, bar the cells its edge crosses.
fn disc(v: &[&Vertex]) -> bool {
    const N: usize = 24;
    let wrong = grid(v, N)
        .iter()
        .enumerate()
        .filter(|&(k, &on)| {
            let (u, w) = (((k % N) as f32 + 0.5) / N as f32 * 2.0 - 1.0, ((k / N) as f32 + 0.5) / N as f32 * 2.0 - 1.0);
            let r = (u * u + w * w).sqrt();
            (r - 1.0).abs() > 0.12 && on != (r < 1.0)
        })
        .count();
    wrong <= 3
}

/// The letter a shape reads as, by its coverage against the capitals of a Windows font; None below 85%.
fn letter(v: &[&Vertex]) -> Option<char> {
    let g = grid(v, art::GLYPH);
    let (c, score) = art::get()?.letters.iter().map(|(c, t)| (*c, t.iter().zip(&g).filter(|(a, b)| a == b).count())).max_by_key(|&(_, s)| s)?;
    let wanted = art::GLYPH * art::GLYPH * 85 / 100;
    log::once(&format!("icon letter {:x}", hash(v)), &format!("icons: shape {:016x} reads as {c} ({score} of {} cells)", hash(v), art::GLYPH * art::GLYPH));
    (score >= wanted).then_some(c)
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Disc,
    Letter(char),
    Other,
}

/// What a shape is, decided once a shape (by its vertices).
fn kind(v: &[&Vertex], inside: bool) -> Kind {
    static KINDS: Lock<Option<HashMap<(u64, bool), Kind>>> = Lock::new(None);
    let key = (hash(v), inside);
    if let Some(k) = KINDS.lock().get_or_insert_default().get(&key) {
        return *k;
    }
    let k = if inside {
        letter(v).map_or(Kind::Other, Kind::Letter)
    } else if disc(v) {
        Kind::Disc
    } else {
        Kind::Other
    };
    KINDS.lock().get_or_insert_default().insert(key, k);
    k
}

/// Screen bounds of a shape (x0, y0, x1, y1, in clip units).
fn bounds(m: &Entries) -> [f32; 4] {
    let at = |x: f32, y: f32| (x * m[2][0] + y * m[2][1] + m[2][3], x * m[3][0] + y * m[3][1] + m[3][3]);
    let (a, b) = (at(-SPAN, -SPAN), at(SPAN, SPAN));
    [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)]
}

/// The draw's shapes: each with its vertex runs and entries.
struct Shape<'a> {
    id: u32,
    runs: Vec<(u32, u32)>,
    vertices: Vec<&'a Vertex>,
    entries: Option<Entries>,
}

fn shapes<'a>(triangles: &'a [Vertex], entries: &impl Fn(u32) -> Option<Entries>) -> Vec<Shape<'a>> {
    let mut out: Vec<Shape> = Vec::new();
    let mut start = 0usize;
    for k in 1..=triangles.len() {
        if k < triangles.len() && triangles[k].shape() == triangles[start].shape() {
            continue;
        }
        let id = triangles[start].shape();
        let run = (start as u32, (k - start) as u32);
        match out.iter_mut().find(|s| s.id == id) {
            Some(s) => {
                s.runs.push(run);
                s.vertices.extend(&triangles[start..k]);
            }
            None => out.push(Shape { id, runs: vec![run], vertices: triangles[start..k].iter().collect(), entries: entries(id) }),
        }
        start = k;
    }
    out
}

/// The shapes inside a disc's bounds (with some room for its ring).
fn inside<'s, 'a>(all: &'s [Shape<'a>], d: &Shape, b: [f32; 4]) -> Vec<(&'s Shape<'a>, [f32; 4])> {
    let pad = (b[2] - b[0]) * 0.15;
    all.iter()
        .filter(|o| o.id != d.id)
        .filter_map(|o| Some((o, bounds(o.entries.as_ref()?))))
        .filter(|(_, c)| c[0] >= b[0] - pad && c[1] >= b[1] - pad && c[2] <= b[2] + pad && c[3] <= b[3] + pad)
        .collect()
}

/// The icons of a fill draw and what is left of it; None when it has none (or no art to draw caps with).
pub fn plan(triangles: &[Vertex], entries: impl Fn(u32) -> Option<Entries>) -> Option<Plan> {
    let art = art::get()?;
    let all = shapes(triangles, &entries);
    let mut hidden: Vec<u32> = Vec::new();
    let mut caps = Vec::new();
    for d in &all {
        let Some(m) = d.entries else { continue };
        if !matches!(kind(&d.vertices, false), Kind::Disc) {
            continue;
        }
        let b = bounds(&m);
        let parts = inside(&all, d, b);
        let centre = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
        let outer = parts.iter().fold(b, |o, (_, c)| [o[0].min(c[0]), o[1].min(c[1]), o[2].max(c[2]), o[3].max(c[3])]);
        let marks: Vec<&(&Shape, [f32; 4])> = parts.iter().filter(|(_, c)| c[2] - c[0] <= (b[2] - b[0]) * 0.8).collect();
        let area = |c: &[f32; 4]| (c[2] - c[0]) * (c[3] - c[1]);
        let Some(main) = marks.iter().max_by(|a, b| area(&a.1).total_cmp(&area(&b.1))) else { continue };
        let Kind::Letter(l) = kind(&main.0.vertices, true) else { continue };
        let (mut vertical, mut sideways) = (false, false);
        for (o, c) in &marks {
            if o.id != main.0.id {
                let (x, y) = ((c[0] + c[2]) / 2.0 - centre.0, (c[1] + c[3]) / 2.0 - centre.1);
                if y.abs() > x.abs() { vertical = true } else { sideways = true }
            }
        }
        let Some(cell) = button(l, vertical, sideways).and_then(|b| art.cells.get(&(b as u32)).copied()) else { continue };
        hidden.push(d.id);
        hidden.extend(parts.iter().map(|(o, _)| o.id));
        let scale = SPAN * ((outer[2] - outer[0]) / (b[2] - b[0])).max((outer[3] - outer[1]) / (b[3] - b[1]));
        caps.push(Placed { cell, entries: m, scale });
    }
    if caps.is_empty() {
        return None;
    }
    let mut keep: Vec<(u32, u32)> = all.iter().filter(|s| !hidden.contains(&s.id)).flat_map(|s| s.runs.iter().copied()).collect();
    keep.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (s, n) in keep {
        match merged.last_mut() {
            Some(l) if l.0 + l.1 == s => l.1 += n,
            _ => merged.push((s, n)),
        }
    }
    Some(Plan { keep: merged, caps })
}

/// `LARP_ICONS=probe`: logs each disc of a draw with the shapes inside it (their place in the draw, hash,
/// colour transform, coverage and the letter they read as), to learn the button icons.
pub fn probe(triangles: &[Vertex], entries: impl Fn(u32) -> Option<Entries>) {
    let all = shapes(triangles, &entries);
    for d in &all {
        let Some(m) = d.entries else { continue };
        if !disc(&d.vertices) {
            continue;
        }
        let b = bounds(&m);
        let px = |c: [f32; 4]| format!("{:.0},{:.0}-{:.0},{:.0}", (c[0] + 1.0) * 1920.0, (1.0 - c[3]) * 1080.0, (c[2] + 1.0) * 1920.0, (1.0 - c[1]) * 1080.0);
        let mut text = format!("icons: disc {:016x} shape {} at {}, draw order {:?}", hash(&d.vertices), d.id, px(b), all.iter().map(|s| s.id).collect::<Vec<_>>());
        for (o, c) in inside(&all, d, b) {
            let art = grid(&o.vertices, 24).chunks(24).map(|r| r.iter().map(|&b| if b { '#' } else { '.' }).collect::<String>()).collect::<Vec<_>>().join("\n      ");
            let reads = art::get().and_then(|_| letter(&o.vertices));
            text += &format!("\n    part shape {} hash {:016x}: {} vertices in runs {:?}, at {}, reads as {reads:?}, transform {:?}\n      {art}", o.id, hash(&o.vertices), o.vertices.len(), o.runs, px(c), o.entries.map(|m| [m[0], m[1]]));
        }
        log::once(&format!("disc {:x} {:.0}", hash(&d.vertices), b[0] * 1000.0), &text);
    }
}

/// The caps' art: premultiplied RGBA8 cells (twice as wide as tall) with their mip chains in an upload buffer
/// the GPU reads, and the capitals the icons' letters are read against.
pub mod art {
    use super::*;
    use windows::Win32::Foundation::{COLORREF, RECT};
    use windows::Win32::Graphics::Gdi::*;
    use windows::core::PCWSTR;

    /// Texels of a cell's first level: twice this wide, this tall.
    pub const SIZE: u32 = 256;
    pub const LEVELS: u32 = 9;
    /// Cells a side of a letter's coverage grid.
    pub const GLYPH: usize = 16;
    /// The widest cap, over its height: wider would cover the prompt's words beside it.
    const WIDEST: f32 = 1.3;

    pub struct Art {
        _buffer: ID3D12Resource,
        pub view: u32,
        /// Each button's cell (by `Button as u32`): byte offset, and the glyph's width over its height.
        pub cells: HashMap<u32, (u32, f32)>,
        pub letters: Vec<(char, Vec<bool>)>,
    }

    // SAFETY: D3D12 objects are free-threaded; the rest is plain data.
    unsafe impl Send for Art {}
    // SAFETY: as above.
    unsafe impl Sync for Art {}

    pub fn get() -> Option<&'static Art> {
        static ART: OnceLock<Option<Art>> = OnceLock::new();
        ART.get_or_init(|| make().map_err(|why| log::line(&format!("icons: no art for key caps: {why} (the game's icons stay)"))).ok()).as_ref()
    }

    fn texels() -> u32 {
        (0..LEVELS).map(|l| (2 * SIZE >> l) * (SIZE >> l)).sum()
    }

    fn make() -> Result<Art, &'static str> {
        let g = base::gpu::gpu().ok_or("no device")?;
        let ink = Ink::new().ok_or("no GDI bitmap")?;
        let cell_bytes = texels() as u64 * 4;
        let bytes = cell_bytes * CAPS.len() as u64;
        let mut data = vec![0u8; bytes as usize];
        let mut cells = HashMap::new();
        for (i, (b, glyph)) in CAPS.iter().enumerate() {
            let at = i as u64 * cell_bytes;
            let aspect = cell(&ink, *glyph, &mut data[at as usize..(at + cell_bytes) as usize]);
            cells.insert(*b as u32, (at as u32, aspect));
        }
        let letters = ('A'..='Z').filter_map(|c| Some((c, ink.coverage(c)?))).collect();
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: a plain upload buffer, filled once through its mapping, and a raw view of it in our view heap.
        unsafe {
            g.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_NONE, ..memory::regions::buffer_desc(bytes) }, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut buffer).map_err(|_| "no buffer")?;
            let buffer = buffer.ok_or("no buffer")?;
            let mut p = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut p)).map_err(|_| "no mapping")?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len());
            buffer.Unmap(0, None);
            let view = crate::heap::with(|h| {
                let slot = h.views.ranges.take(1)?;
                let d = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Buffer: D3D12_BUFFER_SRV { FirstElement: 0, NumElements: (bytes / 4) as u32, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW } },
                };
                g.device.CreateShaderResourceView(&buffer, Some(&d), h.views.cpu(slot));
                Some(slot)
            })
            .flatten()
            .ok_or("no view slot")?;
            Ok(Art { _buffer: buffer, view, cells, letters })
        }
    }

    /// One glyph into its cell, with its smaller levels; its width over its height.
    fn cell(ink: &Ink, glyph: Glyph, out: &mut [u8]) -> f32 {
        let (level, aspect) = match glyph {
            Glyph::Key(name) => key(ink, name),
            Glyph::Mouse(m) => (mouse(m), if m == Mouse::Move { 1.15 } else { 1.0 }),
        };
        levels(level, out);
        aspect
    }

    /// The first level from a painter of the cell's points (centred, in units of its height): whether a point is
    /// covered and whether it is white (else black). Four by four samples a texel.
    fn paint(f: impl Fn(f32, f32) -> (bool, bool)) -> Vec<[f32; 4]> {
        let (w, h) = (2 * SIZE as usize, SIZE as usize);
        (0..w * h)
            .map(|k| {
                let (mut cover, mut white) = (0.0, 0.0);
                for s in 0..16 {
                    let x = ((k % w) as f32 + ((s % 4) as f32 + 0.5) / 4.0 - w as f32 / 2.0) / h as f32;
                    let y = ((k / w) as f32 + ((s / 4) as f32 + 0.5) / 4.0 - h as f32 / 2.0) / h as f32;
                    let (c, wh) = f(x, y);
                    if c {
                        cover += 1.0 / 16.0;
                        if wh {
                            white += 1.0 / 16.0;
                        }
                    }
                }
                [white, white, white, cover]
            })
            .collect()
    }

    /// Distance to a rounded box (centre, half sizes, corner radius); negative inside.
    fn rounded(x: f32, y: f32, centre: (f32, f32), half: (f32, f32), radius: f32) -> f32 {
        let (qx, qy) = ((x - centre.0).abs() - (half.0 - radius), (y - centre.1).abs() - (half.1 - radius));
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
    }

    const RIM: f32 = 0.07;

    /// A key cap: a white rounded box with a black rim, the key's name in black, as wide as the name needs.
    fn key(ink: &Ink, name: &str) -> (Vec<[f32; 4]>, f32) {
        let h = SIZE as f32;
        let tall = 0.36 * h;
        let text = ink.fit(name, tall, (WIDEST - 0.34) * h);
        let width = text.as_ref().map_or(0.0, |t| t.1);
        let aspect = ((width + 0.34 * h) / h).clamp(1.0, WIDEST);
        let half = (aspect / 2.0 - 0.01, 0.49);
        let mut level = paint(|x, y| {
            let d = rounded(x, y, (0.0, 0.0), half, 0.22);
            (d < 0.0, d < -RIM)
        });
        if let Some((cover, _)) = text {
            for (t, c) in level.iter_mut().zip(cover) {
                for v in t.iter_mut().take(3) {
                    *v *= 1.0 - c;
                }
            }
        }
        (level, aspect)
    }

    /// Whether a point is in the triangle.
    fn triangle(x: f32, y: f32, t: [(f32, f32); 3]) -> bool {
        let side = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0);
        let (d0, d1, d2) = (side(t[0], t[1]), side(t[1], t[2]), side(t[2], t[0]));
        (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0) || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0)
    }

    /// An arrow head pointing `dir` from `at`, white with a black rim: (covered, white).
    fn arrow(x: f32, y: f32, at: (f32, f32), dir: (f32, f32), size: f32) -> (bool, bool) {
        let corners = |s: f32| {
            let (px, py) = (-dir.1, dir.0);
            let tip = (at.0 + dir.0 * s * 0.6, at.1 + dir.1 * s * 0.6);
            let back = (at.0 - dir.0 * s * 0.4, at.1 - dir.1 * s * 0.4);
            [tip, (back.0 + px * s * 0.6, back.1 + py * s * 0.6), (back.0 - px * s * 0.6, back.1 - py * s * 0.6)]
        };
        let outer = triangle(x, y, corners(size));
        let inner = triangle(x + dir.0 * size * 0.08, y + dir.1 * size * 0.08, corners(size * 0.55));
        (outer, inner)
    }

    /// A mouse, white with a black rim and buttons: its wheel black and arrows up and down, or arrows to its sides.
    fn mouse(m: Mouse) -> Vec<[f32; 4]> {
        let body = if m == Mouse::Wheel { (-0.13, 0.0) } else { (0.0, 0.0) };
        let split = body.1 - 0.08;
        paint(|x, y| {
            let marks: &[((f32, f32), (f32, f32))] = match m {
                Mouse::Wheel => &[((0.27, -0.2), (0.0, -1.0)), ((0.27, 0.2), (0.0, 1.0))],
                Mouse::Move => &[((-0.4, 0.0), (-1.0, 0.0)), ((0.4, 0.0), (1.0, 0.0))],
            };
            for &(at, dir) in marks {
                let a = arrow(x, y, at, dir, 0.24);
                if a.0 {
                    return a;
                }
            }
            let d = rounded(x, y, body, (0.27, 0.46), 0.26);
            if d >= 0.0 {
                return (false, false);
            }
            let wheel = rounded(x, y, (body.0, split - 0.07), (0.055, 0.11), 0.055);
            if wheel < 0.0 {
                return (true, m != Mouse::Wheel && wheel < -RIM * 0.6);
            }
            let line = RIM * 0.4;
            let seam = (y - split).abs() < line || ((x - body.0).abs() < line && y < split);
            (true, d < -RIM && !seam)
        })
    }

    /// Writes the first level and the smaller ones, each half the last (premultiplied, box filtered).
    fn levels(mut level: Vec<[f32; 4]>, out: &mut [u8]) {
        let mut at = 0usize;
        for l in 0..LEVELS as usize {
            let (w, h) = (2 * SIZE as usize >> l, SIZE as usize >> l);
            for (k, t) in level.iter().enumerate() {
                for c in 0..4 {
                    out[at + 4 * k + c] = (t[c].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
            }
            at += 4 * w * h;
            if h > 1 {
                let (hw, hh) = (w / 2, h / 2);
                level = (0..hw * hh)
                    .map(|k| {
                        let (x, y) = (2 * (k % hw), 2 * (k / hw));
                        let s = |dx: usize, dy: usize| level[(y + dy) * w + x + dx];
                        std::array::from_fn(|c| (s(0, 0)[c] + s(1, 0)[c] + s(0, 1)[c] + s(1, 1)[c]) / 4.0)
                    })
                    .collect();
            }
        }
    }

    /// Text drawn by GDI, antialiased, white on black in a square bitmap.
    struct Ink {
        dc: HDC,
        bitmap: HBITMAP,
        bits: *const u8,
    }

    const PAD: usize = 512;

    /// The names' face: condensed and bold, like the game's prompts.
    const NAMES: &str = "Bahnschrift SemiBold Condensed";

    impl Ink {
        fn new() -> Option<Ink> {
            // SAFETY: a memory device context with a top-down 32-bit section of our own.
            unsafe {
                let dc = CreateCompatibleDC(None);
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: PAD as i32, biHeight: -(PAD as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
                    ..Default::default()
                };
                let mut bits = std::ptr::null_mut();
                let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
                SelectObject(dc, bitmap.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00FF_FFFF));
                Some(Ink { dc, bitmap, bits: bits as *const u8 })
            }
        }

        /// The text in `face` at `height` pixels: coverage of the bitmap, and its ink's bounds.
        fn draw(&self, text: &str, face: &str, weight: i32, height: i32) -> Option<(Vec<f32>, [usize; 4])> {
            let face: Vec<u16> = face.encode_utf16().chain([0]).collect();
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            // SAFETY: our device context and section; the font is ours and deleted after the drawing.
            unsafe {
                std::ptr::write_bytes(self.bits as *mut u8, 0, PAD * PAD * 4);
                let font = CreateFontW(-height, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, PCWSTR(face.as_ptr()));
                let old = SelectObject(self.dc, font.into());
                let mut r = RECT { left: 0, top: 0, right: PAD as i32, bottom: PAD as i32 };
                DrawTextW(self.dc, &mut wide, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                let _ = GdiFlush();
                SelectObject(self.dc, old);
                let _ = DeleteObject(font.into());
                let px = std::slice::from_raw_parts(self.bits, PAD * PAD * 4);
                let cover: Vec<f32> = (0..PAD * PAD).map(|k| px[4 * k + 1] as f32 / 255.0).collect();
                let (mut lo, mut hi) = ([PAD, PAD], [0, 0]);
                for (k, &c) in cover.iter().enumerate() {
                    if c > 0.0 {
                        let (x, y) = (k % PAD, k / PAD);
                        lo = [lo[0].min(x), lo[1].min(y)];
                        hi = [hi[0].max(x + 1), hi[1].max(y + 1)];
                    }
                }
                (hi[0] > lo[0]).then_some((cover, [lo[0], lo[1], hi[0], hi[1]]))
            }
        }

        /// A key's name with its capitals `tall` texels high (narrower if it would pass `widest`), centred in a cell:
        /// its coverage there and its ink's width.
        fn fit(&self, name: &str, tall: f32, widest: f32) -> Option<(Vec<f32>, f32)> {
            let first = 200;
            let (_, b) = self.draw(name, NAMES, 600, first)?;
            let (w, h) = ((b[2] - b[0]) as f32, (b[3] - b[1]) as f32);
            let scale = (tall / h).min(widest / w);
            let (cover, b) = self.draw(name, NAMES, 600, (first as f32 * scale).round() as i32)?;
            let (cw, ch) = (2 * SIZE as usize, SIZE as usize);
            let (cx, cy) = ((b[0] + b[2]) as i64, (b[1] + b[3]) as i64);
            let cell = (0..cw * ch)
                .map(|k| {
                    let (x, y) = (((k % cw) as i64 * 2 - cw as i64 + cx) / 2, ((k / cw) as i64 * 2 - ch as i64 + cy) / 2);
                    if (0..PAD as i64).contains(&x) && (0..PAD as i64).contains(&y) { cover[y as usize * PAD + x as usize] } else { 0.0 }
                })
                .collect();
            Some((cell, (b[2] - b[0]) as f32))
        }

        /// A capital's coverage grid over its ink's bounds.
        fn coverage(&self, c: char) -> Option<Vec<bool>> {
            let (cover, b) = self.draw(&c.to_string(), "Segoe UI", 700, 200)?;
            Some(
                (0..GLYPH * GLYPH)
                    .map(|k| {
                        let x = b[0] + ((b[2] - b[0]) as f32 * ((k % GLYPH) as f32 + 0.5) / GLYPH as f32) as usize;
                        let y = b[1] + ((b[3] - b[1]) as f32 * ((k / GLYPH) as f32 + 0.5) / GLYPH as f32) as usize;
                        cover[y * PAD + x] >= 0.5
                    })
                    .collect(),
            )
        }
    }

    impl Drop for Ink {
        fn drop(&mut self) {
            // SAFETY: our own objects.
            unsafe {
                let _ = DeleteObject(self.bitmap.into());
                let _ = DeleteDC(self.dc);
            }
        }
    }

    /// `cargo test -p graphics caps_sheet -- --ignored`: every cell's first level (premultiplied RGBA8, 512 by
    /// 256) one after another, to `caps.rgba` in the system's temporary folder.
    #[test]
    #[ignore]
    fn caps_sheet() {
        let ink = Ink::new().unwrap();
        let cell_bytes = texels() as usize * 4;
        let mut all = Vec::new();
        for (_, glyph) in CAPS {
            let mut out = vec![0u8; cell_bytes];
            cell(&ink, *glyph, &mut out);
            all.extend_from_slice(&out[..(2 * SIZE * SIZE * 4) as usize]);
        }
        std::fs::write(std::env::temp_dir().join("caps.rgba"), all).unwrap();
    }
}

/// The words `shaders/caps.hlsl` takes (`Cap`).
#[repr(C)]
pub struct Words {
    pub rows: [[f32; 4]; 2],
    pub add: [f32; 4],
    pub mul: [f32; 4],
    pub art: u32,
    pub cell: u32,
    pub size: u32,
    pub levels: u32,
    pub scale: f32,
    pub aspect: f32,
}

impl Words {
    pub fn of(c: &Placed, art: &art::Art) -> Words {
        Words { rows: [c.entries[2], c.entries[3]], add: c.entries[0], mul: c.entries[1], art: art.view, cell: c.cell.0, size: art::SIZE, levels: art::LEVELS, scale: c.scale, aspect: c.cell.1 }
    }
}

/// The caps' pipeline for a fill pipeline: its state (targets, blending, depth and stencil) with our programs.
pub fn pipeline(driver: &pipelines::driver::Driver, desc: &pipelines::desc::Desc) -> Option<ID3D12PipelineState> {
    let _ = std::thread::Builder::new().name("key caps".into()).spawn(|| art::get().map(|_| ()));
    let sealed = |b: &[u8]| {
        let mut code = b.to_vec();
        shader_compiler::dxil::digest::seal(&mut code);
        std::sync::Arc::new(code)
    };
    let ours = pipelines::desc::Desc {
        vs: Some(sealed(include_bytes!("../shaders/caps_vs.dxil"))),
        ps: Some(sealed(include_bytes!("../shaders/caps_ps.dxil"))),
        ms: None,
        gs: None,
        state: desc.state.clone(),
        inputs: Vec::new(),
        bias: None,
        rect: false,
    };
    driver.build(&ours, None).map_err(|e| log::line(&format!("icons: the caps' pipeline was refused ({e})"))).ok()
}
