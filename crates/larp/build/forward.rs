//! Forwarder DLLs: one per Xbox library, named as the game imports it, whose exports only forward to larp.dll.

use super::stubs::{Export, Library};

/// A DLL with no code whose every export is a forwarder (`larp.<name>`): DOS and PE headers, then one section
/// holding the export directory.
pub fn forwarder(library: &Library) -> Vec<u8> {
    const RVA: u32 = 0x1000;
    let mut named: Vec<(String, u32)> = Vec::new();
    let mut functions: Vec<String> = Vec::new();
    let ordinals: Vec<u16> = library.exports.iter().filter_map(|e| if let Export::Ordinal(o) = e { Some(*o) } else { None }).collect();
    let base = ordinals.iter().copied().min().unwrap_or(1).max(1) as u32;
    let slots = ordinals.iter().map(|&o| o as u32 - base + 1).max().unwrap_or(0) as usize;
    functions.resize(slots, String::new());
    for e in &library.exports {
        match e {
            Export::Ordinal(o) => functions[(*o as u32 - base) as usize] = e.ours(&library.name),
            Export::Name(n) => {
                named.push((n.clone(), functions.len() as u32));
                functions.push(e.ours(&library.name));
            }
        }
    }
    named.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut strings: Vec<u8> = Vec::new();
    let mut string = |s: &str| {
        let at = strings.len() as u32;
        strings.extend_from_slice(s.as_bytes());
        strings.push(0);
        at
    };
    let dll = string(&library.name);
    let targets: Vec<u32> = functions.iter().map(|f| string(&format!("larp.{f}"))).collect();
    let names: Vec<u32> = named.iter().map(|(n, _)| string(n)).collect();
    let directory = 40u32;
    let table = directory;
    let name_table = table + 4 * functions.len() as u32;
    let ordinal_table = name_table + 4 * named.len() as u32;
    let text = (ordinal_table + 2 * named.len() as u32 + 3) & !3;
    let size = text + strings.len() as u32;
    let mut section = vec![0u8; size as usize];
    let mut put = |at: u32, v: &[u8]| section[at as usize..at as usize + v.len()].copy_from_slice(v);
    put(12, &(RVA + text + dll).to_le_bytes());
    put(16, &base.to_le_bytes());
    put(20, &(functions.len() as u32).to_le_bytes());
    put(24, &(named.len() as u32).to_le_bytes());
    put(28, &(RVA + table).to_le_bytes());
    put(32, &(RVA + name_table).to_le_bytes());
    put(36, &(RVA + ordinal_table).to_le_bytes());
    for (k, t) in targets.iter().enumerate() {
        put(table + 4 * k as u32, &(RVA + text + t).to_le_bytes());
    }
    for (k, ((_, slot), n)) in named.iter().zip(&names).enumerate() {
        put(name_table + 4 * k as u32, &(RVA + text + n).to_le_bytes());
        put(ordinal_table + 2 * k as u32, &(*slot as u16).to_le_bytes());
    }
    put(text, &strings);

    let raw = (size + 0x1FF) & !0x1FF;
    let mut file = vec![0u8; 0x200 + raw as usize];
    let mut put = |at: usize, v: &[u8]| file[at..at + v.len()].copy_from_slice(v);
    put(0, b"MZ");
    put(0x3C, &0x40u32.to_le_bytes());
    put(0x40, b"PE\0\0");
    let coff = 0x44;
    put(coff, &0x8664u16.to_le_bytes());
    put(coff + 2, &1u16.to_le_bytes());
    put(coff + 16, &240u16.to_le_bytes());
    put(coff + 18, &0x2022u16.to_le_bytes());
    let opt = coff + 20;
    put(opt, &0x20Bu16.to_le_bytes());
    put(opt + 24, &0x1_8000_0000u64.to_le_bytes());
    put(opt + 32, &0x1000u32.to_le_bytes());
    put(opt + 36, &0x200u32.to_le_bytes());
    put(opt + 40, &6u16.to_le_bytes());
    put(opt + 48, &6u16.to_le_bytes());
    put(opt + 56, &(RVA + ((size + 0xFFF) & !0xFFF)).to_le_bytes());
    put(opt + 60, &0x200u32.to_le_bytes());
    put(opt + 68, &2u16.to_le_bytes());
    put(opt + 70, &0x0140u16.to_le_bytes());
    put(opt + 72, &0x10_0000u64.to_le_bytes());
    put(opt + 80, &0x1000u64.to_le_bytes());
    put(opt + 88, &0x10_0000u64.to_le_bytes());
    put(opt + 96, &0x1000u64.to_le_bytes());
    put(opt + 108, &16u32.to_le_bytes());
    put(opt + 112, &RVA.to_le_bytes());
    put(opt + 116, &size.to_le_bytes());
    let header = opt + 240;
    put(header, b".edata\0\0");
    put(header + 8, &size.to_le_bytes());
    put(header + 12, &RVA.to_le_bytes());
    put(header + 16, &raw.to_le_bytes());
    put(header + 20, &0x200u32.to_le_bytes());
    put(header + 36, &0x4000_0040u32.to_le_bytes());
    file[0x200..0x200 + size as usize].copy_from_slice(&section);
    file
}

