//! One hardware program to a signed DXIL container: decode, lift, simplify, emit.

use std::collections::BTreeMap;

use crate::cfg::Analysis;
use crate::corpus::{self, Setup, Unit};
use crate::decoder::Program;
use crate::dxil::container::Stage;
use crate::emit::{self, Error, Target};
use crate::lift::lift;
use crate::simplify::simplify;

/// How a program is linked to the rest of its pipeline, when known.
#[derive(Clone, Default, PartialEq, Eq, Hash, Debug)]
pub struct Link {
    /// For a mesh program: the attribute channels its pixel stage reads (outputs only fit trimmed to them).
    pub reads: Option<BTreeMap<u8, u8>>,
    /// For a pixel program: where its previous stage writes each attribute slot (row, component mask).
    pub inputs: Option<BTreeMap<u8, (u32, u8)>>,
}

/// What the PC pipeline runs `unit` as.
pub fn target(unit: &Unit, link: Link) -> Result<Target, Error> {
    let base = Target {
        stage: Stage::Compute,
        wave32: unit.wave32,
        compute: None,
        pixel: None,
        mesh: None,
        geometry: None,
        export_stage: false,
        declared_inputs: corpus::declared(&unit.inputs),
        declared_outputs: corpus::declared(&unit.outputs),
        user_sgprs: 0,
        code: unit.code.clone(),
        attribute_reads: None,
        pixel_inputs: link.inputs,
    };
    let reads = link.reads;
    Ok(match unit.setup {
        Setup::Compute(cs) => Target { compute: Some(cs), ..base },
        Setup::Pixel(p) => Target { stage: Stage::Pixel, pixel: Some(p), user_sgprs: p.user_sgprs, ..base },
        Setup::Mesh(m) => Target { stage: Stage::Mesh, mesh: Some(m), user_sgprs: m.user_sgprs, attribute_reads: reads, ..base },
        Setup::Geometry(g) => Target { stage: Stage::Geometry, geometry: Some(g), user_sgprs: g.user_sgprs, ..base },
        Setup::Export { user_sgprs } => Target { stage: Stage::Vertex, export_stage: true, user_sgprs, ..base },
        Setup::Graphics { slot: 4, user_sgprs } => Target { stage: Stage::Vertex, user_sgprs, ..base },
        Setup::Graphics { .. } => return Err(Error::unsupported("graphics stage")),
    })
}

pub fn compile(unit: &Unit, link: Link) -> Result<Vec<u8>, Error> {
    let target = target(unit, link)?;
    let program = Program::decode(&unit.code, unit.wave32).map_err(|e| Error::Internal(format!("decode: {e:?}")))?;
    let analysis = Analysis::of(&program);
    let mut f = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    simplify(&mut f, &analysis);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| emit::compile(&mut f, &analysis, &target)))
        .unwrap_or_else(|p| Err(Error::Internal(format!("panic: {}", p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()))))
}

/// Where a compiled vertex or mesh program writes each attribute slot: its output signature's `ATTR` rows
/// and component masks.
pub fn attribute_places(dxil: &[u8]) -> BTreeMap<u8, (u32, u8)> {
    let parts = crate::archive::dxbc::parts(dxil).unwrap_or_default();
    let osg = crate::archive::dxbc::part(&parts, b"OSG1").unwrap_or_default();
    corpus::declared(osg).into_iter().filter(|d| d.name == "ATTR").map(|d| (d.index as u8, (d.register, d.mask))).collect()
}

/// The attribute channels a pixel program reads, by slot.
pub fn pixel_reads(unit: &Unit) -> BTreeMap<u8, u8> {
    let Setup::Pixel(p) = unit.setup else { return BTreeMap::new() };
    let Ok(program) = Program::decode(&unit.code, unit.wave32) else { return BTreeMap::new() };
    let analysis = Analysis::of(&program);
    let mut f = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
    simplify(&mut f, &analysis);
    emit::attribute_reads(&f, &p)
}
