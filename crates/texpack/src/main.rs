//! Makes the texture pack before play: every texture dictionary (`.ztd`) in the game's archives, read with
//! vicerpf (keys from the game's own executable), and every texture store (`.ttpf`, `store`) beside them;
//! each texture's PC texels out of its console layout, by the key the runtime computes when the game makes
//! that texture (`textures::packed`).
//!
//! `larp-textures [game dir] [pack] [--count] [--jobs=N] [--level=N] [--only=TEXT]`: `--count` reads,
//! checks and compresses without writing; `--level` is zstd's (default 3); `--only` takes archives and stores
//! whose path holds TEXT. What the pack holds already is not made again.
//!
//! The dictionary layout (pgDictionary, grcTexture fields) is vicerpf's (`src/texture.rs`, MIT, Ethan Aldrich).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use pipelines::pack::Pack;
use rayon::prelude::*;
use textures::packed;
use textures::xg::{Layout, ResourceDesc};
use vicerpf_core::exe::Exe;
use vicerpf_core::platform::Platform;
use vicerpf_core::rpf::{Archive, Entry, Source};

mod store;

/// Where the time goes, summed over threads.
#[derive(Clone, Copy)]
enum Stage {
    Read,
    Zlib,
    BcPack,
    Hash,
    Convert,
    Compress,
    Write,
    Dictionary,
}

const STAGES: [(&str, Stage); 8] = [
    ("reading", Stage::Read),
    ("zlib", Stage::Zlib),
    ("BCPack", Stage::BcPack),
    ("hashing", Stage::Hash),
    ("converting", Stage::Convert),
    ("zstd", Stage::Compress),
    ("writing", Stage::Write),
    ("dictionaries", Stage::Dictionary),
];

static SPENT: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

fn timed<T>(stage: Stage, f: impl FnOnce() -> T) -> T {
    let at = Instant::now();
    let r = f();
    SPENT[stage as usize].fetch_add(at.elapsed().as_nanos() as u64, Ordering::Relaxed);
    r
}

/// The time each stage took, summed over threads, as shares of their total.
fn stages() -> String {
    let ns: Vec<u64> = SPENT.iter().map(|a| a.load(Ordering::Relaxed)).collect();
    let all = ns.iter().sum::<u64>().max(1);
    STAGES.iter().zip(ns.iter().copied()).filter(|(_, n)| *n > 0).map(|((name, _), n)| format!("{name} {:.0}%", 100.0 * n as f64 / all as f64)).collect::<Vec<_>>().join(", ")
}

/// Reads at most this much at a time (one huge read has bugchecked this PC).
const PIECE: usize = 8 << 20;

/// A file read in pieces. Each thread has its own handle: reads through one synchronous handle take turns.
struct Pieces {
    path: PathBuf,
}

thread_local! {
    static HANDLES: std::cell::RefCell<std::collections::HashMap<PathBuf, std::fs::File>> = Default::default();
}

impl Source for Pieces {
    fn read_at(&self, off: u64, len: usize) -> Result<Vec<u8>> {
        use std::os::windows::fs::FileExt;
        HANDLES.with(|h| {
            let mut handles = h.borrow_mut();
            let file = match handles.entry(self.path.clone()) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => e.insert(std::fs::File::open(&self.path).with_context(|| format!("opening {}", self.path.display()))?),
            };
            let mut out = vec![0u8; len];
            let mut done = 0;
            while done < len {
                let n = (len - done).min(PIECE);
                let got = file.seek_read(&mut out[done..done + n], off + done as u64)?;
                ensure!(got > 0, "the file ends before 0x{:X}", off + done as u64);
                done += got;
            }
            Ok(out)
        })
    }
}

fn open_file_boxed(path: &Path) -> Result<Box<dyn Source>> {
    std::fs::metadata(path).with_context(|| format!("opening {}", path.display()))?;
    Ok(Box::new(Pieces { path: path.to_path_buf() }))
}

fn open_file(path: &Path) -> Result<Arc<dyn Source>> {
    std::fs::metadata(path).with_context(|| format!("opening {}", path.display()))?;
    Ok(Arc::new(Pieces { path: path.to_path_buf() }))
}

/// One texture of a dictionary: its header's fields and its console bytes.
struct Texture {
    width: u32,
    height: u32,
    depth: u32,
    /// 1 a texture or an array, 2 cube maps, 3 a volume.
    kind: u8,
    levels: u32,
    dxgi: u32,
    tile_mode: u8,
    data: Vec<u8>,
}

