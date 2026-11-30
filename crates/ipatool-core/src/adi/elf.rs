//! Loading x86-64 ELF shared objects (`ET_DYN`) into guest memory.
//!
//! Like [`crate::sap::macho`], this is deliberately not a dynamic linker: no
//! dependent libraries are followed and no C++ static initializers run. Each
//! image's `PT_LOAD` segments are assembled into a contiguous page-aligned
//! span, `DT_RELA` and `DT_JMPREL` fixups are applied (preserving signed
//! addends on imported symbols, which CoreADI's obfuscator relies on), and
//! undefined symbols are resolved by the caller.

use std::collections::HashMap;

use crate::error::ClientError;
use crate::sap::unicorn::Guest;

const ELF_MAGIC: [u8; 4] = *b"\x7fELF";
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;

const EHDR_SIZE: usize = 64;
const PHDR_MIN_SIZE: usize = 56;
const SHDR_MIN_SIZE: usize = 64;
const SYM_SIZE: usize = 24;
const RELA_SIZE: usize = 24;

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;

const SHT_DYNSYM: u32 = 11;

const DT_NULL: u64 = 0;
const DT_PLTRELSZ: u64 = 2;
const DT_HASH: u64 = 4;
const DT_STRTAB: u64 = 5;
const DT_SYMTAB: u64 = 6;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_STRSZ: u64 = 10;
const DT_SYMENT: u64 = 11;
const DT_PLTREL: u64 = 20;
const DT_JMPREL: u64 = 23;

const R_X86_64_NONE: u32 = 0;
const R_X86_64_64: u32 = 1;
const R_X86_64_GLOB_DAT: u32 = 6;
const R_X86_64_JUMP_SLOT: u32 = 7;
const R_X86_64_RELATIVE: u32 = 8;

const SHN_UNDEF: u16 = 0;

const PAGE_SIZE: u64 = 0x1000;
const MAX_IMAGE_SPAN: u64 = 128 << 20;

#[derive(Debug, Clone)]
struct LoadSegment {
    vaddr: u64,
    memsz: u64,
    file_offset: u64,
    filesz: u64,
}

#[derive(Debug, Clone)]
struct DynSym {
    name: String,
    defined: bool,
    value: u64,
}

#[derive(Debug, Clone, Copy)]
struct Rela {
    offset: u64,
    sym_index: usize,
    kind: u32,
    addend: i64,
}

pub struct ElfImage {
    name: String,
    data: Vec<u8>,
    segments: Vec<LoadSegment>,
    base_page: u64,
    span: u64,
    dynsyms: Vec<DynSym>,
    exports: HashMap<String, u64>,
    relas: Vec<Rela>,
}

impl ElfImage {
    pub fn open(name: &str, input: &[u8]) -> Result<Self, ClientError> {
        let mut image = Self {
            name: name.to_string(),
            data: input.to_vec(),
            segments: Vec::new(),
            base_page: 0,
            span: 0,
            dynsyms: Vec::new(),
            exports: HashMap::new(),
            relas: Vec::new(),
        };

        image.parse().map_err(|e| match e {
            ClientError::Adi(msg) => ClientError::Adi(format!("{name}: {msg}")),
            other => other,
        })?;

        Ok(image)
    }

