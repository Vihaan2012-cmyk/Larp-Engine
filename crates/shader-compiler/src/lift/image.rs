use super::context::Lifter;
use crate::decoder::spec::{Family, layout::enc_mimg as m};
use crate::decoder::{Inst, Operand};
use crate::ir::{Image, ImageAction, ImageFlags, Op, Type, Value};

/// Image samples, gathers, loads, stores, atomics and queries.
pub fn lift(cx: &mut Lifter, inst: &Inst) -> bool {
    if inst.family != Family::Mimg {
        return false;
    }
    let Some(rest) = inst.name().strip_prefix("image_") else { return false };
    let mut tokens = rest.split('_');
    let action = match tokens.next() {
        Some("sample") => ImageAction::Sample,
        Some("gather4") => ImageAction::Gather,
        Some("load") => ImageAction::Load,
        Some("store") => ImageAction::Store,
        Some("atomic") => match super::memory::atomic(&tokens.next().map(str::to_string).unwrap_or_default()) {
            Some(op) => ImageAction::Atomic { op, returns: inst.field(m::GLC) == 1 },
            None => return false,
        },
        Some("get") => match tokens.next() {
            Some("lod") => ImageAction::Lod,
            Some("resinfo") => ImageAction::Size,
            _ => return false,
        },
        Some("bvh" | "bvh64") if rest.ends_with("_intersect_ray") => ImageAction::Intersect,
        _ => return false,
    };
    let mut flags = if rest.starts_with("bvh64") { ImageFlags::WIDE_NODES } else { 0 };
    for token in tokens.filter(|t| !matches!(*t, "intersect" | "ray")) {
        flags |= match token {
            "o" => ImageFlags::OFFSET,
            "b" => ImageFlags::BIAS,
            "c" => ImageFlags::COMPARE,
            "d" => ImageFlags::DERIVATIVES,
            "cd" => ImageFlags::DERIVATIVES | ImageFlags::COARSE,
            "l" => ImageFlags::LOD,
            "lz" => ImageFlags::LOD_ZERO,
            "cl" => ImageFlags::CLAMP,
            "mip" => ImageFlags::MIP,
            "g16" => ImageFlags::HALF_GRADIENTS,
            _ => return false,
        };
    }
    let dim = inst.field(m::DIM) as u8;
    for (field, flag) in [(m::A16, ImageFlags::HALF_ADDRESS), (m::D16, ImageFlags::HALF_DATA), (m::UNORM, ImageFlags::UNNORMALIZED)] {
        if inst.field(field) == 1 {
            flags |= flag;
        }
    }
    if inst.field(m::TFE) | inst.field(m::LWE) != 0 {
        flags |= ImageFlags::RESIDENCY;
    }
    if matches!(dim, 4 | 5 | 7) {
        flags |= ImageFlags::ARRAY;
    }

    let program = cx.program;
    let ops = program.operands(inst);
    let by_field = |f| ops.iter().find(|o: &&Operand| o.field == Some(f));
    let samples = matches!(action, ImageAction::Sample | ImageAction::Gather | ImageAction::Lod);
    let mut args: Vec<Value> = Vec::new();
    let mut sources: Vec<&Operand> = vec![];
    sources.extend(by_field(m::SRSRC));
    if samples {
        sources.extend(by_field(m::SSAMP));
    }
    sources.extend(ops.iter().filter(|o| !o.output && o.field.is_some_and(|f| f == m::VADDR || f.offset() >= 64)));
    match action {
        ImageAction::Store => sources.extend(ops.iter().find(|o| !o.output && o.field == Some(m::VDATA))),
        ImageAction::Atomic { .. } => sources.extend(ops.iter().find(|o| o.output && o.field == Some(m::VDATA))),
        _ => {}
    }
    for op in sources {
        for k in 0..op.dwords as usize {
            let Some(v) = cx.read(op, k) else { return false };
            args.push(v);
        }
    }
    let active = cx.exec();
    args.push(active);

    let returned = match action {
        ImageAction::Store | ImageAction::Atomic { returns: false, .. } => 0,
        _ => ops.iter().find(|o| o.output && o.field == Some(m::VDATA)).map_or(0, |o| o.dwords as usize),
    };
    let image = Image { action, dim, dmask: inst.field(m::DMASK) as u8, flags: ImageFlags(flags) };
    let ty = if returned == 0 { Type::Void } else { Type::Tuple(returned as u8) };
    let node = cx.add(Op::Image(image), ty, &args);
    if let Some(dst) = ops.iter().find(|o| o.output && o.field == Some(m::VDATA)) {
        for k in 0..returned {
            let v = cx.add(Op::Extract(k as u8), Type::Bits, &[node]);
            cx.write_active(dst, k, v);
        }
    }
    true
}
