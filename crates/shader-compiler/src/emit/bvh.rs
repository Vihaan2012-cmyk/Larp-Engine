//! `image_bvh*_intersect_ray` in software: one box node (four children, nearest first when the descriptor
//! asks) or one triangle (watertight test) of the console's ray tracing structure.

use crate::dxil::function::{BinOp, CastOp, Pred};
use crate::dxil::module::Value as V;
use crate::dxil::ops;

use super::context::Emitter;
use super::memory::load_dwords;
use super::Error;

struct Ray {
    tmax: V,
    origin: [V; 3],
    dir: [V; 3],
    idir: [V; 3],
}

/// (resource words, node lo, node hi or None, tmax, origin, direction, inverse direction): the four result dwords.
pub fn intersect(e: &mut Emitter, d: &[V], node: (V, Option<V>), rest: &[V], half: bool) -> Result<Vec<V>, Error> {
    let f = |e: &mut Emitter, x: V| e.to_float(x);
    let tmax = f(e, rest[0]);
    let origin = [f(e, rest[1]), f(e, rest[2]), f(e, rest[3])];
    let (dir, idir) = if half {
        let h = |e: &mut Emitter, w: V, k: u32| {
            let x = e.lshr_c(w, 16 * k);
            let x = e.and_c(x, 0xFFFF);
            e.op(ops::LEGACY_F16_TO_F32, None, e.t.f32, &[e.t.i32], &[x])
        };
        ([h(e, rest[4], 0), h(e, rest[4], 1), h(e, rest[5], 0)], [h(e, rest[5], 1), h(e, rest[6], 0), h(e, rest[6], 1)])
    } else {
        ([f(e, rest[4]), f(e, rest[5]), f(e, rest[6])], [f(e, rest[7]), f(e, rest[8]), f(e, rest[9])])
    };
    let ray = Ray { tmax, origin, dir, idir };

    let base_lo = e.shl_c(d[0], 8);
    let top = e.lshr_c(d[0], 24);
    let hi8 = e.and_c(d[1], 0xFF);
    let hi8 = e.shl_c(hi8, 8);
    let base_hi = e.or(hi8, top);
    let (node_lo, node_hi) = node;
    let off_lo = e.and_c(node_lo, !7);
    let off_lo = e.shl_c(off_lo, 3);
    let carry_bits = e.lshr_c(node_lo, 29);
    let off_hi = match node_hi {
        Some(h) => {
            let h = e.shl_c(h, 3);
            e.or(h, carry_bits)
        }
        None => carry_bits,
    };
    let lo = e.add(base_lo, off_lo);
    let c = e.icmp(Pred::Ult, lo, base_lo);
    let c = e.cast(CastOp::ZExt, c, e.t.i32);
    let hi = e.add(base_hi, off_hi);
    let hi = e.add(hi, c);
    let address = (lo, hi);
    let ty = e.and_c(node_lo, 7);
    let four = e.u32(4);
    let is_box = e.icmp(Pred::Uge, ty, four);
    let sorted = e.lshr_c(d[1], 31);
    let ij = {
        let x = e.lshr_c(d[3], 24);
        let x = e.and_c(x, 1);
        let zero = e.u32(0);
        e.icmp(Pred::Ne, x, zero)
    };
    e.branch(
        is_box,
        |e| {
            let is_half = e.icmp(Pred::Eq, ty, four);
            let zero = e.u32(0);
            let sorted = e.icmp(Pred::Ne, sorted, zero);
            Ok(boxes(e, address, is_half, &ray, sorted))
        },
        |e| Ok(triangle(e, address, ty, &ray, ij)),
    )
}

fn load(e: &mut Emitter, (lo, hi): (V, V), offset: u32, n: u32) -> Vec<V> {
    let at = e.add_c(lo, offset);
    load_dwords(e, at, hi, n, false)
}

fn half_of(e: &mut Emitter, w: V, k: u32) -> V {
    let x = e.lshr_c(w, 16 * k);
    let x = e.and_c(x, 0xFFFF);
    e.op(ops::LEGACY_F16_TO_F32, None, e.t.f32, &[e.t.i32], &[x])
}

fn fmin(e: &mut Emitter, a: V, b: V) -> V {
    e.binary_op(ops::FMIN, e.t.f32, a, b)
}

fn fmax(e: &mut Emitter, a: V, b: V) -> V {
    e.binary_op(ops::FMAX, e.t.f32, a, b)
}

