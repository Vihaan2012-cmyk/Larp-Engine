//! Where the driver's time went in the last build, from the times the pack keeps: `pipeline-times [recorded dir]
//! [pack]`. Safe beside a running build (it reads what that build has written so far).

use std::collections::HashMap;
use std::path::PathBuf;

use pipelines::driver::Driver;
use pipelines::list::{self, fnv};
use pipelines::load;
use pipelines::pack::{self, Pack};
use pipelines::programs::{Programs, Shader};
use shader_compiler::compile::Link;
use shader_compiler::corpus;

fn main() {
    let positional: Vec<String> = std::env::args().skip(1).collect();
    let recorded = PathBuf::from(positional.first().map_or("recorded", |s| s.as_str()));
    let pack = Pack::open_read(&PathBuf::from(positional.get(1).map_or("out/pipelines.pack", |s| s.as_str()))).expect("pack");
    let driver = Driver::new(false).expect("a D3D12 device");
    let records = list::records(&recorded.join("pipelines.list")).expect("list");
    let shaders: HashMap<u64, Shader> = list::shaders(&recorded.join("pipelines.shaders"))
        .expect("shaders")
        .iter()
        .filter_map(|(&k, c)| corpus::units("pipeline", c).into_iter().next().map(|u| (k, Shader::new(u))))
        .collect();
    let compute: Vec<Shader> = corpus::exposed(&recorded.join("exposed-compute")).into_iter().map(Shader::new).collect();
    let programs = Programs::new(&pack);
    let time = |key: u64| pack.get(pack::TIME, key).map(|t| u32::from_le_bytes(t[..4].try_into().unwrap()));

    // (name, stage sizes, milliseconds) of each distinct pipeline the pack has a time for.
    let mut timed: HashMap<u64, (String, String, u32)> = HashMap::new();
    let features = std::env::var("MESH_FEATURES").ok().map(|p| std::cell::RefCell::new(std::fs::File::create(p).unwrap()));
    for r in records.iter().filter(|r| features.is_none() || r.ms != 0) {
        let Ok(desc) = load::describe(&programs, &|k| shaders.get(&k), r, driver.dynamic_bias) else { continue };
        let key = load::key(&desc, &driver);
        if let Some(ms) = time(key) {
            let size = |p: &Option<std::sync::Arc<Vec<u8>>>| p.as_ref().map_or(0, |d| d.len() / 1024);
            let stage = if r.ms != 0 { "mesh" } else { "vertex" };
            if let (Some(path), Some(m)) = (&features, shaders.get(&r.ms)) {
                use std::io::Write;
                let u = &m.unit;
                let _ = writeln!(path.borrow_mut(), "{:x}\t{}\t{}\t{:?}\t{}\t{}", r.ms, time(key).unwrap(), u.wave32, u.setup, u.code.len(), size(&desc.ms));
            }
            timed.insert(key, (format!("{stage} {:x}/{:x}/{:x}", r.vs, r.ms, r.ps), format!("{} KiB + pixel {} KiB", size(&desc.vs) + size(&desc.ms), size(&desc.ps)), ms));
        }
    }
    for s in &compute {
        let Ok(dxil) = programs.get(s, Link::default()) else { continue };
        let key = fnv(format!("{:x}|cs|{:x}", fnv(&dxil), driver.stamp).as_bytes());
        if let Some(ms) = time(key) {
            timed.insert(key, (s.unit.name.clone(), format!("{} KiB", dxil.len() / 1024), ms));
        }
    }

    let mut all: Vec<&(String, String, u32)> = timed.values().collect();
    all.sort_by_key(|(_, _, ms)| std::cmp::Reverse(*ms));
    let total: u64 = all.iter().map(|(_, _, ms)| *ms as u64).sum();
    println!("{} pipelines timed, {:.0} thread-seconds in the driver", all.len(), total as f64 / 1000.0);
    for (what, prefix) in [("compute", "cs-"), ("mesh", "mesh"), ("vertex", "vertex")] {
        let part: Vec<u32> = all.iter().filter(|(n, _, _)| n.starts_with(prefix)).map(|(_, _, ms)| *ms).collect();
        let sum: u64 = part.iter().map(|&m| m as u64).sum();
        println!("  {what:>7}: {} pipelines, {:.0} s, mean {:.0} ms", part.len(), sum as f64 / 1000.0, sum as f64 / part.len().max(1) as f64);
    }
    for limit in [100u32, 1000, 5000, 20000] {
        let over: Vec<u32> = all.iter().map(|(_, _, ms)| *ms).filter(|&m| m >= limit).collect();
        let sum: u64 = over.iter().map(|&m| m as u64).sum();
        println!("  {} pipelines over {limit} ms: {:.0} s ({:.0}%)", over.len(), sum as f64 / 1000.0, 100.0 * sum as f64 / total.max(1) as f64);
    }
    println!("slowest:");
    for (name, size, ms) in all.iter().take(30) {
        println!("  {:>8} ms  {name}  ({size})", ms);
    }
}
