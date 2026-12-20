//! Converters for entry formats, built in or added without changing vicerpf.
//!
//! [`Converter`] is what `vicerpf convert` and `vicerpf mod pack` use for one format: whether it handles
//! an entry, the file it makes of it, and (optionally) the entry it makes of that file edited. Programs
//! built on vicerpf-core implement it directly. Everyone else adds a format with a command plugin: a
//! JSON manifest in the plugins folder (`<vicerpf data folder>/plugins/*.json`, or `VICERPF_PLUGINS`):
//!
//! ```json
//! { "name": "ydr-obj", "match": "*.zdr", "magic": "", "ext": "obj",
//!   "convert": ["python", "zdr2obj.py"], "back": ["python", "obj2zdr.py"] }
//! ```
//!
//! `match` is a glob on the entry's name (`*` and `?`), `magic` the hex its contents start with (either
//! may be empty, not both). `convert` gets the entry's decoded bytes on stdin and writes the file on
//! stdout; `back` gets the edited file on stdin, the original entry's bytes in the file named by
//! `VICERPF_ORIGINAL`, and writes the new entry on stdout. Both get `VICERPF_ENTRY` (the entry's name).
//! The commands run in the manifest's folder. A plugin comes before the built-in converters, so it can
//! also replace one.
//!
//! A `.py` file in the plugins folder is a plugin by itself (a Python hook): the module-level names
//! `MATCH`, `EXT` and optionally `MAGIC` (bytes) say what it takes and makes, `convert(name, data)` and
//! optionally `back(name, original, data)` return bytes (a `MAGIC` given as `str` is taken as its UTF-8).
//! To see whether a `.py` is a hook it is read, not run (Python's `ast`: a top-level `def convert` and a
//! `MATCH` or `MAGIC` that is a literal), so a helper of a command plugin does nothing when the folder is
//! looked at; a file that is not a hook is left alone, and one that does not parse is skipped with a
//! message. A hook runs, through a small runner (`hook.py`) on the system's Python, `python` else
//! `python3`, only when it converts an entry. When a hook and a command plugin both take an entry, the one
//! earlier by file name runs. Without Python the hooks are skipped, with one note. Plugins are programs
//! that run with the user's rights: the program names where it loads them from (never from beside a name
//! list it is given) and which, when it loads any.

