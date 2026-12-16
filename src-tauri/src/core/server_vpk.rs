//! Dedicated-server cleanup; BSP, NAV, missions, scripts and collision resources stay intact.
use crate::{Context, Error, Result, Vpk};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, Write},
    path::Path,
};

pub(super) fn remove(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let ext = Path::new(&path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    ["vmf", "vmx"].contains(&ext)
        || path.starts_with("materials/") && ext == "vtf"
        || (path.starts_with("sound/") || path.starts_with("sounds/"))
            && ["wav", "mp3"].contains(&ext)
        || path.starts_with("models/") && ["vvd", "vtx"].contains(&ext)
}

fn inspect_bsp(bytes: &[u8]) -> Result<bool> {
    const HEADER: usize = 8 + 64 * 16 + 4;
    if bytes.len() < HEADER || &bytes[..4] != b"VBSP" {
        return Err(Error::new("bsp_invalid", "BSP 头部无效。"));
    }
    let at = 8 + 40 * 16;
    let values: Vec<_> = (0..4)
        .map(|i| i32::from_le_bytes(bytes[at + i * 4..at + i * 4 + 4].try_into().unwrap()) as i64)
        .collect();
    if values[1] == 0 && values[2] == 0 {
        return Ok(false);
    }
    for (offset, length) in [(values[0], values[1]), (values[1], values[2])] {
        if offset < HEADER as i64
            || length <= 0
            || offset
                .checked_add(length)
                .is_none_or(|n| n > bytes.len() as i64)
        {
            continue;
        }
        let slice = &bytes[offset as usize..(offset + length) as usize];
        let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(slice)) else {
            continue;
        };
        for index in 0..zip.len() {
            let file = zip
                .by_index(index)
                .map_err(|e| Error::new("bsp_invalid", e.to_string()))?;
            if file
                .name()
                .replace('\\', "/")
                .rsplit('/')
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case("stringtable_dictionary.dct"))
            {
                if file.size() == 0 {
                    return Ok(false);
                }
                if file.size() > 16 * 1024 * 1024 {
                    return Err(Error::new("bsp_invalid", "字典超过检查大小限制。"));
                }
                let mut data = Vec::new();
                file.take(16 * 1024 * 1024 + 1).read_to_end(&mut data)?;
                if data.len() > 16 * 1024 * 1024 {
                    return Err(Error::new("bsp_invalid", "字典解压内容超过检查限制。"));
                }
                return Ok(!data.is_empty());
            }
        }
        return Ok(false);
    }
    Err(Error::new(
        "bsp_invalid",
        "BSP Pakfile 无法读取，字典状态未核实。",
    ))
}

pub(super) fn inspect(vpk: &Vpk, ctx: &Context) -> Result<Value> {
    let mut removed = 0;
    let mut removed_bytes = 0;
    let mut kept = 0;
    let mut dictionaries = Vec::new();
    for (path, entry) in vpk.entries() {
        ctx.check()?;
        if remove(path) {
            removed += 1;
            removed_bytes += entry.size;
        } else {
            kept += entry.size;
        }
        if path.starts_with("maps/") && path.ends_with(".bsp") {
            let check = (|| -> Result<(bool, String)> {
                let bytes = entry.read(512 * 1024 * 1024)?;
                if crc32fast::hash(&bytes) != entry.crc {
                    return Err(Error::new("invalid_vpk", "BSP 资源 CRC 校验失败。"));
                }
                Ok((inspect_bsp(&bytes)?, format!("{:x}", Sha256::digest(bytes))))
            })();
            dictionaries.push(match check {
                Ok((present, hash)) => {
                    json!({"path":path,"status":if present{"present"}else{"missing"},"sha256":hash})
                }
                Err(e) => json!({"path":path,"status":"unreadable","message":e.message}),
            });
        }
    }
    vpk.validate_unchanged()?;
    Ok(
        json!({"removedFiles":removed,"removedBytes":removed_bytes,"keptBytes":kept,"dictionaries":dictionaries}),
    )
}

