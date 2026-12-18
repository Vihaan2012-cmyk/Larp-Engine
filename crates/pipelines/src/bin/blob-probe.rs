//! Whether the driver checks its pipeline blobs: `blob-probe <recorded dir> [out dir]` builds a small boot compute
//! program, keeps its blob, then loads it back with single bytes flipped across it and reports which loads the
//! driver refuses.

use std::path::PathBuf;
use std::time::Instant;

use pipelines::driver::Driver;
use shader_compiler::compile::{self, Link};
use shader_compiler::corpus;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let recorded = PathBuf::from(&args[0]);
    let out = PathBuf::from(args.get(1).map_or("out/scratch/blob", |s| s.as_str()));
    std::fs::create_dir_all(&out).unwrap();
    let mut units = corpus::exposed(&recorded.join("exposed-compute"));
    units.sort_by_key(|u| u.code.len());
    let unit = units.iter().find(|u| u.code.len() > 200).expect("a small program");
    let dxil = compile::compile(unit, Link::default()).expect("dxil");
    let driver = Driver::new(std::env::var("DEBUG").is_ok()).expect("device");
    let t = Instant::now();
    let pso = driver.compute(&dxil, None).expect("pipeline");
    let blob = Driver::blob(&pso).expect("blob");
    println!("{}: {} console words, {} bytes DXIL, blob {} bytes, built in {:.1?}", unit.name, unit.code.len(), dxil.len(), blob.len(), t.elapsed());
    std::fs::write(out.join("probe.dxil"), &dxil).unwrap();
    std::fs::write(out.join("probe.blob"), &blob).unwrap();
    let t = Instant::now();
    let ok = driver.compute(&dxil, Some(&blob)).is_ok();
    println!("unchanged blob: {} in {:.1?}", if ok { "loaded" } else { "refused" }, t.elapsed());

    let steps = 96usize;
    let mut row = String::new();
    for k in 0..steps {
        let at = k * blob.len() / steps;
        let mut b = blob.clone();
        b[at] ^= 0x01;
        let r = driver.compute(&dxil, Some(&b));
        let mark = match &r {
            Ok(_) => '.',
            Err(e) if e.code().0 as u32 == 0x887E0002 => 'v',
            Err(e) if e.code().0 as u32 == 0x80070057 => 'x',
            Err(_) => '?',
        };
        row.push(mark);
        if mark == '?' {
            println!("offset {at}: {:?}", r.err());
        }
    }
    for at in [0x380usize, 0x3c0, 0x600, blob.len() - 8] {
        let mut b = blob.clone();
        b[at] ^= 0x01;
        let _ = driver.messages();
        let r = driver.compute(&dxil, Some(&b));
        println!("flip at {at:#x}: {:?} {:?}", r.err().map(|e| e.code()), driver.messages());
    }
    println!("one flipped byte at {steps} offsets ('.' loaded, 'x' invalid argument, 'v' driver version mismatch):\n{row}");
}
