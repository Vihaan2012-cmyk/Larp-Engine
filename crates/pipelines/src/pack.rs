//! One pack file of records `{tag, key, length, checksum, bytes}`, appended to and indexed by reading the
//! headers only. A record a kill cut short ends the index; bytes are checked when read.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

/// A program's DXIL, by program key.
pub const DXIL: [u8; 4] = *b"DXIL";
/// What the driver made of a pipeline (its cached blob), by pipeline key.
pub const BLOB: [u8; 4] = *b"BLOB";
/// How long a pipeline took the driver (milliseconds, u32), by record key: the next prepare goes quickest first.
pub const TIME: [u8; 4] = *b"TIME";
/// A pipeline or program that could not be built, and why: not tried again until its key changes.
pub const FAIL: [u8; 4] = *b"FAIL";
/// The literal samplers programs build from constants: (slot, the console's four sampler words) each.
pub const SAMPLERS: [u8; 4] = *b"LSMP";

pub fn samplers_bytes(s: &std::collections::BTreeMap<u32, [u32; 4]>) -> Vec<u8> {
    s.iter().flat_map(|(slot, w)| std::iter::once(*slot).chain(w.iter().copied())).flat_map(u32::to_le_bytes).collect()
}

pub fn samplers(b: &[u8]) -> std::collections::BTreeMap<u32, [u32; 4]> {
    b.chunks_exact(20)
        .map(|c| {
            let w = |k: usize| u32::from_le_bytes([c[4 * k], c[4 * k + 1], c[4 * k + 2], c[4 * k + 3]]);
            (w(0), [w(1), w(2), w(3), w(4)])
        })
        .collect()
}

const HEADER: usize = 4 + 8 + 4 + 4;

pub struct Pack {
    file: Mutex<File>,
    writer: Mutex<BufWriter<File>>,
    index: Mutex<HashMap<([u8; 4], u64), (u64, u32, u32)>>,
    end: Mutex<u64>,
    /// Records looked up or added since opening: what `compact` keeps.
    used: Mutex<HashSet<([u8; 4], u64)>>,
}

fn checksum(bytes: &[u8]) -> u32 {
    let h = crate::list::fnv(bytes);
    (h ^ (h >> 32)) as u32
}