fn boxes(e: &mut Emitter, address: (V, V), half: V, ray: &Ray, sorted: V) -> Vec<V> {
    let big = e.f32c(f32::MAX);
    let small = e.f32c(-f32::MAX);
    let idir: Vec<V> = ray.idir.iter().map(|&x| {
        let x = fmin(e, x, big);
        fmax(e, x, small)
    }).collect();
    let children = load(e, address, 0, 4);
    let mut q = Vec::with_capacity(24);
    for k in 0..6 {
        q.extend(load(e, address, 16 + 16 * k, 4));
    }
    let inf = e.f32c(f32::INFINITY);
    let none = e.u32(u32::MAX);
    let mut dist = Vec::new();
    let mut hits = Vec::new();
    for i in 0..4 {
        let full: Vec<V> = (0..6).map(|k| e.to_float(q[6 * i + k])).collect();
        let h: Vec<V> = (0..3).map(|k| q[3 * i + k]).collect();
        let lh = [half_of(e, h[0], 0), half_of(e, h[0], 1), half_of(e, h[1], 0)];
        let hh = [half_of(e, h[1], 1), half_of(e, h[2], 0), half_of(e, h[2], 1)];
        let mut tn = None;
        let mut tx = None;
        for axis in 0..3 {
            let lo = e.select(half, lh[axis], full[axis]);
            let hi = e.select(half, hh[axis], full[3 + axis]);
            let a = e.bin(BinOp::Sub, lo, ray.origin[axis]);
            let a = e.bin(BinOp::Mul, a, idir[axis]);
            let b = e.bin(BinOp::Sub, hi, ray.origin[axis]);
            let b = e.bin(BinOp::Mul, b, idir[axis]);
            let mn = fmin(e, a, b);
            let mx = fmax(e, a, b);
            tn = Some(match tn { None => mn, Some(t) => fmax(e, t, mn) });
            tx = Some(match tx { None => mx, Some(t) => fmin(e, t, mx) });
        }
        let (tn, tx) = (tn.unwrap(), tx.unwrap());
        let lo_x = e.select(half, lh[0], full[0]);
        let zero = e.f32c(0.0);
        let start = fmax(e, zero, tn);
        let entered = e.b.compare(Pred::FOge, tx, start);
        let before = e.b.compare(Pred::FOlt, tn, ray.tmax);
        let real = e.b.compare(Pred::FOrd, lo_x, lo_x);
        let hit = e.and(entered, before);
        let hit = e.and(hit, real);
        hits.push(e.select(hit, children[i], none));
        dist.push(e.select(hit, tn, inf));
    }
    let mut d = dist.clone();
    let mut c = hits.clone();
    for (i, j) in [(0, 1), (2, 3), (0, 2), (1, 3), (1, 2)] {
        let swap = e.b.compare(Pred::FOlt, d[j], d[i]);
        let (di, dj) = (e.select(swap, d[j], d[i]), e.select(swap, d[i], d[j]));
        let (ci, cj) = (e.select(swap, c[j], c[i]), e.select(swap, c[i], c[j]));
        d[i] = di;
        d[j] = dj;
        c[i] = ci;
        c[j] = cj;
    }
    (0..4).map(|k| e.select(sorted, c[k], hits[k])).collect()
}

fn pick3(e: &mut Emitter, v: [V; 3], k: V) -> V {
    let (one, zero) = (e.u32(1), e.u32(0));
    let is0 = e.icmp(Pred::Eq, k, zero);
    let is1 = e.icmp(Pred::Eq, k, one);
    let r = e.select(is1, v[1], v[2]);
    e.select(is0, v[0], r)
}

