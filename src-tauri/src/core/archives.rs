use crate::{
    mod_files::{self, Identity},
    storage,
    vpk_tasks::Stage,
    Context, Error, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

const MAX_ENTRIES: usize = 4096;
const MAX_VPK_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const RECEIPT: &str = ".matcha-extracted.json";
fn text<'a>(p: &'a Value, key: &str) -> &'a str {
    p[key].as_str().unwrap_or_default()
}
fn key(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}
fn stamp(file: &Path) -> Result<String> {
    let s = Identity::read(file)?;
    Ok(format!("{}:{}:{}:{}", s.dev, s.ino, s.size, s.modified_ms))
}
fn index(name: &str) -> bool {
    let lower = name.to_lowercase();
    if !lower.ends_with(".vpk") {
        return false;
    }
    let stem = lower.trim_end_matches(".vpk");
    !stem
        .rsplit_once('_')
        .is_some_and(|(_, n)| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()))
}
fn strings(v: &Value) -> Result<Vec<String>> {
    let values = v
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::new("invalid_argument", "请勾选要导入的 VPK。"))?;
    let mut result = Vec::new();
    for value in values {
        let name = value
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::new("invalid_argument", "VPK 路径需要文本。"))?;
        if !result.iter().any(|s| s == name) {
            result.push(name.to_owned());
        }
    }
    Ok(result)
}
fn file(p: &Value) -> Result<PathBuf> {
    let file = Path::new(text(p, "file"));
    if !file.is_absolute() {
        return Err(Error::new("unsafe_path", "归档文件需要完整路径。"));
    }
    mod_files::regular(file)?;
    Ok(file.to_path_buf())
}
fn zip_error(e: zip::result::ZipError) -> Error {
    Error::new("archive_format", format!("ZIP 归档无法读取：{e}"))
}
#[derive(Clone)]
struct Entry {
    name: String,
    index: usize,
    size: u64,
}
fn open(file: &Path) -> Result<(zip::ZipArchive<File>, Vec<Entry>)> {
    mod_files::regular(file)?;
    if !file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    {
        return Err(Error::new(
            "archive_format",
            "请先解压这个文件，再导入其中的 VPK。",
        ));
    }
    let mut zip = zip::ZipArchive::new(File::open(file)?).map_err(zip_error)?;
    if zip.len() > MAX_ENTRIES {
        return Err(Error::new(
            "archive_limit",
            "压缩包文件超过 4096 项，请先在文件夹中整理。",
        ));
    }
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    let mut bytes = 0u64;
    for i in 0..zip.len() {
        let e = zip.by_index_raw(i).map_err(zip_error)?;
        let name = e.name().to_owned();
        mod_files::safe_relative(name.trim_end_matches('/'))?;
        if e.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(Error::new(
                "unsafe_path",
                "压缩包包含链接文件，请先整理后导入。",
            ));
        }
        if e.is_dir() {
            continue;
        }
        if !seen.insert(name.to_lowercase()) {
            return Err(Error::new(
                "archive_duplicate",
                "压缩包包含重复文件名，请先整理。",
            ));
        }
        if !name.to_lowercase().ends_with(".vpk") {
            continue;
        }
        if e.encrypted() {
            return Err(Error::new(
                "archive_encrypted",
                "这是加密 ZIP，请使用作者提供的密码解压后导入。",
            ));
        }
        bytes = bytes
            .checked_add(e.size())
            .filter(|n| *n <= MAX_VPK_BYTES)
            .ok_or_else(|| {
                Error::new(
                    "archive_limit",
                    "VPK 解压大小超过 8 GiB，请在文件夹中解压后导入。",
                )
            })?;
        result.push(Entry {
            name,
            index: i,
            size: e.size(),
        });
    }
    Ok((zip, result))
}
fn listing(file: &Path) -> Result<Value> {
    let (_, entries) = open(file)?;
    Ok(
        json!({"items":entries.iter().filter(|e|index(&e.name)).map(|e|json!({"name":e.name,"size":e.size})).collect::<Vec<_>>()}),
    )
}
fn included(name: &str, selected: &[String]) -> bool {
    selected.iter().any(|n| {
        if n == name {
            return true;
        }
        let lower = n.to_lowercase();
        lower
            .strip_suffix("_dir.vpk")
            .and_then(|prefix| {
                name.to_lowercase()
                    .strip_prefix(&format!("{prefix}_"))
                    .map(str::to_owned)
            })
            .and_then(|suffix| suffix.strip_suffix(".vpk").map(str::to_owned))
            .is_some_and(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()))
    })
}
#[derive(Serialize, Deserialize)]
struct ExtractedFile {
    name: String,
    stamp: String,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    owner: String,
    version: u32,
    id: String,
    archive: PathBuf,
    archive_stamp: String,
    selected: Vec<String>,
    files: Vec<ExtractedFile>,
}
fn target(stage: &Path, name: &str, create: bool) -> Result<PathBuf> {
    let relative = mod_files::safe_relative(name)?;
    let parent = relative.parent().unwrap_or(Path::new(""));
    let mut folder = stage.to_path_buf();
    for component in parent.components() {
        folder = mod_files::directory(&folder.join(component), create, false)?;
    }
    Ok(folder.join(relative.file_name().unwrap_or_default()))
}
fn extract(file: &Path, selected: &Value, ctx: &Context) -> Result<Vec<PathBuf>> {
    if file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("vpk"))
    {
        return Ok(vec![file.to_path_buf()]);
    }
    let selected = strings(selected)?;
    if selected.iter().any(|n| !index(n)) {
        return Err(Error::new("invalid_argument", "请选择 VPK 主文件。"));
    }
    let before = stamp(file)?;
    let (mut zip, entries) = open(file)?;
    if selected
        .iter()
        .any(|n| !entries.iter().any(|e| e.name == *n))
    {
        return Err(Error::new(
            "archive_changed",
            "压缩包内容已变化，请重新选择。",
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let parent = file
        .parent()
        .ok_or_else(|| Error::new("unsafe_path", "缺少归档目录。"))?;
    let stage = Stage::create(parent, &id, "archive")?;
    let result = (|| {
        let mut files = Vec::new();
        let total = entries
            .iter()
            .filter(|e| included(&e.name, &selected))
            .map(|e| e.size)
            .sum::<u64>();
        let mut done = 0u64;
        for e in entries.iter().filter(|e| included(&e.name, &selected)) {
            ctx.check()?;
            let path = target(&stage.path, &e.name, true)?;
            let mut source = zip.by_index(e.index).map_err(zip_error)?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            let mut count = 0u64;
            let mut buffer = vec![0; 262144];
            loop {
                ctx.check()?;
                let n = source
                    .read(&mut buffer)
                    .map_err(|e| Error::new("archive_crc", format!("ZIP 数据校验失败：{e}")))?;
                if n == 0 {
                    break;
                }
                count += n as u64;
                if count > e.size {
                    return Err(Error::new("archive_limit", "ZIP 数据超过声明的大小。"));
                }
                output.write_all(&buffer[..n])?;
                done += n as u64;
                ctx.report(json!({"state":"extracting","done":done,"total":total,"unit":"bytes","file":e.name}));
            }
            if count != e.size {
                return Err(Error::new("archive_changed", "ZIP 文件数据被截断。"));
            }
            output.sync_all()?;
            drop(output);
            files.push(ExtractedFile {
                name: e.name.clone(),
                stamp: stamp(&path)?,
            });
        }
        ctx.check()?;
        if stamp(file)? != before {
            return Err(Error::new(
                "file_changed",
                "解压期间归档已变化，请重新下载。",
            ));
        }
        let receipt = Receipt {
            owner: "matcha-archive".into(),
            version: 1,
            id,
            archive: file.to_path_buf(),
            archive_stamp: before,
            selected: selected.clone(),
            files,
        };
        mod_files::create_bytes(&stage.path.join(RECEIPT), &serde_json::to_vec(&receipt)?)?;
        selected
            .iter()
            .map(|name| target(&stage.path, name, false))
            .collect::<Result<Vec<_>>>()
    })();
    if result.is_err() {
        stage.clean()?;
    }
    result
}
fn release(p: &Value, ctx: &Context) -> Result<Value> {
    let archive = Path::new(text(p, "archive"));
    let paths = strings(&p["files"])?;
    if !archive.is_absolute()
        || !archive
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
    {
        return Err(Error::new("unsafe_path", "归档路径无效。"));
    }
    let parent = archive
        .parent()
        .ok_or_else(|| Error::new("unsafe_path", "缺少归档目录。"))?;
    let first = Path::new(&paths[0])
        .strip_prefix(parent)
        .ok()
        .and_then(|p| p.components().next())
        .ok_or_else(|| Error::new("unsafe_path", "解压文件不属于该归档目录。"))?;
    let id = first
        .as_os_str()
        .to_str()
        .and_then(|s| s.strip_prefix(".matcha-archive-"))
        .ok_or_else(|| Error::new("unsafe_path", "解压目录归属无效。"))?;
    let root = parent.join(first.as_os_str());
    if !mod_files::present(&root)? {
        return Ok(json!({"released":true}));
    }
    let stage = Stage::open(&root, id)?;
    let marker = root.join(RECEIPT);
    mod_files::regular(&marker)?;
    let receipt: Receipt = serde_json::from_slice(&fs::read(&marker)?)
        .map_err(|e| Error::new("archive_receipt", e.to_string()))?;
    if receipt.owner != "matcha-archive"
        || receipt.version != 1
        || receipt.id != id
        || key(&receipt.archive) != key(archive)
    {
        return Err(Error::new("archive_receipt", "解压清单与来源不符。"));
    }
    let expected: HashSet<_> = receipt
        .selected
        .iter()
        .map(|n| target(&root, n, false).map(|p| key(&p)))
        .collect::<Result<_>>()?;
    let supplied: HashSet<_> = paths.iter().map(|p| key(Path::new(p))).collect();
    if expected != supplied {
        return Err(Error::new(
            "archive_receipt",
            "请在所选 VPK 全部导入后清理解压目录。",
        ));
    }
    let mut files = Vec::new();
    let mut folders = HashSet::new();
    let mut names = HashSet::new();
    for entry in &receipt.files {
        if !included(&entry.name, &receipt.selected) || !names.insert(entry.name.clone()) {
            return Err(Error::new("archive_receipt", "解压清单包含无关文件。"));
        }
        let path = target(&root, &entry.name, false)?;
        if mod_files::present(&path)? && stamp(&path)? != entry.stamp {
            return Err(Error::new(
                "file_changed",
                "解压文件已变化，已保留暂存目录。",
            ));
        }
        let mut parent = path.parent();
        while let Some(p) = parent {
            if p == root {
                break;
            }
            folders.insert(p.to_path_buf());
            parent = p.parent();
        }
        files.push((path, entry.stamp.clone()));
    }
    let owned: HashSet<_> = files
        .iter()
        .map(|(path, _)| path.clone())
        .chain([root.join(RECEIPT), root.join(".matcha-task.json")])
        .collect();
    fn check(dir: &Path, owned: &HashSet<PathBuf>, folders: &HashSet<PathBuf>) -> Result<()> {
        for e in fs::read_dir(dir)? {
            let p = e?.path();
            let s = fs::symlink_metadata(&p)?;
            if s.file_type().is_symlink() {
                return Err(Error::new("unsafe_path", "解压目录出现链接，已保留。"));
            }
            if s.is_dir() {
                if !folders.contains(&p) {
                    return Err(Error::new(
                        "archive_recovery_required",
                        "解压目录出现其他文件夹，已保留。",
                    ));
                }
                check(&p, owned, folders)?;
            } else if !s.is_file() || !owned.contains(&p) {
                return Err(Error::new(
                    "archive_recovery_required",
                    "解压目录出现其他文件，已保留。",
                ));
            }
        }
        Ok(())
    }
    check(&root, &owned, &folders)?;
    for (path, expected_stamp) in files {
        ctx.check()?;
        if mod_files::present(&path)? {
            if stamp(&path)? != expected_stamp {
                return Err(Error::new(
                    "file_changed",
                    "清理期间解压文件已变化，已保留。",
                ));
            }
            fs::remove_file(path)?;
        }
    }
    let mut folders: Vec<_> = folders.into_iter().collect();
    folders.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for folder in folders {
        fs::remove_dir(folder)?;
    }
    fs::remove_file(marker)?;
    fs::remove_file(stage.path.join(".matcha-task.json"))?;
    fs::remove_dir(stage.path)?;
    Ok(json!({"released":true}))
}
fn browser_record(p: &Value) -> Result<Value> {
    let id = text(p, "id");
    if !id.split_once('-').is_some_and(|(a, b)| {
        !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|b| b.is_ascii_digit())
    }) {
        return Err(Error::new("invalid_argument", "下载记录标识无效。"));
    }
    let data = Path::new(text(p, "dataDir"));
    if !data.is_absolute() {
        return Err(Error::new("unsafe_path", "下载数据目录需要完整路径。"));
    }
    let records = data.join("browser/downloads.json");
    mod_files::regular(&records)?;
    let records = storage::read_json(&records, Value::Null)?;
    let row = records
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["id"] == id))
        .ok_or_else(|| Error::new("download_incomplete", "请等待文件下载完成。"))?;
    if row["state"] != "done" {
        return Err(Error::new("download_incomplete", "请等待文件下载完成。"));
    }
    if row["cleaned"] == true {
        return Err(Error::new(
            "download_cleaned",
            "这个压缩包已在导入后清理，请重新下载。",
        ));
    }
    let file = Path::new(text(row, "path"));
    let roots = if p["roots"].is_null() {
        vec![data.join("downloads/browser")]
    } else {
        strings(&p["roots"])?
            .into_iter()
            .map(PathBuf::from)
            .collect()
    };
    if !file.is_absolute()
        || !roots.iter().any(|r| {
            file.parent()
                .is_some_and(|parent| key(parent) == key(&r.join(id)))
        })
    {
        return Err(Error::new("unsafe_path", "下载目录与记录不符。"));
    }
    let mut parent = file.parent();
    while let Some(folder) = parent {
        mod_files::directory(folder, false, false)?;
        parent = folder.parent();
    }
    mod_files::regular(file)?;
    let mut row = row.clone();
    row["importStamp"] = json!(Identity::read(file)?.stamp());
    Ok(row)
}
pub fn call(command: &str, p: &Value, ctx: &Context) -> Result<Value> {
    ctx.check()?;
    match command {
        "browser-download-record" => browser_record(p),
        "archive-list" => listing(&file(p)?),
        "archive-extract" => Ok(json!({"files":extract(&file(p)?,&p["selected"],ctx)?})),
        "archive-release" => release(p, ctx),
        _ => Err(Error::new("unknown_command", command)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Cursor,
        sync::{atomic::Ordering, Arc},
    };
    fn fixture() -> (tempfile::TempDir, PathBuf, Vec<u8>) {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("archive.zip");
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file(
                "Mod/main.vpk",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(&vec![b'x'; 600000]).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        fs::write(&archive, &bytes).unwrap();
        (dir, archive, bytes)
    }
    #[test]
    fn deflated_archive_cancellation_removes_its_stage_and_retains_source_bytes() {
        let (dir, archive, bytes) = fixture();
        let mut ctx = Context::default();
        let canceled = ctx.cancelled.clone();
        ctx.progress = Some(Arc::new(move |v| {
            if v["state"] == "extracting" {
                canceled.store(true, Ordering::Release);
            }
        }));
        assert_eq!(
            extract(&archive, &json!(["Mod/main.vpk"]), &ctx)
                .unwrap_err()
                .code,
            "operation_canceled"
        );
        assert_eq!(fs::read(archive).unwrap(), bytes);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    #[test]
    fn deflated_archive_round_trip_checks_receipts_and_preserves_changed_outputs() {
        let (_dir, archive, _) = fixture();
        let files = extract(&archive, &json!(["Mod/main.vpk"]), &Context::default()).unwrap();
        assert_eq!(fs::read(&files[0]).unwrap(), vec![b'x'; 600000]);
        fs::write(&files[0], b"changed").unwrap();
        let params = json!({"archive":archive,"files":files});
        assert_eq!(
            release(&params, &Context::default()).unwrap_err().code,
            "file_changed"
        );
        assert_eq!(fs::read(&files[0]).unwrap(), b"changed");
    }
}