impl Pack {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        Self::open_as(path, true)
    }

    /// Without writing: safe beside a build that is adding to the pack (`put` then fails).
    pub fn open_read(path: &Path) -> std::io::Result<Self> {
        Self::open_as(path, false)
    }

    fn open_as(path: &Path, write: bool) -> std::io::Result<Self> {
        let mut f = OpenOptions::new().read(true).write(write).create(write).truncate(false).open(path)?;
        let size = f.metadata()?.len();
        let mut index = HashMap::new();
        let mut at = 0u64;
        let mut head = [0u8; HEADER];
        loop {
            if at + HEADER as u64 > size || f.read_exact(&mut head).is_err() {
                break;
            }
            let tag: [u8; 4] = head[..4].try_into().unwrap();
            let key = u64::from_le_bytes(head[4..12].try_into().unwrap());
            let len = u32::from_le_bytes(head[12..16].try_into().unwrap());
            let sum = u32::from_le_bytes(head[16..20].try_into().unwrap());
            let start = at + HEADER as u64;
            if start + len as u64 > size {
                break;
            }
            index.insert((tag, key), (start, len, sum));
            at = start + len as u64;
            f.seek(SeekFrom::Start(at))?;
        }
        let w = if write {
            f.set_len(at)?;
            let mut w = OpenOptions::new().write(true).open(path)?;
            w.seek(SeekFrom::Start(at))?;
            w
        } else {
            OpenOptions::new().read(true).open(path)?
        };
        Ok(Self { file: Mutex::new(f), writer: Mutex::new(BufWriter::with_capacity(8 << 20, w)), index: Mutex::new(index), end: Mutex::new(at), used: Mutex::new(HashSet::new()) })
    }

    pub fn has(&self, tag: [u8; 4], key: u64) -> bool {
        let found = self.index.lock().unwrap().contains_key(&(tag, key));
        if found {
            self.used.lock().unwrap().insert((tag, key));
        }
        found
    }

    pub fn len(&self) -> usize {
        self.index.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A record's bytes, if it is whole.
    pub fn get(&self, tag: [u8; 4], key: u64) -> Option<Vec<u8>> {
        let (at, len, sum) = *self.index.lock().unwrap().get(&(tag, key))?;
        self.used.lock().unwrap().insert((tag, key));
        self.writer.lock().unwrap().flush().ok()?;
        let mut f = self.file.lock().unwrap();
        f.seek(SeekFrom::Start(at)).ok()?;
        let mut out = vec![0u8; len as usize];
        f.read_exact(&mut out).ok()?;
        (checksum(&out) == sum).then_some(out)
    }

    pub fn put(&self, tag: [u8; 4], key: u64, bytes: &[u8]) -> std::io::Result<()> {
        let sum = checksum(bytes);
        let mut w = self.writer.lock().unwrap();
        w.write_all(&tag)?;
        w.write_all(&key.to_le_bytes())?;
        w.write_all(&(bytes.len() as u32).to_le_bytes())?;
        w.write_all(&sum.to_le_bytes())?;
        w.write_all(bytes)?;
        let mut end = self.end.lock().unwrap();
        let start = *end + HEADER as u64;
        *end = start + bytes.len() as u64;
        self.index.lock().unwrap().insert((tag, key), (start, bytes.len() as u32, sum));
        self.used.lock().unwrap().insert((tag, key));
        Ok(())
    }

    pub fn flush(&self) -> std::io::Result<()> {
        self.writer.lock().unwrap().flush()
    }

    /// Counts every record with tag `tag` as used (kept by `compact` even when this build did not look at it).
    pub fn keep_tag(&self, tag: [u8; 4]) {
        let keys: Vec<([u8; 4], u64)> = self.index.lock().unwrap().keys().filter(|(t, _)| *t == tag).copied().collect();
        self.used.lock().unwrap().extend(keys);
    }

    /// When most of the file is records nothing used since opening (made by older compilers or drivers),
    /// writes the used ones to a new file in its place, record by record. Returns the bytes saved.
    pub fn compact(self, path: &Path) -> std::io::Result<u64> {
        self.compact_when(path, false)
    }

    /// As `compact`, also when the unused records are less than half of the file (`always`).
    pub fn compact_when(self, path: &Path, always: bool) -> std::io::Result<u64> {
        self.flush()?;
        let used = self.used.into_inner().unwrap();
        let index = self.index.into_inner().unwrap();
        let end = self.end.into_inner().unwrap();
        let live: u64 = used.iter().filter_map(|k| index.get(k)).map(|&(_, len, _)| HEADER as u64 + len as u64).sum();
        if live * 2 > end && !(always && live < end) {
            return Ok(0);
        }
        let mut keep: Vec<(&([u8; 4], u64), &(u64, u32, u32))> = index.iter().filter(|(k, _)| used.contains(k)).collect();
        keep.sort_by_key(|(_, v)| v.0);
        let fresh = path.with_extension("pack.new");
        {
            let mut f = self.file.into_inner().unwrap();
            let mut out = BufWriter::with_capacity(8 << 20, File::create(&fresh)?);
            let mut bytes = Vec::new();
            for (&(tag, key), &(at, len, sum)) in keep {
                bytes.resize(len as usize, 0);
                f.seek(SeekFrom::Start(at))?;
                f.read_exact(&mut bytes)?;
                out.write_all(&tag)?;
                out.write_all(&key.to_le_bytes())?;
                out.write_all(&len.to_le_bytes())?;
                out.write_all(&sum.to_le_bytes())?;
                out.write_all(&bytes)?;
            }
            out.flush()?;
        }
        drop(self.writer);
        std::fs::rename(&fresh, path)?;
        Ok(end - live)
    }
}