    fn parse(&mut self) -> Result<(), ClientError> {
        let ehdr = self
            .data
            .get(..EHDR_SIZE)
            .ok_or_else(|| ClientError::Adi("truncated ELF header".into()))?;

        if ehdr[0..4] != ELF_MAGIC {
            return Err(ClientError::Adi("not an ELF binary".into()));
        }
        if ehdr[4] != ELFCLASS64 || ehdr[5] != ELFDATA2LSB {
            return Err(ClientError::Adi("not a 64-bit little-endian ELF".into()));
        }
        if read_u16(ehdr, 16)? != ET_DYN {
            return Err(ClientError::Adi("not an ET_DYN shared object".into()));
        }
        if read_u16(ehdr, 18)? != EM_X86_64 {
            return Err(ClientError::Adi("not an x86-64 ELF".into()));
        }

        let phoff = read_u64(ehdr, 32)? as usize;
        let shoff = read_u64(ehdr, 40)? as usize;
        let phentsize = read_u16(ehdr, 54)? as usize;
        let phnum = read_u16(ehdr, 56)? as usize;
        let shentsize = read_u16(ehdr, 58)? as usize;
        let shnum = read_u16(ehdr, 60)? as usize;

        if phentsize < PHDR_MIN_SIZE {
            return Err(ClientError::Adi("invalid ELF program header size".into()));
        }

        let mut dynamic_range: Option<(usize, usize)> = None;

        for idx in 0..phnum {
            let start = phoff
                .checked_add(idx.checked_mul(phentsize).ok_or_else(overflow)?)
                .ok_or_else(overflow)?;
            let phdr = self
                .data
                .get(start..start + phentsize)
                .ok_or_else(|| ClientError::Adi("program header table exceeds file".into()))?;

            let p_type = read_u32(phdr, 0)?;
            let p_offset = read_u64(phdr, 8)?;
            let p_vaddr = read_u64(phdr, 16)?;
            let p_filesz = read_u64(phdr, 32)?;
            let p_memsz = read_u64(phdr, 40)?;

            match p_type {
                PT_LOAD => {
                    if p_filesz > p_memsz {
                        return Err(ClientError::Adi("PT_LOAD filesz exceeds memsz".into()));
                    }
                    let file_end = p_offset.checked_add(p_filesz).ok_or_else(overflow)?;
                    if file_end > self.data.len() as u64 {
                        return Err(ClientError::Adi("PT_LOAD segment exceeds file".into()));
                    }
                    p_vaddr.checked_add(p_memsz).ok_or_else(overflow)?;

                    if p_memsz != 0 {
                        self.segments.push(LoadSegment {
                            vaddr: p_vaddr,
                            memsz: p_memsz,
                            file_offset: p_offset,
                            filesz: p_filesz,
                        });
                    }
                }
                PT_DYNAMIC => {
                    let end = p_offset.checked_add(p_filesz).ok_or_else(overflow)?;
                    if end > self.data.len() as u64 {
                        return Err(ClientError::Adi("PT_DYNAMIC exceeds file".into()));
                    }
                    dynamic_range = Some((p_offset as usize, p_filesz as usize));
                }
                _ => {}
            }
        }

        if self.segments.is_empty() {
            return Err(ClientError::Adi("image has no PT_LOAD segments".into()));
        }

        let min_vaddr = self.segments.iter().map(|s| s.vaddr).min().unwrap();
        let max_vaddr = self
            .segments
            .iter()
            .map(|s| s.vaddr + s.memsz)
            .max()
            .unwrap();

        self.base_page = min_vaddr & !(PAGE_SIZE - 1);
        let end_page =
            max_vaddr.checked_add(PAGE_SIZE - 1).ok_or_else(overflow)? & !(PAGE_SIZE - 1);
        self.span = end_page - self.base_page;

        if self.span == 0 || self.span > MAX_IMAGE_SPAN {
            return Err(ClientError::Adi(format!(
                "image span {} bytes is out of bounds",
                self.span
            )));
        }

        let Some((dyn_off, dyn_sz)) = dynamic_range else {
            return Err(ClientError::Adi("image has no PT_DYNAMIC segment".into()));
        };

        let mut tags = HashMap::new();
        for pos in (dyn_off..dyn_off + dyn_sz).step_by(16) {
            let entry = self
                .data
                .get(pos..pos + 16)
                .ok_or_else(|| ClientError::Adi("truncated PT_DYNAMIC entry".into()))?;
            let tag = read_u64(entry, 0)?;
            let val = read_u64(entry, 8)?;
            if tag == DT_NULL {
                break;
            }
            tags.insert(tag, val);
        }

        let strtab_vaddr = *tags
            .get(&DT_STRTAB)
            .ok_or_else(|| ClientError::Adi("missing DT_STRTAB".into()))?;
        let strtab_size = *tags
            .get(&DT_STRSZ)
            .ok_or_else(|| ClientError::Adi("missing DT_STRSZ".into()))?
            as usize;
        let symtab_vaddr = *tags
            .get(&DT_SYMTAB)
            .ok_or_else(|| ClientError::Adi("missing DT_SYMTAB".into()))?;

        if let Some(&syment) = tags.get(&DT_SYMENT)
            && syment as usize != SYM_SIZE
        {
            return Err(ClientError::Adi(format!("unexpected DT_SYMENT {syment}")));
        }

        let sym_count = self.find_dynsym_count(&tags, shoff, shentsize, shnum)?;
        self.parse_dynsyms(symtab_vaddr, sym_count, strtab_vaddr, strtab_size)?;

        if let Some(&rela_vaddr) = tags.get(&DT_RELA) {
            let rela_sz = *tags
                .get(&DT_RELASZ)
                .ok_or_else(|| ClientError::Adi("missing DT_RELASZ".into()))?
                as usize;
            if let Some(&rela_ent) = tags.get(&DT_RELAENT)
                && rela_ent as usize != RELA_SIZE
            {
                return Err(ClientError::Adi(format!(
                    "unexpected DT_RELAENT {rela_ent}"
                )));
            }
            self.parse_relas(rela_vaddr, rela_sz)?;
        }

        if let Some(&jmprel_vaddr) = tags.get(&DT_JMPREL) {
            let pltrel_sz = *tags
                .get(&DT_PLTRELSZ)
                .ok_or_else(|| ClientError::Adi("missing DT_PLTRELSZ".into()))?
                as usize;
            if let Some(&pltrel) = tags.get(&DT_PLTREL)
                && pltrel != DT_RELA
            {
                return Err(ClientError::Adi(format!(
                    "unsupported DT_PLTREL {pltrel} (expected DT_RELA)"
                )));
            }
            self.parse_relas(jmprel_vaddr, pltrel_sz)?;
        }

        Ok(())
    }

