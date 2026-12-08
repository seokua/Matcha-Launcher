//! Independent distribution and server exports of selected local VPKs.
use crate::{mod_files, Context, Error, Result, Vpk};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) const UPLOAD_LIMIT: u64 = 2 << 30;
const ZIP_RESERVE: u64 = 4096;
fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
fn zip_error(e: zip::result::ZipError) -> Error {
    Error::new("map_export_failed", e.to_string())
}

pub(super) fn clean_name(raw: &str) -> Result<String> {
    let name: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(60)
        .collect();
    let name = name.trim_matches(['_', '-']).to_owned();
    if name.is_empty() {
        return Err(Error::new("invalid_argument", "请填写地图名称或导出前缀。"));
    }
    // Prefixing also avoids Windows device names and the server's special filename prefix.
    let name = if mod_files::safe_relative(&name).is_err() || name.starts_with("myl4d2addons_") {
        format!("map_{name}")
    } else {
        name
    };
    Ok(name)
}

pub(super) fn preview(selection: &Value, sources: &[Value], ctx: &Context) -> Result<Value> {
    let prefix = clean_name(text(selection, "prefix"))?;
    let prefix = match text(selection, "mode") {
        "server" => format!("{prefix}__server"),
        "distribution" => format!("{prefix}__client"),
        _ => prefix,
    };
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    let mut names = std::collections::HashSet::new();
    let server = selection["mode"] == "server";
    for (index, source) in sources.iter().enumerate() {
        ctx.check()?;
        let file = Path::new(text(source, "file"));
        let vpk = Vpk::open(file)?;
        let member = &source["member"];
        let role = text(member, "role");
        let tag = if role == "part" {
            format!(
                "part{:02}",
                member["part"].as_u64().unwrap_or((index + 1) as u64)
            )
        } else if role == "sound" {
            "sound".to_owned()
        } else if role == "main" {
            "main".to_owned()
        } else {
            "dependency".to_owned()
        };
        let wid = text(member, "workshopId");
        let suffix = if wid.is_empty() {
            format!(
                "local_{:x}",
                Sha256::digest(text(member, "modId").as_bytes())
            )[..18]
                .to_owned()
        } else {
            format!("ws_{wid}")
        };
        let mut base = format!("{prefix}__{tag}__{suffix}");
        if !names.insert(base.to_lowercase()) {
            base = format!(
                "{base}__{}",
                &format!("{:x}", Sha256::digest(text(member, "modId").as_bytes()))[..12]
            );
        }
        let divided = vpk.files().len() > 1;
        if divided && !server {
            warnings.push(format!(
                "{} 是原生分卷 VPK，索引和全部数据卷将一起导出。",
                text(member, "title")
            ));
        }
        if server {
            let report = crate::server_vpk::inspect(&vpk, ctx)?;
            for chapter in report["dictionaries"].as_array().unwrap() {
                if chapter["status"] != "present" {
                    warnings.push(format!(
                        "{}：{} 字典{}，本次仅精简，不修复字典。",
                        text(member, "title"),
                        text(chapter, "path"),
                        if chapter["status"] == "missing" {
                            "缺失"
                        } else {
                            "未能核实"
                        }
                    ));
                }
            }
            let source_files = vpk
                .files()
                .iter()
                .map(|(path, _)| Ok(json!({"source":path,"stamp":mod_files::full_stamp(path)?})))
                .collect::<Result<Vec<Value>>>()?;
            files.push(json!({"source":file,"stamp":mod_files::full_stamp(file)?,"sourceFiles":source_files,"name":format!("{base}.vpk"),"bytes":vpk.files().iter().map(|(_,n)|n).sum::<u64>(),"modId":member["modId"],"workshopId":member["workshopId"],"title":member["title"],"role":role,"originalName":file.file_name().unwrap_or_default().to_string_lossy(),"server":report}));
            continue;
        }
        for (part, bytes) in vpk.files() {
            let name = if divided {
                if part == file {
                    format!("{base}_dir.vpk")
                } else {
                    let filename = file
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default();
                    let stem = &filename[..filename.len() - 8];
                    let ending = part
                        .file_name()
                        .and_then(|s| s.to_str())
                        .and_then(|s| s.get(stem.len()..))
                        .ok_or_else(|| Error::new("invalid_vpk", "分卷文件名无法匹配。"))?;
                    format!("{base}{ending}")
                }
            } else {
                format!("{base}.vpk")
            };
            mod_files::safe_relative(&name)?;
            files.push(json!({"source":part,"stamp":mod_files::full_stamp(part)?,"name":name,"bytes":bytes,"modId":member["modId"],"workshopId":member["workshopId"],"title":member["title"],"role":role,"originalName":part.file_name().unwrap_or_default().to_string_lossy()}));
        }
    }
    if files.is_empty() {
        return Err(Error::new("map_empty", "请选择至少一个已下载的 VPK。"));
    }
    let total: u64 = files
        .iter()
        .map(|f| f["bytes"].as_u64().unwrap_or_default())
        .sum();
    let gaps = part_gaps(selection);
    warnings.extend(gaps.clone());
    let zip_parts = if !server {
        Some(1)
    } else {
        let estimated:Vec<_>=files.iter().map(|f|json!({"bytes":f["server"]["keptBytes"].as_u64().unwrap_or_default()+1024*1024})).collect();
        batches(&estimated, UPLOAD_LIMIT, ZIP_RESERVE)
            .ok()
            .map(|p| p.len())
    };
    if zip_parts.is_none() {
        warnings.push("单个精简文件连同 ZIP 封装接近或超过 2 GiB；生成时将按实际大小检查，超限时需减少内容或使用完整分发包。".into());
    }
    let signature = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(
            &json!({"selection":selection,"files":files})
        )?)
    );
    Ok(
        json!({"selection":selection,"files":files,"prefix":prefix,"totalBytes":total,"zipParts":zip_parts,"warnings":warnings,"partGaps":gaps,"signature":signature}),
    )
}

