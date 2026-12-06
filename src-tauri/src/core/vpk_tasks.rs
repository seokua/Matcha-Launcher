use crate::{
    mod_files::{self, full_stamp},
    storage, Context, Error, Result, Vpk,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_PACKAGE: u64 = 0x7fffffff;
fn changed() -> Error {
    Error::new("file_changed", "打包素材已变化，请重新拖入文件夹。")
}
fn uuid(id: &str) -> Result<()> {
    uuid::Uuid::parse_str(id).map_err(|_| Error::new("invalid_argument", "任务标识无效。"))?;
    Ok(())
}

pub(super) struct Stage {
    pub(super) path: PathBuf,
    id: String,
}
impl Stage {
    pub(super) fn open(path: &Path, id: &str) -> Result<Self> {
        uuid(id)?;
        mod_files::directory(path, false, false)?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if !["extract", "pack", "download", "archive"]
            .iter()
            .any(|k| name == format!(".matcha-{k}-{id}"))
        {
            return Err(Error::new("unsafe_path", "任务目录归属需要检查。"));
        }
        let marker = path.join(".matcha-task.json");
        mod_files::regular(&marker)?;
        if storage::read_json(&marker, Value::Null)?["id"] != id {
            return Err(Error::new("unsafe_path", "任务标记需要检查。"));
        }
        Ok(Self {
            path: path.to_path_buf(),
            id: id.into(),
        })
    }
    pub(super) fn create(parent: &Path, id: &str, kind: &str) -> Result<Self> {
        uuid(id)?;
        mod_files::directory(parent, false, false)?;
        let path = parent.join(format!(".matcha-{kind}-{id}"));
        if mod_files::present(&path)? {
            Self::open(&path, id)?.clean()?;
        }
        fs::create_dir(&path)?;
        mod_files::create_bytes(
            &path.join(".matcha-task.json"),
            &serde_json::to_vec(&json!({"id":id}))?,
        )?;
        Ok(Self {
            path,
            id: id.into(),
        })
    }
    pub(super) fn clean(&self) -> Result<()> {
        if !mod_files::present(&self.path)? {
            return Ok(());
        }
        Self::open(&self.path, &self.id)?;
        fn remove(path: &Path) -> Result<()> {
            let stat = fs::symlink_metadata(path)?;
            if stat.file_type().is_symlink() {
                return Err(Error::new(
                    "unsafe_path",
                    "暂存目录出现了未知目录链接，已保留。",
                ));
            }
            if stat.is_dir() {
                for e in fs::read_dir(path)? {
                    remove(&e?.path())?;
                }
                fs::remove_dir(path)?;
            } else {
                fs::remove_file(path)?;
            }
            Ok(())
        }
        for file in fs::read_dir(&self.path)? {
            let file = file?.path();
            if file.file_name().is_some_and(|n| n != ".matcha-task.json") {
                remove(&file)?;
            }
        }
        fs::remove_file(self.path.join(".matcha-task.json"))?;
        fs::remove_dir(&self.path)?;
        Ok(())
    }
}

fn source(file: &Path, root: Option<&Path>, replace: bool) -> Result<Value> {
    mod_files::directory(file, false, false)?;
    let file = dunce::canonicalize(file)?;
    let base = file
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| Error::new("invalid_argument", "请选择单个素材文件夹。"))?;
    let name = format!("{base}.vpk");
    mod_files::safe_relative(&name)?;
    if name.chars().count() > 255 {
        return Err(Error::new("invalid_argument", "素材文件夹名称太长。"));
    }
    let prefix = if [
        "materials",
        "models",
        "sound",
        "scripts",
        "maps",
        "missions",
        "particles",
        "resource",
        "scenes",
        "media",
        "cfg",
        "expressions",
    ]
    .contains(&base.to_lowercase().as_str())
    {
        base.to_lowercase()
    } else {
        String::new()
    };
    let mut result = json!({"kind":"folder","file":file,"name":name,"prefix":prefix,"sourceStamp":full_stamp(&file)?});
    if let Some(root) = root {
        let content = dunce::canonicalize(mod_files::directory(
            &root.join("left4dead2"),
            false,
            false,
        )?)?;
        if content.join("addons").starts_with(&file) {
            return Err(Error::new(
                "invalid_argument",
                "请选择单个 Mod 的素材文件夹。",
            ));
        }
        let present = mod_files::present(&content.join("addons").join(&name))?;
        if present && !replace {
            return Err(Error::new(
                "file_exists",
                "已有同名 VPK，请先查看替换提示。",
            ));
        }
        result["targetExists"] = json!(present);
    }
    Ok(result)
}

