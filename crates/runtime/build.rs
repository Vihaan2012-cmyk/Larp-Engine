//! The recorders' slot table for the game runtime's interfaces (`services`).

fn main() {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let slots: Vec<String> = (0..256).map(|k| format!("slot::<{k}>")).collect();
    std::fs::write(out.join("slots.rs"), format!("static SLOTS: [Slot; 256] = [{}];\n", slots.join(", "))).unwrap();
}
