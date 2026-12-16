use crate::{mod_files, mods::Mods, storage, vpk_tasks, Context, Error, Result, Vpk};
use serde_json::{json, Map, Value};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use unicode_normalization::UnicodeNormalization;

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
fn object(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}
fn array(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}
fn strings(v: &Value) -> Result<Vec<String>> {
    let values = v
        .as_array()
        .ok_or_else(|| Error::new("invalid_argument", "请选择条目。"))?;
    let mut result = Vec::new();
    for value in values {
        let id = value
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::new("invalid_argument", "条目 ID 无效。"))?;
        if !result.iter().any(|s| s == id) {
            result.push(id.to_owned());
        }
    }
    Ok(result)
}
fn key(path: &str) -> String {
    path.replace('/', "\\").to_lowercase()
}
fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or_default()
}
fn logical_name(r: &Value) -> String {
    let name = if let Some(id) = text(&r["library"], "modId").strip_prefix("library:workshop:") {
        format!("{id}.vpk")
    } else {
        format!(
            "{}{}",
            basename(text(r, "file")),
            if r["referenceKind"] == "folder" {
                ".vpk"
            } else {
                ""
            }
        )
    };
    name.nfkc().collect::<String>().to_lowercase()
}
pub(super) fn reference_path(data: &Path, r: &Value) -> Result<PathBuf> {
    let source = PathBuf::from(text(r, "absolutePath"));
    if !source.is_absolute()
        || source
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(Error::new("favorite_source_missing", "收藏来源路径无效。"));
    }
    // Previously saved copies remain readable when their original file no longer exists.
    if !mod_files::present(&source)? && r["vaultKey"].is_string() {
        let id = text(r, "vaultKey");
        uuid::Uuid::parse_str(id).map_err(|_| Error::new("unsafe_path", "收藏记录需要检查。"))?;
        let name = text(r, "vaultName");
        mod_files::safe_relative(name)?;
        if name.contains(['/', '\\']) {
            return Err(Error::new("unsafe_path", "收藏记录需要检查。"));
        }
        let saved = data.join("favorite-files").join(id).join(name);
        if mod_files::present(&saved)? {
            return Ok(saved);
        }
    }
    Ok(source)
}

fn cover(source: &Path) -> Result<Option<PathBuf>> {
    let name = source
        .with_extension("jpg")
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    for file in fs::read_dir(
        source
            .parent()
            .ok_or_else(|| Error::new("unsafe_path", "缺少文件目录。"))?,
    )? {
        let file = file?;
        if file.file_name().to_string_lossy().to_lowercase() == name {
            mod_files::regular(&file.path())?;
            return Ok(Some(file.path()));
        }
    }
    Ok(None)
}
fn reference(p: &Value, ctx: &Context) -> Result<Value> {
    ctx.check()?;
    let mut r = p["ref"].clone();
    let source = reference_path(Path::new(text(p, "dataDir")), &r)?;
    if r["referenceKind"] == "folder" {
        mod_files::directory(&source, false, false)?;
    } else {
        let vpk = Vpk::open(&source)?;
        let info = vpk.inventory();
        for field in ["dirs", "sizeMB", "soundCount", "updatedAt"] {
            r[field] = info[field].clone();
        }
        r["hasThumbnail"] = json!(info["hasThumbnail"] == true || cover(&source)?.is_some());
    }
    r["absolutePath"] = json!(source);
    r["referenceOnly"] = json!(true);
    if !r["referenceKey"].is_string() {
        r["referenceKey"] = json!(uuid::Uuid::new_v4().to_string());
    }
    if let Some(o) = r.as_object_mut() {
        for field in [
            "recapture",
            "importPrefix",
            "vaultKey",
            "vaultName",
            "ownedPath",
        ] {
            o.remove(field);
        }
    }
    Ok(r)
}