    fn find_dynsym_count(
        &self,
        tags: &HashMap<u64, u64>,
        shoff: usize,
        shentsize: usize,
        shnum: usize,
    ) -> Result<usize, ClientError> {
        if let Some(&hash_vaddr) = tags.get(&DT_HASH) {
            let off = self.vaddr_to_file_offset(hash_vaddr, 8)?;
            return Ok(read_u32(&self.data, off + 4)? as usize);
        }

        if shoff != 0 && shentsize >= SHDR_MIN_SIZE {
            for idx in 0..shnum {
                let start = shoff
                    .checked_add(idx.checked_mul(shentsize).ok_or_else(overflow)?)
                    .ok_or_else(overflow)?;
                let Some(shdr) = self.data.get(start..start + shentsize) else {
                    break;
                };
                if read_u32(shdr, 4)? == SHT_DYNSYM {
                    let sh_size = read_u64(shdr, 32)? as usize;
                    return Ok(sh_size / SYM_SIZE);
                }
            }
        }

        Err(ClientError::Adi(
            "cannot determine dynamic symbol count (missing DT_HASH and SHT_DYNSYM)".into(),
        ))
    }

    fn parse_dynsyms(
        &mut self,
        symtab_vaddr: u64,
        sym_count: usize,
        strtab_vaddr: u64,
        strtab_size: usize,
    ) -> Result<(), ClientError> {
        let str_off = self.vaddr_to_file_offset(strtab_vaddr, strtab_size)?;
        let strings = &self.data[str_off..str_off + strtab_size];

        let total_sym_bytes = sym_count.checked_mul(SYM_SIZE).ok_or_else(overflow)?;
        let sym_off = self.vaddr_to_file_offset(symtab_vaddr, total_sym_bytes)?;

        self.dynsyms.reserve(sym_count);
        for idx in 0..sym_count {
            let entry = &self.data[sym_off + idx * SYM_SIZE..sym_off + (idx + 1) * SYM_SIZE];
            let name_offset = read_u32(entry, 0)? as usize;
            let shndx = read_u16(entry, 6)?;
            let value = read_u64(entry, 8)?;

            let name = if name_offset < strings.len() {
                let tail = &strings[name_offset..];
                let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
                String::from_utf8_lossy(&tail[..end]).into_owned()
            } else {
                String::new()
            };

            let defined = shndx != SHN_UNDEF;
            if defined && !name.is_empty() && value >= self.base_page {
                self.exports.insert(name.clone(), value);
            }

            self.dynsyms.push(DynSym {
                name,
                defined,
                value,
            });
        }

        Ok(())
    }

    fn parse_relas(&mut self, rela_vaddr: u64, rela_size: usize) -> Result<(), ClientError> {
        if rela_size == 0 {
            return Ok(());
        }
        if !rela_size.is_multiple_of(RELA_SIZE) {
            return Err(ClientError::Adi("misaligned relocation table size".into()));
        }

        let off = self.vaddr_to_file_offset(rela_vaddr, rela_size)?;
        let count = rela_size / RELA_SIZE;
        self.relas.reserve(count);

        for idx in 0..count {
            let entry = &self.data[off + idx * RELA_SIZE..off + (idx + 1) * RELA_SIZE];
            let r_offset = read_u64(entry, 0)?;
            let r_info = read_u64(entry, 8)?;
            let r_addend = read_i64(entry, 16)?;

            let sym_index = (r_info >> 32) as usize;
            let kind = (r_info & 0xFFFF_FFFF) as u32;

            if sym_index >= self.dynsyms.len() {
                return Err(ClientError::Adi(format!(
                    "relocation symbol index {sym_index} exceeds dynsym table ({})",
                    self.dynsyms.len()
                )));
            }

            self.relas.push(Rela {
                offset: r_offset,
                sym_index,
                kind,
                addend: r_addend,
            });
        }

        Ok(())
    }

    fn vaddr_to_file_offset(&self, vaddr: u64, len: usize) -> Result<usize, ClientError> {
        let len_u64 = len as u64;
        for seg in &self.segments {
            if vaddr >= seg.vaddr
                && let Some(end) = vaddr.checked_add(len_u64)
                && end <= seg.vaddr + seg.filesz
            {
                let off = seg.file_offset + (vaddr - seg.vaddr);
                return Ok(off as usize);
            }
        }
        Err(ClientError::Adi(format!(
            "virtual address {vaddr:#x} (+{len}) is not backed by file data"
        )))
    }

