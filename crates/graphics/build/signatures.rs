//! Every console method we write, checked against the GDK's declaration of it (`signatures.txt`, made from
//! d3d12_xs.h by tools/gen_function_tables.py): the same number of arguments, each passed the same way (the
//! integer register width, or a float register), and the same kind of result. A method returning a structure
//! wider than 8 bytes takes the caller's result pointer first and returns it.
//!
//! Methods are registered as `methods!(Table { Method => function, ... })`; the function is the
//! `extern "system" fn` of that name in any source file.

use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    I1,
    I2,
    I4,
    I8,
    F4,
    F8,
    /// A structure wider than 8 bytes, passed by pointer (and returned through the caller's pointer).
    Wide,
    Void,
}

const EIGHT: &[&str] = &[
    "UINT64", "INT64", "SIZE_T", "LPVOID", "LPCVOID", "PVOID", "ULONG_PTR", "HANDLE", "HWND", "LPCWSTR", "REFGUID", "REFIID", "D3D12_GPU_VIRTUAL_ADDRESS",
    "D3D12_CPU_DESCRIPTOR_HANDLE", "D3D12_GPU_DESCRIPTOR_HANDLE", "LUID", "D3D12XBOX_FRAME_PIPELINE_TOKEN",
    "D3D12_PROTECTED_RESOURCE_SESSION_DESC",
];
const WIDE: &[&str] = &[
    "D3D12_HEAP_PROPERTIES", "D3D12_RESOURCE_ALLOCATION_INFO", "D3D12_RESOURCE_DESC", "D3D12_RESOURCE_DESC1",
    "D3D12_PROTECTED_RESOURCE_SESSION_DESC1", "D3D12_SHADER_CACHE_SESSION_DESC",
];

fn header_class(ty: &str) -> Class {
    let t = ty.trim();
    if t.contains('*') || t.contains('&') || t.ends_with("CALLBACK") || EIGHT.contains(&t) {
        return Class::I8;
    }
    if WIDE.contains(&t) {
        return Class::Wide;
    }
    match t {
        "void" => Class::Void,
        "FLOAT" | "float" => Class::F4,
        "DOUBLE" | "double" => Class::F8,
        "UINT8" | "BYTE" | "BOOLEAN" => Class::I1,
        "UINT16" | "INT16" => Class::I2,
        _ => Class::I4,
    }
}

fn rust_class(ty: &str) -> Result<Class, String> {
    let t = ty.trim();
    if t.starts_with('*') || t.starts_with('&') || t.starts_with("Option<") || t.contains("fn(") {
        return Ok(Class::I8);
    }
    Ok(match t {
        "" | "()" => Class::Void,
        "f32" => Class::F4,
        "f64" => Class::F8,
        "u8" | "i8" | "bool" => Class::I1,
        "u16" | "i16" => Class::I2,
        "u32" | "i32" | "HRESULT" | "BOOL" => Class::I4,
        "u64" | "i64" | "usize" | "isize" | "D3D12_CPU_DESCRIPTOR_HANDLE" | "D3D12_GPU_DESCRIPTOR_HANDLE" | "LUID" | "HANDLE" | "HWND" => Class::I8,
        t if t.starts_with("D3D12") || t.starts_with("DXGI_") || t.starts_with("D3D_") => Class::I4,
        t => return Err(format!("type `{t}` has no known class (use a primitive, a pointer or a D3D12 enum)")),
    })
}