pub(super) fn part_gaps(selection: &Value) -> Vec<String> {
    let re = regex::Regex::new(r"(?i)part\s*[-_:]?\s*(\d{1,3})\s*(?:of|/)\s*(\d{1,3})")
        .expect("Part count");
    let mut expected = 0;
    let mut parts = std::collections::HashSet::new();
    if let Some(members) = selection["members"].as_array() {
        for member in members {
            if let Some(c) = re.captures(text(member, "title")) {
                let count = c[2].parse::<u64>().unwrap_or(0);
                if count <= 1000 {
                    expected = expected.max(count);
                }
                if member["selected"] != false {
                    parts.insert(c[1].parse::<u64>().unwrap_or(0));
                }
            } else if member["role"] == "part" && member["selected"] != false {
                if let Some(n) = member["part"].as_u64() {
                    parts.insert(n);
                }
            }
        }
    }
    let missing: Vec<_> = (1..=expected)
        .filter(|n| !parts.contains(n))
        .map(|n| n.to_string())
        .collect();
    if missing.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "标题标注共 {expected} 个 Part，目前缺少 Part {}；请补充链接或核对实际发行文件。",
            missing.join("、")
        )]
    }
}

fn batches(files: &[Value], limit: u64, reserve: u64) -> Result<Vec<Vec<usize>>> {
    let mut result = Vec::new();
    let mut current = Vec::new();
    let mut size = reserve;
    for (i, file) in files.iter().enumerate() {
        let bytes =
            file["bytes"].as_u64().unwrap_or_default() + 512 + 2 * text(file, "name").len() as u64;
        if bytes + reserve > limit {
            return Err(Error::new(
                "upload_too_large",
                "单个 VPK 无法放进 2 GiB 上传包，请减少内容或使用完整分发包。",
            ));
        }
        if size + bytes > limit {
            result.push(std::mem::take(&mut current));
            size = reserve;
        }
        current.push(i);
        size += bytes;
    }
    if !current.is_empty() {
        result.push(current);
    }
    Ok(result)
}

pub(super) fn target(raw: &Path, protected: &[PathBuf]) -> Result<PathBuf> {
    if !raw.is_absolute() || !fs::metadata(raw)?.is_dir() {
        return Err(Error::new("invalid_argument", "请选择现有输出目录。"));
    }
    let path = dunce::canonicalize(raw)?;
    for root in protected {
        if root.exists() && path.starts_with(dunce::canonicalize(root)?) {
            return Err(Error::new(
                "unsafe_export_target",
                "请选择 Mod 库、游戏目录和应用数据目录以外的位置，避免重复加载导出的地图。",
            ));
        }
    }
    Ok(path)
}

