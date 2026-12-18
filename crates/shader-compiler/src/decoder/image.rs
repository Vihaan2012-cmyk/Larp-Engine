use super::operand::{Operand, Operands, Value};
use super::spec::Field;
use super::spec::layout::enc_mimg as mimg;

/// Coordinates and gradient components per `DIM` value.
const DIMENSIONS: [(u32, u32); 8] = [(1, 2), (2, 4), (3, 6), (3, 4), (2, 2), (3, 4), (3, 4), (4, 4)];

pub fn shape(operands: &mut Operands, name: &str, words: &[u32]) {
    let data = data_dwords(name, words);
    let addresses = address_dwords(name, words);
    let nsa = mimg::NSA.get(words) > 0;

    let mut vaddr = None;
    for (i, op) in operands.as_mut_slice().iter_mut().enumerate() {
        if op.field == Some(mimg::VDATA) {
            op.dwords = data.unwrap_or(op.dwords);
        } else if op.field == Some(mimg::VADDR) {
            op.dwords = if nsa { 1 } else { addresses };
            vaddr = Some((i, *op));
        }
    }

    if let (true, Some((at, first))) = (nsa, vaddr) {
        for extra in 1..addresses as u32 {
            let field = Field::one(64 + 8 * (extra - 1), 8);
            let value = Value::Vector(field.get(words) as u8);
            operands.insert(at + extra as usize, Operand { value, field: Some(field), ..first });
        }
    }
}

fn data_dwords(name: &str, words: &[u32]) -> Option<u8> {
    if name.contains("atomic") || name.contains("bvh") {
        return None;
    }
    let mut n = if name.starts_with("image_gather4") { 4 } else { mimg::DMASK.get(words).count_ones().max(1) };
    if mimg::D16.get(words) == 1 {
        n = n.div_ceil(2);
    }
    n += (mimg::TFE.get(words) | mimg::LWE.get(words)) as u32;
    Some(n as u8)
}

fn address_dwords(name: &str, words: &[u32]) -> u8 {
    let a16 = mimg::A16.get(words) == 1;
    if name.starts_with("image_bvh64_intersect_ray") {
        return if a16 { 9 } else { 12 };
    }
    if name.starts_with("image_bvh_intersect_ray") {
        return if a16 { 8 } else { 11 };
    }

    let (coords, gradients) = DIMENSIONS[mimg::DIM.get(words) as usize];
    let mut parts = name.split('_').skip(1);
    let op = parts.next().unwrap_or("");
    let tokens: Vec<&str> = parts.collect();
    let has = |t: &str| tokens.contains(&t);
    let pack = |n: u32| if a16 { n.div_ceil(2) } else { n };

    let total = match op {
        "get" if has("resinfo") => 1,
        "get" => pack(coords),
        "sample" | "gather4" => {
            let extras = has("o") as u32 + has("b") as u32 + has("c") as u32;
            let gradients = match (has("d") || has("cd"), has("g16") || a16) {
                (false, _) => 0,
                (true, false) => gradients,
                (true, true) => 2 * (gradients / 2).div_ceil(2),
            };
            extras + gradients + pack(coords + (has("l") || has("cl")) as u32)
        }
        _ => pack(coords + has("mip") as u32),
    };
    total as u8
}
