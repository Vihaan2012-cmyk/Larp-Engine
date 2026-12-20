//! Key material and cipher tables, read from the user's own `game_scarlett_master.exe` at run time.
//! Nothing from the game is stored in this repository.
//!
//! The game's archive cipher is AES-256 in a table-driven ("white-box"-packaged) form: each key is a
//! 4340-byte blob (u32 magic, 60 round-key words, 16 x 256 output-byte tables) and the input byte
//! tables and T-tables are static data in `.rdata`. See docs/FORMAT.md.
//!
//! No address is fixed: everything is found by its shape in `.rdata`, so other builds load too.
//! - key records `{ u64 id << 32 | flags << 24, u64 blob VA, u64 length }`: AES blobs (flags 2, 4340
//!   bytes, magic 0x4E3B9B8E or 0x2718CE5D) and RSA public keys (flags 5, DER);
//! - the extension table: 19 pointers to short strings, the first "rpf"; the second (types 64 to
//!   115): rows of 52, the first "mrf";
//! - the cipher tables: 16 consecutive 256-byte permutations (input tables), the T-tables after them.
//!   The executable holds several such sets. The one that decrypts, and the fixed IVs of the TOC, are
//!   settled on the first archive opened: the right set and IV turn its first encrypted block into a
//!   chunk directory. The one that encrypts (file data, CTR) is settled on the first encrypted
//!   compressed entry read: it is the set that makes the entry's first chunk inflate.

use anyhow::{bail, ensure, Context, Result};
use crate::platform::{Platform, PLATFORMS, XBOX_SERIES};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub const MAGIC_DEC: u32 = 0x4E3B_9B8E; // key blob for CBC decryption (alg 0x10)
pub const MAGIC_ENC: u32 = 0x2718_CE5D; // key blob for CTR (alg 0x11): the encrypt direction
const BLOB_LEN: u64 = 4340;
const EXT_TYPES: usize = 0x13;

/// One direction's tables: 16 x 256 input bytes and the 16 T-tables after them.
pub struct TableSet {
    pub inb: [[u8; 256]; 16],
    pub t: Vec<[u32; 256]>,
}

pub struct Key {
    pub magic: u32,
    pub rk: [u32; 60],
    pub fin: Vec<[u8; 256]>,
}

/// An RSA public key: big-endian modulus and exponent.
pub struct Rsa {
    pub n: Vec<u8>,
    pub e: Vec<u8>,
}

pub struct Exe {
    rdata: Vec<u8>,
    sets: Vec<usize>, // .rdata offsets of the input-table sets, in address order
    dec: OnceLock<TableSet>,
    enc: OnceLock<TableSet>,
    ivs: Mutex<HashMap<u8, [u8; 16]>>, // TOC IVs by cipher type, as found
    keys: HashMap<u32, Key>,           // flags-2 keys by id
    rsa: HashMap<u32, Rsa>,            // flags-5 keys by id
    exts: Vec<String>,
    /// The platform the executable is built for, named by its extension table.
    pub platform: &'static Platform,
}

fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64le(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// `.rdata` of a PE read through `read(offset, len)`, and its virtual address (image base included).
pub(crate) fn pe_rdata(read: &dyn Fn(u64, usize) -> Result<Vec<u8>>) -> Result<(u64, Vec<u8>)> {
    let head = read(0, 0x1000)?;
    ensure!(head.len() == 0x1000 && &head[..2] == b"MZ", "not a PE file");
    let pe = u32le(&head, 0x3C) as usize;
    ensure!(pe + 0x200 < head.len() && &head[pe..pe + 4] == b"PE\0\0", "not a PE file");
    let sections = u16::from_le_bytes([head[pe + 6], head[pe + 7]]) as usize;
    let opt = u16::from_le_bytes([head[pe + 20], head[pe + 21]]) as usize;
    let image_base = u64le(&head, pe + 24 + 24);
    for i in 0..sections {
        let s = pe + 24 + opt + i * 40;
        if &head[s..s + 6] == b".rdata" {
            let (vsize, va, rsize, raw) = (u32le(&head, s + 8), u32le(&head, s + 12), u32le(&head, s + 16), u32le(&head, s + 20));
            let mut bytes = read(raw as u64, rsize as usize)?;
            ensure!(bytes.len() == rsize as usize, "short .rdata");
            bytes.resize(rsize.max(vsize) as usize, 0);
            return Ok((image_base + va as u64, bytes));
        }
    }
    bail!("no .rdata section")
}

/// The whole image of an executable at `path`, for scans of its code: a PE's sections at their addresses, or a PS5
/// executable's loadable segments (`ps5_image`). Returns the address it starts at (a PE's image base) and its bytes.
pub fn image(path: &Path) -> Result<(u64, Vec<u8>)> {
    let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let read = |o: u64, len: usize| -> Result<Vec<u8>> { Ok(data.get(o as usize..).map_or(&[][..], |d| &d[..len.min(d.len())]).to_vec()) };
    if !data.starts_with(b"MZ") {
        return ps5_image(&read);
    }
    let pe = data.get(0x3C..0x40).map_or(0, |b| u32le(b, 0) as usize);
    ensure!(data.get(pe..pe + 4) == Some(b"PE\0\0"), "not a PE file");
    let h = &data[pe..];
    let (sections, opt) = (u16::from_le_bytes([h[6], h[7]]) as usize, u16::from_le_bytes([h[20], h[21]]) as usize);
    let (base, size) = (u64le(h, 24 + 24), u32le(h, 24 + 56) as usize);
    ensure!(size <= 1 << 31, "a PE image of {size} bytes");
    let mut img = vec![0u8; size];
    // the headers too: the data directories (the function table) are read from them
    let head = (u32le(h, 24 + 60) as usize).min(size).min(data.len());
    img[..head].copy_from_slice(&data[..head]);
    for i in 0..sections {
        let s = 24 + opt + i * 40;
        let (va, rsize, raw) = (u32le(h, s + 12) as usize, u32le(h, s + 16) as usize, u32le(h, s + 20) as usize);
        let n = rsize.min(size.saturating_sub(va)).min(data.len().saturating_sub(raw));
        img[va..va + n].copy_from_slice(&data[raw..raw + n]);
    }
    Ok((base, img))
}

/// A PS5 executable (`eboot.bin`) read through `read(offset, len)`, as `elf_image` reads its ELF: a plain ELF as it is,
/// or the ELF inside a signed one (SELF, magic 0x5414F5EE; 0x4F153D1D is the PS4's). A SELF holds the ELF's header and
/// program headers after its own segment table, and each program header's bytes in the segment whose flags name it
/// (bits 20 and up, with 0x800 set). Only segments stored as they are (neither flag 0x2, encrypted, nor 0x8, deflated)
/// are read; vicerpf does not decrypt an executable.
pub(crate) fn ps5_image(read: &dyn Fn(u64, usize) -> Result<Vec<u8>>) -> Result<(u64, Vec<u8>)> {
    let head = read(0, 0x20)?;
    ensure!(head.len() == 0x20, "not a PS5 executable");
    let magic = u32::from_be_bytes(head[..4].try_into().unwrap());
    if magic == 0x7F45_4C46 {
        return elf_image(read);
    }
    ensure!(magic == 0x5414_F5EE || magic == 0x4F15_3D1D, "not a PS5 executable (an ELF or a SELF)");
    let n = u16::from_le_bytes([head[0x18], head[0x19]]) as usize;
    let table = read(0x20, 0x20 * n)?;
    ensure!(table.len() == 0x20 * n, "a SELF cut short");
    let elf = 0x20 + 0x20 * n as u64;
    let eh = read(elf, 64)?;
    ensure!(eh.len() == 64 && &eh[..4] == b"\x7FELF", "a SELF without an ELF header after its segments");
    let (phoff, phent, phnum) = (u64le(&eh, 0x20), u16::from_le_bytes([eh[0x36], eh[0x37]]) as u64, u16::from_le_bytes([eh[0x38], eh[0x39]]) as usize);
    let ph = read(elf + phoff, (phent as usize) * phnum)?;
    // (the ELF's file range of a program header, where its bytes are in the SELF)
    let mut map: Vec<(u64, u64, u64)> = Vec::new();
    for i in 0..n {
        let s = &table[0x20 * i..0x20 * i + 0x20];
        let (flags, off, size) = (u64le(s, 0), u64le(s, 8), u64le(s, 16));
        if flags & 0x800 == 0 {
            continue;
        }
        let k = (flags >> 20 & 0xFFF) as usize;
        ensure!(k < phnum, "a SELF segment for program header {k} of {phnum}");
        ensure!(flags & 0xA == 0, "the executable's segment {i} is encrypted or compressed (flags 0x{flags:x}): it must be the decrypted eboot.bin");
        let p = &ph[k * phent as usize..];
        map.push((u64le(p, 8), size.min(u64le(p, 32)), off));
    }
    let first = map.iter().map(|m| m.0).min().unwrap_or(u64::MAX);
    let elf_read = |o: u64, len: usize| -> Result<Vec<u8>> {
        if o + len as u64 <= first {
            return read(elf + o, len);
        }
        let &(start, _, at) = map.iter().find(|m| o >= m.0 && o + len as u64 <= m.0 + m.1).with_context(|| format!("ELF bytes 0x{o:x} to 0x{:x} are in no segment of the SELF", o + len as u64))?;
        read(at + (o - start), len)
    };
    elf_image(&elf_read)
}

/// The loadable segments of a decrypted ELF (a PS5 `eboot.bin`) read through `read(offset, len)`, as one image
/// from the lowest segment's virtual address, with its R_X86_64_RELATIVE relocations applied: the key records'
/// pointers are relocations, 0 in the file. A signed eboot is not an ELF and is refused.
pub(crate) fn elf_image(read: &dyn Fn(u64, usize) -> Result<Vec<u8>>) -> Result<(u64, Vec<u8>)> {
    let head = read(0, 64)?;
    ensure!(head.len() == 64 && &head[..4] == b"\x7FELF", "not an ELF file (a PS5 eboot.bin must be the decrypted one)");
    ensure!(head[4] == 2 && head[5] == 1, "not a 64-bit little-endian ELF");
    let (phoff, phent, phnum) = (u64le(&head, 0x20), u16::from_le_bytes([head[0x36], head[0x37]]) as usize, u16::from_le_bytes([head[0x38], head[0x39]]) as usize);
    ensure!(phent >= 56 && phnum > 0, "an ELF without program headers");
    let ph = read(phoff, phent * phnum)?;
    let seg = |i: usize| -> (u32, u64, u64, u64, u64) {
        let p = i * phent;
        (u32le(&ph, p), u64le(&ph, p + 8), u64le(&ph, p + 16), u64le(&ph, p + 32), u64le(&ph, p + 40))
    };
    let loads: Vec<_> = (0..phnum).map(seg).filter(|s| s.0 == 1 && s.4 > 0).collect();
    ensure!(!loads.is_empty(), "an ELF without loadable segments");
    let lo = loads.iter().map(|s| s.2).min().unwrap();
    let hi = loads.iter().map(|s| s.2 + s.4).max().unwrap();
    ensure!(hi - lo <= 1 << 32, "an ELF image of {} bytes", hi - lo);
    let mut img = vec![0u8; (hi - lo) as usize];
    for &(_, off, va, filesz, memsz) in &loads {
        let n = filesz.min(memsz) as usize;
        let b = read(off, n)?;
        ensure!(b.len() == n, "an ELF segment past the end of the file");
        img[(va - lo) as usize..(va - lo) as usize + n].copy_from_slice(&b);
    }
    // the dynamic segment: DT_RELA (7) and DT_RELASZ (8), the relocations at a virtual address of the image
    if let Some(&(_, off, _, filesz, _)) = (0..phnum).map(seg).collect::<Vec<_>>().iter().find(|s| s.0 == 2) {
        let dynamic = read(off, filesz as usize)?;
        let (mut rela, mut size) = (None, 0);
        for e in dynamic.chunks_exact(16) {
            match u64le(e, 0) {
                0 => break,
                7 => rela = Some(u64le(e, 8)),
                8 => size = u64le(e, 8) as usize,
                _ => {}
            }
        }
        if let Some(at) = rela {
            let o = at.checked_sub(lo).map(|o| o as usize).filter(|&o| o + size <= img.len()).context("ELF relocations outside the image")?;
            let rel = img[o..o + size].to_vec();
            for r in rel.chunks_exact(24) {
                let (target, kind, addend) = (u64le(r, 0), u64le(r, 8) as u32, u64le(r, 16));
                // R_X86_64_RELATIVE: the image's base (0 here: addresses are the ELF's own) plus the addend
                if kind == 8 {
                    if let Some(t) = target.checked_sub(lo).map(|t| t as usize).filter(|&t| t + 8 <= img.len()) {
                        img[t..t + 8].copy_from_slice(&addend.to_le_bytes());
                    }
                }
            }
        }
    }
    Ok((lo, img))
}

/// Whether the 16 rows of 256 bytes at `o` are each a permutation of 0..=255.
fn permutations(b: &[u8], o: usize) -> bool {
    o + 16 * 256 <= b.len()
        && (0..16).all(|r| {
            let mut seen = [0u64; 4];
            b[o + r * 256..o + (r + 1) * 256].iter().all(|&x| {
                let (w, bit) = ((x >> 6) as usize, 1u64 << (x & 63));
                let new = seen[w] & bit == 0;
                seen[w] |= bit;
                new
            })
        })
}

/// The modulus and exponent of a DER SubjectPublicKeyInfo (or bare RSAPublicKey).
fn parse_rsa(der: &[u8]) -> Option<Rsa> {
    fn int(b: &[u8], at: usize) -> Option<(Vec<u8>, usize)> {
        if *b.get(at)? != 2 {
            return None;
        }
        let (len, hdr) = match *b.get(at + 1)? {
            l if l < 0x80 => (l as usize, 2),
            0x81 => (*b.get(at + 2)? as usize, 3),
            0x82 => (u16::from_be_bytes([*b.get(at + 2)?, *b.get(at + 3)?]) as usize, 4),
            _ => return None,
        };
        let v = b.get(at + hdr..at + hdr + len)?;
        let v = v.strip_prefix(&[0]).unwrap_or(v);
        Some((v.to_vec(), at + hdr + len))
    }
    // the modulus is the first long INTEGER; the exponent follows it
    let start = (0..der.len().saturating_sub(4)).find(|&i| der[i] == 2 && der[i + 1] == 0x82 && u16::from_be_bytes([der[i + 2], der[i + 3]]) >= 0x81)?;
    let (n, next) = int(der, start)?;
    let (e, _) = int(der, next)?;
    (n.len() >= 128).then_some(Rsa { n, e })
}

/// Key records, RSA keys and the offsets of the cipher tables' input sets.
pub type Found = (HashMap<u32, Key>, HashMap<u32, Rsa>, Vec<usize>);

/// The keys and cipher tables of an Xbox Series executable's `.rdata` (at `va`), found by their shapes.
pub(crate) fn scan(va: u64, rd: &[u8]) -> Result<Found> {
    scan_for(va, rd, 0x1000_0001)
}

/// The PS5's: its archives' key is 0x10000005 (TOC cipher type 3).
pub(crate) fn scan_ps5(va: u64, rd: &[u8]) -> Result<Found> {
    scan_for(va, rd, 0x1000_0005)
}

/// `scan`, the executable's archive key being `root`.
fn scan_for(va: u64, rd: &[u8], root: u32) -> Result<Found> {
    let at = |addr: u64, len: usize| -> Option<&[u8]> {
        let o = addr.checked_sub(va)? as usize;
        rd.get(o..o.checked_add(len)?)
    };
    // key records
    let (mut keys, mut rsa) = (HashMap::new(), HashMap::new());
    for o in (0..rd.len().saturating_sub(24)).step_by(8) {
        let (tag, blob, len) = (u64le(rd, o), u64le(rd, o + 8), u64le(rd, o + 16));
        let (id, flags) = ((tag >> 32) as u32, (tag >> 24) & 0xFF);
        if tag & 0xFF_FFFF != 0 {
            continue;
        }
        if flags == 2 && len == BLOB_LEN {
            let Some(b) = at(blob, BLOB_LEN as usize) else { continue };
            let magic = u32le(b, 0);
            if magic == MAGIC_DEC || magic == MAGIC_ENC {
                keys.insert(id, Key {
                    magic,
                    rk: std::array::from_fn(|w| u32le(b, 4 + w * 4)),
                    fin: (0..16).map(|t| b[244 + t * 256..244 + (t + 1) * 256].try_into().unwrap()).collect(),
                });
            }
        } else if flags == 5 && (128..=1024).contains(&len) {
            if let Some(k) = at(blob, len as usize).filter(|b| b[0] == 0x30).and_then(parse_rsa) {
                rsa.insert(id, k);
            }
        }
    }
    ensure!(keys.contains_key(&root), "no archive keys found (not a GTA VI executable?)");
    // the input-table sets (16-byte aligned; key blobs' own tables are not)
    let mut sets = Vec::new();
    let mut o = 0;
    while o + 0x1000 + 16 * 1024 <= rd.len() {
        if permutations(rd, o) {
            sets.push(o);
            o += 0x1000;
        } else {
            o += 16;
        }
    }
    ensure!(sets.len() >= 2, "no cipher tables found");
    Ok((keys, rsa, sets))
}

impl Exe {
    pub fn load(path: &Path) -> Result<Exe> {
        use std::io::{Read, Seek, SeekFrom};
        let f = std::cell::RefCell::new(std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?);
        let read = |off: u64, len: usize| -> Result<Vec<u8>> {
            let mut f = f.borrow_mut();
            f.seek(SeekFrom::Start(off))?;
            let mut b = vec![0u8; len];
            f.read_exact(&mut b)?;
            Ok(b)
        };
        Exe::load_with(&read).with_context(|| format!("reading {}", path.display()))
    }

    /// The keys and tables of the executable read through `read(offset, len)` (the web build reads a
    /// browser `File`).
    pub fn load_with(read: &dyn Fn(u64, usize) -> Result<Vec<u8>>) -> Result<Exe> {
        Exe::load_with_in(&PLATFORMS, read)
    }

    /// `load_with` for the executables of `platforms`: the container is read as the first platform that
    /// can read it does, and the extension table then names the platform.
    pub(crate) fn load_with_in(platforms: &[&'static Platform], read: &dyn Fn(u64, usize) -> Result<Vec<u8>>) -> Result<Exe> {
        let mut first = None;
        let found = platforms.iter().find_map(|p| match (p.rdata)(read) {
            Ok(r) => Some(r),
            Err(e) => {
                first.get_or_insert(e);
                None
            }
        });
        let (va, rd) = found.ok_or_else(|| {
            first.unwrap_or_else(|| anyhow::anyhow!("no platform")).context(
                "not an executable of a platform vicerpf knows (core/src/platform.rs lists them; a new one goes there)",
            )
        })?;
        let at = |addr: u64, len: usize| -> Option<&[u8]> {
            let o = addr.checked_sub(va)? as usize;
            rd.get(o..o.checked_add(len)?)
        };
        // the extension table, whose first letters name the platform
        let short = |p: u64| -> Option<String> {
            let b = at(p, 8)?;
            let n = b.iter().position(|&c| c == 0)?;
            (2..=6).contains(&n).then(|| String::from_utf8_lossy(&b[..n]).into_owned())
        };
        let mut exts = (0..rd.len().saturating_sub(EXT_TYPES * 8))
            .step_by(8)
            .find_map(|o| {
                if short(u64le(&rd, o)).as_deref() != Some("rpf") {
                    return None;
                }
                (0..EXT_TYPES).map(|t| short(u64le(&rd, o + t * 8))).collect::<Option<Vec<_>>>()
            })
            .context("no file type table found (not a GTA VI executable?)")?;
        // the second extension table (types 64 to 115): rows of 52 pointers, one row a platform, each
        // starting "mrf"; this executable's row is the one whose type-73 extension starts with the
        // letter type 1's does. Without it these types have no extension, as before.
        let word = |p: u64| -> Option<String> {
            let b = at(p, 16)?;
            let n = b.iter().position(|&c| c == 0)?;
            (2..=10).contains(&n).then(|| String::from_utf8_lossy(&b[..n]).into_owned())
        };
        let second = (0..rd.len().saturating_sub(52 * 8)).step_by(8).find_map(|o| {
            if word(u64le(&rd, o)).as_deref() != Some("mrf") {
                return None;
            }
            let row = (0..52).map(|t| word(u64le(&rd, o + t * 8))).collect::<Option<Vec<_>>>()?;
            (row[9].as_bytes()[0] == exts[1].as_bytes()[0]).then_some(row)
        });
        if let Some(row) = second {
            exts.resize(64, String::new());
            exts.extend(row);
        }
        let platform = crate::platform::by_letter_in(platforms, exts[1].as_bytes()[0]).with_context(|| format!("the executable's file type 1 is .{}", exts[1]))?;
        let (keys, rsa, sets) = (platform.keys)(va, &rd)?;
        Ok(Exe { rdata: rd, sets, dec: OnceLock::new(), enc: OnceLock::new(), ivs: Mutex::new(HashMap::new()), keys, rsa, exts, platform })
    }

    fn table_set(&self, o: usize) -> TableSet {
        let rd = &self.rdata;
        TableSet {
            inb: std::array::from_fn(|i| rd[o + i * 256..o + (i + 1) * 256].try_into().unwrap()),
            t: (0..16).map(|i| std::array::from_fn(|j| u32le(rd, o + 0x1000 + i * 1024 + j * 4))).collect(),
        }
    }

    /// The decrypting tables: settled by the first TOC decrypted (`toc_iv`), else the first set.
    pub fn dec(&self) -> &TableSet {
        self.dec.get_or_init(|| self.table_set(self.sets[0]))
    }

    /// The encrypting tables: settled by `settle_enc`, else the set 0xA000 bytes after the decrypting
    /// one (as in 1.0.2.1).
    pub fn enc(&self) -> &TableSet {
        self.enc.get_or_init(|| {
            let d = self.sets.iter().position(|&o| self.table_set(o).inb == self.dec().inb).unwrap_or(0);
            let guess = self.sets.iter().find(|&&o| o == self.sets[d] + 0xA000).copied().unwrap_or(self.sets[(d + 1) % self.sets.len()]);
            self.table_set(guess)
        })
    }

    /// Settles the encrypting tables, unless done: the first set for which `works` holds.
    pub fn settle_enc(&self, works: impl Fn(&TableSet) -> bool) {
        if self.enc.get().is_some() {
            return;
        }
        if let Some(t) = self.sets.iter().map(|&o| self.table_set(o)).find(|t| works(t)) {
            let _ = self.enc.set(t);
        }
    }

    /// The fixed IV of TOC cipher type `ty`, whose first encrypted block is `c0`: the 16 bytes of
    /// `.rdata` that turn it into the start of a chunk directory ({ id, 0, offset 0 }, { id, 0, offset }).
    pub fn toc_iv(&self, ty: u8, key: &Key, c0: &[u8; 16]) -> Result<[u8; 16]> {
        let mut ivs = self.ivs.lock().unwrap();
        if let Some(iv) = ivs.get(&ty) {
            return Ok(*iv);
        }
        let plausible = |p: &[u8]| {
            let (id0, id1) = (u16::from_le_bytes([p[0], p[1]]), u16::from_le_bytes([p[8], p[9]]));
            let off1 = u32le(p, 12);
            (1..=32).contains(&id0) && (1..=32).contains(&id1) && p[2..8].iter().all(|&b| b == 0) && p[10..12] == [0, 0]
                && off1 > 0 && off1 < 0x1000 && off1 % 8 == 0
        };
        let candidates: Vec<Option<usize>> = if self.dec.get().is_some() { vec![None] } else { self.sets.iter().map(|&o| Some(o)).collect() };
        for cand in candidates {
            let built = cand.map(|o| self.table_set(o));
            let t = built.as_ref().unwrap_or_else(|| self.dec());
            let mut d = *c0;
            crate::crypto::cbc_decrypt(t, key, &[0; 16], &mut d);
            let found = (0..self.rdata.len() - 16).step_by(16).find_map(|o| {
                let iv: [u8; 16] = self.rdata[o..o + 16].try_into().unwrap();
                let p: Vec<u8> = d.iter().zip(&iv).map(|(a, b)| a ^ b).collect();
                plausible(&p).then_some(iv)
            });
            if let Some(iv) = found {
                if let Some(t) = built {
                    let _ = self.dec.set(t);
                }
                ivs.insert(ty, iv);
                return Ok(iv);
            }
        }
        bail!("no IV for TOC cipher type {ty} in the executable")
    }

    pub fn key(&self, id: u32, magic: u32) -> Result<&Key> {
        let k = self.keys.get(&id).with_context(|| format!("no key 0x{id:08X} in the executable"))?;
        ensure!(k.magic == magic, "key 0x{id:08X} is of another kind (magic {:08X})", k.magic);
        Ok(k)
    }

    /// RSA public key `id` (signature keys).
    pub fn rsa(&self, id: u32) -> Option<&Rsa> {
        self.rsa.get(&id)
    }

    /// The extension of file type `ty` ("rpf", "ztd", ...; "zmap" ... for types 64 to 115). Types in
    /// neither table have none here.
    pub fn ext(&self, ty: u8) -> Option<&str> {
        self.exts.get(ty as usize).filter(|x| !x.is_empty()).map(String::as_str)
    }

    /// No keys or tables: enough for archives in the clear (tests).
    #[doc(hidden)]
    pub fn empty() -> Exe {
        Exe { rdata: Vec::new(), sets: Vec::new(), dec: OnceLock::new(), enc: OnceLock::new(), ivs: Mutex::new(HashMap::new()), keys: HashMap::new(), rsa: HashMap::new(), exts: Vec::new(), platform: &XBOX_SERIES }
    }

    /// `empty`, with `exts` as the extensions of file types 0, 1, ... ("" for none) (tests).
    #[doc(hidden)]
    pub fn with_exts(exts: &[&str]) -> Exe {
        Exe { exts: exts.iter().map(|x| x.to_string()).collect(), ..Exe::empty() }
    }

    /// The executable beside or above `start` (an archive or the game folder).
    pub fn find(start: &Path) -> Result<PathBuf> {
        let mut dir = if start.is_dir() { Some(start) } else { start.parent() };
        while let Some(d) = dir {
            if let Some(p) = PLATFORMS.iter().map(|p| d.join(p.exe)).find(|p| p.is_file()) {
                return Ok(p);
            }
            dir = d.parent();
        }
        bail!("{} not found in {} or a folder above it: name a file or folder inside the game folder, or pass --exe <path to the executable>", PLATFORMS.map(|p| p.exe).join(" or "), start.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up ELF: one loadable segment at 0x10000 with a pointer slot 0 in the file, and a dynamic segment whose
    /// R_X86_64_RELATIVE relocation fills it: the image starts at 0x10000, holds the segment and its memory size,
    /// and the slot reads the relocation's addend. A signed eboot (not an ELF) is refused.
    #[test]
    fn an_elf_image_applies_its_relative_relocations() {
        let mut f = vec![0u8; 0x400];
        f[..4].copy_from_slice(b"\x7FELF");
        f[4] = 2;
        f[5] = 1;
        f[0x20..0x28].copy_from_slice(&64u64.to_le_bytes());
        f[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        f[0x38..0x3A].copy_from_slice(&2u16.to_le_bytes());
        let ph = |f: &mut Vec<u8>, i: usize, kind: u32, off: u64, va: u64, filesz: u64, memsz: u64| {
            let p = 64 + 56 * i;
            f[p..p + 4].copy_from_slice(&kind.to_le_bytes());
            for (k, v) in [(8, off), (16, va), (32, filesz), (40, memsz)] {
                f[p + k..p + k + 8].copy_from_slice(&v.to_le_bytes());
            }
        };
        ph(&mut f, 0, 1, 0x200, 0x10000, 0x100, 0x200);
        ph(&mut f, 1, 2, 0x300, 0, 48, 48);
        f[0x210..0x214].copy_from_slice(b"blob");
        // the relocation, in the segment at 0x10080: slot 0x10040 gets 0x10010
        for (k, v) in [(0x280, 0x10040u64), (0x288, 8), (0x290, 0x10010)] {
            f[k..k + 8].copy_from_slice(&v.to_le_bytes());
        }
        for (k, v) in [(0x300, 7u64), (0x308, 0x10080), (0x310, 8), (0x318, 24)] {
            f[k..k + 8].copy_from_slice(&v.to_le_bytes());
        }
        let read = |off: u64, len: usize| -> Result<Vec<u8>> { Ok(f.get(off as usize..off as usize + len).map(<[u8]>::to_vec).unwrap_or_default()) };
        let (lo, img) = elf_image(&read).unwrap();
        assert_eq!((lo, img.len()), (0x10000, 0x200));
        assert_eq!(&img[0x10..0x14], b"blob");
        assert_eq!(u64le(&img, 0x40), 0x10010);
        let signed = |_: u64, _: usize| -> Result<Vec<u8>> { Ok(b"SCE\0".iter().copied().chain([0; 60]).collect()) };
        assert!(elf_image(&signed).is_err());
    }

    /// A made-up SELF around the ELF of the test above: its one segment (flag 0x800, program header 0) holds the ELF's
    /// loadable bytes at another offset, and `ps5_image` gives the same image as the ELF itself. A segment marked
    /// encrypted (0x2) is refused: vicerpf does not decrypt an executable.
    #[test]
    fn a_self_gives_the_elf_inside_it() {
        let mut f = vec![0u8; 0x400];
        f[..4].copy_from_slice(b"\x7FELF");
        f[4] = 2;
        f[5] = 1;
        f[0x20..0x28].copy_from_slice(&64u64.to_le_bytes());
        f[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        f[0x38..0x3A].copy_from_slice(&1u16.to_le_bytes());
        f[64..68].copy_from_slice(&1u32.to_le_bytes());
        for (k, v) in [(8, 0x200u64), (16, 0x10000), (32, 0x100), (40, 0x200)] {
            f[64 + k..64 + k + 8].copy_from_slice(&v.to_le_bytes());
        }
        f[0x210..0x214].copy_from_slice(b"blob");
        let wrap = |flags: u64| -> Vec<u8> {
            // the SELF: its header (one segment), the segment table, the ELF's headers, then the segment's bytes at 0x600
            let mut s = vec![0u8; 0x700];
            s[..4].copy_from_slice(&[0x54, 0x14, 0xF5, 0xEE]);
            s[0x18..0x1A].copy_from_slice(&1u16.to_le_bytes());
            for (k, v) in [(0, flags), (8, 0x600), (16, 0x100), (24, 0x100)] {
                s[0x20 + k..0x28 + k].copy_from_slice(&v.to_le_bytes());
            }
            s[0x40..0x40 + 0x200].copy_from_slice(&f[..0x200]);
            s[0x600..0x700].copy_from_slice(&f[0x200..0x300]);
            s
        };
        let r = |b: Vec<u8>| move |off: u64, len: usize| -> Result<Vec<u8>> { Ok(b.get(off as usize..off as usize + len).map(<[u8]>::to_vec).unwrap_or_default()) };
        let plain = ps5_image(&r(f.clone())).unwrap();
        assert_eq!(ps5_image(&r(wrap(0x800))).unwrap(), plain);
        assert_eq!(&plain.1[0x10..0x14], b"blob");
        let e = format!("{:#}", ps5_image(&r(wrap(0x802))).unwrap_err());
        assert!(e.contains("encrypted"), "{e}");
    }

    /// A made-up second platform, whose executable is not a PE: with its value in the list the container is
    /// read, the platform named by the extension table and its letter, extension and keys used, with no
    /// edit outside the value (core/src/platform.rs).
    #[test]
    fn a_second_platform_needs_only_its_value() {
        use crate::platform::{by_letter_in, Format};
        static OTHER: Platform = Platform {
            name: "Made-up",
            exe: "game_other.elf",
            letter: b'q',
            // a container of `QXE0`, a u32 length, the address of the data at +8, then the data
            rdata: |read| {
                let h = read(0, 16)?;
                ensure!(&h[..4] == b"QXE0", "not a QXE0 file");
                Ok((u64le(&h, 8), read(16, u32le(&h, 4) as usize)?))
            },
            keys: |_, _| Ok((HashMap::new(), HashMap::new(), vec![0])),
            tiling: |_| None,
            format: |_| Format { dxgi: 0, bytes: None, block: false },
            store_magic: b"QDS9",
            store_levels: |d0, _| d0,
            stores: &OTHER,
        };
        let va = 0x1000_0000u64;
        let mut rd = vec![0u8; 0x400];
        // the extension table at 0x100: 19 pointers to short strings, the first "rpf"
        for t in 0..EXT_TYPES {
            let s = 0x200 + 8 * t;
            rd[s..s + 4].copy_from_slice(if t == 0 { b"rpf\0" } else if t == 1 { b"qmf\0" } else { b"qxx\0" });
            rd[0x100 + 8 * t..0x108 + 8 * t].copy_from_slice(&(va + s as u64).to_le_bytes());
        }
        let mut file = b"QXE0".to_vec();
        file.extend((rd.len() as u32).to_le_bytes());
        file.extend(va.to_le_bytes());
        file.extend(&rd);
        let read = |off: u64, len: usize| -> Result<Vec<u8>> { Ok(file[(off as usize).min(file.len())..(off as usize + len).min(file.len())].to_vec()) };
        let platforms: [&'static Platform; 2] = [&XBOX_SERIES, &OTHER];
        let exe = Exe::load_with_in(&platforms, &read).unwrap();
        assert!(std::ptr::eq(exe.platform, &OTHER) && exe.ext(1) == Some("qmf") && OTHER.ext("td") == ".qtd");
        assert!(std::ptr::eq(by_letter_in(&platforms, b'q').unwrap(), &OTHER));
        // among the platforms vicerpf has, it is not an executable
        let e = format!("{:#}", Exe::load_with_in(&[&XBOX_SERIES], &read).err().unwrap());
        assert!(e.contains("not a PE file") && e.contains("core/src/platform.rs"), "{e}");
    }

    #[test]
    fn rsa_keys_and_permutations_are_recognised() {
        // SubjectPublicKeyInfo shape with a 129-byte modulus (leading 0) and e = 65537
        let mut der = vec![0x30, 0x81, 0x9f, 0x30, 0x0d, 0x06, 0x09, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0x05, 0x00, 0x03, 0x81, 0x8d, 0x00, 0x30, 0x81, 0x89];
        der.extend([0x02, 0x82, 0x00, 0x81, 0x00]);
        der.extend([0xC5; 128]);
        der.extend([0x02, 0x03, 0x01, 0x00, 0x01]);
        let k = parse_rsa(&der).unwrap();
        assert_eq!((k.n.len(), k.n[0], k.e.as_slice()), (128, 0xC5, &[1u8, 0, 1][..]));
        let mut perm = vec![0u8; 16 * 256];
        for (i, b) in perm.iter_mut().enumerate() {
            *b = (i % 256) as u8 ^ 0x5A;
        }
        assert!(permutations(&perm, 0));
        perm[3] = perm[4];
        assert!(!permutations(&perm, 0));
    }

    /// The scans find what the fixed addresses of 1.0.2.1 held (VICERPF_GAME_DIR).
    #[test]
    fn scans_find_the_1_0_2_1_tables() {
        let Ok(dir) = std::env::var("VICERPF_GAME_DIR") else { return };
        let exe = Exe::load(&Path::new(&dir).join("game_scarlett_master.exe")).unwrap();
        assert_eq!(exe.ext(1), Some("zmf"));
        assert_eq!(exe.ext(0x12), Some("zvert"));
        // the second table's row 0 (at 0x14618D9E0), not row 1 (0x14618DB80)
        assert_eq!((exe.ext(0x13), exe.ext(64), exe.ext(73), exe.ext(74), exe.ext(115), exe.ext(116)), (None, Some("mrf"), Some("zmap"), Some("ztyp"), Some("zcov"), None));
        assert_eq!(exe.rsa(1).map(|k| (k.n.len(), k.e.clone())), Some((256, vec![1, 0, 1])));
        // the decrypting tables at 0x146036F30, those for encryption at 0x146040F30 (.rdata at 0x145F41000)
        assert!(exe.sets.contains(&(0x603_6F30 - 0x5F4_1000)) && exe.sets.contains(&(0x604_0F30 - 0x5F4_1000)));
        assert_eq!(exe.keys.len(), 18); // 10 decrypting (CBC) and 8 encrypting (CTR) blobs
    }
}
