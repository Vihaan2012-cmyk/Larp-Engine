//! How many distinct pipelines the recorded list holds, and how many fewer if some state were set at draw
//! time instead: `pipeline-stats <recorded dir>`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use pipelines::desc::normalize;
use pipelines::list::{self, Record, State};
use windows::Win32::Graphics::Dxgi::Common::*;

/// The state's text with the chosen parts left out.
fn text(r: &Record, s: &State, skip: &[&str]) -> String {
    let has = |p: &str| !skip.contains(&p);
    let mut t = format!("{}|{}|{}", r.vs, r.ps, r.ms);
    if has("blend") {
        t += &format!("|{:?}", s.blend);
    }
    t += &format!("|{}", s.sample_mask);
    let mut raster = s.raster;
    if !has("bias") {
        (raster.DepthBias, raster.DepthBiasClamp, raster.SlopeScaledDepthBias) = (0, 0.0, 0.0);
    }
    t += &format!("|{raster:?}|{:?}", s.depth);
    if has("strip") {
        t += &format!("|{:?}", s.strip_cut);
    }
    t += &format!("|{:?}", s.topology);
    let fold = |f: DXGI_FORMAT| match f {
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => DXGI_FORMAT_B8G8R8A8_UNORM,
        f => f,
    };
    let rtv: Vec<DXGI_FORMAT> = s.rtv[..s.targets as usize].iter().map(|&f| if has("srgb") { f } else { fold(f) }).collect();
    if has("formats") {
        t += &format!("|{rtv:?}|{:?}", s.dsv);
    }
    t += &format!("|{:?}", s.samples);
    if has("layout") {
        for e in &s.inputs {
            t += &format!("|{}{}:{:?}:{}:{}:{}:{}", e.name, e.index, e.format, e.slot, e.offset, e.per_instance, e.step);
        }
    }
    t
}

fn main() {
    let dir = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("recorded"));
    let records = list::records(&dir.join("pipelines.list")).expect("pipeline list");
    let states: Vec<State> = records
        .iter()
        .map(|r| {
            let mut s = r.state.clone();
            normalize(&mut s, r.ms != 0);
            s
        })
        .collect();
    let count = |skip: &[&str]| records.iter().zip(&states).map(|(r, s)| text(r, s, skip)).collect::<HashSet<_>>().len();
    println!("{} recorded pipelines", records.len());
    println!("{:>7} after ignored state is normalised", count(&[]));
    for (what, skip) in [
        ("depth bias set at draw time", &["bias"][..]),
        ("strip cut set at draw time", &["strip"]),
        ("vertex layout read by the shader", &["layout"]),
        ("sRGB and linear targets one pipeline", &["srgb"]),
        ("all of the above", &["bias", "strip", "layout", "srgb"]),
        ("(blend state ignored, for scale)", &["blend"]),
        ("(target formats ignored, for scale)", &["formats"]),
    ] {
        println!("{:>7} with {what}", count(skip));
    }
    let mut programs: HashMap<(u64, u64, u64), usize> = HashMap::new();
    for r in &records {
        *programs.entry((r.vs, r.ps, r.ms)).or_default() += 1;
    }
    println!("{:>7} distinct program combinations", programs.len());
    let mut topologies: HashMap<(i32, bool), usize> = HashMap::new();
    for r in &records {
        *topologies.entry((r.state.topology.0, r.ms != 0)).or_default() += 1;
    }
    println!("topology type (value, mesh): {topologies:?}");
}