fn u16_at(d: &[u8], o: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(d.get(o..o + 2).context("read past the end")?.try_into()?))
}
fn u32_at(d: &[u8], o: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(d.get(o..o + 4).context("read past the end")?.try_into()?))
}
fn u64_at(d: &[u8], o: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(d.get(o..o + 8).context("read past the end")?.try_into()?))
}

/// The textures of a decoded `.ztd` entry whose virtual block is `virt` bytes (the physical block follows it).
fn dictionary(platform: &Platform, d: &[u8], virt: usize) -> Result<Vec<Texture>> {
    let v = |p: u64| -> Result<usize> {
        ensure!((0x5000_0000..0x5000_0000 + virt as u64).contains(&p), "pointer 0x{p:x} is not in the virtual block");
        Ok((p - 0x5000_0000) as usize)
    };
    let n = u16_at(d, 0x38)? as usize;
    let list = if n == 0 { 0 } else { v(u64_at(d, 0x30)?)? };
    (0..n)
        .map(|i| {
            let t = v(u64_at(d, list + 8 * i)?)?;
            let code = *d.get(t + 0x3F).context("short texture header")?;
            let elems = u32_at(d, t + 8)? as usize;
            let size = elems.checked_mul(u16_at(d, t + 0xC)? as usize & 0xFFF).context("texture size overflow")?;
            let pixels = u64_at(d, t + 0x18)?;
            ensure!(pixels >= 0x6000_0000, "texture {i}: pixels not in the physical block");
            let at = virt + (pixels - 0x6000_0000) as usize;
            Ok(Texture {
                width: u16_at(d, t + 0x38)? as u32,
                height: u16_at(d, t + 0x3A)? as u32,
                depth: (u16_at(d, t + 0x3C)? as u32).max(1),
                kind: *d.get(t + 0x3E).context("short texture header")?,
                levels: (*d.get(t + 0x42).context("short texture header")? & 0x1F).max(1) as u32,
                dxgi: (platform.format)(code).dxgi,
                tile_mode: *d.get(t + 0x40).context("short texture header")?,
                data: d.get(at..at + size).with_context(|| format!("texture {i}: pixels past the end"))?.to_vec(),
            })
        })
        .collect()
}

const TEXTURE2D: u32 = 3;
const TEXTURE3D: u32 = 4;

/// The description the game gives D3D12 for `t` (console layout `0x100 | tile mode`).
fn describe(t: &Texture) -> ResourceDesc {
    ResourceDesc {
        dimension: if t.kind == 3 { TEXTURE3D } else { TEXTURE2D },
        alignment: 0,
        width: t.width as u64,
        height: t.height,
        depth_or_array_size: t.depth as u16,
        mip_levels: t.levels as u16,
        format: t.dxgi,
        sample_count: 1,
        sample_quality: 0,
        layout: 0x100 | t.tile_mode as u32,
        misc_flags: 0,
    }
}

#[derive(Default)]
struct Tally {
    dictionaries: AtomicU64,
    textures: AtomicU64,
    written: AtomicU64,
    written_bytes: AtomicU64,
    /// The written records' bytes before compression.
    raw_bytes: AtomicU64,
    /// Textures met before in this run or already in the pack (the same bytes in several places).
    had: AtomicU64,
    failed_dictionaries: AtomicU64,
    /// Textures not packed, by why (with an example).
    skipped: Mutex<BTreeMap<String, (u64, String)>>,
    /// Keys taken in this run, sharded.
    seen: Vec<Mutex<HashSet<u64>>>,
    /// Records for the writer thread (none with `--count`); taken away when the work is done, which ends it.
    to_pack: Mutex<Option<std::sync::mpsc::SyncSender<(u64, Vec<u8>)>>>,
}

impl Tally {
    fn skip(&self, why: String, example: impl FnOnce() -> String) {
        let mut s = self.skipped.lock().unwrap_or_else(|e| e.into_inner());
        s.entry(why).or_insert_with(|| (0, example())).0 += 1;
    }

    /// Whether `key` is new to this run and to the pack: false for a texture to leave out.
    fn take(&self, key: u64, pack: Option<&Pack>) -> bool {
        let fresh = self.seen[(key >> 58) as usize].lock().unwrap_or_else(|e| e.into_inner()).insert(key) && !pack.is_some_and(|p| p.has(packed::TAG, key));
        if !fresh {
            self.had.fetch_add(1, Ordering::Relaxed);
        }
        fresh
    }
}

fn arg(name: &str) -> Option<String> {
    std::env::args().find_map(|a| a.strip_prefix(&format!("--{name}=")).map(str::to_string))
}

