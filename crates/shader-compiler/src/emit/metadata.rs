use crate::dxil::container::{self, Part, Stage, SHADER_MODEL};
use crate::dxil::module::{Md, Module, Value};
use crate::dxil::psv::{Binding, Psv};
use crate::dxil::signature::{self, Element};
use crate::dxil::write;

use super::abi::ROOT_DWORDS;
use super::pixel::Io;
use super::{Error, Features, Target};

pub fn container(m: &mut Module, main: u32, target: &Target, mut features: Features, io: Option<&Io>, lds: u32, lanes: u32) -> Result<Vec<u8>, Error> {
    let group = target.mesh.map(|m| if lanes > 1 { [m.threads.iter().product::<u32>() / lanes, 1, 1] } else { m.threads });
    if let Some(io) = io {
        features.barycentrics |= io.uses_barycentrics();
        features.stencil_ref |= io.uses_stencil();
    }
    let (flags, sfi) = features.flags();
    let (major, minor) = SHADER_MODEL;
    let (inputs, outputs, primitives): (&[Element], &[Element], &[Element]) = match io {
        Some(io) => (&io.inputs, &io.outputs, &io.primitives),
        None => (&[], &[], &[]),
    };
    let dependencies = all_to_all(inputs, outputs);

    let version = pair(m, 1, minor);
    m.name("dx.version", vec![version]);
    let valver = pair(m, 1, 8);
    m.name("dx.valver", vec![valver]);
    let model = {
        let s = m.md_string(target.stage.prefix());
        let (a, b) = (m.md_i32(major), m.md_i32(minor));
        m.md_node(vec![Some(s), Some(a), Some(b)])
    };
    m.name("dx.shaderModel", vec![model]);

    let resources = root_resource(m);
    m.name("dx.resources", vec![resources]);
    if target.stage == Stage::Mesh {
        let (a, b, c) = (m.md_i32(0), m.md_i32(components(outputs) as u32), m.md_i32(components(primitives) as u32));
        let _ = (a, b, c);
        let i32 = m.types.i32();
        let array = m.types.array(3, i32);
        let elements = [m.i32(0), m.i32(components(outputs) as u32), m.i32(components(primitives) as u32)];
        let value = m.aggregate(array, &elements);
        let md = m.md_value(value);
        let state = m.md_node(vec![Some(md)]);
        m.name("dx.viewIdState", vec![state]);
    } else if target.stage != Stage::Compute {
        let state = view_id_state(m, inputs, outputs, &dependencies, target.stage == Stage::Geometry);
        m.name("dx.viewIdState", vec![state]);
    }

    let mut props = Vec::new();
    if flags != 0 {
        let (tag, value) = (m.md_i32(0), m.md_i64(flags));
        props.extend([Some(tag), Some(value)]);
    }
    let threads = target.compute.map(|c| c.threads).unwrap_or([0, 0, 0]);
    if target.stage == Stage::Compute {
        let tag = m.md_i32(4);
        let t = threads.map(|x| Some(m.md_i32(x)));
        let node = m.md_node(t.to_vec());
        props.extend([Some(tag), Some(node)]);
    }
    if let Some(g) = target.geometry {
        let tag = m.md_i32(1);
        let values = [g.input, g.max_vertices.max(1), 1, g.output, 1].map(|x| Some(m.md_i32(x)));
        let state = m.md_node(values.to_vec());
        props.extend([Some(tag), Some(state)]);
    }
    if let Some(mesh) = target.mesh {
        let tag = m.md_i32(9);
        let t = group.unwrap_or(mesh.threads).map(|x| Some(m.md_i32(x)));
        let threads = m.md_node(t.to_vec());
        let (nv, np, topo, payload) = (m.md_i32(mesh.max_vertices.max(1)), m.md_i32(mesh.max_primitives.max(1)), m.md_i32(topology(mesh.topology) as u32), m.md_i32(0));
        let state = m.md_node(vec![Some(threads), Some(nv), Some(np), Some(topo), Some(payload)]);
        props.extend([Some(tag), Some(state)]);
    }
    let props = if props.is_empty() { None } else { Some(m.md_node(props)) };
    let signatures = if target.stage == Stage::Compute {
        None
    } else {
        let i = signature::metadata(m, inputs);
        let o = signature::metadata(m, outputs);
        let p = signature::metadata(m, primitives);
        Some(m.md_node(vec![i, o, p]))
    };
    let entry = {
        let f = m.md_value(Value::Global(main));
        let name = m.md_string("main");
        m.md_node(vec![Some(f), Some(name), signatures, Some(resources), props])
    };
    m.name("dx.entryPoints", vec![entry]);

    let bitcode = write::bitcode(m);
    let mut psv = Psv::new(target.stage, "main");
    psv.threads = if target.stage == Stage::Compute { threads } else { [0; 3] };
    psv.resources.push(Binding { ty: Binding::CBV, space: 0, lower: 0, upper: 0, kind: 13 });
    if let Some(io) = io {
        psv.info[0] = match target.stage {
            Stage::Pixel => io.depth_output() as u8,
            _ => io.outputs.iter().any(|e| e.kind == crate::dxil::signature::kind::POSITION) as u8,
        };
        psv.inputs = io.inputs.clone();
        psv.outputs = io.outputs.clone();
        psv.dependencies = dependencies;
        psv.primitives = io.primitives.clone();
    }
    if let Some(g) = target.geometry {
        let position = outputs.iter().any(|e| e.kind == crate::dxil::signature::kind::POSITION) as u32;
        for (k, x) in [g.input, g.output, 1, position].into_iter().enumerate() {
            psv.info[4 * k..4 * k + 4].copy_from_slice(&x.to_le_bytes());
        }
        psv.extra = g.max_vertices.max(1) as u16;
    }
    if let Some(mesh) = target.mesh {
        psv.threads = group.unwrap_or(mesh.threads);
        psv.info[0..4].copy_from_slice(&lds.to_le_bytes());
        let counts = mesh.max_vertices.max(1) | mesh.max_primitives.max(1) << 16;
        psv.info[12..16].copy_from_slice(&counts.to_le_bytes());
        psv.extra = (signature::vectors(primitives) as u16) | (topology(mesh.topology) as u16) << 8;
    }
    let mut parts = vec![container::features(sfi), signature::part(inputs, false), signature::part(outputs, true)];
    if target.stage == Stage::Mesh {
        let mut p = signature::part(primitives, true);
        p.fourcc = *b"PSG1";
        parts.push(p);
    }
    parts.push(psv.part());
    parts.push(Part { fourcc: *b"DXIL", data: container::program(target.stage, &bitcode) });
    Ok(container::assemble(&parts))
}