fn bookmark(
    settings: &Value,
    mods: &[Value],
    edit: &Value,
    root: &str,
    ctx: &Context,
) -> Result<Value> {
    let paths = strings(&edit["paths"])?;
    if paths.is_empty() || paths.iter().any(|p| !Path::new(p).is_absolute()) {
        return Err(Error::new(
            "invalid_argument",
            "请选择 VPK 或素材文件夹的完整路径。",
        ));
    }
    let groups = array(&settings["favoriteCollections"]);
    let group = groups.iter().find(|c| c["id"] == edit["collectionId"]);
    if edit["collectionId"].as_str().is_some_and(|s| !s.is_empty()) && group.is_none() {
        return Err(Error::new("collection_missing", "目标合集已移除。"));
    }
    let mut refs = object(&settings["favoriteRefs"]);
    let mut meta = object(&settings["modMeta"]);
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    let (mut duplicates, mut lines, mut skipped, mut stamps) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let shard_pattern = regex::Regex::new(r"(?i)_\d{3}\.vpk$").expect("static pattern");
    for raw in paths {
        ctx.check()?;
        if !seen.insert(key(&raw)) {
            continue;
        }
        let result = (|| {
            let file = Path::new(&raw);
            let stat = fs::symlink_metadata(file)?;
            let name = basename(&raw);
            let known = mods
                .iter()
                .find(|m| key(text(m, "absolutePath")) == key(&raw));
            let mut r = json!({"file":name,"absolutePath":raw,"referenceKind":"folder","title":name,"author":"","dirs":[],"sizeMB":0,"hasThumbnail":false});
            let stamp;
            if stat.is_dir() {
                mod_files::directory(file, false, false)?;
                stamp = json!(mod_files::full_stamp(file)?);
            } else {
                mod_files::regular(file)?;
                if !name.to_lowercase().ends_with(".vpk")
                    || shard_pattern.is_match(name)
                        && mod_files::present(&PathBuf::from(
                            shard_pattern.replace(&raw, "_dir.vpk").into_owned(),
                        ))?
                {
                    return Err(Error::new(
                        "invalid_argument",
                        "请选择 VPK 主文件或素材文件夹。",
                    ));
                }
                let vpk = Vpk::open(file)?;
                let info = vpk.info();
                stamp = json!(vpk.versions());
                r["referenceKind"] = json!("vpk");
                for field in ["title", "author", "dirs", "sizeMB", "soundCount"] {
                    r[field] = known
                        .and_then(|m| m.get(field))
                        .unwrap_or(&info[field])
                        .clone();
                }
                if let Some(m) = known {
                    r["library"] =
                        json!({"gameRoot":root,"modId":m["id"],"version":m["packageVersion"]});
                }
            }
            let matches: Vec<_> = refs
                .values()
                .filter(|old| logical_name(old) == logical_name(&r))
                .collect();
            let exact = refs.values().find(|old| {
                !text(old, "absolutePath").is_empty() && key(text(old, "absolutePath")) == key(&raw)
            });
            if exact.is_none() && matches.len() > 1 {
                return Err(Error::new(
                    "favorite_duplicate",
                    "收藏夹已有多个同名条目，请先选择要保留的记录。",
                ));
            }
            let linked = known.and_then(|m| {
                refs.values().find(|old| {
                    old["library"]["modId"] == m["id"]
                        && key(text(&old["library"], "gameRoot")) == key(root)
                })
            });
            let old = exact.or(linked).or(matches.first().copied());
            if let Some(linked) = linked {
                r["library"]["alternatives"] = linked["library"]["alternatives"].clone();
            }
            let id = old
                .map(|r| text(r, "id").to_owned())
                .or_else(|| {
                    known
                        .filter(|m| !refs.contains_key(text(m, "id")))
                        .map(|m| text(m, "id").to_owned())
                })
                .unwrap_or_else(|| format!("favorite-file:{}", uuid::Uuid::new_v4()));
            if let Some(old) = old {
                duplicates.push(json!({"name":old["title"],"file":r["file"],"previous":old["absolutePath"],"incoming":raw}));
                lines.push(json!(format!(
                    "替换收藏「{}」：{} → {raw}",
                    text(old, "title"),
                    text(old, "absolutePath")
                )));
            } else {
                lines.push(json!(format!("{}\n{raw}", text(&r, "title"))));
            }
            stamps.push(json!([raw, stamp, old.and_then(|r| r.get("referenceKey"))]));
            r["id"] = json!(id);
            r["recapture"] = json!(true);
            r["updatedAt"] =
                json!(chrono::DateTime::<chrono::Utc>::from(stat.modified()?).to_rfc3339());
            refs.insert(id.clone(), r);
            if known.is_some_and(|m| m["id"] == id) {
                let mut m = object(meta.get(&id).unwrap_or(&Value::Null));
                m.insert("favorite".into(), json!(true));
                meta.insert(id.clone(), json!(m));
            } else if let Some(m) = meta.get_mut(&id).and_then(Value::as_object_mut) {
                m.remove("favorite");
            }
            if !ids.contains(&id) {
                ids.push(id);
            }
            Ok(())
        })();
        if let Err(error) = result {
            skipped.push(json!(format!("{}：{}", basename(&raw), error.message)));
        }
    }
    if ids.is_empty() {
        return Err(Error::new(
            "bookmark_failed",
            skipped
                .iter()
                .map(|v| v.as_str().unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\n"),
        ));
    }
    let mut groups = groups.clone();
    if let Some(group) = group {
        let target = groups
            .iter_mut()
            .find(|c| c["id"] == group["id"])
            .expect("group found");
        let mut members = array(&target["modIds"]);
        for id in &ids {
            if !members.contains(&json!(id)) {
                members.push(json!(id));
            }
        }
        target["modIds"] = json!(members);
    }
    let mut next = settings.clone();
    next["favoriteRefs"] = json!(refs);
    next["modMeta"] = json!(meta);
    next["favoriteCollections"] = json!(groups);
    Ok(
        json!({"next":next,"ids":ids,"count":ids.len(),"duplicates":duplicates,"skipped":skipped,"lines":lines,"label":if duplicates.is_empty() {format!("收藏到「{}」",group.map(|c| text(c,"name")).unwrap_or("收藏夹"))} else {"替换收藏引用".into()},"expected":{"group":group.map(|c| &c["id"]),"stamps":stamps,"lines":lines,"skipped":skipped}}),
    )
}

fn collection(
    settings: &Value,
    mods: &[Value],
    edit: &Value,
    root: &str,
    ctx: &Context,
) -> Result<Value> {
    let mut next = settings.clone();
    let mut edit = edit.clone();
    let mut book = Value::Null;
    let mut input = if edit["modIds"].is_null() {
        Vec::new()
    } else {
        strings(&edit["modIds"])?
    };
    if ["create", "add"].contains(&text(&edit, "action")) {
        let from_library: Vec<_> = input
            .iter()
            .filter(|id| {
                next["favoriteRefs"][*id].is_null()
                    || array(&edit["fromLibraryIds"]).contains(&json!(id))
            })
            .cloned()
            .collect();
        if !from_library.is_empty() {
            let paths = from_library
                .iter()
                .map(|id| {
                    mods.iter()
                        .find(|m| m["id"] == *id)
                        .map(|m| m["absolutePath"].clone())
                        .ok_or_else(|| Error::new("mod_missing", "所选 Mod 已移除。"))
                })
                .collect::<Result<Vec<_>>>()?;
            book = bookmark(&next, mods, &json!({"paths":paths}), root, ctx)?;
            if !array(&book["skipped"]).is_empty() {
                return Err(Error::new(
                    "bookmark_failed",
                    "部分收藏来源无法读取，请重新选择。",
                ));
            }
            next = book["next"].clone();
            input.retain(|id| !from_library.contains(id));
            for id in strings(&book["ids"])? {
                if !input.contains(&id) {
                    input.push(id);
                }
            }
            edit["modIds"] = json!(input);
        }
    }
    let action = text(&edit, "action");
    if !["create", "rename", "add", "remove", "delete", "move"].contains(&action) {
        return Err(Error::new("invalid_argument", "请选择收藏合集操作。"));
    }
    let mut groups = array(&next["favoriteCollections"]);
    let creating = action == "create";
    let mut group = if creating {
        json!({"id":format!("fav-{}",uuid::Uuid::new_v4()),"name":"","modIds":[]})
    } else {
        groups
            .iter()
            .find(|c| c["id"] == edit["collectionId"])
            .cloned()
            .ok_or_else(|| Error::new("collection_missing", "收藏合集已移除。"))?
    };
    let group_id = text(&group, "id").to_owned();
    let before = array(&settings["favoriteCollections"])
        .into_iter()
        .find(|c| c["id"] == edit["collectionId"]);
    let mut lines = Vec::new();
    let label;
    if action == "move" {
        let target = groups
            .iter()
            .find(|c| c["id"] == edit["targetId"])
            .cloned()
            .filter(|c| c["id"] != group["id"])
            .ok_or_else(|| Error::new("invalid_argument", "请拖到另一个合集的前后。"))?;
        if !input.is_empty() || !edit["fromCollectionId"].is_null() {
            return Err(Error::new("invalid_argument", "排序操作不接受成员。"));
        }
        groups.retain(|c| c["id"] != group["id"]);
        let position = groups
            .iter()
            .position(|c| c["id"] == target["id"])
            .expect("target retained")
            + usize::from(edit["after"] == true);
        groups.insert(position, group.clone());
        label = "调整收藏合集顺序".to_owned();
        lines.push(json!(format!(
            "「{}」移到「{}」{}",
            text(&group, "name"),
            text(&target, "name"),
            if edit["after"] == true {
                "后面"
            } else {
                "前面"
            }
        )));
    } else {
        let naming = creating || action == "rename";
        let name = if naming {
            text(&edit, "name").trim()
        } else {
            text(&group, "name")
        }
        .to_owned();
        if naming
            && (name.is_empty()
                || name.encode_utf16().count() > 60
                || name.chars().any(char::is_control))
        {
            return Err(Error::new(
                "invalid_argument",
                "合集名称需要 1–60 个单行字符。",
            ));
        }
        if naming
            && groups.iter().any(|c| {
                c["id"] != group["id"] && text(c, "name").to_lowercase() == name.to_lowercase()
            })
        {
            return Err(Error::new("collection_duplicate", "已有同名收藏合集。"));
        }
        if (!creating && ["add", "remove"].contains(&action) && input.is_empty())
            || (!input.is_empty() && !["create", "add", "remove"].contains(&action))
        {
            return Err(Error::new(
                "invalid_argument",
                "请提供此次整理的 Mod 清单。",
            ));
        }
        let mut members = strings(&group["modIds"])?;
        for id in &input {
            let item = next["favoriteRefs"]
                .get(id)
                .or_else(|| mods.iter().find(|m| m["id"] == *id))
                .ok_or_else(|| Error::new("mod_missing", "所选 Mod 已移除。"))?;
            if action == "remove" {
                if members.contains(id) {
                    members.retain(|m| m != id);
                    lines.push(json!(format!("移出 · {}", text(item, "title"))));
                }
            } else if !members.contains(id) {
                members.push(id.clone());
                lines.push(json!(format!("加入 · {}", text(item, "title"))));
            }
        }
        let from = text(&edit, "fromCollectionId");
        if !from.is_empty() {
            if !["create", "add"].contains(&action)
                || from == group_id
                || !groups.iter().any(|c| {
                    text(c, "id") == from
                        && input
                            .iter()
                            .all(|id| array(&c["modIds"]).contains(&json!(id)))
                })
            {
                return Err(Error::new("collection_changed", "原合集成员已变化。"));
            }
            for c in &mut groups {
                if text(c, "id") == from {
                    let mut ids = strings(&c["modIds"])?;
                    ids.retain(|id| !input.contains(id));
                    c["modIds"] = json!(ids);
                }
            }
        }
        let old_name = text(&group, "name").to_owned();
        group["name"] = json!(name);
        group["modIds"] = json!(members);
        if creating {
            groups.push(group.clone());
        } else if action == "delete" {
            groups.retain(|c| c["id"] != group["id"]);
        } else if let Some(c) = groups.iter_mut().find(|c| c["id"] == group["id"]) {
            *c = group.clone();
        }
        label = format!(
            "{}「{name}」",
            match action {
                "create" => "新建收藏合集",
                "rename" => "重命名收藏合集",
                "add" => "加入收藏合集",
                "remove" => "移出收藏合集",
                _ => "删除收藏合集",
            }
        );
        if action == "rename" {
            lines.push(json!(format!("{old_name} → {name}")));
        }
        if action == "delete" {
            lines.push(json!(format!(
                "移除合集，保留其中 {} 个 Mod 的收藏。",
                members.len()
            )));
        }
        if lines.is_empty() {
            lines.push(json!(if creating {
                "创建空合集。"
            } else {
                "所选成员已是目标状态。"
            }));
        }
    }
    next["favoriteCollections"] = json!(groups);
    let mut display_lines = array(&book["lines"]);
    display_lines.extend(lines.clone());
    Ok(
        json!({"next":next,"lines":display_lines,"label":label,"collectionId":group_id,"duplicates":array(&book["duplicates"]),"expected":{"before":before,"files":book["expected"],"lines":lines}}),
    )
}

fn profile_plan(p: &Value) -> Result<Value> {
    let settings = &p["settings"];
    let mods = array(&p["mods"]);
    let views = array(&p["views"]);
    let root = text(p, "gameRoot");
    let favorite_ids = strings(&p["edit"]["favoriteIds"])?;
    let profiles = strings(&p["edit"]["profileIds"])?;
    if favorite_ids.is_empty() || profiles.is_empty() {
        return Err(Error::new("invalid_argument", "请选择收藏和目标方案。"));
    }
    let mut ids = Vec::new();
    let mut alternatives = HashSet::new();
    for id in favorite_ids {
        let r = &settings["favoriteRefs"][&id];
        if r.is_null() {
            return Err(Error::new("favorite_missing", "收藏已变更。"));
        }
        if r["referenceOnly"] == true && !Path::new(text(r, "absolutePath")).exists() {
            return Err(Error::new(
                "favorite_source_missing",
                "收藏引用的原文件已移动或删除。",
            ));
        }
        let m = mods
            .iter()
            .find(|m| {
                m["id"] == r["library"]["modId"]
                    && key(text(&r["library"], "gameRoot")) == key(root)
            })
            .ok_or_else(|| Error::new("favorite_unavailable", "请先把所选收藏导入当前 Mod 库。"))?;
        if !m["error"].is_null()
            || m["kind"] == "platform-package"
            || !crate::game::same_path(
                Path::new(text(r, "absolutePath")),
                Path::new(text(m, "absolutePath")),
            ) && !r["library"]["version"].is_null()
                && r["library"]["version"] != m["packageVersion"]
        {
            return Err(Error::new(
                "favorite_unavailable",
                "收藏引用的文件与当前库版本不同，请重新导入。",
            ));
        }
        let id = text(m, "id").to_owned();
        if !ids.contains(&id) {
            ids.push(id);
        }
        for id in array(&r["library"]["alternatives"]) {
            if let Some(id) = id.as_str() {
                alternatives.insert(id.to_owned());
            }
        }
    }
    let mut next = settings.clone();
    let mut added = 0;
    let mut count = 0;
    let mut lines = Vec::new();
    let mut targets = Vec::new();
    for id in profiles {
        let view = views
            .iter()
            .find(|v| v["id"] == id)
            .ok_or_else(|| Error::new("profile_game_mismatch", "目标方案已移除。"))?;
        if !text(view, "modsGameRoot").is_empty() && key(text(view, "modsGameRoot")) != key(root) {
            return Err(Error::new(
                "profile_game_mismatch",
                "目标方案属于其他游戏目录。",
            ));
        }
        let members = strings(&view["modIds"])?;
        let more: Vec<_> = ids
            .iter()
            .filter(|id| !members.contains(id))
            .cloned()
            .collect();
        let replaced: Vec<_> = members
            .iter()
            .filter(|id| alternatives.contains(*id) && !ids.contains(id))
            .cloned()
            .collect();
        lines.push(json!(format!(
            "{}：新增 {} 项，已有 {} 项{}",
            text(view, "name"),
            more.len(),
            ids.len() - more.len(),
            if replaced.is_empty() {
                String::new()
            } else {
                format!("，替换同名成员 {} 项", replaced.len())
            }
        )));
        targets.push(json!([id, members]));
        if !more.is_empty() || !replaced.is_empty() {
            let mut updated = view.clone();
            let mut members: Vec<_> = members
                .into_iter()
                .filter(|id| !replaced.contains(id))
                .collect();
            members.extend(more.clone());
            updated["modIds"] = json!(members);
            updated["modsInitialized"] = json!(true);
            updated["modsGameRoot"] = json!(root);
            updated["updatedAt"] = json!(chrono::Utc::now().to_rfc3339());
            let profiles = next["profiles"]
                .as_array_mut()
                .ok_or_else(|| Error::new("settings_invalid", "方案设置无效。"))?;
            let profile = profiles
                .iter_mut()
                .find(|v| v["id"] == id)
                .ok_or_else(|| Error::new("profile_game_mismatch", "目标方案已移除。"))?;
            *profile = updated;
            count += 1;
        }
        added += more.len();
    }
    Ok(
        json!({"next":next,"added":added,"lines":lines,"label":"将收藏应用到所选方案","changeCount":count,"expected":{"ids":ids,"targets":targets,"lines":lines}}),
    )
}

fn prepare(p: &Value, ctx: &Context) -> Result<Value> {
    let previous = &p["previous"];
    let mut next = p["next"].clone();
    let mut refs = object(&next["favoriteRefs"]);
    let root = text(p, "gameRoot");
    let mut mods = Mods::default();
    for (id, m) in object(&next["modMeta"]) {
        if m["favorite"] != true
            || refs.contains_key(&id)
            || previous["modMeta"][&id]["favorite"] == true
        {
            continue;
        }
        let source = mods.call(
            "mod-resolve",
            &json!({"gameRoot":root,"id":id}),
            &Value::Null,
            ctx,
        )?;
        let vpk = Vpk::open(Path::new(text(&source, "file")))?;
        let info = vpk.info();
        let r = json!({"id":id,"title":info["title"],"file":basename(text(&source,"file")),"author":info["author"],"absolutePath":source["file"],"referenceKind":"vpk","library":{"gameRoot":root,"modId":id}});
        if refs
            .values()
            .any(|old| logical_name(old) == logical_name(&r))
        {
            return Err(Error::new(
                "favorite_duplicate",
                "收藏夹已有同名文件，请从收藏入口选择替换或取消。",
            ));
        }
        refs.insert(id, r);
    }
    for r in refs.values_mut() {
        if r["recapture"] == true || r["referenceOnly"] != true {
            let mut params = p.clone();
            params["ref"] = r.clone();
            match reference(&params, ctx) {
                Ok(reference) => *r = reference,
                Err(error) if r["recapture"] == true => return Err(error),
                Err(_) => {}
            }
        }
        reference_path(Path::new(text(p, "dataDir")), r)?;
    }
    next["favoriteRefs"] = json!(refs);
    Ok(next)
}
fn same_reference(a: &Value, b: &Value) -> bool {
    !a.is_null() && !b.is_null() && a["id"] == b["id"] && a["absolutePath"] == b["absolutePath"]
}
fn prepare_trash(previous: &Value, mut next: Value, ctx: &Context) -> Result<Value> {
    let mut bin = array(&next["favoriteTrash"]);
    for (id, r) in object(&previous["favoriteRefs"]) {
        ctx.check()?;
        if !next["favoriteRefs"][&id].is_null() {
            continue;
        }
        if r["referenceKey"].is_string()
            && object(&next["favoriteRefs"])
                .values()
                .any(|next| next["referenceKey"] == r["referenceKey"])
        {
            continue;
        }
        let memberships: Vec<_> = array(&previous["favoriteCollections"])
            .iter()
            .filter_map(|c| {
                array(&c["modIds"])
                    .iter()
                    .position(|m| *m == id)
                    .map(|index| json!({"id":c["id"],"name":c["name"],"index":index}))
            })
            .collect();
        bin.push(json!({"trashId":format!("favorite-trash:{}",uuid::Uuid::new_v4()),"deletedAt":chrono::Utc::now().to_rfc3339(),"state":"trashed","ref":r,"starred":previous["modMeta"][&id]["favorite"]==true,"memberships":memberships,"files":[]}));
    }
    bin.retain(|row| {
        row["state"] == "purging"
            || !previous["favoriteRefs"][text(&row["ref"], "id")].is_null()
            || !same_reference(&row["ref"], &next["favoriteRefs"][text(&row["ref"], "id")])
    });
    next["favoriteTrash"] = json!(bin);
    Ok(next)
}
fn trash_plan(p: &Value) -> Result<Value> {
    let settings = &p["settings"];
    let ids = strings(&p["ids"])?;
    if ids.is_empty() {
        return Err(Error::new("invalid_argument", "请选择回收站条目。"));
    }
    let rows: Vec<_> = array(&settings["favoriteTrash"])
        .into_iter()
        .filter(|r| ids.iter().any(|id| r["trashId"] == *id))
        .collect();
    if rows.len() != ids.len() {
        return Err(Error::new("trash_missing", "回收站内容已变化。"));
    }
    let mut next = settings.clone();
    if p["op"] == "restore" {
        let mut refs = object(&settings["favoriteRefs"]);
        let mut meta = object(&settings["modMeta"]);
        let mut names: HashSet<_> = refs.values().map(logical_name).collect();
        let mut done = Vec::new();
        let mut conflicts = Vec::new();
        for row in &rows {
            let r = &row["ref"];
            let id = text(r, "id");
            let name = logical_name(r);
            let reason = if row["state"] == "purging" {
                Some("此项已开始永久删除，请继续完成删除。".to_owned())
            } else if refs.contains_key(id) || names.contains(&name) {
                Some(format!(
                    "收藏夹里已有同名收藏「{}」，原条目仍在回收站。",
                    text(r, "file")
                ))
            } else {
                None
            };
            if let Some(reason) = reason {
                conflicts.push(json!({"trashId":row["trashId"],"reason":reason}));
                continue;
            }
            refs.insert(id.into(), r.clone());
            names.insert(name);
            done.push(row.clone());
            if row["starred"] == true {
                let mut m = object(meta.get(id).unwrap_or(&Value::Null));
                m.insert("favorite".into(), json!(true));
                meta.insert(id.into(), json!(m));
            }
        }
        let mut groups = array(&settings["favoriteCollections"]);
        for group in &mut groups {
            let mut members = strings(&group["modIds"])?;
            let mut slots = Vec::new();
            for row in &done {
                for m in array(&row["memberships"]) {
                    if m["id"] == group["id"] {
                        slots.push((
                            m["index"].as_u64().unwrap_or_default() as usize,
                            text(&row["ref"], "id").to_owned(),
                        ));
                    }
                }
            }
            slots.sort_by_key(|(index, _)| *index);
            for (index, id) in slots {
                if !members.contains(&id) {
                    members.insert(index.min(members.len()), id);
                }
            }
            group["modIds"] = json!(members);
        }
        let completed: HashSet<_> = done.iter().map(|r| text(r, "trashId")).collect();
        next["favoriteRefs"] = json!(refs);
        next["modMeta"] = json!(meta);
        next["favoriteCollections"] = json!(groups);
        next["favoriteTrash"] = json!(array(&settings["favoriteTrash"])
            .into_iter()
            .filter(|r| !completed.contains(text(r, "trashId")))
            .collect::<Vec<_>>());
        return Ok(
            json!({"next":next,"restored":done.iter().map(|r| &r["ref"]["id"]).collect::<Vec<_>>(),"conflicts":conflicts}),
        );
    }
    if !["purge-stage", "purge-complete"].contains(&text(p, "op")) {
        return Err(Error::new("invalid_argument", "回收站操作无效。"));
    }
    if p["op"] == "purge-stage" {
        let mut bin = array(&next["favoriteTrash"]);
        for row in &mut bin {
            if ids.iter().any(|id| row["trashId"] == *id) {
                row["state"] = json!("purging");
            }
        }
        next["favoriteTrash"] = json!(bin);
    } else {
        if rows.iter().any(|r| r["state"] != "purging") {
            return Err(Error::new(
                "trash_recovery_required",
                "请先记录永久删除状态。",
            ));
        }
        next["favoriteTrash"] = json!(array(&settings["favoriteTrash"])
            .into_iter()
            .filter(|r| !ids.iter().any(|id| r["trashId"] == *id))
            .collect::<Vec<_>>());
    }
    Ok(json!({"next":next,"purged":ids}))
}

pub fn call(command: &str, p: &Value, ctx: &Context) -> Result<Value> {
    match command {
        "favorite-rename-plan" => {
            let mod_entry = &p["mod"];
            let id = text(mod_entry, "id");
            if id.is_empty() || mod_entry["kind"] == "platform-package" {
                return Err(Error::new("mod_missing", "请选择普通 VPK Mod。"));
            }
            let raw = &p["name"];
            let name = if raw.is_null() {
                None
            } else {
                let name = raw
                    .as_str()
                    .ok_or_else(|| Error::new("invalid_argument", "显示名需要文本。"))?
                    .trim();
                if name.is_empty()
                    || name.encode_utf16().count() > 512
                    || name
                        .chars()
                        .any(|c| c.is_control() || ['\u{2028}', '\u{2029}'].contains(&c))
                {
                    return Err(Error::new(
                        "invalid_argument",
                        "显示名需要 1–512 个单行字符。",
                    ));
                }
                Some(name)
            };
            let root = key(text(p, "gameRoot"));
            let mut next = p["settings"].clone();
            let mut all = object(&next["modNames"]);
            let mut names = object(all.get(&root).unwrap_or(&Value::Null));
            let previous = names.get(id).cloned();
            if let Some(name) = name.filter(|name| *name != text(mod_entry, "sourceTitle")) {
                names.insert(id.into(), json!(name));
            } else {
                names.remove(id);
            }
            let change_count = usize::from(previous != names.get(id).cloned());
            if names.is_empty() {
                all.remove(&root);
            } else {
                all.insert(root, json!(names));
            }
            next["modNames"] = json!(all);
            Ok(json!({"next":next,"changeCount":change_count}))
        }
        "favorite-bookmark-plan" => bookmark(
            &p["settings"],
            &array(&p["mods"]),
            &p["edit"],
            text(p, "gameRoot"),
            ctx,
        ),
        "favorite-collection-plan" => collection(
            &p["settings"],
            &array(&p["mods"]),
            &p["edit"],
            text(p, "gameRoot"),
            ctx,
        ),
        "favorite-profile-plan" => profile_plan(p),
        "favorite-trash-plan" => trash_plan(p),
        "favorite-settings-save" => {
            let data = Path::new(text(p, "dataDir"));
            mod_files::directory(data, false, false)?;
            let file = Path::new(text(p, "settingsFile"));
            if !data.is_absolute()
                || file.parent() != Some(data)
                || file.file_name().is_none_or(|n| n != "settings.json")
            {
                return Err(Error::new("unsafe_path", "设置文件归属无效。"));
            }
            let prepared = prepare(p, ctx)?;
            let result = prepare_trash(&p["previous"], prepared.clone(), ctx).and_then(|next| {
                ctx.check()?;
                storage::write_json(file, &next)?;
                Ok(next)
            });
            let next = result?;
            Ok(json!({"settings":next,"cleanupError":null}))
        }

        "favorite-export" => {
            let source = reference_path(Path::new(text(p, "dataDir")), &p["ref"])?;
            let parent = Path::new(text(p, "exportDir"));
            mod_files::directory(parent, false, false)?;
            if p["ref"]["referenceKind"] == "folder" {
                let mut input = vpk_tasks::call("mod-folder-source", &json!({"file":source}), ctx)?;
                input["exportDir"] = json!(parent);
                input["taskId"] = json!(uuid::Uuid::new_v4().to_string());
                let stage = vpk_tasks::call("mod-pack-stage", &input, ctx)?;
                let result = vpk_tasks::call("mod-pack-publish", &stage, ctx);
                vpk_tasks::call("mod-task-clean", &stage, &Context::default())?;
                return result;
            }
            let vpk = Vpk::open(&source)?;
            let name = source.file_stem().unwrap_or_default().to_string_lossy();
            for n in 1..=10000 {
                let output = parent.join(if n == 1 {
                    format!("{name}.vpk")
                } else {
                    format!("{name} ({n}).vpk")
                });
                if mod_files::present(&output)? {
                    continue;
                }
                // Export every volume; a split VPK must never lose its resource files.
                if vpk.info()["files"]
                    .as_array()
                    .is_some_and(|files| files.len() > 1)
                {
                    return Err(Error::new("split_vpk_export", "分卷收藏请使用解包导出。"));
                }
                let result = mod_files::copy_exclusive(&source, &output, ctx)
                    .and_then(|()| vpk.validate_unchanged());
                if let Err(error) = result {
                    fs::remove_file(&output)?;
                    return Err(error);
                }
                return Ok(json!({"output":output,"fileCount":vpk.info()["fileCount"]}));
            }
            Err(Error::new("file_exists", "同名输出过多。"))
        }
        "favorite-same-package" => {
            let a = Vpk::open(Path::new(text(p, "source")))?;
            let b = Vpk::open(Path::new(text(p, "target")))?;
            let left = array(&a.info()["files"]);
            let right = array(&b.info()["files"]);
            let mut equal = left.len() == right.len();
            let (mut x, mut y) = (vec![0; 262144], vec![0; 262144]);
            for (a, b) in left.iter().zip(&right) {
                if a["size"] != b["size"] {
                    equal = false;
                    break;
                }
                let mut l = fs::File::open(text(a, "file"))?;
                let mut r = fs::File::open(text(b, "file"))?;
                let mut remaining = a["size"].as_u64().unwrap_or_default();
                while remaining > 0 {
                    ctx.check()?;
                    let n = remaining.min(x.len() as u64) as usize;
                    l.read_exact(&mut x[..n])?;
                    r.read_exact(&mut y[..n])?;
                    if x[..n] != y[..n] {
                        equal = false;
                        break;
                    }
                    remaining -= n as u64;
                }
                if !equal {
                    break;
                }
            }
            a.validate_unchanged()?;
            b.validate_unchanged()?;
            Ok(json!({"equal":equal}))
        }
        _ => Err(Error::new("unknown_command", command)),
    }
}
