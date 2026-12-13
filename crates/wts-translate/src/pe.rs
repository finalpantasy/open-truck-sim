//! Minimal read-only PE32+ reader: headers, sections, the exception table and base relocations.
//!
//! Format: Microsoft PE/COFF specification (public), sections "Optional Header Data Directories",
//! "The .pdata Section" and "The .reloc Section". Only the file on disk is read; nothing is loaded or
//! executed, and sections other than code, read-only data, `.pdata` and `.reloc` are never looked at (a DRM
//! stub section, for example, stays untouched).

const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const SCN_MEM_WRITE: u32 = 0x8000_0000;
const UNW_FLAG_CHAININFO: u8 = 0x4;

#[derive(Clone, Debug)]
pub struct Section {
    pub name: String,
    pub va: u32,
    pub vsize: u32,
    pub raw_ptr: u32,
    pub raw_size: u32,
    pub flags: u32,
}

impl Section {
    pub fn executable(&self) -> bool {
        self.flags & SCN_MEM_EXECUTE != 0
    }
    pub fn writable(&self) -> bool {
        self.flags & SCN_MEM_WRITE != 0
    }
    fn contains(&self, rva: u32) -> bool {
        rva >= self.va && rva < self.va + self.vsize.max(self.raw_size)
    }
}

pub struct Pe<'a> {
    pub bytes: &'a [u8],
    pub image_base: u64,
    pub sections: Vec<Section>,
    exception: (u32, u32),
    reloc: (u32, u32),
}

fn u16_at(b: &[u8], o: usize) -> Result<u16, String> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or_else(|| format!("truncated at {o:#x}"))
}
fn u32_at(b: &[u8], o: usize) -> Result<u32, String> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).ok_or_else(|| format!("truncated at {o:#x}"))
}
fn u64_at(b: &[u8], o: usize) -> Result<u64, String> {
    b.get(o..o + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap())).ok_or_else(|| format!("truncated at {o:#x}"))
}

