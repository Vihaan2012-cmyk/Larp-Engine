//! Checks every console method this crate writes against the GDK's signature of it (`signatures.txt`, made
//! from the GDK's `d3d12_xs.h` by `tools/gen_function_tables.py`; not published, so the check is skipped
//! without it).

#[path = "build/signatures.rs"]
mod signatures;

fn main() {
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=signatures.txt");
    let list = manifest.join("signatures.txt");
    if !list.is_file() {
        return;
    }
    match signatures::check(&list, &manifest.join("src")) {
        Ok(_) => {}
        Err(errors) => {
            for e in &errors {
                println!("cargo:warning={e}");
            }
            panic!("{} console methods do not match the GDK's signatures (see the warnings)", errors.len());
        }
    }
}