/// Every file under `dir` with extension `ext` (top level and pack folders), sorted.
fn files_with(dir: &Path, ext: &str) -> Result<Vec<PathBuf>> {
    let mut stack = vec![dir.to_path_buf()];
    let mut files = Vec::new();
    while let Some(d) = stack.pop() {
        for f in std::fs::read_dir(&d)? {
            let p = f?.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)) {
                files.push(p);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// `a` and every archive nested in it, depth first.
fn with_nested(exe: &Exe, a: Archive, out: &mut Vec<Archive>) {
    let inner: Vec<Archive> = a
        .entries
        .iter()
        .filter(|e| a.is_archive(e))
        .filter_map(|e| a.nested(exe, e, &format!("{:016x}", e.name)).map_err(|err| eprintln!("{}/{:016x}: {err:#}", a.label, e.name)).ok())
        .collect();
    out.push(a);
    for i in inner {
        with_nested(exe, i, out);
    }
}

/// A store texture: its bytes decoded from its chunks, then as a dictionary's.
fn pack_stored(st: &store::Store, t: &store::Texture, label: &str, pack: Option<&Pack>, tally: &Tally) -> Result<()> {
    tally.textures.fetch_add(1, Ordering::Relaxed);
    let desc = ResourceDesc {
        dimension: TEXTURE2D,
        alignment: 0,
        width: t.width as u64,
        height: t.height,
        depth_or_array_size: t.array as u16,
        mip_levels: t.levels as u16,
        format: t.dxgi,
        sample_count: 1,
        sample_quality: 0,
        layout: 0x100 | t.swizzle,
        misc_flags: 0,
    };
    let what = || format!("{label}/{:016x}: {}x{}x{} DXGI {} tile mode {} swizzle {} levels {}", t.hash, t.width, t.height, t.array, t.dxgi, t.tile_mode, t.swizzle, t.levels);
    let Some(layout) = Layout::new(&desc) else {
        tally.skip(format!("no console layout (store, DXGI {}, tile mode {})", t.dxgi, t.tile_mode), what);
        return Ok(());
    };
    let bytes = st.read(t.start, layout.size())?;
    let key = timed(Stage::Hash, || packed::key(&bytes, desc.width, desc.height, desc.depth_or_array_size, desc.mip_levels, desc.format));
    if !tally.take(key, pack) {
        return Ok(());
    }
    let Some(record) = timed(Stage::Convert, || packed::record(&layout, &bytes)) else {
        tally.skip("not read from its console layout (store)".into(), what);
        return Ok(());
    };
    keep(pack, key, &record, tally)
}

/// Compresses a record and adds it to the pack (only counts it with `--count`).
fn keep(pack: Option<&Pack>, key: u64, record: &[u8], tally: &Tally) -> Result<()> {
    let stored = timed(Stage::Compress, || packed::pack(record, level())).context("zstd refused a record")?;
    let n = stored.len() as u64;
    let to = tally.to_pack.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let (Some(_), Some(to)) = (pack, to) {
        timed(Stage::Write, || to.send((key, stored))).context("the pack writer stopped")?;
    }
    tally.written.fetch_add(1, Ordering::Relaxed);
    tally.written_bytes.fetch_add(n, Ordering::Relaxed);
    tally.raw_bytes.fetch_add(record.len() as u64, Ordering::Relaxed);
    Ok(())
}

/// zstd's level (`--level=N`, default 3).
fn level() -> i32 {
    static LEVEL: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| arg("level").and_then(|l| l.parse().ok()).unwrap_or(3))
}

fn pack_dictionary(exe: &Exe, a: &Archive, e: &Entry, pack: Option<&Pack>, tally: &Tally) -> Result<()> {
    let d = timed(Stage::Dictionary, || a.read(exe, e))?;
    let texs = dictionary(exe.platform, &d, e.virt as usize)?;
    tally.dictionaries.fetch_add(1, Ordering::Relaxed);
    for t in texs {
        tally.textures.fetch_add(1, Ordering::Relaxed);
        let what = || format!("{}/{:016x}: {}x{}x{} kind {} DXGI {} tile mode {} levels {}", a.label, e.name, t.width, t.height, t.depth, t.kind, t.dxgi, t.tile_mode, t.levels);
        let desc = describe(&t);
        let Some(layout) = Layout::new(&desc) else {
            tally.skip(format!("no console layout (kind {}, DXGI {}, tile mode {})", t.kind, t.dxgi, t.tile_mode), what);
            continue;
        };
        if layout.size() != t.data.len() as u64 {
            tally.skip(format!("layout size differs from the stored bytes (kind {}, tile mode {})", t.kind, t.tile_mode), || format!("{}: layout {} bytes, stored {}", what(), layout.size(), t.data.len()));
            continue;
        }
        let key = packed::key(&t.data, desc.width, desc.height, desc.depth_or_array_size, desc.mip_levels, desc.format);
        if !tally.take(key, pack) {
            continue;
        }
        match packed::record(&layout, &t.data) {
            Some(r) => keep(pack, key, &r, tally)?,
            None => tally.skip("not read from its console layout".into(), what),
        }
    }
    Ok(())
}

/// One piece of work: a dictionary (archive, entry), or a store's texture (store, texture).
enum Job {
    Dictionary(usize, usize),
    Stored(usize, usize),
}

fn bar(total: u64, template: &str) -> indicatif::ProgressBar {
    let b = indicatif::ProgressBar::new(total);
    b.set_style(indicatif::ProgressStyle::with_template(template).unwrap_or_else(|_| indicatif::ProgressStyle::default_bar()).progress_chars("=> "));
    b.enable_steady_tick(std::time::Duration::from_millis(200));
    b
}

fn main() -> Result<()> {
    // SAFETY: lowers this process's priority, so the build never takes the PC from the user.
    unsafe {
        use windows::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass};
        let _ = SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
    }
    let positional: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with("--")).collect();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let game = positional.first().map(PathBuf::from).unwrap_or_else(|| root.join("GTA6.Xbox.v1.0.2.1"));
    let pack_path = positional.get(1).map(PathBuf::from).unwrap_or_else(|| root.join("out/textures.pack"));
    let count_only = std::env::args().any(|a| a == "--count");
    let only = arg("only");
    let wanted = |f: &Path| only.as_ref().is_none_or(|o| f.to_string_lossy().replace('\\', "/").contains(o.as_str()));
    let jobs = arg("jobs").and_then(|j| j.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get() / 2).max(1));
    rayon::ThreadPoolBuilder::new().num_threads(jobs).build_global()?;
    let started = Instant::now();

    let exe_path = game.join("game_scarlett_master.exe");
    let exe_src = open_file(&exe_path)?;
    let exe = Exe::load_with(&|off, len| exe_src.read_at(off, len)).with_context(|| format!("reading {}", exe_path.display()))?;

    let files: Vec<PathBuf> = files_with(&game, "rpf")?.into_iter().filter(|f| wanted(f)).collect();
    let store_files: Vec<PathBuf> = files_with(&game, "ttpf")?.into_iter().filter(|f| wanted(f)).collect();
    let opening = bar((files.len() + store_files.len()) as u64, "opening   [{elapsed_precise}] [{bar:40}] {pos}/{len} archives and stores {msg}");
    let label_of = |f: &Path| f.strip_prefix(&game).unwrap_or(f).to_string_lossy().replace('\\', "/");
    let archives: Vec<Archive> = files
        .par_iter()
        .flat_map_iter(|f| {
            let label = label_of(f);
            let mut out = Vec::new();
            match std::fs::metadata(f).map_err(anyhow::Error::from).and_then(|m| open_file(f).and_then(|src| Archive::open_source(&exe, src, f, 0, m.len(), label.clone()))) {
                Ok(a) => with_nested(&exe, a, &mut out),
                Err(e) => opening.println(format!("{label}: {e:#}")),
            }
            opening.inc(1);
            out
        })
        .collect();
    let stores: Vec<(String, store::Store)> = store_files
        .par_iter()
        .filter_map(|f| {
            let label = label_of(f);
            let s = open_file_boxed(f).and_then(|src| store::Store::open(f, src));
            opening.inc(1);
            s.map_err(|e| opening.println(format!("{label}: {e:#}"))).ok().map(|s| (label, s))
        })
        .collect();
    opening.finish_with_message(format!("({} archives with the nested ones)", archives.len()));

    let mut work: Vec<Job> = archives
        .iter()
        .enumerate()
        .flat_map(|(k, a)| a.entries.iter().enumerate().filter(|(_, e)| e.ty.and_then(|t| exe.ext(t)) == Some("ztd")).map(move |(i, _)| Job::Dictionary(k, i)))
        .collect();
    let dictionaries = work.len();
    work.extend(stores.iter().enumerate().flat_map(|(k, (_, s))| (0..s.textures.len()).map(move |i| Job::Stored(k, i))));

    let pack = if count_only { None } else { Some(Pack::open(&pack_path).with_context(|| format!("opening {}", pack_path.display()))?) };
    // One thread writes the pack, in order, so the others never wait on its lock (a bounded queue between).
    let (to_pack, records) = std::sync::mpsc::sync_channel::<(u64, Vec<u8>)>(256);
    let tally = Tally { seen: (0..64).map(|_| Mutex::default()).collect(), to_pack: Mutex::new(pack.is_some().then_some(to_pack)), ..Tally::default() };
    let packing = bar(
        work.len() as u64,
        "packing   [{elapsed_precise}] [{bar:40}] {percent:>3}% {pos}/{len} dictionaries and stored textures, ETA {eta} {msg}",
    );
    packing.println(format!(
        "{dictionaries} texture dictionaries, {} stored textures in {} stores; {jobs} threads; {}",
        work.len() - dictionaries,
        stores.len(),
        if count_only { "counting only".to_string() } else { format!("pack {} ({} records already)", pack_path.display(), pack.as_ref().map_or(0, |p| p.len())) }
    ));
    let status = |tally: &Tally| {
        let secs = started.elapsed().as_secs_f64().max(0.001);
        let raw = tally.raw_bytes.load(Ordering::Relaxed) as f64;
        format!(
            "| {:.1} GiB packed of {:.1} GiB, {:.0} MB/s, {} repeats | {}",
            tally.written_bytes.load(Ordering::Relaxed) as f64 / f64::from(1 << 30),
            raw / f64::from(1 << 30),
            raw / secs / 1e6,
            tally.had.load(Ordering::Relaxed),
            stages()
        )
    };
    std::thread::scope(|scope| -> Result<()> {
        let writer = scope.spawn(|| -> Result<()> {
            if let Some(p) = &pack {
                for (key, bytes) in records {
                    p.put(packed::TAG, key, &bytes)?;
                }
                p.flush()?;
            }
            Ok(())
        });
        run(&work, &archives, &stores, &exe, pack.as_ref(), &tally, &packing, &status);
        tally.to_pack.lock().unwrap_or_else(|e| e.into_inner()).take();
        writer.join().map_err(|_| anyhow::anyhow!("the pack writer panicked"))?
    })?;
    packing.set_message(status(&tally));
    packing.finish();
    report(&tally, started);
    Ok(())
}

