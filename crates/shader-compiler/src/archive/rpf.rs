use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use flate2::read::DeflateDecoder;
use memmap2::Mmap;

const HEADER: usize = 17;

pub struct Archive {
    map: Mmap,
}

#[derive(Clone, Copy)]
pub struct Record<'a> {
    pub offset: usize,
    pub name: &'a str,
    pub kind: u8,
    pub id: u32,
    pub size: u32,
    pub stored: &'a [u8],
}

impl Archive {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let map = unsafe { Mmap::map(&file)? };
        Ok(Self { map })
    }

    pub fn records(&self) -> Records<'_> {
        Records { data: &self.map, at: 0 }
    }
}

impl Record<'_> {
    pub fn container(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(self.size as usize);
        DeflateDecoder::new(self.stored).read_to_end(&mut out)?;
        Ok(out)
    }
}

pub struct Records<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Iterator for Records<'a> {
    type Item = Record<'a>;

    fn next(&mut self) -> Option<Record<'a>> {
        while self.at < self.data.len() {
            if let Some(record) = parse(self.data, self.at) {
                self.at = record.offset + 1 + record.name.len() + 1 + HEADER + record.stored.len();
                return Some(record);
            }
            self.at += 1;
        }
        None
    }
}

fn parse(data: &[u8], at: usize) -> Option<Record<'_>> {
    let len = *data.get(at)? as usize;
    if len < 4 {
        return None;
    }
    let name = data.get(at + 1..at + len)?;
    if data.get(at + len) != Some(&0) || !name.iter().all(|b| (0x20..0x7f).contains(b)) {
        return None;
    }
    let p = at + len + 1;
    let header = data.get(p..p + HEADER)?;
    let u32_at = |o: usize| u32::from_le_bytes(header[o..o + 4].try_into().unwrap());
    let (stored, id, stored_again, size) = (u32_at(1), u32_at(5), u32_at(9), u32_at(13));
    if stored == 0 || stored != stored_again || size < 32 {
        return None;
    }
    let stored = data.get(p + HEADER..p + HEADER + stored as usize)?;
    if !inflates_to_dxbc(stored) {
        return None;
    }
    Some(Record { offset: at, name: std::str::from_utf8(name).ok()?, kind: header[0], id, size, stored })
}

fn inflates_to_dxbc(stored: &[u8]) -> bool {
    let mut magic = [0u8; 4];
    DeflateDecoder::new(stored).read_exact(&mut magic).is_ok() && &magic == b"DXBC"
}
