//! A game pipeline at play time: its description (programs from the pack, linked as `larp-build` linked
//! them), then the pipeline from the driver's blob in the pack. Without a usable blob it is built and its
//! blob kept.

use windows::Win32::Graphics::Direct3D12::ID3D12PipelineState;

use shader_compiler::compile::{self, Link};

use crate::desc::Desc;
use crate::driver::Driver;
use crate::list::{Record, fnv};
use crate::pack::{self, Pack};
use crate::programs::{Compiled, Programs, Shader};

/// The record's description: vertex or mesh program, then the pixel program linked to it.
pub fn describe<'s>(programs: &Programs, shader: &dyn Fn(u64) -> Option<&'s Shader>, record: &Record, dynamic_bias: bool) -> Result<Desc, String> {
    let program = |key: u64, link: Link| -> Option<Compiled> {
        (key != 0).then(|| match shader(key) {
            Some(s) => programs.get(s, link),
            None => Err("container missing".into()),
        })
    };
    let vs = program(record.vs, Link::default());
    let mut ms = program(record.ms, Link::default());
    if let (Some(Err(why)), Some(p)) = (&ms, shader(record.ps))
        && why.contains("output")
    {
        ms = program(record.ms, Link { reads: Some(p.reads().clone()), inputs: None });
    }
    let before = vs.as_ref().or(ms.as_ref()).and_then(|p| p.as_ref().ok()).map(|d| compile::attribute_places(d));
    let ps = program(record.ps, Link { reads: None, inputs: before });
    let take = |p: Option<Compiled>| p.transpose().map_err(|e| format!("program: {e}"));
    let semantics: Vec<(u32, String, u32)> = shader(record.vs)
        .map(|s| shader_compiler::corpus::declared(&s.unit.inputs).into_iter().filter(|d| d.system == 0).map(|d| (d.register, d.name, d.index)).collect())
        .unwrap_or_default();
    let mut desc = Desc::linked(record, take(vs)?, take(ps)?, take(ms)?, dynamic_bias, &semantics)?;
    if desc.rect
        && let Some(vs) = &desc.vs
    {
        desc.gs = Some(std::sync::Arc::new(crate::rect::geometry(programs.pack(), vs).map_err(|e| format!("rectangle list program: {e}"))?));
    }
    Ok(desc)
}

/// The pack key of what the driver made of `desc`.
pub fn key(desc: &Desc, driver: &Driver) -> u64 {
    fnv(format!("{:x}|{:x}", desc.key(), driver.stamp).as_bytes())
}

static LOADED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static REFUSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Counts one more in `count`, logged (`{n}` in `text`) at 1, 2, 4, 8, ...
fn tally(count: &std::sync::atomic::AtomicU64, text: &str) {
    let n = count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        base::log::line(&text.replace("{n}", &n.to_string()));
    }
}

/// The pipeline: from its blob, else built (and its blob added to the pack).
pub fn pipeline(pack: &Pack, driver: &Driver, desc: &Desc) -> Result<(ID3D12PipelineState, bool), String> {
    let k = key(desc, driver);
    if let Some(blob) = pack.get(pack::BLOB, k) {
        match driver.build(desc, Some(&blob)) {
            Ok(p) => {
                tally(&LOADED, "pipelines: {n} loaded from their packed blobs");
                return Ok((p, true));
            }
            Err(e) => {
                tally(&REFUSED, &format!("pipelines: {{n}} packed blobs refused (last: {e})"));
            }
        }
    }
    let p = driver.build(desc, None).map_err(|e| e.message())?;
    if let Ok(blob) = Driver::blob(&p) {
        // Written through at once: a refused blob is replaced on disk even when the game is ended without notice.
        let _ = pack.put(pack::BLOB, k, &blob).and_then(|_| pack.flush());
    }
    Ok((p, false))
}
