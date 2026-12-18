//! The Xbox libraries the game imports (`exports.txt`): a stub in larp.dll for every function no source file
//! exports yet (`#[unsafe(export_name = "...")]`), logged once and answered 0.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

pub struct Library {
    pub name: String,
    pub exports: Vec<Export>,
}

pub enum Export {
    Name(String),
    Ordinal(u16),
}

/// Console functions whose names are also PC system functions larp.dll itself calls: exported under `larp_`
/// and the name, so the PC function keeps its own.
const RENAMED: &[&str] = &["D3D12SerializeVersionedRootSignature"];

impl Export {
    /// The name larp.dll exports it under.
    pub fn ours(&self, library: &str) -> String {
        match self {
            Export::Name(n) if RENAMED.contains(&n.as_str()) => format!("larp_{n}"),
            Export::Name(n) => n.clone(),
            Export::Ordinal(o) => format!("{}_{o}", library.trim_end_matches(".dll").trim_end_matches(".DLL")),
        }
    }
}

pub fn libraries(text: &str) -> Vec<Library> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, list)| Library {
            name: name.trim().to_string(),
            exports: list.split_whitespace().map(|e| e.strip_prefix('#').map_or_else(|| Export::Name(e.to_string()), |o| Export::Ordinal(o.parse().unwrap()))).collect(),
        })
        .collect()
}

pub fn implemented(dir: &Path, found: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            implemented(&path, found);
        } else if path.extension().is_some_and(|x| x == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            for part in text.split("export_name = \"").skip(1) {
                found.insert(part.split('"').next().unwrap_or_default().to_string());
            }
            // Exports made by macros: `"Name" => function` entries.
            for line in text.lines().map(str::trim) {
                if let Some(rest) = line.strip_prefix('"')
                    && let Some((name, tail)) = rest.split_once('"')
                    && tail.trim_start().starts_with("=>")
                {
                    found.insert(name.to_string());
                }
            }
        }
    }
}

pub fn stubs(libraries: &[Library], have: &BTreeSet<String>) -> String {
    let mut out = String::new();
    let mut n = 0;
    for library in libraries {
        for export in &library.exports {
            let ours = export.ours(&library.name);
            if have.contains(&ours) {
                continue;
            }
            let shown = match export {
                Export::Name(name) => format!("{}!{name}", library.name),
                Export::Ordinal(o) => format!("{}!#{o}", library.name),
            };
            writeln!(out, "#[unsafe(export_name = {ours:?})]\nextern \"system\" fn missing_{n}() -> u64 {{\n    base::log::missing({shown:?})\n}}").unwrap();
            n += 1;
        }
    }
    out
}

