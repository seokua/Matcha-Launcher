use crate::{
    addonlist, favorites,
    mod_files::{self, GameGuard, Identity},
    mods::Mods,
    profiles, Context, Error, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

const OWNER: &str = "matcha-mod-trash";
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Moving,
    Trashed,
    Restoring,
    Purging,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct TrashFile {
    file: String,
    size: u64,
    stamp: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    owner: String,
    version: u32,
    trash_id: String,
    mod_id: String,
    title: String,
    file: String,
    size_bytes: u64,
    deleted_at: String,
    category_id: String,
    profile_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workshop_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    meta: Option<Value>,
    files: Vec<TrashFile>,
    state: State,
}
fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
fn object(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}
fn array(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}
fn key(p: &str) -> String {
    p.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}
fn same_root(profile: &Value, root: &Path) -> bool {
    text(profile, "modsGameRoot").is_empty()
        || key(text(profile, "modsGameRoot")) == key(&root.to_string_lossy())
}
fn ids(v: &Value) -> Result<Vec<String>> {
    let values = v
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::new("invalid_argument", "请选择至少一个条目。"))?;
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for v in values {
        let id = v
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::new("invalid_argument", "条目 ID 无效。"))?;
        if seen.insert(id.to_owned()) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}
fn uuid(id: &str) -> Result<()> {
    if uuid::Uuid::parse_str(id).is_err() || id.len() != 36 || id.to_lowercase() != id {
        return Err(Error::new("invalid_argument", "回收条目 ID 无效。"));
    }
    Ok(())
}
fn managed(file: &str) -> Option<&str> {
    let parts: Vec<_> = file.split('/').collect();
    if parts.len() == 4
        && parts[0] == ".matcha-library"
        && parts[1] == "workshop"
        && ["mod.vpk", "mod.jpg", "item.json"].contains(&parts[3])
        && !parts[2].starts_with('0')
        && parts[2].len() <= 20
        && parts[2].bytes().all(|b| b.is_ascii_digit())
        && !parts[2].is_empty()
    {
        Some(parts[2])
    } else {
        None
    }
}
fn valid_file(file: &str) -> Result<()> {
    mod_files::safe_relative(file)?;
    if managed(file).is_some() {
        return Ok(());
    }
    let parts: Vec<_> = file.split('/').collect();
    let lower = file.to_lowercase();
    if (parts.len() == 1 || parts.len() == 2 && parts[0] == "workshop")
        && (lower.ends_with(".vpk") || lower.ends_with(".jpg"))
    {
        Ok(())
    } else {
        Err(Error::new("unsafe_path", "回收记录里的原路径无效。"))
    }
}
fn base(content: &Path, create: bool) -> Result<Option<PathBuf>> {
    let base = mod_files::game_folder(content, "trash");
    if !create && !mod_files::present(&base)? {
        return Ok(None);
    }
    Ok(Some(mod_files::directory(&base, create, false)?))
}
fn folder(content: &Path, id: &str, create: bool) -> Result<PathBuf> {
    uuid(id)?;
    let base =
        base(content, create)?.ok_or_else(|| Error::new("trash_missing", "回收条目已移除。"))?;
    mod_files::directory(&base.join(id), create, false)
}
fn original(content: &Path, file: &str, create: bool) -> Result<PathBuf> {
    valid_file(file)?;
    let mut parent = if managed(file).is_some() {
        content.to_path_buf()
    } else {
        mod_files::directory(&content.join("addons"), create, true)?
    };
    let parts: Vec<_> = file.split('/').collect();
    for part in &parts[..parts.len() - 1] {
        parent = mod_files::directory(&parent.join(part), create, managed(file).is_none())?;
    }
    Ok(parent.join(parts.last().unwrap_or(&"")))
}
fn saved(content: &Path, r: &Record, file: &str) -> Result<PathBuf> {
    valid_file(file)?;
    Ok(folder(content, &r.trash_id, false)?.join(file.rsplit('/').next().unwrap_or_default()))
}
// Use the exact native file index. Hard-link moves change ctime, so it is not part of this identity.
fn stamp(file: &Path) -> Result<String> {
    let s = Identity::read(file)?;
    Ok(format!("{}:{}:{}:{}", s.dev, s.ino, s.size, s.modified_ms))
}
fn changed(file: &Path, expected: &str) -> Result<()> {
    if stamp(file)? != expected {
        return Err(Error::new(
            "file_changed",
            format!("Mod 文件已变化：{}", file.display()),
        ));
    }
    Ok(())
}
fn validate(r: &Record) -> Result<()> {
    uuid(&r.trash_id)?;
    valid_file(&r.file)?;
    let expected = managed(&r.file)
        .map(|id| format!("library:workshop:{id}"))
        .unwrap_or_else(|| r.file.to_lowercase());
    if r.owner != OWNER
        || r.version != 1
        || r.mod_id != expected
        || !r.file.to_lowercase().ends_with(".vpk")
        || r.files.first().is_none_or(|f| f.file != r.file)
        || r.deleted_at.is_empty()
        || r.files
            .iter()
            .try_fold(0u64, |total, f| total.checked_add(f.size))
            != Some(r.size_bytes)
    {
        return Err(Error::new("trash_invalid", "回收记录的归属与清单无效。"));
    }
    let parent = r.file.rsplit_once('/').map(|(p, _)| p).unwrap_or_default();
    let main = r.file.rsplit('/').next().unwrap_or_default().to_lowercase();
    let cover = format!("{}.jpg", main.trim_end_matches(".vpk"));
    let mut names = HashSet::new();
    for (i, f) in r.files.iter().enumerate() {
        valid_file(&f.file)?;
        let name = f.file.rsplit('/').next().unwrap_or_default().to_lowercase();
        let part_parent = f.file.rsplit_once('/').map(|(p, _)| p).unwrap_or_default();
        let shard = main
            .strip_suffix("_dir.vpk")
            .and_then(|prefix| name.strip_prefix(&format!("{prefix}_")))
            .and_then(|suffix| suffix.strip_suffix(".vpk"))
            .is_some_and(|digits| digits.len() == 3 && digits.bytes().all(|b| b.is_ascii_digit()));
        if !names.insert(name.clone())
            || part_parent != parent
            || i > 0
                && name != cover
                && !shard
                && !(managed(&r.file).is_some() && name == "item.json")
            || f.stamp.is_empty()
        {
            return Err(Error::new(
                "trash_invalid",
                "回收清单包含不属于此 Mod 的文件。",
            ));
        }
    }
    Ok(())
}
fn read(content: &Path, id: &str) -> Result<Record> {
    let file = folder(content, id, false)?.join("record.json");
    mod_files::regular(&file)?;
    let r: Record = serde_json::from_slice(&fs::read(&file)?)
        .map_err(|e| Error::new("trash_invalid", format!("{}：{e}", file.display())))?;
    validate(&r)?;
    if r.trash_id != id {
        return Err(Error::new("trash_invalid", "回收记录 ID 与目录不符。"));
    }
    Ok(r)
}
fn write(content: &Path, r: &Record) -> Result<()> {
    validate(r)?;
    let dir = folder(content, &r.trash_id, true)?;
    let temp = dir.join(format!("record-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(&serde_json::to_vec_pretty(r)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, dir.join("record.json"))?;
        Ok(())
    })();
    if mod_files::present(&temp)? {
        fs::remove_file(&temp)?;
    }
    result
}
fn temporary(name: &str) -> bool {
    name.strip_prefix("record-")
        .and_then(|n| n.strip_suffix(".tmp"))
        .is_some_and(|id| uuid(id).is_ok())
}
fn inspect_folder(content: &Path, r: &Record) -> Result<()> {
    let allowed: HashSet<_> = r
        .files
        .iter()
        .map(|f| f.file.rsplit('/').next().unwrap_or_default())
        .collect();
    for entry in fs::read_dir(folder(content, &r.trash_id, false)?)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != "record.json" && !temporary(&name) && !allowed.contains(name.as_str()) {
            return Err(Error::new(
                "trash_recovery_required",
                format!("回收目录中出现其他文件：{}", entry.path().display()),
            ));
        }
        mod_files::regular(&entry.path())?;
    }
    Ok(())
}
fn remove_record(content: &Path, r: &Record) -> Result<()> {
    let dir = folder(content, &r.trash_id, false)?;
    inspect_folder(content, r)?;
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "record.json" {
            continue;
        }
        if !temporary(&name) {
            return Err(Error::new(
                "trash_recovery_required",
                "回收记录仍拥有尚未移动的文件。",
            ));
        }
        fs::remove_file(entry.path())?;
    }
    fs::remove_file(dir.join("record.json"))?;
    fs::remove_dir(dir)?;
    Ok(())
}
fn view(r: &Record) -> Value {
    json!({"trashId":r.trash_id,"modId":r.mod_id,"title":r.title,"file":r.file,"sizeMB":r.size_bytes as f64/1048576.0,"sizeBytes":r.size_bytes,"deletedAt":r.deleted_at,"categoryId":r.category_id,"profileIds":r.profile_ids,"workshopId":r.workshop_id,"state":r.state,"files":r.files.iter().map(|f|json!({"file":f.file,"size":f.size})).collect::<Vec<_>>()})
}
fn list(content: &Path) -> Result<Vec<Record>> {
    let mut rows = Vec::new();
    if let Some(base) = base(content, false)? {
        for entry in fs::read_dir(base)? {
            let entry = entry?;
            let id = entry.file_name().to_string_lossy().into_owned();
            if uuid(&id).is_err() {
                continue;
            }
            let dir = folder(content, &id, false)?;
            if mod_files::present(&dir.join("record.json"))? {
                rows.push(read(content, &id)?);
            }
        }
    }
    rows.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at));
    Ok(rows)
}
fn scan(mods: &mut Mods, root: &Path, settings: &Value, ctx: &Context) -> Result<Vec<Value>> {
    Ok(array(&mods.call("mod-scan",&json!({"gameRoot":root,"names":settings["modNames"][key(&root.to_string_lossy())],"conflicts":false}),&Value::Null,ctx)?["mods"]))
}
fn prepare(
    mods: &mut Mods,
    root: &Path,
    selected: &Value,
    settings: &Value,
    ctx: &Context,
) -> Result<(Vec<Record>, Vec<Value>)> {
    let selected = ids(selected)?;
    let inventory = scan(mods, root, settings, ctx)?;
    let content = mod_files::directory(&root.join("left4dead2"), false, false)?;
    let profiles = profiles::views(settings, &inventory)
        .into_iter()
        .zip(array(&settings["profiles"]))
        .map(|(view, p)| if same_root(&p, root) { view } else { p })
        .collect::<Vec<_>>();
    let mut result = Vec::new();
    for id in selected {
        ctx.check()?;
        let m = inventory
            .iter()
            .find(|m| m["id"] == id)
            .ok_or_else(|| Error::new("mod_missing", "选中的 Mod 已移除，请重新扫描。"))?;
        let absolute = original(&content, text(m, "file"), false)?;
        let parent = absolute
            .parent()
            .ok_or_else(|| Error::new("unsafe_path", "缺少 Mod 目录。"))?
            .to_path_buf();
        let main = absolute
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let cover = format!("{}.jpg", main.trim_end_matches(".vpk"));
        let mut extras = Vec::new();
        let mut image = None;
        for entry in fs::read_dir(&parent)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name == cover {
                image = Some(entry.path());
            }
            if let Some(prefix) = main.strip_suffix("_dir.vpk") {
                if name
                    .strip_prefix(&format!("{prefix}_"))
                    .and_then(|s| s.strip_suffix(".vpk"))
                    .is_some_and(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
                {
                    extras.push(entry.path());
                }
            }
        }
        extras.sort();
        let mut paths = vec![absolute];
        paths.extend(extras);
        paths.extend(image);
        if m["storage"] == "library" {
            paths.push(parent.join("item.json"));
        }
        let prefix = if m["storage"] == "library" {
            content.clone()
        } else {
            content.join("addons")
        };
        let mut files = Vec::new();
        for source in paths {
            let size = mod_files::regular(&source)?.len();
            let file = source
                .strip_prefix(&prefix)
                .map_err(|_| Error::new("unsafe_path", "Mod 文件不在受管目录中。"))?
                .to_string_lossy()
                .replace('\\', "/");
            valid_file(&file)?;
            files.push(TrashFile {
                file,
                size,
                stamp: stamp(&source)?,
            });
        }
        let r = Record {
            owner: OWNER.into(),
            version: 1,
            trash_id: uuid::Uuid::new_v4().to_string(),
            mod_id: id.clone(),
            title: text(m, "title").into(),
            file: text(m, "file").into(),
            size_bytes: files.iter().map(|f| f.size).sum(),
            deleted_at: chrono::Utc::now().to_rfc3339(),
            category_id: settings["assignments"][&id]
                .as_str()
                .unwrap_or("cat-none")
                .into(),
            profile_ids: profiles
                .iter()
                .filter(|p| same_root(p, root) && array(&p["modIds"]).contains(&json!(id)))
                .map(|p| text(p, "id").to_owned())
                .collect(),
            display_name: settings["modNames"][key(&root.to_string_lossy())][&id]
                .as_str()
                .map(str::to_owned),
            workshop_id: m["workshopId"].as_str().map(str::to_owned),
            meta: settings["modMeta"].get(&id).cloned(),
            files,
            state: State::Moving,
        };
        validate(&r)?;
        result.push(r);
    }
    Ok((result, profiles))
}
fn save_settings(p: &Value, previous: &Value, next: Value, ctx: &Context) -> Result<Value> {
    let mut params = p.clone();
    params["previous"] = previous.clone();
    params["next"] = next;
    favorites::call("favorite-settings-save", &params, ctx)
}
fn deploy(
    mods: &mut Mods,
    guard: &GameGuard,
    id: &str,
    enabled: bool,
    ctx: &Context,
) -> Result<()> {
    mods.call(
        "mod-library-deploy",
        &json!({"gameRoot":guard.root,"id":id,"enabled":enabled,"lease":guard.lease()?}),
        &json!({"approved":true,"source":"user"}),
        ctx,
    )?;
    Ok(())
}
fn optional_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    if mod_files::present(path)? {
        mod_files::regular(path)?;
        Ok(Some(fs::read(path)?))
    } else {
        Ok(None)
    }
}
struct ListEdit {
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}
fn undo_list(content: &Path, edit: &Option<ListEdit>, ctx: &Context) -> Result<()> {
    if let Some(edit) = edit {
        let path = content.join("addonlist.txt");
        if optional_bytes(&path)? != edit.after {
            return Err(Error::new(
                "file_changed",
                "addonlist 已被其他程序修改，已保留。",
            ));
        }
        mod_files::idle(ctx)?;
        if let Some(bytes) = &edit.before {
            mod_files::write_bytes(&path, bytes)?;
        } else if mod_files::present(&path)? {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}
fn rollback(content: &Path, records: &[Record], ctx: &Context) -> Result<()> {
    for r in records.iter().rev() {
        for f in r.files.iter().rev() {
            let source = saved(content, r, &f.file)?;
            if !mod_files::present(&source)? {
                continue;
            }
            let target = original(content, &f.file, true)?;
            changed(&source, &f.stamp)?;
            mod_files::idle(ctx)?;
            if mod_files::present(&target)? {
                changed(&target, &f.stamp)?;
            } else {
                fs::hard_link(&source, &target)?;
                changed(&target, &f.stamp)?;
            }
            fs::remove_file(source)?;
        }
        remove_record(content, r)?;
    }
    Ok(())
}
fn delete(mods: &mut Mods, guard: &GameGuard, p: &Value, ctx: &Context) -> Result<Value> {
    let settings = &p["settings"];
    let (initial, _) = prepare(mods, &guard.root, &p["ids"], settings, ctx)?;
    if !p["expectedFiles"].is_null()
        && json!(initial.iter().map(|r| &r.files).collect::<Vec<_>>()) != p["expectedFiles"]
    {
        return Err(Error::new("file_changed", "更新包清单已变化，请重新预览。"));
    }
    let mut undeployed = Vec::new();
    let mut created = Vec::new();
    let mut list_edit = None;
    let mut committed = None;
    let result = (|| {
        for r in &initial {
            if let Some(id) = managed(&r.file) {
                let row = mods.call(
                    "mod-library-read",
                    &json!({"gameRoot":guard.root,"id":id}),
                    &Value::Null,
                    ctx,
                )?;
                let deployed = row["deployment"].is_object()
                    && mod_files::present(
                        &guard
                            .content
                            .join("addons")
                            .join(text(&row["deployment"], "file")),
                    )?;
                if deployed {
                    undeployed.push(r.mod_id.clone());
                }
                deploy(mods, guard, &r.mod_id, false, ctx)?;
            }
        }
        let (records, profiles) = prepare(mods, &guard.root, &p["ids"], settings, ctx)?;
        // Only deployment receipts may change during undeployment; all VPK and cover identities stay fixed.
        for (a, b) in initial.iter().zip(&records) {
            let a: Vec<_> = a
                .files
                .iter()
                .filter(|f| !f.file.ends_with("/item.json"))
                .collect();
            let b: Vec<_> = b
                .files
                .iter()
                .filter(|f| !f.file.ends_with("/item.json"))
                .collect();
            if json!(a) != json!(b) {
                return Err(Error::new("file_changed", "Mod 在删除准备期间已变化。"));
            }
        }
        for r in &records {
            write(&guard.content, r)?;
            created.push(r.clone());
        }
        let remove: Vec<_> = array(&p["removeAddonKeys"])
            .into_iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| Error::new("invalid_argument", "addonlist 条目需要名称。"))
            })
            .collect::<Result<_>>()?;
        if !remove.is_empty() {
            let before = optional_bytes(&guard.content.join("addonlist.txt"))?;
            addonlist::write(&guard.content, &[], &remove, ctx)?;
            list_edit = Some(ListEdit {
                before,
                after: optional_bytes(&guard.content.join("addonlist.txt"))?,
            });
        }
        let total = records.iter().map(|r| r.files.len()).sum::<usize>();
        let mut done = 0;
        for r in &records {
            for f in &r.files {
                let source = original(&guard.content, &f.file, false)?;
                let target = saved(&guard.content, r, &f.file)?;
                mod_files::idle(ctx)?;
                changed(&source, &f.stamp)?;
                fs::hard_link(&source, &target).map_err(|e| {
                    Error::new(
                        "trash_move_failed",
                        format!("删除没成功，Mod 已保留；回收移动需要同一文件卷：{e}"),
                    )
                })?;
                changed(&source, &f.stamp)?;
                changed(&target, &f.stamp)?;
                mod_files::idle(ctx)?;
                fs::remove_file(source)?;
                done += 1;
                ctx.report(json!({"state":"recycling","done":done,"total":total,"unit":"files","file":f.file}));
            }
        }
        let removed: HashSet<_> = records.iter().map(|r| r.mod_id.as_str()).collect();
        let mut next = settings.clone();
        let mut assignments = object(&next["assignments"]);
        let mut meta = object(&next["modMeta"]);
        let root_key = key(&guard.root.to_string_lossy());
        let mut all = object(&next["modNames"]);
        let mut names = object(all.get(&root_key).unwrap_or(&Value::Null));
        for id in &removed {
            assignments.remove(*id);
            meta.remove(*id);
            names.remove(*id);
        }
        if names.is_empty() {
            all.remove(&root_key);
        } else {
            all.insert(root_key, json!(names));
        }
        next["assignments"] = json!(assignments);
        next["modMeta"] = json!(meta);
        next["modNames"] = json!(all);
        next["profiles"] = json!(profiles
            .into_iter()
            .map(|mut p| {
                if same_root(&p, &guard.root) {
                    p["modsInitialized"] = json!(true);
                    p["modsGameRoot"] = json!(guard.root);
                    p["modIds"] = json!(array(&p["modIds"])
                        .into_iter()
                        .filter(|id| !removed.contains(id.as_str().unwrap_or_default()))
                        .collect::<Vec<_>>());
                }
                p
            })
            .collect::<Vec<_>>());
        let saved = save_settings(p, settings, next, ctx)?;
        committed = Some(saved.clone());
        for mut r in records.clone() {
            r.state = State::Trashed;
            write(&guard.content, &r)?;
        }
        Ok(
            json!({"result":{"trashed":records.iter().map(|r|json!({"trashId":r.trash_id,"modId":r.mod_id,"files":r.files.iter().map(|f|&f.file).collect::<Vec<_>>()})).collect::<Vec<_>>()},"settings":saved["settings"],"cleanupError":saved["cleanupError"]}),
        )
    })();
    match result {
        Ok(result) => Ok(result),
        Err(mut error) => {
            if let Some(saved) = committed {
                error.details = Some(json!({"settings":saved["settings"]}));
                return Err(error);
            }
            let recovery = (|| {
                let ctx = Context::default();
                mod_files::idle(&ctx)?;
                rollback(&guard.content, &created, &ctx)?;
                for id in undeployed {
                    deploy(mods, guard, &id, true, &ctx)?;
                }
                undo_list(&guard.content, &list_edit, &ctx)
            })();
            if let Err(recovery) = recovery {
                return Err(Error::new(
                    "trash_recovery_required",
                    format!("{}；请还原未完成条目：{}", error.message, recovery.message),
                ));
            }
            Err(error)
        }
    }
}
fn restore(mods: &mut Mods, guard: &GameGuard, p: &Value, ctx: &Context) -> Result<Value> {
    let selected = ids(&p["ids"])?;
    let mut settings = p["settings"].clone();
    let mut saved_state = None;
    let mut restored = Vec::new();
    let mut conflicts = Vec::new();
    let result = (|| {
        for id in selected {
            ctx.check()?;
            let mut r = read(&guard.content, &id)?;
            let preflight = (|| {
                if r.state == State::Purging {
                    return Err(Error::new(
                        "trash_recovery_required",
                        "此条目已开始永久删除，请继续永久删除。",
                    ));
                }
                inspect_folder(&guard.content, &r)?;
                for f in &r.files {
                    let source = saved(&guard.content, &r, &f.file)?;
                    let target = original(&guard.content, &f.file, true)?;
                    let in_trash = mod_files::present(&source)?;
                    let at_origin = mod_files::present(&target)?;
                    if in_trash {
                        changed(&source, &f.stamp)?;
                    }
                    if at_origin {
                        if r.state == State::Trashed {
                            return Err(Error::new(
                                "restore_conflict",
                                format!("原位置已有同名文件：{}", f.file),
                            ));
                        }
                        changed(&target, &f.stamp)?;
                    }
                    if !in_trash && (!at_origin || r.state == State::Trashed) {
                        return Err(Error::new(
                            "trash_file_missing",
                            format!("回收文件缺失：{}", f.file),
                        ));
                    }
                }
                Ok(())
            })();
            if let Err(error) = preflight {
                conflicts.push(json!({"trashId":id,"reason":error.message}));
                continue;
            }
            r.state = State::Restoring;
            write(&guard.content, &r)?;
            if managed(&r.file).is_none() {
                addonlist::write(&guard.content, &[(r.file.clone(), false)], &[], ctx)?;
            }
            for f in r.files.iter().skip(1).chain(r.files.iter().take(1)) {
                let source = saved(&guard.content, &r, &f.file)?;
                let target = original(&guard.content, &f.file, true)?;
                mod_files::idle(ctx)?;
                if mod_files::present(&source)? {
                    changed(&source, &f.stamp)?;
                    if !mod_files::present(&target)? {
                        fs::hard_link(&source, &target)?;
                    }
                    changed(&target, &f.stamp)?;
                    mod_files::idle(ctx)?;
                    fs::remove_file(source)?;
                } else {
                    changed(&target, &f.stamp)?;
                }
            }
            let inventory = scan(mods, &guard.root, &settings, ctx)?;
            let views = profiles::views(&settings, &inventory);
            let mut next = settings.clone();
            let category = if array(&next["categories"])
                .iter()
                .any(|c| c["id"] == r.category_id)
            {
                r.category_id.clone()
            } else {
                "cat-none".into()
            };
            let mut assignments = object(&next["assignments"]);
            assignments.insert(r.mod_id.clone(), json!(category));
            next["assignments"] = json!(assignments);
            let mut meta = object(r.meta.as_ref().unwrap_or(&Value::Null));
            meta.extend(object(&next["modMeta"][&r.mod_id]));
            if next["favoriteRefs"][&r.mod_id]["library"]["modId"] == r.mod_id
                && key(text(
                    &next["favoriteRefs"][&r.mod_id]["library"],
                    "gameRoot",
                )) == key(&guard.root.to_string_lossy())
            {
                meta.insert("favorite".into(), json!(true));
            } else {
                meta.remove("favorite");
            }
            if !meta.is_empty() {
                let mut all = object(&next["modMeta"]);
                all.insert(r.mod_id.clone(), json!(meta));
                next["modMeta"] = json!(all);
            }
            if let Some(name) = &r.display_name {
                let root_key = key(&guard.root.to_string_lossy());
                let mut all = object(&next["modNames"]);
                let mut names = object(all.get(&root_key).unwrap_or(&Value::Null));
                names.entry(r.mod_id.clone()).or_insert(json!(name));
                all.insert(root_key, json!(names));
                next["modNames"] = json!(all);
            }
            next["profiles"] = json!(array(&next["profiles"])
                .into_iter()
                .zip(views)
                .map(|(mut p, view)| {
                    if r.profile_ids.contains(&text(&p, "id").to_owned())
                        && same_root(&p, &guard.root)
                    {
                        let mut ids = array(&view["modIds"]);
                        if !ids.contains(&json!(r.mod_id)) {
                            ids.push(json!(r.mod_id));
                        }
                        p["modsInitialized"] = json!(true);
                        p["modsGameRoot"] = json!(guard.root);
                        p["modIds"] = json!(ids);
                    }
                    p
                })
                .collect::<Vec<_>>());
            let saved = save_settings(p, &settings, next, ctx)?;
            settings = saved["settings"].clone();
            saved_state = Some(saved);
            remove_record(&guard.content, &r)?;
            restored.push(r.mod_id);
        }
        Ok(
            json!({"result":{"restored":restored,"conflicts":conflicts},"settings":settings,"cleanupError":saved_state.as_ref().map(|s|&s["cleanupError"])}),
        )
    })();
    result.map_err(|mut error: Error| {
        if saved_state.is_some() {
            error.details =
                Some(json!({"settings":settings,"restored":restored,"conflicts":conflicts}));
        }
        error
    })
}
fn purge(guard: &GameGuard, p: &Value, ctx: &Context) -> Result<Value> {
    let selected = if p["ids"] == "all" {
        list(&guard.content)?
            .iter()
            .map(|r| r.trash_id.clone())
            .collect()
    } else {
        ids(&p["ids"])?
    };
    let mut records = Vec::new();
    for id in selected {
        let r = read(&guard.content, &id)?;
        if ![State::Trashed, State::Purging].contains(&r.state) {
            return Err(Error::new(
                "trash_recovery_required",
                "请先还原未完成条目，再重新删除。",
            ));
        }
        inspect_folder(&guard.content, &r)?;
        for f in &r.files {
            let source = saved(&guard.content, &r, &f.file)?;
            if mod_files::present(&source)? {
                changed(&source, &f.stamp)?;
            }
        }
        records.push(r);
    }
    let mut purged = Vec::new();
    for mut r in records {
        mod_files::idle(ctx)?;
        r.state = State::Purging;
        write(&guard.content, &r)?;
        for f in &r.files {
            let source = saved(&guard.content, &r, &f.file)?;
            if mod_files::present(&source)? {
                mod_files::idle(ctx)?;
                changed(&source, &f.stamp)?;
                fs::remove_file(source)?;
                ctx.report(json!({"state":"purging","file":f.file}));
            }
        }
        remove_record(&guard.content, &r)?;
        purged.push(r.trash_id);
    }
    Ok(json!({"result":{"purged":purged},"settings":p["settings"]}))
}
pub fn call(
    mods: &mut Mods,
    command: &str,
    p: &Value,
    confirmation: &Value,
    ctx: &Context,
) -> Result<Value> {
    let root = Path::new(text(p, "gameRoot"));
    let content = mod_files::directory(&root.join("left4dead2"), false, false)?;
    match command {
        "mod-trash-list" => Ok(json!(list(&content)?.iter().map(view).collect::<Vec<_>>())),
        "mod-trash-prepare" | "mod-trash-preview" => {
            let (records, profiles) = prepare(mods, root, &p["ids"], &p["settings"], ctx)?;
            if command == "mod-trash-prepare" {
                Ok(json!({"records":records,"profiles":profiles}))
            } else {
                Ok(
                    json!({"mods":records.iter().map(view).collect::<Vec<_>>(),"sizeBytes":records.iter().map(|r|r.size_bytes).sum::<u64>()}),
                )
            }
        }
        "mod-trash-thumbnail" => {
            let r = read(&content, text(p, "trashId"))?;
            if r.state != State::Trashed {
                return Ok(json!({"dataUrl":null}));
            }
            mods.call(
                "mod-thumbnail-local",
                &json!({"file":saved(&content,&r,&r.file)?}),
                &Value::Null,
                ctx,
            )
        }
        "mod-trash-delete" | "mod-trash-restore" | "mod-trash-purge" => {
            if confirmation["approved"] != true || confirmation["source"] != "user" {
                return Err(Error::new("confirmation_required", "请确认此次 Mod 修改。"));
            }
            let guard = if command == "mod-trash-delete" {
                GameGuard::acquire(root, &p["lease"], ctx)?
            } else {
                GameGuard::acquire_recovery(root, &p["lease"], ctx)?
            };
            match command {
                "mod-trash-delete" => delete(mods, &guard, p, ctx),
                "mod-trash-restore" => restore(mods, &guard, p, ctx),
                _ => purge(&guard, p, ctx),
            }
        }
        _ => Err(Error::new("unknown_command", command)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{atomic::Ordering, Arc};

    fn fixture() -> (tempfile::TempDir, Mods, Value) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("game");
        let data = dir.path().join("data");
        fs::create_dir_all(root.join("left4dead2/addons")).unwrap();
        fs::create_dir(&data).unwrap();
        fs::write(root.join("left4dead2.exe"), b"fixture only").unwrap();
        for file in ["broken_dir.vpk", "broken_000.vpk", "broken_001.vpk"] {
            fs::write(root.join("left4dead2/addons").join(file), file.as_bytes()).unwrap();
        }
        fs::write(
            root.join("left4dead2/addonlist.txt"),
            br#""AddonList" { "broken_dir.vpk" "1" }"#,
        )
        .unwrap();
        let settings = json!({"version":1,"gameRoot":root,"profiles":[{"id":"default","name":"测试","modIds":["broken_dir.vpk"],"modsInitialized":true,"modsGameRoot":root}],"activeProfileId":"default","categories":[{"id":"cat-none","name":"未分类","builtin":true}],"assignments":{},"modMeta":{},"favoriteRefs":{},"favoriteCollections":[]});
        let params = json!({"gameRoot":root,"dataDir":data,"settingsFile":data.join("settings.json"),"settings":settings,"ids":["broken_dir.vpk"]});
        (dir, Mods::default(), params)
    }

    #[test]
    fn cancellation_rolls_back_moved_index_and_releases_the_native_guard() {
        let (_dir, mut mods, p) = fixture();
        let mut ctx = Context::default();
        let cancel = ctx.cancelled.clone();
        ctx.progress = Some(Arc::new(move |v| {
            if v["state"] == "recycling" && v["done"] == 1 {
                cancel.store(true, Ordering::Release);
            }
        }));
        let error = call(
            &mut mods,
            "mod-trash-delete",
            &p,
            &json!({"approved":true,"source":"user"}),
            &ctx,
        )
        .unwrap_err();
        assert_eq!(error.code, "operation_canceled");
        let root = Path::new(text(&p, "gameRoot"));
        assert_eq!(
            fs::read(root.join("left4dead2/addons/broken_dir.vpk")).unwrap(),
            b"broken_dir.vpk"
        );
        assert!(list(&root.join("left4dead2")).unwrap().is_empty());
        assert!(!root.join("left4dead2/.matcha-mods.lock").exists());
    }

    #[test]
    fn interrupted_purge_keeps_a_retryable_record_and_never_restores_deleted_files() {
        let (_dir, mut mods, mut p) = fixture();
        let approved = json!({"approved":true,"source":"user"});
        let deleted = call(
            &mut mods,
            "mod-trash-delete",
            &p,
            &approved,
            &Context::default(),
        )
        .unwrap();
        p["settings"] = deleted["settings"].clone();
        let id = deleted["result"]["trashed"][0]["trashId"].clone();
        p["ids"] = json!([id]);
        let mut ctx = Context::default();
        let cancel = ctx.cancelled.clone();
        ctx.progress = Some(Arc::new(move |v| {
            if v["state"] == "purging" {
                cancel.store(true, Ordering::Release);
            }
        }));
        assert_eq!(
            call(&mut mods, "mod-trash-purge", &p, &approved, &ctx)
                .unwrap_err()
                .code,
            "operation_canceled"
        );
        let content = Path::new(text(&p, "gameRoot")).join("left4dead2");
        assert_eq!(
            read(&content, id.as_str().unwrap()).unwrap().state,
            State::Purging
        );
        let restore = call(
            &mut mods,
            "mod-trash-restore",
            &p,
            &approved,
            &Context::default(),
        )
        .unwrap();
        assert!(array(&restore["result"]["restored"]).is_empty());
        assert_eq!(array(&restore["result"]["conflicts"]).len(), 1);
        let purge = call(
            &mut mods,
            "mod-trash-purge",
            &p,
            &approved,
            &Context::default(),
        )
        .unwrap();
        assert_eq!(purge["result"]["purged"], json!([id]));
        assert!(list(&content).unwrap().is_empty());
    }
}