fn check_sources(files: &[Value]) -> Result<()> {
    for file in files {
        let source = Path::new(text(file, "source"));
        mod_files::regular(source)?;
        if mod_files::full_stamp(source)? != text(file, "stamp") {
            return Err(Error::new(
                "file_changed",
                "地图文件已变化，请重新预览后导出。",
            ));
        }
        if let Some(volumes) = file["sourceFiles"].as_array() {
            check_sources(volumes)?;
        }
    }
    Ok(())
}

fn copy(
    source: &Value,
    output: &mut impl Write,
    ctx: &Context,
    done: &mut u64,
    total: u64,
) -> Result<()> {
    check_sources(std::slice::from_ref(source))?;
    let mut input = File::open(text(source, "source"))?;
    let mut buffer = vec![0; 512 * 1024];
    let mut bytes = 0;
    let mut report = Instant::now() - Duration::from_secs(1);
    loop {
        ctx.check()?;
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if bytes > source["bytes"].as_u64().unwrap_or_default() {
            return Err(Error::new("file_changed", "导出期间地图文件已变化。"));
        }
        output.write_all(&buffer[..n])?;
        *done += n as u64;
        if report.elapsed() > Duration::from_millis(100) {
            ctx.report(json!({"done":done,"total":total,"unit":"bytes"}));
            report = Instant::now();
        }
    }
    if bytes != source["bytes"].as_u64().unwrap_or_default() {
        return Err(Error::new("file_changed", "导出期间地图文件已变化。"));
    }
    check_sources(std::slice::from_ref(source))?;
    Ok(())
}

struct Published {
    files: Vec<PathBuf>,
    complete: bool,
}
impl Drop for Published {
    fn drop(&mut self) {
        if !self.complete {
            for path in &self.files {
                let _ = fs::remove_file(path);
            }
        }
    }
}

pub(super) fn export(plan: &Value, dir: &Path, ctx: &Context) -> Result<Value> {
    let prefix = text(plan, "prefix");
    mod_files::safe_relative(prefix)?;
    if prefix.contains('/') {
        return Err(Error::new("unsafe_path", "导出名称不能包含目录。"));
    }
    let original_files = plan["files"]
        .as_array()
        .ok_or_else(|| Error::new("invalid_argument", "导出清单无效。"))?;
    for file in original_files {
        let name = text(file, "name");
        mod_files::safe_relative(name)?;
        if name.contains(['/', '\\']) || !name.ends_with(".vpk") {
            return Err(Error::new("unsafe_path", "导出文件名需要是单个 VPK 名称。"));
        }
    }
    check_sources(original_files)?;
    let temp = tempfile::Builder::new()
        .prefix(".matcha-export-")
        .tempdir_in(dir)?;
    let processing = tempfile::Builder::new()
        .prefix("processed-")
        .tempdir_in(temp.path())?;
    let server = plan["selection"]["mode"] == "server";
    let mut files = original_files.clone();
    if server {
        for file in &mut files {
            ctx.check()?;
            let target = processing.path().join(text(file, "name"));
            crate::server_vpk::trim(Path::new(text(file, "source")), &target, ctx)?;
            file["source"] = json!(target);
            file["stamp"] = json!(mod_files::full_stamp(&target)?);
            file["bytes"] = json!(fs::metadata(&target)?.len());
            file.as_object_mut().unwrap().remove("sourceFiles");
        }
    }
    let total = files
        .iter()
        .map(|f| f["bytes"].as_u64().unwrap_or_default())
        .sum::<u64>();
    let mut done = 0;
    ctx.report(json!({"phase":"packing","done":0,"total":total,"unit":"bytes"}));
    let parts = if server {
        batches(&files, UPLOAD_LIMIT, ZIP_RESERVE)?
    } else {
        vec![(0..files.len()).collect()]
    };
    let mut archives = Vec::new();
    for (part, indices) in parts.iter().enumerate() {
        ctx.check()?;
        let package = if parts.len() == 1 {
            format!("{prefix}.zip")
        } else {
            format!("{prefix}__upload{:02}.zip", part + 1)
        };
        let mut staged = tempfile::NamedTempFile::new_in(temp.path())?;
        let mut writer = zip::ZipWriter::new(staged.as_file_mut());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for &index in indices {
            let source = &files[index];
            writer
                .start_file(
                    text(source, "name"),
                    options.large_file(
                        source["bytes"].as_u64().unwrap_or_default() >= u32::MAX as u64,
                    ),
                )
                .map_err(zip_error)?;
            copy(source, &mut writer, ctx, &mut done, total)?;
        }
        let file = writer.finish().map_err(zip_error)?;
        file.sync_all()?;
        if server && file.metadata()?.len() > UPLOAD_LIMIT {
            return Err(Error::new(
                "upload_too_large",
                "ZIP 超过服务器 2 GiB 上限，请减少所选内容或使用完整分发包。",
            ));
        }
        archives.push((package, staged));
    }
    check_sources(original_files)?;
    processing.close()?;
    ctx.check()?;
    let mut published = Published {
        files: Vec::new(),
        complete: false,
    };
    for (name, mut staged) in archives {
        let stem = name.strip_suffix(".zip").unwrap_or(&name);
        let mut saved = false;
        for number in 1..=1000 {
            ctx.check()?;
            let target = dir.join(if number == 1 {
                name.clone()
            } else {
                format!("{stem} ({number}).zip")
            });
            match staged.persist_noclobber(&target) {
                Ok(_) => {
                    published.files.push(target);
                    saved = true;
                    break;
                }
                Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    staged = error.file;
                }
                Err(error) => return Err(error.error.into()),
            }
        }
        if !saved {
            return Err(Error::new(
                "file_exists",
                "同名压缩包过多，请换一个导出名称。",
            ));
        }
    }
    ctx.check()?;
    temp.close()?;
    published.complete = true;
    Ok(
        json!({"dir":dir,"outputs":published.files,"fileCount":files.len(),"done":total,"total":total,"unit":"bytes","exportMode":plan["selection"]["mode"]}),
    )
}