fn components(elements: &[Element]) -> usize {
    elements.iter().filter_map(|e| e.row.map(|r| r as usize * 4 + e.col as usize + e.cols as usize)).max().unwrap_or(0)
}

/// Every output component taken to depend on every input component.
fn all_to_all(inputs: &[Element], outputs: &[Element]) -> Vec<Vec<bool>> {
    let (i, o) = (signature::vectors(inputs) as usize * 4, signature::vectors(outputs) as usize * 4);
    let covers = |e: &Element, k: usize| e.row.is_some_and(|r| r as usize == k / 4 && (k % 4) >= e.col as usize && (k % 4) < (e.col + e.cols) as usize);
    let used_out: Vec<bool> = (0..o).map(|k| outputs.iter().any(|e| covers(e, k))).collect();
    let used_in: Vec<bool> = (0..i).map(|k| inputs.iter().any(|e| covers(e, k))).collect();
    (0..i).map(|k| if used_in[k] { used_out.clone() } else { vec![false; o] }).collect()
}

fn view_id_state(m: &mut Module, inputs: &[Element], outputs: &[Element], deps: &[Vec<bool>], streams: bool) -> Md {
    let (ni, no) = (components(inputs), components(outputs));
    let words = no.div_ceil(32);
    let mut data = vec![ni as u32, no as u32];
    for k in 0..ni {
        let mut row = vec![0u32; words];
        if let Some(d) = deps.get(k) {
            for (o, &on) in d.iter().enumerate().take(no) {
                if on {
                    row[o / 32] |= 1 << (o % 32);
                }
            }
        }
        data.extend(row);
    }
    if streams {
        data.extend([0, 0, 0]);
    }
    let i32 = m.types.i32();
    let array = m.types.array(data.len() as u64, i32);
    let elements: Vec<Value> = data.iter().map(|&x| m.i32(x)).collect();
    let value = m.aggregate(array, &elements);
    let md = m.md_value(value);
    m.md_node(vec![Some(md)])
}

fn pair(m: &mut Module, a: u32, b: u32) -> Md {
    let (x, y) = (m.md_i32(a), m.md_i32(b));
    m.md_node(vec![Some(x), Some(y)])
}

/// The root constants: one constant buffer at b0, space 0.
fn root_resource(m: &mut Module) -> Md {
    let i32 = m.types.i32();
    let array = m.types.array(ROOT_DWORDS as u64, i32);
    // Diagnostics: `LARP_SALT` makes every program new to the driver's own cache, to time cold builds.
    let st = m.types.named(&format!("larp.root{}", std::env::var("LARP_SALT").unwrap_or_default()), vec![array]);
    let ptr = m.types.pointer(st, 0);
    let undef = m.undef(ptr);
    let id = m.md_i32(0);
    let symbol = m.md_value(undef);
    let name = m.md_string("");
    let (space, lower, range, size) = (m.md_i32(0), m.md_i32(0), m.md_i32(1), m.md_i32(ROOT_DWORDS * 4));
    let cbv = m.md_node(vec![Some(id), Some(symbol), Some(name), Some(space), Some(lower), Some(range), Some(size), None]);
    let list = m.md_node(vec![Some(cbv)]);
    m.md_node(vec![None, None, Some(list), None])
}

/// DXIL's mesh output topology: 1 lines, 2 triangles.
fn topology(console: u8) -> u8 {
    if console == 1 { 1 } else { 2 }
}
