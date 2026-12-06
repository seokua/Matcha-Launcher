use crate::{mod_files, Error, Result};
use serde::Serialize;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Serialize)]
pub struct Pe {
    pub file: PathBuf,
    pub architecture: String,
    pub dll: bool,
    pub exports: Vec<String>,
    pub imports: Vec<Import>,
    pub sections: Vec<Section>,
}
#[derive(Serialize)]
pub struct Import {
    pub library: String,
    pub name: String,
    pub ordinal: bool,
}
#[derive(Serialize)]
pub struct Section {
    pub name: String,
    pub entropy: f64,
    pub size: usize,
}
struct Data<'a> {
    bytes: &'a [u8],
    file: &'a Path,
}
impl Data<'_> {
    fn error(&self, message: &str) -> Error {
        Error::new("invalid_pe", message).with_details(json!({"file":self.file}))
    }
    fn range(&self, offset: usize, length: usize) -> Result<&[u8]> {
        self.bytes
            .get(
                offset
                    ..offset
                        .checked_add(length)
                        .ok_or_else(|| self.error("PE data is truncated or malformed"))?,
            )
            .ok_or_else(|| self.error("PE data is truncated or malformed"))
    }
    fn u16(&self, offset: usize) -> Result<u16> {
        Ok(u16::from_le_bytes(
            self.range(offset, 2)?.try_into().expect("two bytes"),
        ))
    }
    fn u32(&self, offset: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(
            self.range(offset, 4)?.try_into().expect("four bytes"),
        ))
    }
}
impl Pe {
    pub fn open(file: &Path) -> Result<Self> {
        mod_files::regular(file)?;
        let file = std::path::absolute(file)?;
        Self::parse(&file, &fs::read(&file)?)
    }
    pub fn parse(file: &Path, bytes: &[u8]) -> Result<Self> {
        let d = Data { bytes, file };
        d.range(0, 64)?;
        if d.u16(0)? != 0x5a4d {
            return Err(d.error("Expected an MZ executable"));
        }
        let pe = d.u32(0x3c)? as usize;
        d.range(pe, 24)?;
        if d.u32(pe)? != 0x4550 {
            return Err(d.error("Expected a PE executable"));
        }
        let machine = d.u16(pe + 4)?;
        let sections = d.u16(pe + 6)? as usize;
        let opt_size = d.u16(pe + 20)? as usize;
        let opt = pe + 24;
        d.range(opt, opt_size)?;
        let magic = d.u16(opt)?;
        let (count_offset, data_offset) = match magic {
            0x10b => (92, 96),
            0x20b => (108, 112),
            _ => return Err(d.error("Unsupported PE optional header")),
        };
        if opt_size < data_offset {
            return Err(d.error("PE optional header is incomplete"));
        }
        let section_start = opt + opt_size;
        d.range(section_start, sections * 40)?;
        let mut maps = Vec::new();
        let mut section_info = Vec::new();
        for i in 0..sections {
            let s = section_start + i * 40;
            maps.push((
                d.u32(s + 12)? as usize,
                d.u32(s + 20)? as usize,
                d.u32(s + 16)? as usize,
            ));
            let name_bytes = d.range(s, 8)?;
            let end = name_bytes.iter().position(|b| *b == 0).unwrap_or(8);
            let size = d.u32(s + 16)? as usize;
            let raw = if size == 0 {
                &[][..]
            } else {
                d.range(d.u32(s + 20)? as usize, size)?
            };
            let mut counts = [0usize; 256];
            for b in raw {
                counts[*b as usize] += 1;
            }
            let entropy = counts
                .iter()
                .filter(|n| **n > 0)
                .map(|n| {
                    let p = *n as f64 / raw.len() as f64;
                    -p * p.log2()
                })
                .sum();
            section_info.push(Section {
                name: String::from_utf8_lossy(&name_bytes[..end]).into(),
                entropy,
                size,
            });
        }
        let rva_offset = |rva: usize, length: usize| -> Result<usize> {
            for (va, raw, raw_size) in &maps {
                if rva >= *va
                    && (rva - *va)
                        .checked_add(length)
                        .is_some_and(|n| n <= *raw_size)
                {
                    let result = raw
                        .checked_add(rva - *va)
                        .ok_or_else(|| d.error("PE RVA is outside file-backed data"))?;
                    d.range(result, length)?;
                    return Ok(result);
                }
            }
            let header_size = d.u32(opt + 60)? as usize;
            if rva < header_size
                && rva
                    .checked_add(length)
                    .is_some_and(|end| end <= header_size)
            {
                d.range(rva, length)?;
                return Ok(rva);
            }
            Err(d.error("PE RVA is outside file-backed data"))
        };
        let mut exports = Vec::new();
        if d.u32(opt + count_offset)? > 0 {
            if opt_size < data_offset + 8 {
                return Err(d.error("PE export directory is missing"));
            }
            let rva = d.u32(opt + data_offset)? as usize;
            let size = d.u32(opt + data_offset + 4)?;
            if rva > 0 && size > 0 {
                let exp = rva_offset(rva, 40)?;
                let count = d.u32(exp + 24)? as usize;
                if count > 65536 {
                    return Err(d.error("PE export table is too large"));
                }
                let names = if count > 0 {
                    rva_offset(d.u32(exp + 32)? as usize, count * 4)?
                } else {
                    0
                };
                for i in 0..count {
                    let name = rva_offset(d.u32(names + i * 4)? as usize, 1)?;
                    let end = d.bytes[name..]
                        .iter()
                        .position(|c| *c == 0)
                        .filter(|n| *n <= 1024)
                        .ok_or_else(|| d.error("PE export name is invalid"))?;
                    exports.push(
                        d.bytes[name..name + end]
                            .iter()
                            .map(|b| char::from(b & 0x7f))
                            .collect::<String>(),
                    );
                }
            }
        }
        exports.sort();
        let string = |rva: usize| -> Result<String> {
            let mut out = Vec::new();
            for i in 0..1024 {
                let at = rva_offset(
                    rva.checked_add(i)
                        .ok_or_else(|| d.error("PE string overflow"))?,
                    1,
                )?;
                let b = d.bytes[at];
                if b == 0 {
                    return String::from_utf8(out)
                        .map_err(|_| d.error("PE import name is invalid"));
                }
                if !b.is_ascii() || b.is_ascii_control() {
                    return Err(d.error("PE import name is invalid"));
                }
                out.push(b);
            }
            Err(d.error("PE import name is too long"))
        };
        let mut imports = Vec::new();
        for (index, descriptor_size) in [(1, 20), (13, 32)] {
            if d.u32(opt + count_offset)? <= index {
                continue;
            }
            let at = opt + data_offset + index as usize * 8;
            if at + 8 > opt + opt_size {
                return Err(d.error("PE import directory is incomplete"));
            }
            let rva = d.u32(at)? as usize;
            let size = d.u32(at + 4)? as usize;
            if rva == 0 || size == 0 {
                continue;
            }
            if size > 1024 * 1024 {
                return Err(d.error("PE import directory is too large"));
            }
            let mut ended = false;
            for n in 0..(size / descriptor_size).min(4096) {
                let desc = rva_offset(rva + n * descriptor_size, descriptor_size)?;
                if d.range(desc, descriptor_size)?.iter().all(|b| *b == 0) {
                    ended = true;
                    break;
                }
                let (name, thunk) = if index == 1 {
                    (d.u32(desc + 12)? as usize, {
                        let first = d.u32(desc)?;
                        if first == 0 {
                            d.u32(desc + 16)?
                        } else {
                            first
                        }
                    } as usize)
                } else {
                    if d.u32(desc)? & 1 == 0 {
                        return Err(d.error("Legacy delay import addresses cannot be inspected"));
                    }
                    (d.u32(desc + 4)? as usize, d.u32(desc + 16)? as usize)
                };
                let library = string(name)?;
                let width = if magic == 0x20b { 8 } else { 4 };
                let mut thunk_end = false;
                for t in 0..65536 {
                    let at = rva_offset(thunk + t * width, width)?;
                    let value = if width == 8 {
                        u64::from_le_bytes(d.range(at, 8)?.try_into().expect("eight bytes"))
                    } else {
                        u64::from(d.u32(at)?)
                    };
                    if value == 0 {
                        thunk_end = true;
                        break;
                    }
                    let ordinal = value & (1 << (width * 8 - 1)) != 0;
                    let name = if ordinal {
                        format!("#{}", value & 0xffff)
                    } else {
                        string(
                            usize::try_from(value)
                                .map_err(|_| d.error("PE import RVA overflow"))?
                                .checked_add(2)
                                .ok_or_else(|| d.error("PE import RVA overflow"))?,
                        )?
                    };
                    imports.push(Import {
                        library: library.clone(),
                        name,
                        ordinal,
                    });
                    if imports.len() > 65536 {
                        return Err(d.error("PE import table is too large"));
                    }
                }
                if !thunk_end {
                    return Err(d.error("PE import thunk table is unterminated"));
                }
            }
            if !ended {
                return Err(d.error("PE import descriptor table is unterminated"));
            }
        }
        Ok(Self {
            file: file.to_path_buf(),
            architecture: match machine {
                0x14c => "x86".into(),
                0x8664 => "x64".into(),
                _ => format!("machine-{machine:x}"),
            },
            dll: d.u16(pe + 22)? & 0x2000 != 0,
            exports,
            imports,
            sections: section_info,
        })
    }
    pub fn require(self, dll: bool, exports: &[&str]) -> Result<Self> {
        if self.architecture != "x86" {
            return Err(
                Error::new("wrong_architecture", "L4P v1 requires Windows x86 binaries")
                    .with_details(json!({"file":self.file,"actual":self.architecture})),
            );
        }
        if dll && !self.dll {
            return Err(Error::new("invalid_dll", "Expected a PE DLL")
                .with_details(json!({"file":self.file})));
        }
        for name in exports {
            if !self.exports.iter().any(|export| export == name) {
                return Err(
                    Error::new("missing_export", "Required DLL export is missing")
                        .with_details(json!({"file":self.file,"name":name})),
                );
            }
        }
        Ok(self)
    }
}