#[cfg(test)]
pub(super) fn fixture_vpk(path: &Path, data: &[u8], external: bool) {
    let mut tree = b"bin\0maps\0fixture\0".to_vec();
    tree.extend(crc32fast::hash(data).to_le_bytes());
    tree.extend(0u16.to_le_bytes());
    tree.extend(if external { 0u16 } else { 0x7fffu16 }.to_le_bytes());
    tree.extend(0u32.to_le_bytes());
    tree.extend((data.len() as u32).to_le_bytes());
    tree.extend(0xffffu16.to_le_bytes());
    tree.extend([0, 0, 0]);
    let mut vpk = Vec::new();
    vpk.extend(0x55aa1234u32.to_le_bytes());
    vpk.extend(1u32.to_le_bytes());
    vpk.extend((tree.len() as u32).to_le_bytes());
    vpk.extend(tree);
    if external {
        let name = path.file_name().unwrap().to_str().unwrap();
        fs::write(
            path.with_file_name(format!("{}_000.vpk", &name[..name.len() - 8])),
            data,
        )
        .unwrap();
    } else {
        vpk.extend(data);
    }
    fs::write(path, vpk).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    fn plan(dir: &Path, payload: usize) -> (Value, Vec<PathBuf>) {
        let mut sources = Vec::new();
        let mut paths = Vec::new();
        for index in 1..=2 {
            let file = dir.join(format!("original{index}.vpk"));
            fixture_vpk(&file, &vec![index as u8; payload], false);
            sources.push(json!({"file":file,"member":{"modId":format!("local{index}"),"title":"测试地图","role":if index==1 {"main"} else {"sound"}}}));
            paths.push(file);
        }
        (
            preview(
                &json!({"id":"selection","title":"测试地图","prefix":"测试 地图","members":[]}),
                &sources,
                &Context::default(),
            )
            .unwrap(),
            paths,
        )
    }

    #[test]
    fn exports_only_vpk_zip_files_without_overwriting_existing_packages() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        fs::create_dir(&output).unwrap();
        let (plan, paths) = plan(dir.path(), 64);
        let originals: Vec<_> = paths.iter().map(|p| fs::read(p).unwrap()).collect();
        let result = export(&plan, &output, &Context::default()).unwrap();
        assert_eq!(Path::new(text(&result, "dir")), output);
        let zip_path = Path::new(result["outputs"][0].as_str().unwrap());
        assert_eq!(zip_path.parent().unwrap(), output);
        let mut zip = zip::ZipArchive::new(File::open(zip_path).unwrap()).unwrap();
        assert_eq!(zip.len(), 2);
        for (i, file) in plan["files"].as_array().unwrap().iter().enumerate() {
            let mut data = Vec::new();
            zip.by_name(text(file, "name"))
                .unwrap()
                .read_to_end(&mut data)
                .unwrap();
            assert_eq!(data, originals[i]);
        }
        drop(zip);
        let first_bytes = fs::read(zip_path).unwrap();
        let second = export(&plan, &output, &Context::default()).unwrap();
        let second_path = Path::new(second["outputs"][0].as_str().unwrap());
        assert_ne!(zip_path, second_path);
        assert!(second_path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with(" (2).zip"));
        assert_eq!(fs::read(zip_path).unwrap(), first_bytes);
        assert_eq!(fs::read_dir(&output).unwrap().count(), 2);
        for entry in fs::read_dir(&output).unwrap() {
            let entry = entry.unwrap();
            assert!(entry.file_type().unwrap().is_file());
            assert_eq!(entry.path().extension().unwrap(), "zip");
        }
        fs::write(second_path, b"changed exported copy").unwrap();
        fs::remove_file(zip_path).unwrap();
        for (file, original) in paths.iter().zip(originals) {
            assert_eq!(fs::read(file).unwrap(), original);
        }
    }

    #[test]
    fn cancel_and_changed_source_never_publish_a_partial_selection() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        fs::create_dir(&output).unwrap();
        let (plan, paths) = plan(dir.path(), 1024 * 1024);
        let before = fs::read(&paths[0]).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let ctx = Context {
            cancelled,
            progress: Some(Arc::new(move |_| {
                flag.store(true, Ordering::Release);
            })),
            rate: None,
        };
        assert_eq!(
            export(&plan, &output, &ctx).unwrap_err().code,
            "operation_canceled"
        );
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
        let mut unsafe_plan = plan.clone();
        unsafe_plan["prefix"] = json!("../outside");
        assert_eq!(
            export(&unsafe_plan, &output, &Context::default())
                .unwrap_err()
                .code,
            "unsafe_path"
        );
        assert_eq!(fs::read(&paths[0]).unwrap(), before);
        fs::write(&paths[1], b"different version").unwrap();
        assert_eq!(
            export(&plan, &output, &Context::default())
                .unwrap_err()
                .code,
            "file_changed"
        );
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
    }

    #[test]
    fn independent_zip_parts_obey_upload_limit_and_never_split_a_vpk() {
        let files = vec![
            json!({"bytes":UPLOAD_LIMIT/2}),
            json!({"bytes":UPLOAD_LIMIT/2}),
            json!({"bytes":128}),
        ];
        assert_eq!(
            batches(&files, UPLOAD_LIMIT, ZIP_RESERVE).unwrap(),
            vec![vec![0], vec![1, 2]]
        );
        assert!(batches(&[json!({"bytes":UPLOAD_LIMIT})], UPLOAD_LIMIT, ZIP_RESERVE).is_err());
        assert!(!part_gaps(
            &json!({"members":[{"title":"Deathcraft II (Part 1 of 7)","selected":true}]})
        )
        .is_empty());
    }

    #[test]
    fn native_volumes_keep_their_matching_stems_in_full_exports() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("original_DIR.VPK");
        fixture_vpk(&file, b"volume payload", true);
        let plan = preview(
            &json!({"id":"selection","title":"分卷地图","prefix":"分卷地图"}),
            &[json!({"file":file,"member":{"modId":"local","title":"分卷地图","role":"main"}})],
            &Context::default(),
        )
        .unwrap();
        assert_eq!(plan["zipParts"], 1);
        let output = dir.path().join("output");
        fs::create_dir(&output).unwrap();
        let result = export(&plan, &output, &Context::default()).unwrap();
        let extracted = tempfile::tempdir().unwrap();
        let mut zip =
            zip::ZipArchive::new(File::open(result["outputs"][0].as_str().unwrap()).unwrap())
                .unwrap();
        assert_eq!(zip.len(), 2);
        zip.extract(extracted.path()).unwrap();
        let index = extracted.path().join(text(&plan["files"][0], "name"));
        assert_eq!(
            Vpk::open(&index)
                .unwrap()
                .entry("maps/fixture.bin")
                .unwrap()
                .read(1024)
                .unwrap(),
            b"volume payload"
        );
        assert_eq!(
            target(&output, &[dir.path().to_owned()]).unwrap_err().code,
            "unsafe_export_target"
        );
    }
}