use anyhow::{bail, ensure, Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// What every Python hook runs through.
const HOOK_RUNNER: &str = include_str!("hook.py");

/// One entry format, both ways.
pub trait Converter: Send + Sync {
    /// Shown in messages.
    fn name(&self) -> &str;
    /// The extension of the file it makes (`<entry>.<ext>`).
    fn ext(&self) -> &str;
    /// Whether it handles the entry `name` holding `data`.
    fn handles(&self, name: &str, data: &[u8]) -> bool;
    /// The file it makes of the entry.
    fn convert(&self, name: &str, data: &[u8]) -> Result<Vec<u8>>;
    /// The entry it makes of `file` (edited), given the original entry; None when it does not convert back.
    fn back(&self, _name: &str, _original: &[u8], _file: &[u8]) -> Option<Result<Vec<u8>>> {
        None
    }
}

/// A boxed converter is one: what a program holds its plugins as.
impl<T: Converter + ?Sized> Converter for Box<T> {
    fn name(&self) -> &str {
        (**self).name()
    }
    fn ext(&self) -> &str {
        (**self).ext()
    }
    fn handles(&self, name: &str, data: &[u8]) -> bool {
        (**self).handles(name, data)
    }
    fn convert(&self, name: &str, data: &[u8]) -> Result<Vec<u8>> {
        (**self).convert(name, data)
    }
    fn back(&self, name: &str, original: &[u8], file: &[u8]) -> Option<Result<Vec<u8>>> {
        (**self).back(name, original, file)
    }
}

/// A command plugin (module docs).
pub struct CommandPlugin {
    pub name: String,
    pub dir: PathBuf,
    pub glob: String,
    pub magic: Vec<u8>,
    pub ext: String,
    pub convert: Vec<String>,
    pub back: Vec<String>,
}

/// `*` and `?` over the whole name, case-insensitively.
pub fn glob(pat: &str, s: &str) -> bool {
    let (p, s): (Vec<char>, Vec<char>) = (pat.to_ascii_lowercase().chars().collect(), s.to_ascii_lowercase().chars().collect());
    let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

fn run(dir: &Path, argv: &[String], name: &str, stdin: &[u8], original: Option<&Path>) -> Result<Vec<u8>> {
    let (prog, args) = argv.split_first().context("empty command")?;
    let mut cmd = Command::new(prog);
    cmd.args(args).current_dir(dir).env("VICERPF_ENTRY", name).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(o) = original {
        cmd.env("VICERPF_ORIGINAL", o);
    }
    let mut child = cmd.spawn().with_context(|| format!("running {prog}"))?;
    let mut input = child.stdin.take().unwrap();
    let data = stdin.to_vec();
    let feed = std::thread::spawn(move || input.write_all(&data));
    let out = child.wait_with_output()?;
    let _ = feed.join();
    let said = String::from_utf8_lossy(&out.stderr);
    ensure!(out.status.success(), "{prog} failed ({}){}{}", out.status, if said.trim().is_empty() { "" } else { ": " }, said.trim());
    eprint!("{said}");
    Ok(out.stdout)
}

impl Converter for CommandPlugin {
    fn name(&self) -> &str {
        &self.name
    }
    fn ext(&self) -> &str {
        &self.ext
    }
    fn handles(&self, name: &str, data: &[u8]) -> bool {
        (self.glob.is_empty() || glob(&self.glob, name)) && data.starts_with(&self.magic)
    }
    fn convert(&self, name: &str, data: &[u8]) -> Result<Vec<u8>> {
        run(&self.dir, &self.convert, name, data, None).with_context(|| format!("plugin {}", self.name))
    }
    fn back(&self, name: &str, original: &[u8], file: &[u8]) -> Option<Result<Vec<u8>>> {
        if self.back.is_empty() {
            return None;
        }
        Some((|| {
            let tmp = std::env::temp_dir().join(format!("vicerpf-original-{}-{:x}", std::process::id(), crate::hash::name64(name)));
            std::fs::write(&tmp, original)?;
            let r = run(&self.dir, &self.back, name, file, Some(&tmp));
            let _ = std::fs::remove_file(&tmp);
            r
        })()
        .with_context(|| format!("plugin {}", self.name)))
    }
}

/// The plugins in `dir` (`*.json` manifests and `*.py` hooks), sorted by file name; none when it does not exist.
pub fn load(dir: &Path) -> Result<Vec<CommandPlugin>> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Ok(Vec::new()) };
    let mut files: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "json" || x == "py")).collect();
    files.sort();
    let mut plugins = Vec::new();
    for f in &files {
        // a plugin that fails to load (a manifest refused, a .py with a syntax error or a missing module: it may
        // be a helper) is left out with its reason; it must not stop every command
        match if f.extension().is_some_and(|x| x == "py") { hook(f) } else { parse(f).map(Some) } {
            Ok(p) => plugins.extend(p),
            Err(e) => eprintln!("vicerpf: skipping plugin {}: {e:#}", f.display()),
        }
    }
    Ok(plugins)
}

/// The Python that runs: `python`, else `python3`. Looked for once; the note for its absence is printed once.
fn python() -> Option<&'static str> {
    static PY: OnceLock<Option<&'static str>> = OnceLock::new();
    *PY.get_or_init(|| {
        let found = ["python", "python3"].into_iter().find(|p| Command::new(p).args(["-c", "import sys; sys.exit(sys.version_info[0] != 3)"]).stdin(Stdio::null()).output().is_ok_and(|o| o.status.success()));
        if found.is_none() {
            eprintln!("vicerpf: no Python found (python, python3): the Python hooks in the plugins folder are skipped");
        }
        found
    })
}