/// Packs every job, the progress bar following.
#[allow(clippy::too_many_arguments)]
fn run(work: &[Job], archives: &[Archive], stores: &[(String, store::Store)], exe: &Exe, pack: Option<&Pack>, tally: &Tally, packing: &indicatif::ProgressBar, status: &(dyn Fn(&Tally) -> String + Sync)) {
    work.par_iter().for_each(|job| {
        match *job {
            Job::Dictionary(k, i) => {
                let (a, e) = (&archives[k], &archives[k].entries[i]);
                if let Err(err) = pack_dictionary(exe, a, e, pack, tally) {
                    tally.failed_dictionaries.fetch_add(1, Ordering::Relaxed);
                    tally.skip(format!("dictionary not read: {}", err.root_cause()), || format!("{}/{:016x}: {err:#}", a.label, e.name));
                }
            }
            Job::Stored(k, i) => {
                let (label, st) = &stores[k];
                let t = &st.textures[i];
                if let Err(err) = pack_stored(st, t, label, pack, tally) {
                    tally.skip(format!("store texture not read: {}", err.root_cause()), || format!("{label}/{:016x}: {err:#}", t.hash));
                }
            }
        }
        packing.inc(1);
        if packing.position() % 256 == 0 {
            packing.set_message(status(tally));
        }
    });
}

/// The totals, the time by stage and what was left out.
fn report(tally: &Tally, started: Instant) {
    println!(
        "{} dictionaries ({} not read), {} textures: {} written ({:.1} GiB, {:.1} GiB before zstd), {} the same as one before ({:.0} s)",
        tally.dictionaries.load(Ordering::Relaxed),
        tally.failed_dictionaries.load(Ordering::Relaxed),
        tally.textures.load(Ordering::Relaxed),
        tally.written.load(Ordering::Relaxed),
        tally.written_bytes.load(Ordering::Relaxed) as f64 / f64::from(1 << 30),
        tally.raw_bytes.load(Ordering::Relaxed) as f64 / f64::from(1 << 30),
        tally.had.load(Ordering::Relaxed),
        started.elapsed().as_secs_f64()
    );
    println!("time by stage (all threads): {}", stages());
    let skipped = tally.skipped.lock().unwrap_or_else(|e| e.into_inner());
    for (why, (n, example)) in skipped.iter() {
        println!("  {n} skipped: {why}\n      e.g. {example}");
    }
}
