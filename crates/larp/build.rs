//! larp.dll's build: stubs and forwarder DLLs for the game's Xbox imports. A function is ours when any
//! subsystem crate exports it (`#[unsafe(export_name = "...")]`).

#[path = "build/forward.rs"]
mod forward;
#[path = "build/stubs.rs"]
mod stubs;

use std::collections::BTreeSet;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rerun-if-changed=exports.txt");
    println!("cargo:rerun-if-changed=src");
    let libraries = stubs::libraries(&std::fs::read_to_string(manifest.join("exports.txt")).unwrap());
    let mut have = BTreeSet::new();
    for entry in std::fs::read_dir(manifest.parent().unwrap()).unwrap().flatten() {
        let src = entry.path().join("src");
        if src.is_dir() {
            println!("cargo:rerun-if-changed={}", src.display());
            stubs::implemented(&src, &mut have);
        }
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::write(out.join("missing.rs"), stubs::stubs(&libraries, &have)).unwrap();
    let target = out.ancestors().nth(3).unwrap().join("forward");
    std::fs::create_dir_all(&target).unwrap();
    for library in &libraries {
        std::fs::write(target.join(&library.name), forward::forwarder(library)).unwrap();
    }
}