/// `text` split at commas outside brackets.
fn split(text: &str) -> Vec<String> {
    let (mut out, mut depth, mut cur, mut prev) = (Vec::new(), 0i32, String::new(), ' ');
    for ch in text.chars() {
        match ch {
            '(' | '<' | '[' => depth += 1,
            '>' if prev == '-' || prev == '=' => {}
            ')' | '>' | ']' => depth -= 1,
            _ => {}
        }
        prev = ch;
        if ch == ',' && depth == 0 {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// The text inside the brackets opening at `open`, and where it ends.
fn inside(text: &str, open: usize) -> Option<(&str, usize)> {
    let b = text.as_bytes();
    let (o, c) = (b[open], match b[open] {
        b'(' => b')',
        b'{' => b'}',
        b'<' => b'>',
        _ => return None,
    });
    let mut depth = 0;
    for (k, &x) in b.iter().enumerate().skip(open) {
        if x == o {
            depth += 1;
        } else if x == c {
            depth -= 1;
            if depth == 0 {
                return Some((&text[open + 1..k], k));
            }
        }
    }
    None
}

struct Function {
    file: String,
    params: Vec<String>,
    ret: String,
}

fn functions(file: &str, text: &str, found: &mut HashMap<String, Vec<Function>>) {
    for (at, _) in text.match_indices("extern \"system\" fn ") {
        let rest = &text[at + "extern \"system\" fn ".len()..];
        let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let mut k = at + "extern \"system\" fn ".len() + name.len();
        if text[k..].starts_with('<') {
            k = inside(text, k).map_or(k, |(_, e)| e + 1);
        }
        if !text[k..].starts_with('(') {
            continue;
        }
        let Some((params, end)) = inside(text, k) else { continue };
        let tail = &text[end + 1..];
        let ret = tail.trim_start().strip_prefix("->").map_or(String::new(), |r| r[..r.find(['{', ';']).unwrap_or(r.len())].trim().to_string());
        let params = split(params).into_iter().map(|p| p.split_once(':').map_or(p.clone(), |(_, t)| t.trim().to_string())).collect();
        found.entry(name).or_default().push(Function { file: file.to_string(), params, ret });
    }
}

struct Registration {
    file: String,
    table: String,
    method: String,
    function: String,
}

fn registrations(file: &str, text: &str, out: &mut Vec<Registration>) {
    for (at, _) in text.match_indices("methods!(") {
        let Some((body, _)) = inside(text, at + "methods!".len()) else { continue };
        let Some(brace) = body.find('{') else { continue };
        let table = body[..brace].trim().to_string();
        let Some((list, _)) = inside(body, brace) else { continue };
        for entry in split(list) {
            if let Some((method, function)) = entry.split_once("=>") {
                let function = function.trim().rsplit("::").next().unwrap().trim().to_string();
                out.push(Registration { file: file.to_string(), table: table.clone(), method: method.trim().to_string(), function });
            }
        }
    }
}

fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let p = entry.path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            let text = std::fs::read_to_string(&p).unwrap();
            let code: Vec<&str> = text.lines().map(|l| if l.trim_start().starts_with("//") { "" } else { l }).collect();
            out.push((p.display().to_string(), code.join("\n")));
        }
    }
}

fn header(signatures: &str) -> HashMap<(String, String), (String, Vec<String>)> {
    signatures
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let mut parts = l.split('|');
            let (key, ret, params) = (parts.next()?, parts.next()?, parts.next()?);
            let (table, method) = key.trim().split_once(' ')?;
            Some(((table.to_string(), method.to_string()), (ret.trim().to_string(), params.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect())))
        })
        .collect()
}

pub fn check(signatures: &Path, src: &Path) -> Result<usize, Vec<String>> {
    let header = header(&std::fs::read_to_string(signatures).unwrap());
    let mut files = Vec::new();
    sources(src, &mut files);
    let mut defined = HashMap::new();
    let mut registered = Vec::new();
    for (file, text) in &files {
        functions(file, text, &mut defined);
        registrations(file, text, &mut registered);
    }
    let mut errors = Vec::new();
    for r in &registered {
        let place = format!("{} {}::{} => {}", r.file, r.table, r.method, r.function);
        let Some((ret, params)) = header.get(&(r.table.clone(), r.method.clone())) else {
            errors.push(format!("{place}: no such method in signatures.txt"));
            continue;
        };
        let candidates = defined.get(&r.function).map(Vec::as_slice).unwrap_or_default();
        let here: Vec<&Function> = candidates.iter().filter(|f| f.file == r.file).collect();
        let f = match (here.as_slice(), candidates) {
            ([f], _) => *f,
            ([], [f]) => f,
            (_, [_, ..]) => {
                errors.push(format!("{place}: more than one `extern \"system\" fn {}`", r.function));
                continue;
            }
            _ => {
                errors.push(format!("{place}: no `extern \"system\" fn {}`", r.function));
                continue;
            }
        };
        let mut want: Vec<Class> = params.iter().map(|p| match header_class(p) {
            Class::Wide => Class::I8,
            c => c,
        }).collect();
        let mut want_ret = header_class(ret);
        if want_ret == Class::Wide {
            want.insert(0, Class::I8);
            want_ret = Class::I8;
        }
        let got: Result<Vec<Class>, String> = f.params.iter().map(|p| rust_class(p)).collect();
        let got = match got {
            Ok(g) => g,
            Err(e) => {
                errors.push(format!("{place}: {e}"));
                continue;
            }
        };
        let got_ret = match rust_class(&f.ret) {
            Ok(c) => c,
            Err(e) => {
                errors.push(format!("{place}: result {e}"));
                continue;
            }
        };
        if got != want {
            errors.push(format!("{place}: arguments {got:?}, the GDK's {want:?} ({})", params.join(", ")));
        }
        if got_ret != want_ret {
            errors.push(format!("{place}: result {got_ret:?}, the GDK's {want_ret:?} ({ret})"));
        }
    }
    if errors.is_empty() { Ok(registered.len()) } else { Err(errors) }
}