    /// Address of `name` once this image is loaded at `load_base`.
    pub fn export(&self, name: &str, load_base: u64) -> Result<u64, ClientError> {
        let value = *self
            .exports
            .get(name)
            .ok_or_else(|| ClientError::Adi(format!("{} does not export {name}", self.name)))?;

        load_base
            .checked_add(value - self.base_page)
            .ok_or_else(overflow)
    }

    /// All exported symbols relocated for `load_base`.
    pub fn all_exports(&self, load_base: u64) -> Result<HashMap<String, u64>, ClientError> {
        let mut out = HashMap::with_capacity(self.exports.len());
        for (name, &value) in &self.exports {
            let addr = load_base
                .checked_add(value - self.base_page)
                .ok_or_else(overflow)?;
            out.insert(name.clone(), addr);
        }
        Ok(out)
    }

    /// Builds the relocated image for `load_base`, maps its address range, and
    /// writes it into guest memory.
    pub fn load(
        &self,
        load_base: u64,
        guest: &Guest<'_>,
        mut resolve: impl FnMut(&str) -> Result<u64, ClientError>,
    ) -> Result<(), ClientError> {
        if !load_base.is_multiple_of(PAGE_SIZE) {
            return Err(ClientError::Adi(format!(
                "load base {load_base:#x} is not page-aligned"
            )));
        }

        let mut memory = vec![0u8; self.span as usize];
        for seg in &self.segments {
            let dst_start = (seg.vaddr - self.base_page) as usize;
            let src_start = seg.file_offset as usize;
            let len = seg.filesz as usize;
            memory[dst_start..dst_start + len]
                .copy_from_slice(&self.data[src_start..src_start + len]);
        }

        let slide = load_base.wrapping_sub(self.base_page);

        for rela in &self.relas {
            if rela.kind == R_X86_64_NONE {
                continue;
            }

            if rela.offset < self.base_page
                || rela.offset.saturating_add(8) > self.base_page + self.span
            {
                return Err(ClientError::Adi(format!(
                    "{}: relocation offset {:#x} lies outside loaded span",
                    self.name, rela.offset
                )));
            }

            let value = match rela.kind {
                R_X86_64_RELATIVE => slide.wrapping_add_signed(rela.addend),
                R_X86_64_64 | R_X86_64_GLOB_DAT | R_X86_64_JUMP_SLOT => {
                    let sym = &self.dynsyms[rela.sym_index];
                    let target = if sym.defined {
                        slide.wrapping_add(sym.value)
                    } else if sym.name.is_empty() {
                        0
                    } else {
                        resolve(&sym.name)?
                    };
                    target.wrapping_add_signed(rela.addend)
                }
                other => {
                    return Err(ClientError::Adi(format!(
                        "{}: unsupported x86-64 ELF relocation type {other}",
                        self.name
                    )));
                }
            };

            let dst = (rela.offset - self.base_page) as usize;
            memory[dst..dst + 8].copy_from_slice(&value.to_le_bytes());
        }

        guest.mem_map(load_base, self.span)?;
        guest.mem_write(load_base, &memory)?;

        Ok(())
    }
}

fn overflow() -> ClientError {
    ClientError::Adi("ELF offset or address overflow".into())
}

fn read_u16(buf: &[u8], off: usize) -> Result<u16, ClientError> {
    let bytes: [u8; 2] = buf
        .get(off..off + 2)
        .ok_or_else(|| ClientError::Adi("truncated ELF field".into()))?
        .try_into()
        .unwrap();
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32(buf: &[u8], off: usize) -> Result<u32, ClientError> {
    let bytes: [u8; 4] = buf
        .get(off..off + 4)
        .ok_or_else(|| ClientError::Adi("truncated ELF field".into()))?
        .try_into()
        .unwrap();
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64(buf: &[u8], off: usize) -> Result<u64, ClientError> {
    let bytes: [u8; 8] = buf
        .get(off..off + 8)
        .ok_or_else(|| ClientError::Adi("truncated ELF field".into()))?
        .try_into()
        .unwrap();
    Ok(u64::from_le_bytes(bytes))
}

fn read_i64(buf: &[u8], off: usize) -> Result<i64, ClientError> {
    let bytes: [u8; 8] = buf
        .get(off..off + 8)
        .ok_or_else(|| ClientError::Adi("truncated ELF field".into()))?
        .try_into()
        .unwrap();
    Ok(i64::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_elf_input() {
        assert!(ElfImage::open("bad", b"not an elf").is_err());
    }
}