fn safe_title(raw: &str) -> String {
    let mut name: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(80)
        .collect();
    name = name.trim_end_matches([' ', '.']).to_owned();
    if name.is_empty() {
        name = "Mod".into();
    }
    if mod_files::safe_relative(&name).is_err() {
        name = "Mod_".to_owned() + &name;
    }
    name
}

pub fn call(command: &str, p: &Value, ctx: &Context) -> Result<Value> {
    let id = p["taskId"].as_str().unwrap_or_default();
    match command {
        "mod-folder-source" => source(
            Path::new(p["file"].as_str().unwrap_or_default()),
            p["gameRoot"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(Path::new),
            p["replaceExisting"] == true,
        ),
        "mod-task-clean" => {
            let path = Path::new(p["stage"].as_str().unwrap_or_default());
            if mod_files::present(path)? {
                Stage::open(path, id)?.clean()?;
            }
            Ok(json!({"cleaned":true}))
        }
        "mod-extract-stage" => extract(p, ctx),
        "mod-extract-publish" => {
            ctx.check()?;
            let stage = Stage::open(Path::new(p["stage"].as_str().unwrap_or_default()), id)?;
            let parent = Path::new(p["target"].as_str().unwrap_or_default());
            let parent = dunce::canonicalize(mod_files::directory(parent, false, false)?)?;
            if dunce::canonicalize(
                stage
                    .path
                    .parent()
                    .ok_or_else(|| Error::new("unsafe_path", "任务目录无父目录。"))?,
            )? != parent
            {
                return Err(Error::new("unsafe_path", "任务输出目录已变化。"));
            }
            let title = safe_title(p["title"].as_str().unwrap_or("Mod"));
            for n in 1..=10000 {
                let output = parent.join(if n == 1 {
                    title.clone()
                } else {
                    format!("{title} ({n})")
                });
                if mod_files::present(&output)? {
                    continue;
                }
                fs::rename(&stage.path, &output)?;
                fs::remove_file(output.join(".matcha-task.json"))?;
                return Ok(
                    json!({"dir":output,"done":p["done"],"total":p["total"],"fileCount":p["fileCount"]}),
                );
            }
            Err(Error::new("file_exists", "同名目录过多，请更换输出目录。"))
        }
        "mod-pack-stage" => pack(p, ctx),
        "mod-pack-publish" => {
            ctx.check()?;
            let stage = Stage::open(Path::new(p["stage"].as_str().unwrap_or_default()), id)?;
            let file = Path::new(p["file"].as_str().unwrap_or_default());
            if file.parent() != Some(stage.path.as_path()) {
                return Err(Error::new("unsafe_path", "打包任务的文件路径需要检查。"));
            }
            mod_files::regular(file)?;
            let parent = Path::new(p["exportDir"].as_str().unwrap_or_default());
            mod_files::directory(parent, false, false)?;
            if dunce::canonicalize(
                stage
                    .path
                    .parent()
                    .ok_or_else(|| Error::new("unsafe_path", "缺少父目录。"))?,
            )? != dunce::canonicalize(parent)?
            {
                return Err(Error::new("unsafe_path", "打包输出目录已变化。"));
            }
            let name = file.file_stem().unwrap_or_default().to_string_lossy();
            for n in 1..=10000 {
                let output = parent.join(if n == 1 {
                    format!("{name}.vpk")
                } else {
                    format!("{name} ({n}).vpk")
                });
                if mod_files::present(&output)? {
                    continue;
                }
                mod_files::link_or_copy(file, &output, ctx)?;
                return Ok(
                    json!({"output":output,"done":p["done"],"total":p["total"],"fileCount":p["fileCount"]}),
                );
            }
            Err(Error::new("file_exists", "同名 VPK 过多，请更换输出目录。"))
        }
        _ => Err(Error::new("unknown_command", command)),
    }
}

fn extract(p: &Value, ctx: &Context) -> Result<Value> {
    let file = Path::new(
        p["source"]
            .as_str()
            .ok_or_else(|| Error::new("mod_missing", "缺少解包来源。"))?,
    );
    let target = Path::new(
        p["target"]
            .as_str()
            .ok_or_else(|| Error::new("desktop_required", "请选择输出父目录。"))?,
    );
    if !target.is_absolute() {
        return Err(Error::new("desktop_required", "输出父目录需要绝对路径。"));
    }
    let vpk = Vpk::open(file)?;
    if let Some(expected) = p["sourceVersion"].as_array() {
        let versions: Vec<_> = vpk.versions().iter().map(|s| json!(s)).collect();
        if *expected != versions {
            return Err(Error::new(
                "file_changed",
                "源 Mod 在任务创建后已变化，请重新创建解包任务。",
            ));
        }
    }
    let total = vpk.entries().map(|(_, e)| e.size).sum::<u64>();
    if total > 32 * 1024 * 1024 * 1024 {
        return Err(Error::new("resource_too_large", "解包总量超过 32 GiB。"));
    }
    for (_, entry) in vpk.entries() {
        mod_files::safe_relative(&entry.path)?;
        if entry.path.split('/').next() == Some(".matcha-task.json") {
            return Err(Error::new("unsafe_path", "资源名称与任务标记冲突。"));
        }
    }
    let id = p["taskId"].as_str().unwrap_or_default();
    let stage = Stage::create(target, id, "extract")?;
    let result = (|| -> Result<Value> {
        let mut done = 0;
        let mut reported = Instant::now() - Duration::from_secs(1);
        for (_, entry) in vpk.entries() {
            ctx.check()?;
            let relative = mod_files::safe_relative(&entry.path)?;
            let output = stage.path.join(relative);
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(output)?;
            let base = done;
            done += entry.copy_to(&mut file, ctx, p["verifyCrc"] == true, |entry_done| {
                if reported.elapsed() > Duration::from_millis(50) {
                    ctx.report(json!({"done":base+entry_done,"total":total,"unit":"bytes"}));
                    reported = Instant::now();
                }
            })?;
            if reported.elapsed() > Duration::from_millis(50) {
                ctx.report(json!({"done":done,"total":total,"unit":"bytes"}));
                reported = Instant::now();
            }
        }
        vpk.validate_unchanged()?;
        ctx.check()?;
        let title = p["title"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| vpk.inventory()["title"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "Mod".into());
        ctx.report(json!({"done":done,"total":total,"unit":"bytes"}));
        Ok(
            json!({"stage":stage.path,"taskId":id,"target":target,"title":title,"done":done,"total":total,"fileCount":vpk.entries().count()}),
        )
    })();
    if result.is_err() {
        stage.clean()?;
    }
    result
}

struct Resource {
    name: String,
    disk: Option<PathBuf>,
    data: Vec<u8>,
    size: u64,
    stamp: String,
}
fn collect(
    folder: &Path,
    prefix: &str,
    files: &mut Vec<Resource>,
    dirs: &mut Vec<(PathBuf, String)>,
    names: &mut HashSet<String>,
    payload: &mut u64,
    ctx: &Context,
) -> Result<()> {
    ctx.check()?;
    mod_files::directory(folder, false, false)?;
    dirs.push((folder.to_path_buf(), full_stamp(folder)?));
    let mut entries: Vec<_> = fs::read_dir(folder)?
        .map(|r| r.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    entries.sort();
    for path in entries {
        ctx.check()?;
        let basename = path.file_name().unwrap_or_default().to_string_lossy();
        if [
            ".git",
            ".svn",
            ".hg",
            ".ds_store",
            "thumbs.db",
            "desktop.ini",
        ]
        .contains(&basename.to_lowercase().as_str())
        {
            continue;
        }
        let name = if prefix.is_empty() {
            basename.into_owned()
        } else {
            format!("{prefix}/{basename}")
        };
        mod_files::safe_relative(&name)?;
        let stat = fs::symlink_metadata(&path)?;
        if stat.file_type().is_symlink() {
            return Err(Error::new("unsafe_path", "请移出文件或目录链接。"));
        }
        if stat.is_dir() {
            collect(&path, &name, files, dirs, names, payload, ctx)?;
        } else {
            mod_files::regular(&path)?;
            if name.to_lowercase().ends_with(".vpk") {
                return Err(Error::new(
                    "nested_vpk",
                    "文件夹里已有 VPK，请直接导入现成的文件。",
                ));
            }
            if !names.insert(name.to_lowercase()) {
                return Err(Error::new("invalid_argument", "资源路径重复。"));
            }
            files.push(Resource {
                name,
                disk: Some(path.clone()),
                data: Vec::new(),
                size: stat.len(),
                stamp: full_stamp(&path)?,
            });
            *payload += stat.len();
            if files.len() > 250000 || *payload > MAX_PACKAGE {
                return Err(Error::new(
                    "resource_too_large",
                    "单包上限为 2 GiB、25 万个资源。",
                ));
            }
        }
    }
    Ok(())
}
fn pack(p: &Value, ctx: &Context) -> Result<Value> {
    let input = Path::new(p["file"].as_str().unwrap_or_default());
    let export = p["exportDir"].as_str().map(Path::new);
    let root = p["gameRoot"].as_str().map(Path::new);
    let input = source(
        input,
        if export.is_none() { root } else { None },
        p["replaceExisting"] == true,
    )?;
    if p["sourceStamp"] != input["sourceStamp"] {
        return Err(changed());
    }
    let folder = Path::new(input["file"].as_str().expect("source"));
    let parent = if let Some(export) = export {
        let parent = dunce::canonicalize(mod_files::directory(export, false, false)?)?;
        if parent.starts_with(folder) {
            return Err(Error::new("invalid_argument", "输出目录不能在素材目录内。"));
        }
        parent
    } else {
        root.ok_or_else(|| Error::new("game_root_required", "缺少游戏目录。"))?
            .join("left4dead2")
    };
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let mut names = HashSet::new();
    let mut byte_count = 0;
    collect(
        folder,
        input["prefix"].as_str().unwrap_or_default(),
        &mut files,
        &mut dirs,
        &mut names,
        &mut byte_count,
        ctx,
    )?;
    if files.is_empty() {
        return Err(Error::new("empty_folder", "这个文件夹没有可打包的文件。"));
    }
    if !names.contains("addoninfo.txt") {
        let data=format!("\"AddonInfo\"\r\n{{\r\n\t\"addonSteamAppID\" \"550\"\r\n\t\"addontitle\" \"{}\"\r\n}}\r\n",folder.file_name().unwrap_or_default().to_string_lossy()).into_bytes();
        files.push(Resource {
            name: "addoninfo.txt".into(),
            disk: None,
            size: data.len() as u64,
            data,
            stamp: String::new(),
        });
    }
    let payload = files.iter().map(|f| f.size).sum::<u64>();
    let mut groups = BTreeMap::<String, BTreeMap<String, Vec<(usize, String, u64)>>>::new();
    let mut offset = 0;
    for (i, file) in files.iter().enumerate() {
        let path = Path::new(&file.name);
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(" ")
            .to_owned();
        let parent = path
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| " ".into());
        let stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        groups
            .entry(ext)
            .or_default()
            .entry(parent)
            .or_default()
            .push((i, stem, offset));
        offset += file.size;
    }
    let mut tree = Vec::new();
    let mut crc_positions = vec![0; files.len()];
    for (ext, dirs) in groups {
        tree.extend_from_slice(ext.as_bytes());
        tree.push(0);
        for (dir, resources) in dirs {
            tree.extend_from_slice(dir.as_bytes());
            tree.push(0);
            for (i, name, offset) in resources {
                tree.extend_from_slice(name.as_bytes());
                tree.push(0);
                crc_positions[i] = tree.len();
                tree.extend_from_slice(&0u32.to_le_bytes());
                tree.extend_from_slice(&0u16.to_le_bytes());
                tree.extend_from_slice(&0x7fffu16.to_le_bytes());
                tree.extend_from_slice(&(offset as u32).to_le_bytes());
                tree.extend_from_slice(&(files[i].size as u32).to_le_bytes());
                tree.extend_from_slice(&0xffffu16.to_le_bytes());
            }
            tree.push(0);
        }
        tree.push(0);
    }
    tree.push(0);
    if tree.len() > 64 * 1024 * 1024 || payload + tree.len() as u64 + 12 > MAX_PACKAGE {
        return Err(Error::new(
            "resource_too_large",
            "目录树或素材超出单个 VPK 容量。",
        ));
    }
    let id = p["taskId"].as_str().unwrap_or_default();
    let stage = Stage::create(&parent, id, "pack")?;
    let result = (|| -> Result<Value> {
        let file = stage
            .path
            .join(input["name"].as_str().expect("source name"));
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)?;
        output.seek(SeekFrom::Start(12 + tree.len() as u64))?;
        let mut buffer = vec![0; 512 * 1024];
        let mut done = 0;
        let mut report = Instant::now() - Duration::from_secs(1);
        for (i, resource) in files.iter().enumerate() {
            ctx.check()?;
            let mut crc = crc32fast::Hasher::new();
            if let Some(path) = &resource.disk {
                if full_stamp(path)? != resource.stamp {
                    return Err(changed());
                }
                let mut source = File::open(path)?;
                let mut copied = 0;
                loop {
                    ctx.check()?;
                    let n = source.read(&mut buffer)?;
                    if n == 0 {
                        break;
                    }
                    copied += n as u64;
                    if copied > resource.size {
                        return Err(changed());
                    }
                    output.write_all(&buffer[..n])?;
                    crc.update(&buffer[..n]);
                    done += n as u64;
                    if report.elapsed() > Duration::from_millis(50) {
                        ctx.report(json!({"done":done,"total":payload,"unit":"bytes"}));
                        report = Instant::now();
                    }
                }
                if copied != resource.size || full_stamp(path)? != resource.stamp {
                    return Err(changed());
                }
            } else {
                output.write_all(&resource.data)?;
                crc.update(&resource.data);
                done += resource.size;
            }
            tree[crc_positions[i]..crc_positions[i] + 4]
                .copy_from_slice(&crc.finalize().to_le_bytes());
        }
        for (dir, stamp) in &dirs {
            if full_stamp(dir)? != *stamp {
                return Err(changed());
            }
        }
        output.seek(SeekFrom::Start(0))?;
        output.write_all(&0x55aa1234u32.to_le_bytes())?;
        output.write_all(&1u32.to_le_bytes())?;
        output.write_all(&(tree.len() as u32).to_le_bytes())?;
        output.write_all(&tree)?;
        output.sync_all()?;
        ctx.check()?;
        ctx.report(json!({"done":done,"total":payload,"unit":"bytes"}));
        Ok(
            json!({"stage":stage.path,"taskId":id,"file":file,"exportDir":export,"done":done,"total":payload,"fileCount":files.len()}),
        )
    })();
    if result.is_err() {
        stage.clean()?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_cleans_only_its_owned_stage_and_preserves_sources() {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("materials");
        fs::create_dir(&input).unwrap();
        let bytes = vec![42; 1024 * 1024];
        fs::write(input.join("texture.vtf"), &bytes).unwrap();
        let preview = source(&input, None, false).unwrap();
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = cancelled.clone();
        let context = Context {
            cancelled,
            rate: None,
            progress: Some(std::sync::Arc::new(move |_| {
                flag.store(true, std::sync::atomic::Ordering::Release)
            })),
        };
        let result = pack(
            &json!({"file":input,"sourceStamp":preview["sourceStamp"],"exportDir":directory.path(),"taskId":uuid::Uuid::new_v4().to_string()}),
            &context,
        );
        assert_eq!(result.unwrap_err().code, "operation_canceled");
        assert_eq!(fs::read(input.join("texture.vtf")).unwrap(), bytes);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