impl<'a> Pe<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Pe<'a>, String> {
        if bytes.get(0..2) != Some(b"MZ") {
            return Err("not an MZ executable".into());
        }
        let pe = u32_at(bytes, 0x3c)? as usize;
        if bytes.get(pe..pe + 4) != Some(b"PE\0\0") {
            return Err("no PE signature".into());
        }
        let coff = pe + 4;
        let nsec = u16_at(bytes, coff + 2)? as usize;
        let opt_size = u16_at(bytes, coff + 16)? as usize;
        let opt = coff + 20;
        if u16_at(bytes, opt)? != 0x20b {
            return Err("not a PE32+ (64-bit) image".into());
        }
        let image_base = u64_at(bytes, opt + 24)?;
        let ndirs = u32_at(bytes, opt + 108)? as usize;
        let dir = |i: usize| -> Result<(u32, u32), String> {
            if i >= ndirs {
                return Ok((0, 0));
            }
            Ok((u32_at(bytes, opt + 112 + i * 8)?, u32_at(bytes, opt + 116 + i * 8)?))
        };
        let exception = dir(3)?;
        let reloc = dir(5)?;
        let mut sections = Vec::with_capacity(nsec);
        for i in 0..nsec {
            let s = opt + opt_size + i * 40;
            let raw = bytes.get(s..s + 8).ok_or("truncated section table")?;
            let name = String::from_utf8_lossy(raw).trim_end_matches('\0').to_string();
            sections.push(Section {
                name,
                vsize: u32_at(bytes, s + 8)?,
                va: u32_at(bytes, s + 12)?,
                raw_size: u32_at(bytes, s + 16)?,
                raw_ptr: u32_at(bytes, s + 20)?,
                flags: u32_at(bytes, s + 36)?,
            });
        }
        Ok(Pe { bytes, image_base, sections, exception, reloc })
    }

    pub fn section_of(&self, rva: u32) -> Option<&Section> {
        self.sections.iter().find(|s| s.contains(rva))
    }

    /// File bytes behind `len` bytes at `rva`, when they lie in one section's raw data.
    pub fn slice(&self, rva: u32, len: usize) -> Option<&'a [u8]> {
        let s = self.section_of(rva)?;
        let off = rva - s.va;
        if off as usize + len > s.raw_size as usize {
            return None;
        }
        let start = (s.raw_ptr + off) as usize;
        self.bytes.get(start..start + len)
    }

    /// The code section the translator reads (`.text`, executable).
    pub fn text(&self) -> Result<&Section, String> {
        self.sections
            .iter()
            .find(|s| s.name == ".text" && s.executable())
            .ok_or_else(|| "no executable .text section".into())
    }

    /// Function extents `(begin, end)` from the exception table, restricted to `.text`. A function the
    /// compiler split into several entries (chained unwind info, for example a prologue that runs only on one
    /// path) is merged back into one extent; split functions whose pieces are not contiguous are left out.
    pub fn functions(&self) -> Result<Vec<(u32, u32)>, String> {
        let (rva, size) = self.exception;
        let text = self.text()?.clone();
        let table = self.slice(rva, size as usize).ok_or("exception table outside the file")?;
        let mut pieces: Vec<(u32, u32, u32)> = Vec::with_capacity(table.len() / 12); // (root, begin, end)
        for e in table.chunks_exact(12) {
            let begin = u32::from_le_bytes(e[0..4].try_into().unwrap());
            let end = u32::from_le_bytes(e[4..8].try_into().unwrap());
            let mut unwind = u32::from_le_bytes(e[8..12].try_into().unwrap());
            if !text.contains(begin) || end <= begin {
                continue;
            }
            // Follow chained entries back to the function's first entry.
            let mut root = begin;
            for _ in 0..32 {
                let Some(h) = self.slice(unwind & !1, 4) else { break };
                if (h[0] >> 3) & UNW_FLAG_CHAININFO == 0 {
                    break;
                }
                let at = (unwind & !1) + 4 + 2 * ((h[2] as u32 + 1) & !1);
                let Some(rf) = self.slice(at, 12) else { break };
                root = u32::from_le_bytes(rf[0..4].try_into().unwrap());
                unwind = u32::from_le_bytes(rf[8..12].try_into().unwrap());
            }
            pieces.push((root, begin, end));
        }
        pieces.sort_unstable();
        let mut out = Vec::new();
        let mut i = 0;
        while i < pieces.len() {
            let root = pieces[i].0;
            let (lo, mut hi, mut gap) = (pieces[i].1, pieces[i].2, false);
            let mut j = i + 1;
            while j < pieces.len() && pieces[j].0 == root {
                gap |= pieces[j].1 != hi;
                hi = hi.max(pieces[j].2);
                j += 1;
            }
            if !gap && lo == root {
                out.push((lo, hi));
            }
            i = j;
        }
        Ok(out)
    }

    /// Possible starts of leaf functions (no exception-table entry): in `.text` gaps between table entries,
    /// 16-byte aligned addresses right after the previous entry's end or after `int3` padding, with the gap end.
    pub fn leaf_starts(&self) -> Result<Vec<(u32, u32)>, String> {
        let text = self.text()?.clone();
        let funcs = self.functions()?;
        let mut out = Vec::new();
        let mut prev_end = text.va;
        for &(b, e) in funcs.iter().chain([(text.va + text.vsize, text.va + text.vsize)].iter()) {
            if b > prev_end {
                let gap = self.slice(prev_end, (b - prev_end) as usize).unwrap_or(&[]);
                let mut a = (prev_end + 15) & !15;
                while a < b && (a - prev_end) as usize <= gap.len() {
                    let o = (a - prev_end) as usize;
                    let after_pad = a == prev_end || (o > 0 && gap.get(o - 1) == Some(&0xcc));
                    if after_pad && gap.get(o).is_some_and(|&c| c != 0xcc) {
                        out.push((a, b));
                    }
                    a += 16;
                }
            }
            prev_end = prev_end.max(e);
        }
        Ok(out)
    }

    /// The exception-table extent that starts at `rva`, if any.
    pub fn function_at(&self, rva: u32) -> Result<Option<(u32, u32)>, String> {
        Ok(self.functions()?.into_iter().find(|f| f.0 == rva))
    }

    /// RVAs of every 64-bit absolute address the loader patches (`IMAGE_REL_BASED_DIR64`), sorted.
    pub fn relocations(&self) -> Result<Vec<u32>, String> {
        let (rva, size) = self.reloc;
        let mut out = Vec::new();
        if size == 0 {
            return Ok(out);
        }
        let t = self.slice(rva, size as usize).ok_or("relocation table outside the file")?;
        let mut o = 0usize;
        while o + 8 <= t.len() {
            let page = u32::from_le_bytes(t[o..o + 4].try_into().unwrap());
            let bsize = u32::from_le_bytes(t[o + 4..o + 8].try_into().unwrap()) as usize;
            if bsize < 8 || o + bsize > t.len() {
                break;
            }
            for e in t[o + 8..o + bsize].chunks_exact(2) {
                let v = u16::from_le_bytes([e[0], e[1]]);
                if v >> 12 == 10 {
                    out.push(page + (v & 0xfff) as u32);
                }
            }
            o += bsize;
        }
        out.sort_unstable();
        Ok(out)
    }

    /// Read-only initialized data at a virtual address (constants a function loads RIP-relative).
    pub fn const_bytes(&self, va: u64, len: usize) -> Result<&'a [u8], String> {
        let rva = va.checked_sub(self.image_base).ok_or("address below the image")? as u32;
        let s = self.section_of(rva).ok_or("address outside every section")?;
        if s.writable() {
            return Err(format!("load from writable section {} (global state is not modelled)", s.name));
        }
        self.slice(rva, len).ok_or_else(|| "constant outside the file's raw data".into())
    }
}