pub(super) fn trim(source: &Path, target: &Path, ctx: &Context) -> Result<()> {
    let vpk = Vpk::open(source)?;
    let mut groups =
        BTreeMap::<Vec<u8>, BTreeMap<Vec<u8>, Vec<(Vec<u8>, &crate::vpk::Entry, u64)>>>::new();
    let mut total = 0;
    for (_, entry) in vpk.entries().filter(|(path, _)| !remove(path)) {
        let (ext, dir, name) = entry.raw_names();
        groups
            .entry(ext.to_vec())
            .or_default()
            .entry(dir.to_vec())
            .or_default()
            .push((name.to_vec(), entry, total));
        total += entry.size;
    }
    let mut offset = 0;
    for dirs in groups.values_mut() {
        for entries in dirs.values_mut() {
            for (_, entry, position) in entries {
                *position = offset;
                offset += entry.size;
            }
        }
    }
    let mut tree = Vec::new();
    for (ext, dirs) in &groups {
        tree.extend(ext);
        tree.push(0);
        for (dir, entries) in dirs {
            tree.extend(dir);
            tree.push(0);
            for (name, entry, offset) in entries {
                if *offset > u32::MAX as u64 || entry.size > u32::MAX as u64 {
                    return Err(Error::new(
                        "resource_too_large",
                        "服务端 VPK 超出偏移范围。",
                    ));
                }
                tree.extend(name);
                tree.push(0);
                tree.extend(entry.crc.to_le_bytes());
                tree.extend(0u16.to_le_bytes());
                tree.extend(0x7fffu16.to_le_bytes());
                tree.extend((*offset as u32).to_le_bytes());
                tree.extend((entry.size as u32).to_le_bytes());
                tree.extend(0xffffu16.to_le_bytes());
            }
            tree.push(0);
        }
        tree.push(0);
    }
    tree.push(0);
    if tree.len() > 64 * 1024 * 1024 || total + tree.len() as u64 + 12 > 0x7fffffff {
        return Err(Error::new(
            "resource_too_large",
            "精简后的单 VPK 仍超过 2 GiB，请缩小所选内容或保留完整分发导出。",
        ));
    }
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    output.write_all(&0x55aa1234u32.to_le_bytes())?;
    output.write_all(&1u32.to_le_bytes())?;
    output.write_all(&(tree.len() as u32).to_le_bytes())?;
    output.write_all(&tree)?;
    let mut done = 0;
    for dirs in groups.values() {
        for entries in dirs.values() {
            for (_, entry, _) in entries {
                let base = done;
                done += entry.copy_to(&mut output, ctx, true, |n| {
                    ctx.report(
                        json!({"phase":"trimming","done":base+n,"total":total,"unit":"bytes"}),
                    )
                })?;
            }
        }
    }
    output.sync_all()?;
    vpk.validate_unchanged()?;
    ctx.check()?;
    let rebuilt = Vpk::open(target)?;
    if rebuilt.entries().count() != vpk.entries().filter(|(p, _)| !remove(p)).count() {
        return Err(Error::new("invalid_vpk", "精简成品资源数量不匹配。"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vpk_tasks;
    fn bsp(dictionary: bool, version_first: bool) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        if dictionary {
            zip.start_file(
                "stringtable_dictionary.dct",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(b"fixture dictionary").unwrap();
        }
        let zip = zip.finish().unwrap().into_inner();
        let header = 1036usize;
        let mut bytes = vec![0; header];
        bytes[..4].copy_from_slice(b"VBSP");
        bytes[4..8].copy_from_slice(&20u32.to_le_bytes());
        let at = 8 + 40 * 16;
        if version_first {
            bytes[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
            bytes[at + 4..at + 8].copy_from_slice(&(header as u32).to_le_bytes());
            bytes[at + 8..at + 12].copy_from_slice(&(zip.len() as u32).to_le_bytes());
        } else {
            bytes[at..at + 4].copy_from_slice(&(header as u32).to_le_bytes());
            bytes[at + 4..at + 8].copy_from_slice(&(zip.len() as u32).to_le_bytes());
        }
        bytes.extend(zip);
        bytes
    }
    fn package(dir: &Path, files: &[(&str, Vec<u8>)]) -> std::path::PathBuf {
        let input = dir.join("input");
        std::fs::create_dir(&input).unwrap();
        for (name, bytes) in files {
            let file = input.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, bytes).unwrap();
        }
        let context = Context::default();
        let source =
            vpk_tasks::call("mod-folder-source", &json!({"file":input}), &context).unwrap();
        let result=vpk_tasks::call("mod-pack-stage",&json!({"file":input,"sourceStamp":source["sourceStamp"],"exportDir":dir,"taskId":uuid::Uuid::new_v4().to_string()}),&context).unwrap();
        result["file"].as_str().unwrap().into()
    }
    #[test]
    fn trim_preserves_bsp_nav_scripts_and_collision_bytes_across_extensions() {
        let dir = tempfile::tempdir().unwrap();
        let files = vec![
            ("maps/test.bsp", bsp(true, false)),
            ("maps/test.nav", b"navigation".to_vec()),
            ("missions/test.txt", b"mission".to_vec()),
            ("scripts/test.nut", b"script".to_vec()),
            ("models/test.mdl", b"model".to_vec()),
            ("models/test.phy", b"collision".to_vec()),
            ("materials/test.vmt", b"material definition".to_vec()),
            ("materials/test.vtf", vec![7; 128]),
            ("models/test.vvd", vec![8; 64]),
            ("sound/test.wav", vec![9; 64]),
        ];
        let input = package(dir.path(), &files);
        let original = std::fs::read(&input).unwrap();
        let vpk = Vpk::open(&input).unwrap();
        let report = inspect(&vpk, &Context::default()).unwrap();
        assert_eq!(report["removedFiles"], 3);
        assert_eq!(report["dictionaries"][0]["status"], "present");
        let output = dir.path().join("server.vpk");
        trim(&input, &output, &Context::default()).unwrap();
        let rebuilt = Vpk::open(&output).unwrap();
        for (name, data) in files {
            if remove(name) {
                assert!(rebuilt.entry(name).is_none());
            } else {
                assert_eq!(
                    rebuilt.entry(name).unwrap().read(1024 * 1024).unwrap(),
                    data
                );
            }
        }
        assert_eq!(std::fs::read(&input).unwrap(), original);
    }
    #[test]
    fn dictionary_inspection_distinguishes_missing_invalid_and_both_lump_layouts() {
        assert!(inspect_bsp(&bsp(true, false)).unwrap());
        assert!(inspect_bsp(&bsp(true, true)).unwrap());
        assert!(!inspect_bsp(&bsp(false, false)).unwrap());
        assert!(inspect_bsp(b"invalid bsp").is_err());
        let mut malformed = bsp(true, false);
        let at = 8 + 40 * 16;
        malformed[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(inspect_bsp(&malformed).is_err());
    }

    #[test]
    fn server_rebuild_preserves_legacy_resource_names() {
        for (encoding, resource) in [
            (encoding_rs::GB18030, "海风"),
            (encoding_rs::WINDOWS_1251, "Копия louis_color2"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let payload = bsp(true, false);
            let (name, _, bad) = encoding.encode(resource);
            assert!(!bad);
            let mut tree = b"bsp\0maps\0".to_vec();
            tree.extend(name.as_ref());
            tree.push(0);
            tree.extend(crc32fast::hash(&payload).to_le_bytes());
            tree.extend(0u16.to_le_bytes());
            tree.extend(0x7fffu16.to_le_bytes());
            tree.extend(0u32.to_le_bytes());
            tree.extend((payload.len() as u32).to_le_bytes());
            tree.extend(0xffffu16.to_le_bytes());
            tree.extend([0, 0, 0]);
            let mut bytes = Vec::new();
            bytes.extend(0x55aa1234u32.to_le_bytes());
            bytes.extend(1u32.to_le_bytes());
            bytes.extend((tree.len() as u32).to_le_bytes());
            bytes.extend(tree);
            bytes.extend(&payload);
            let input = dir.path().join("legacy.vpk");
            std::fs::write(&input, &bytes).unwrap();
            let output = dir.path().join("server.vpk");
            trim(&input, &output, &Context::default()).unwrap();
            let rebuilt = Vpk::open(&output).unwrap();
            assert_eq!(
                rebuilt
                    .entry(&format!("maps/{resource}.bsp"))
                    .unwrap()
                    .read(1024 * 1024)
                    .unwrap(),
                payload
            );
            assert!(std::fs::read(output)
                .unwrap()
                .windows(name.len())
                .any(|b| b == name.as_ref()));
            assert_eq!(std::fs::read(input).unwrap(), bytes);
        }
    }
}
