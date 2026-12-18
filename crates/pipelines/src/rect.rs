//! Rectangle lists (the console's `RECTLIST`: three corners a rectangle) drawn whole on the PC: a geometry
//! program takes each three corners and adds the fourth, opposite the corner whose two edges meet at a right
//! angle, interpolating every float output the same way (integer outputs are the first corner's).
//!
//! The program is made from the vertex program's output signature (HLSL, compiled by DXC when the pack is built,
//! signed with our digest) and kept in the pack by the signature's hash, so play only loads it.

use std::path::PathBuf;

use shader_compiler::archive::dxbc;

use crate::list::fnv;
use crate::pack::Pack;

pub const TAG: [u8; 4] = *b"RCGS";

struct Output {
    name: String,
    index: u32,
    system: u32,
    kind: u32,
    components: u32,
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The vertex program's outputs (its `OSG1` part).
fn outputs(osg: &[u8]) -> Option<Vec<Output>> {
    let count = u32_at(osg, 0)? as usize;
    (0..count.min(64))
        .map(|k| {
            let e = 8 + 32 * k;
            let name_at = u32_at(osg, e + 4)? as usize;
            let name: String = osg.get(name_at..)?.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
            let mask = *osg.get(e + 24)?;
            Some(Output { name, index: u32_at(osg, e + 8)?, system: u32_at(osg, e + 12)?, kind: u32_at(osg, e + 16)?, components: 32 - (mask as u32).leading_zeros() })
        })
        .collect::<Option<Vec<_>>>()
        .map(|mut v| {
            for o in &mut v {
                o.components = o.components.clamp(1, 4);
            }
            v
        })
}

/// The geometry program's HLSL for a vertex program with output signature `osg`.
pub fn hlsl(osg: &[u8]) -> Option<String> {
    let outs = outputs(osg)?;
    let mut fields = String::new();
    let mut fourth = String::new();
    let mut position = None;
    for (k, o) in outs.iter().enumerate() {
        let base = match o.kind {
            1 => "uint",
            2 => "int",
            _ => "float",
        };
        let ty = if o.components == 1 { base.to_string() } else { format!("{base}{}", o.components) };
        let semantic = match o.system {
            1 => "SV_Position".to_string(),
            2 => format!("SV_ClipDistance{}", o.index),
            3 => format!("SV_CullDistance{}", o.index),
            _ => format!("{}{}", o.name, o.index),
        };
        if o.system == 1 {
            position = Some(k);
        }
        fields += &format!("    {ty} f{k} : {semantic};\n");
        fourth += &if o.kind == 3 || o.kind == 0 { format!("    d.f{k} = v[j].f{k} + v[l].f{k} - v[i].f{k};\n") } else { format!("    d.f{k} = v[i].f{k};\n") };
    }
    let p = position?;
    Some(format!(
        "struct V\n{{\n{fields}}};\n\n\
         [maxvertexcount(6)]\n\
         void main(triangle V v[3], inout TriangleStream<V> s)\n{{\n\
         \x20   float2 a = v[0].f{p}.xy / v[0].f{p}.w, b = v[1].f{p}.xy / v[1].f{p}.w, c = v[2].f{p}.xy / v[2].f{p}.w;\n\
         \x20   float d0 = abs(dot(b - a, c - a)), d1 = abs(dot(a - b, c - b)), d2 = abs(dot(a - c, b - c));\n\
         \x20   uint i = d0 <= d1 && d0 <= d2 ? 0 : (d1 <= d2 ? 1 : 2);\n\
         \x20   uint j = (i + 1) % 3, l = (i + 2) % 3;\n\
         \x20   V d;\n{fourth}\
         \x20   s.Append(v[i]); s.Append(v[j]); s.Append(v[l]); s.RestartStrip();\n\
         \x20   s.Append(v[j]); s.Append(d); s.Append(v[l]);\n}}\n"
    ))
}

/// DXC (`LARP_DXC`, else the Vulkan SDK's).
fn dxc() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("LARP_DXC") {
        return Some(PathBuf::from(p));
    }
    std::fs::read_dir("C:/VulkanSDK").ok()?.flatten().map(|e| e.path().join("Bin").join("dxc.exe")).find(|p| p.exists())
}

fn compile(source: &str) -> Result<Vec<u8>, String> {
    let dxc = dxc().ok_or("no DXC (set LARP_DXC)")?;
    let dir = std::env::temp_dir().join(format!("larp-rect-{}", fnv(source.as_bytes())));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let (src, out) = (dir.join("gs.hlsl"), dir.join("gs.dxil"));
    std::fs::write(&src, source).map_err(|e| e.to_string())?;
    let r = std::process::Command::new(dxc).args(["-T", "gs_6_0", "-E", "main", "-O3", "-Vd", "-Fo"]).arg(&out).arg(&src).output().map_err(|e| e.to_string())?;
    if !r.status.success() {
        return Err(String::from_utf8_lossy(&r.stderr).into_owned());
    }
    let mut bytes = std::fs::read(&out).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&dir);
    shader_compiler::dxil::digest::seal(&mut bytes);
    Ok(bytes)
}

/// The geometry program for vertex program `vs`: from the pack, else made now (and kept) when DXC is here.
pub fn geometry(pack: &Pack, vs: &[u8]) -> Result<Vec<u8>, String> {
    let parts = dxbc::parts(vs).unwrap_or_default();
    let osg = dxbc::part(&parts, b"OSG1").ok_or("the vertex program has no output signature")?;
    let key = fnv(osg);
    if let Some(b) = pack.get(TAG, key) {
        return Ok(b);
    }
    let source = hlsl(osg).ok_or("the vertex program writes no position")?;
    let made = compile(&source)?;
    let _ = pack.put(TAG, key, &made);
    Ok(made)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_fourth_corner_is_written_for_each_output() {
        // An OSG1 part: two outputs, SV_Position (float4) and ATTRIB0 (float2).
        let mut p = vec![];
        let put = |p: &mut Vec<u8>, v: u32| p.extend_from_slice(&v.to_le_bytes());
        put(&mut p, 2);
        put(&mut p, 8);
        let names = 8 + 64;
        for (k, (sys, mask)) in [(1u32, 0xFu8), (0, 0x3)].into_iter().enumerate() {
            put(&mut p, 0);
            put(&mut p, names + if k == 0 { 0 } else { 12 });
            put(&mut p, 0);
            put(&mut p, sys);
            put(&mut p, 3);
            put(&mut p, k as u32);
            p.extend_from_slice(&[mask, mask, 0, 0]);
            put(&mut p, 0);
        }
        p.extend_from_slice(b"SV_Position\0ATTRIB\0");
        let h = super::hlsl(&p).unwrap();
        assert!(h.contains("float4 f0 : SV_Position;"), "{h}");
        assert!(h.contains("float2 f1 : ATTRIB0;"), "{h}");
        assert!(h.contains("d.f1 = v[j].f1 + v[l].f1 - v[i].f1;"), "{h}");
    }
}