fn triangle(e: &mut Emitter, address: (V, V), ty: V, ray: &Ray, ij: V) -> Vec<V> {
    let words = {
        let mut w = Vec::new();
        for k in 0..4 {
            w.extend(load(e, address, 16 * k, 4));
        }
        w
    };
    let vertex = |e: &mut Emitter, k: usize| [e.to_float(words[3 * k]), e.to_float(words[3 * k + 1]), e.to_float(words[3 * k + 2])];
    let verts: Vec<[V; 3]> = (0..5).map(|k| vertex(e, k)).collect();
    let pick_vertex = |e: &mut Emitter, choices: [usize; 4]| -> [V; 3] {
        let mut out = verts[choices[3]];
        for t in (0..3).rev() {
            let c = e.u32(t as u32);
            let is = e.icmp(Pred::Eq, ty, c);
            for axis in 0..3 {
                out[axis] = e.select(is, verts[choices[t]][axis], out[axis]);
            }
        }
        out
    };
    let v0 = pick_vertex(e, [0, 1, 2, 2]);
    let v1 = pick_vertex(e, [1, 3, 3, 4]);
    let v2 = pick_vertex(e, [2, 2, 4, 0]);
    let f32 = e.t.f32;
    let ad = ray.dir.map(|x| e.unary(ops::FABS, f32, x));
    let (k0, k1, k2) = (e.u32(0), e.u32(1), e.u32(2));
    let xy = e.b.compare(Pred::FOge, ad[0], ad[1]);
    let xz = e.b.compare(Pred::FOge, ad[0], ad[2]);
    let yz = e.b.compare(Pred::FOge, ad[1], ad[2]);
    let first = e.select(xz, k0, k2);
    let second = e.select(yz, k1, k2);
    let kz = e.select(xy, first, second);
    let kx0 = {
        let n = e.add_c(kz, 1);
        let three = e.u32(3);
        let wrap = e.icmp(Pred::Eq, n, three);
        e.select(wrap, k0, n)
    };
    let ky0 = {
        let n = e.add_c(kx0, 1);
        let three = e.u32(3);
        let wrap = e.icmp(Pred::Eq, n, three);
        e.select(wrap, k0, n)
    };
    let dz = pick3(e, ray.dir, kz);
    let zero = e.f32c(0.0);
    let flip = e.b.compare(Pred::FOlt, dz, zero);
    let kx = e.select(flip, ky0, kx0);
    let ky = e.select(flip, kx0, ky0);
    let one = e.f32c(1.0);
    let sz = e.bin(BinOp::SDiv, one, dz);
    let dx = pick3(e, ray.dir, kx);
    let dy = pick3(e, ray.dir, ky);
    let sx = e.bin(BinOp::Mul, dx, sz);
    let sy = e.bin(BinOp::Mul, dy, sz);
    let rel = |e: &mut Emitter, v: [V; 3]| [0, 1, 2].map(|k| e.bin(BinOp::Sub, v[k], ray.origin[k]));
    let (a, b, c) = (rel(e, v0), rel(e, v1), rel(e, v2));
    let project = |e: &mut Emitter, p: [V; 3]| {
        let z = pick3(e, p, kz);
        let px = pick3(e, p, kx);
        let py = pick3(e, p, ky);
        let tx = e.bin(BinOp::Mul, sx, z);
        let ty = e.bin(BinOp::Mul, sy, z);
        (e.bin(BinOp::Sub, px, tx), e.bin(BinOp::Sub, py, ty), z)
    };
    let (ax, ay, az) = project(e, a);
    let (bx, by, bz) = project(e, b);
    let (cx, cy, cz) = project(e, c);
    let cross = |e: &mut Emitter, p: V, q: V, r: V, s: V| {
        let m = e.bin(BinOp::Mul, p, q);
        let n = e.bin(BinOp::Mul, r, s);
        e.bin(BinOp::Sub, m, n)
    };
    let u = cross(e, cx, by, cy, bx);
    let v = cross(e, ax, cy, ay, cx);
    let w = cross(e, bx, ay, by, ax);
    let any = |e: &mut Emitter, pred: Pred| {
        let p = e.b.compare(pred, u, zero);
        let q = e.b.compare(pred, v, zero);
        let r = e.b.compare(pred, w, zero);
        let pq = e.or(p, q);
        e.or(pq, r)
    };
    let back = any(e, Pred::FOlt);
    let front = any(e, Pred::FOgt);
    let det = e.bin(BinOp::Add, u, v);
    let det = e.bin(BinOp::Add, det, w);
    let t = {
        let a = e.bin(BinOp::Mul, sz, az);
        let b = e.bin(BinOp::Mul, sz, bz);
        let c = e.bin(BinOp::Mul, sz, cz);
        let a = e.bin(BinOp::Mul, u, a);
        let b = e.bin(BinOp::Mul, v, b);
        let c = e.bin(BinOp::Mul, w, c);
        let ab = e.bin(BinOp::Add, a, b);
        e.bin(BinOp::Add, ab, c)
    };
    let mixed = e.and(back, front);
    let pos = e.b.compare(Pred::FOgt, det, zero);
    let neg = e.b.compare(Pred::FOlt, det, zero);
    let t_neg = e.b.compare(Pred::FOlt, t, zero);
    let t_pos = e.b.compare(Pred::FOgt, t, zero);
    let behind_pos = e.and(pos, t_neg);
    let behind_neg = e.and(neg, t_pos);
    let behind = e.or(behind_pos, behind_neg);
    let miss = e.or(mixed, behind);
    let inf = e.f32c(f32::INFINITY);
    let rx = e.select(miss, inf, t);
    let ry = e.select(miss, one, det);
    let rz = e.select(miss, zero, v);
    let rw = e.select(miss, zero, w);
    let id = words[12];
    let bary = [rx, ry, rz, rw].map(|x| e.to_bits(x));
    let hit = {
        let is_inf = e.b.compare(Pred::FOeq, rx, inf);
        let (z, o) = (e.u32(0), e.u32(1));
        e.select(is_inf, z, o)
    };
    let idhit = [bary[0], bary[1], id, hit];
    (0..4).map(|k| e.select(ij, bary[k], idhit[k])).collect()
}