/// One Python hook: asks the runner for its names, then makes the command plugin of them.
fn hook(path: &Path) -> Result<Option<CommandPlugin>> {
    if !path.is_file() {
        return Ok(None);
    }
    let Some(py) = python() else { return Ok(None) };
    // the runner runs in the hook's folder: a path relative to the cwd would be wrong there
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let path = abs.as_path();
    let dir = path.parent().unwrap_or(Path::new("."));
    let argv = |mode: &str| [py, "-c", HOOK_RUNNER, &path.to_string_lossy(), mode].map(String::from).to_vec();
    let mut v: serde_json::Value = serde_json::from_slice(&run(dir, &argv("info"), "", b"", None)?).context("the runner's answer is not JSON")?;
    if v["hook"] != true {
        return Ok(None);
    }
    v["name"] = path.file_stem().unwrap_or_default().to_string_lossy().into();
    v["convert"] = argv("convert").into();
    v["back"] = if v["back"] == true { argv("back").into() } else { Vec::<String>::new().into() };
    from_value(path, &v).map(Some)
}

/// One manifest.
fn parse(path: &Path) -> Result<CommandPlugin> {
    from_value(path, &serde_json::from_slice(&std::fs::read(path)?).context("not JSON")?)
}

fn from_value(path: &Path, v: &serde_json::Value) -> Result<CommandPlugin> {
    let string = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let list = |k: &str| -> Vec<String> { v[k].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect() };
    let magic_hex = string("magic");
    ensure!(magic_hex.len() % 2 == 0 && magic_hex.is_ascii(), "magic: hex digits");
    let magic = (0..magic_hex.len()).step_by(2).map(|i| u8::from_str_radix(&magic_hex[i..i + 2], 16)).collect::<std::result::Result<Vec<u8>, _>>().context("magic: hex digits")?;
    let p = CommandPlugin {
        name: string("name"),
        dir: path.parent().unwrap_or(Path::new(".")).to_path_buf(),
        glob: string("match"),
        magic,
        ext: string("ext"),
        convert: list("convert"),
        back: list("back"),
    };
    if p.name.is_empty() || p.ext.is_empty() || p.convert.is_empty() {
        bail!("name, ext and convert are needed");
    }
    ensure!(!p.glob.is_empty() || !p.magic.is_empty(), "match or magic is needed");
    // a converted file is found by the text after the last dot of its name
    ensure!(!p.ext.contains(['.', '/', '\\']), "ext {:?}: the extension has no dot in it, and no / or \\ (`obj`, not `.obj` or `lf.txt`)", p.ext);
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob("*.zdr", "picador_wheel.ZDR"));
        assert!(glob("pic?dor*", "picador.zft"));
        assert!(!glob("*.zdr", "picador.zft"));
        assert!(glob("*", ""));
    }

    #[test]
    fn a_python_hook_converts_and_back() {
        let dir = std::env::temp_dir().join(format!("vicerpf-hook-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("up.py"), "MATCH = '*.txt'\nEXT = 'up'\nMAGIC = b'ab'\ndef convert(name, data):\n    print('noise')\n    return name.encode() + b':' + data.upper()\ndef back(name, original, data):\n    return original[:1] + data.lower()\n").unwrap();
        std::fs::write(dir.join("bad.py"), "MATCH = '*.bad'\nEXT = 'x'\ndef convert(name, data):\n    raise ValueError('no good')\n").unwrap();
        std::fs::write(dir.join("helper.py"), "X = 1\n").unwrap();
        std::fs::write(dir.join("helper2.py"), "def convert(d):\n    return d\n").unwrap();
        std::fs::write(dir.join("broken.py"), "import missing_module_xyz\n").unwrap();
        std::fs::write(dir.join("fd.py"), "import os\nMATCH = '*.fd'\nEXT = 'x'\nMAGIC = 'ab'\ndef convert(name, data):\n    os.write(1, b'JUNK')\n    return b'ok'\n").unwrap();
        let p = load(&dir).unwrap();
        if python().is_none() {
            eprintln!("no Python on this machine: the hook test is skipped");
            assert!(p.is_empty());
        } else {
            assert_eq!(p.len(), 3, "helpers and a broken file are left alone");
            let (bad, fd, up) = (&p[0], &p[1], &p[2]);
            assert!(fd.handles("a.fd", b"ab") && fd.convert("a.fd", b"").unwrap() == b"ok", "fd 1 is not the result");
            assert!(up.handles("a.txt", b"abc") && !up.handles("a.txt", b"xbc") && !up.handles("a.zdr", b"abc"));
            assert_eq!(up.convert("a.txt", b"abc").unwrap(), b"a.txt:ABC");
            assert_eq!(up.back("a.txt", b"Q", b"XYZ").unwrap().unwrap(), b"Qxyz");
            assert!(bad.back("a.bad", b"", b"").is_none());
            let e = format!("{:#}", bad.convert("a.bad", b"").unwrap_err());
            assert!(e.contains("ValueError: no good"), "{e}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A hook is read, not run: a helper's top-level code does nothing when the folder is looked at.
    #[test]
    fn a_py_is_read_and_not_run() {
        if python().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("vicerpf-hook-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ran = dir.join("RAN.txt");
        let touch = format!("open({:?}, 'w').write('ran')\n", ran.to_string_lossy());
        // a helper that writes a file when run, and a hook that does the same before it defines its names
        std::fs::write(dir.join("helper.py"), format!("{touch}X = 1\n")).unwrap();
        std::fs::write(dir.join("hook.py"), format!("{touch}MATCH = '*.txt'\nEXT: str = 'up'\ndef convert(name, data):\n    return data\n")).unwrap();
        // names that are not literals, and a convert that is not at the top level: not hooks
        std::fs::write(dir.join("computed.py"), format!("{touch}MATCH = '*.' + 'txt'\nEXT = 'x'\ndef convert(name, data):\n    return data\n")).unwrap();
        std::fs::write(dir.join("nested.py"), format!("{touch}MATCH = '*.txt'\nEXT = 'x'\nif True:\n    def convert(name, data):\n        return data\n")).unwrap();
        let p = load(&dir).unwrap();
        assert_eq!(p.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["hook"]);
        assert!(!ran.exists(), "the folder was looked at and a file ran");
        // it runs when it converts
        assert_eq!(p[0].convert("a.txt", b"x").unwrap(), b"x");
        assert!(ran.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_extension_has_no_dot() {
        let v = |ext: &str| serde_json::json!({ "name": "t", "match": "*.zdr", "ext": ext, "convert": ["x"] });
        assert!(from_value(Path::new("a.json"), &v("obj")).is_ok());
        for bad in [".obj", "lf.txt", "a/b", "a\\b"] {
            let e = format!("{:#}", from_value(Path::new("a.json"), &v(bad)).err().unwrap());
            assert!(e.contains("no dot"), "{e}");
        }
    }

    #[test]
    fn manifests_parse() {
        let dir = std::env::temp_dir().join(format!("vicerpf-plugin-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.json"), r#"{ "name": "t", "match": "*.zdr", "magic": "4d5a", "ext": "obj", "convert": ["python", "x.py"], "back": [] }"#).unwrap();
        // a manifest that is refused is left out, not an error for the folder
        std::fs::write(dir.join("b.json"), r#"{ "name": "d", "match": "*.zdr", "ext": "lf.txt", "convert": ["x"] }"#).unwrap();
        let p = load(&dir).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].name.as_str(), p[0].ext.as_str(), p[0].magic.as_slice(), p[0].convert.len()), ("t", "obj", &b"MZ"[..], 2));
        assert!(p[0].handles("a.zdr", b"MZ..") && !p[0].handles("a.zdr", b"..") && p[0].back("a", b"", b"").is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
