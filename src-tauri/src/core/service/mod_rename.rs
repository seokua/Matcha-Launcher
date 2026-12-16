use super::*;
use crate::{addonlist, mod_files::Identity, Vpk};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
};

fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

pub(super) fn root_key(root: &str) -> String {
    root.replace('/', "\\").to_lowercase()
}

fn filename(raw: &str, index: bool, automatic: bool) -> Result<String> {
    let mut stem = raw.trim().to_owned();
    if stem.to_lowercase().ends_with(".vpk") {
        stem.truncate(stem.len() - 4);
    }
    if index && stem.to_lowercase().ends_with("_dir") {
        stem.truncate(stem.len() - 4);
    }
    if automatic {
        stem = stem
            .chars()
            .map(|c| {
                if c.is_control() || "<>:\"/\\|?*".contains(c) {
                    ' '
                } else {
                    c
                }
            })
            .collect::<String>();
        stem = stem
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .trim_end_matches([' ', '.'])
            .to_owned();
        if mod_files::safe_relative(&stem).is_err() && !stem.is_empty() {
            stem.insert(0, '_');
        }
    }
    if stem.is_empty() || stem.contains(['/', '\\']) {
        return Err(Error::new("invalid_name", "请输入有效的 VPK 文件名。"));
    }
    let name = format!("{stem}{}", if index { "_dir.vpk" } else { ".vpk" });
    mod_files::safe_relative(&name)?;
    if name.encode_utf16().count() > 255 {
        return Err(Error::new("invalid_name", "文件名过长，请缩短名称。"));
    }
    Ok(name)
}

fn sibling(folder: &Path, name: &str) -> Result<Option<PathBuf>> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(name)
        {
            return Ok(Some(entry.path()));
        }
    }
    Ok(None)
}

fn rename_files(vpk: &Vpk, file: &Path, folder: &Path, name: &str) -> Result<Vec<Value>> {
    let old_name = file.file_name().unwrap_or_default().to_string_lossy();
    let index = old_name.to_lowercase().ends_with("_dir.vpk");
    let old_prefix = if index {
        &old_name[..old_name.len() - 8]
    } else {
        ""
    };
    let new_prefix = if index { &name[..name.len() - 8] } else { "" };
    let mut files = Vec::new();
    for (i, (source, _)) in vpk.files().iter().enumerate() {
        let member = source.file_name().unwrap_or_default().to_string_lossy();
        let target_name = if i == 0 {
            name.to_owned()
        } else {
            format!("{new_prefix}{}", &member[old_prefix.len()..])
        };
        files.push(json!({"from":source,"to":folder.join(target_name),"stamp":mod_files::full_stamp(source)?}));
    }
    for ext in ["jpg", "jpeg", "png", "webp"] {
        if let Some(source) = sibling(
            file.parent().unwrap(),
            &format!(
                "{}.{}",
                file.file_stem().unwrap_or_default().to_string_lossy(),
                ext
            ),
        )? {
            files.push(json!({"from":source,"to":folder.join(Path::new(name).with_extension(ext)),"stamp":mod_files::full_stamp(&source)?}));
        }
    }
    Ok(files)
}

fn remap(settings: &Value, root: &str, changes: &[Value], mods: &[Value]) -> Value {
    let mut next = settings.clone();
    let map: HashMap<_, _> = changes
        .iter()
        .filter_map(|c| Some((c["id"].as_str()?, c["newId"].as_str()?)))
        .collect();
    let key = root_key(root);
    // Materialize default profile views before filenames change.
    let views = profiles::views(settings, mods);
    for p in next["profiles"].as_array_mut().into_iter().flatten() {
        if !text(p, "modsGameRoot").is_empty()
            && !game::same_path(Path::new(text(p, "modsGameRoot")), Path::new(root))
        {
            continue;
        }
        if let Some(view) = views.iter().find(|view| view["id"] == p["id"]) {
            p["modIds"] = view["modIds"].clone();
        }
        for id in p["modIds"].as_array_mut().into_iter().flatten() {
            if let Some(new) = id.as_str().and_then(|id| map.get(id)) {
                *id = json!(new);
            }
        }
        p["modsInitialized"] = json!(true);
        p["modsGameRoot"] = json!(root);
    }
    for field in ["assignments", "modMeta", "modOrigins"] {
        let old = object(&settings[field]);
        let mut values = old.clone();
        for id in map.keys() {
            values.remove(*id);
        }
        for (id, new) in &map {
            if let Some(v) = old.get(*id) {
                values.insert((*new).to_owned(), v.clone());
            }
        }
        next[field] = json!(values);
    }
    for field in ["modNames", "modSources"] {
        let old = object(&settings[field][&key]);
        let mut values = old.clone();
        for id in map.keys() {
            values.remove(*id);
        }
        for (id, new) in &map {
            if let Some(v) = old.get(*id) {
                values.insert((*new).to_owned(), v.clone());
            }
        }
        next[field][&key] = json!(values);
    }
    for c in changes {
        if let Some(m) = mods.iter().find(|m| m["id"] == c["id"]) {
            if m["workshopId"].is_string() {
                next["modSources"][&key][text(c, "newId")] = json!({"source":m["source"],"workshopId":m["workshopId"],"title":m["sourceTitle"],"author":m["author"]});
            }
        }
    }
    for c in next["favoriteCollections"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        for id in c["modIds"].as_array_mut().into_iter().flatten() {
            if let Some(new) = id.as_str().and_then(|id| map.get(id)) {
                *id = json!(new);
            }
        }
    }
    for r in next["favoriteRefs"]
        .as_object_mut()
        .into_iter()
        .flat_map(|o| o.values_mut())
    {
        let original_path = text(r, "absolutePath").to_owned();
        if let Some(file) = changes
            .iter()
            .flat_map(|change| array(&change["files"]))
            .find(|file| game::same_path(Path::new(text(file, "from")), Path::new(&original_path)))
        {
            r["absolutePath"] = file["to"].clone();
            r["file"] = json!(Path::new(text(&file, "to"))
                .file_name()
                .unwrap_or_default()
                .to_string_lossy());
        }
        if game::same_path(Path::new(text(&r["library"], "gameRoot")), Path::new(root)) {
            if let Some(new) = r["library"]["modId"].as_str().and_then(|id| map.get(id)) {
                r["library"]["modId"] = json!(new);
            }
            for id in r["library"]["alternatives"]
                .as_array_mut()
                .into_iter()
                .flatten()
            {
                if let Some(new) = id.as_str().and_then(|id| map.get(id)) {
                    *id = json!(new);
                }
            }
        }
    }
    let mut refs = object(&next["favoriteRefs"]);
    let old_refs = refs.clone();
    for id in map.keys() {
        refs.remove(*id);
    }
    for (id, new) in &map {
        if let Some(r) = old_refs.get(*id) {
            let mut r = r.clone();
            r["id"] = json!(new);
            refs.insert((*new).to_owned(), r);
        }
    }
    next["favoriteRefs"] = json!(refs);
    if let Some(groups) = next["modCollections"][&key].as_array_mut() {
        for group in groups {
            for id in group["modIds"].as_array_mut().into_iter().flatten() {
                if let Some(new) = id.as_str().and_then(|id| map.get(id)) {
                    *id = json!(new);
                }
            }
        }
    }
    // Reviews contain filename pairs and package versions; recompute them after the change.
    if let Some(reviews) = next["modConflictReviews"].as_array_mut() {
        reviews.retain(|r| {
            !serde_json::to_string(r).is_ok_and(|s| map.keys().any(|id| s.contains(id)))
        });
    }
    next
}

impl Service {
    pub(super) fn mod_rename_command(
        &self,
        command: &str,
        p: &Value,
        confirmation: &Value,
        settings: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        let root = self.require_root(settings, p)?;
        let mods = array(&self.scan(settings, &root, false, ctx)?["mods"]);
        let ids = p["ids"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 1000)
            .ok_or_else(|| Error::new("invalid_argument", "请选择 1–1000 个 VPK。"))?;
        let automatic = p["automatic"] == true;
        if !automatic && ids.len() != 1 {
            return Err(Error::new("invalid_argument", "手动命名请只选择一个 VPK。"));
        }
        let content = Path::new(&root).join("left4dead2");
        let addons = mod_files::directory(&content.join("addons"), false, true)?;
        let list = addonlist::Document::read(&content.join("addonlist.txt"))?;
        let mut selected = Vec::new();
        let mut owned = HashSet::new();
        let mut seen = HashSet::new();
        for id in ids {
            let id = id
                .as_str()
                .ok_or_else(|| Error::new("invalid_argument", "Mod ID 无效。"))?;
            if !seen.insert(id) {
                continue;
            }
            let m = mods
                .iter()
                .find(|m| m["id"] == id && m["kind"] != "platform-package")
                .ok_or_else(|| Error::new("mod_missing", "所选 Mod 已变化，请重新选择。"))?;
            let file = PathBuf::from(text(m, "absolutePath"));
            let vpk = Vpk::open(&file)?;
            for (path, _) in vpk.files() {
                owned.insert(path_key(path));
            }
            selected.push((m, file, vpk));
        }
        let mut changes = Vec::new();
        let mut used = HashSet::new();
        for (m, file, vpk) in selected {
            ctx.check()?;
            let folder = if m["storage"] == "library" {
                addons.clone()
            } else {
                file.parent()
                    .ok_or_else(|| Error::new("unsafe_path", "文件目录无效。"))?
                    .to_owned()
            };
            mod_files::directory(&folder, false, true)?;
            let old_name = file.file_name().unwrap_or_default().to_string_lossy();
            let index = old_name.to_lowercase().ends_with("_dir.vpk");
            let raw = if automatic {
                text(m, "sourceTitle")
            } else {
                text(p, "name")
            };
            let base = filename(raw, index, automatic)?;
            let suffix = if index { "_dir.vpk" } else { ".vpk" };
            let mut name = base.clone();
            let mut files = Vec::new();
            for number in 1..=10000 {
                files = rename_files(&vpk, &file, &folder, &name)?;
                for f in &files {
                    owned.insert(path_key(Path::new(text(f, "from"))));
                }
                let mut collision = false;
                for f in &files {
                    let target = Path::new(text(f, "to"));
                    if used.contains(&path_key(target))
                        || sibling(
                            &folder,
                            &target.file_name().unwrap_or_default().to_string_lossy(),
                        )?
                        .is_some_and(|path| !owned.contains(&path_key(&path)))
                    {
                        collision = true;
                        break;
                    }
                }
                if !collision {
                    break;
                }
                if !automatic {
                    return Err(Error::new(
                        "file_exists",
                        "目标文件或同名封面已存在，请换一个名称。",
                    ));
                }
                name = filename(
                    &format!("{} ({})", &base[..base.len() - suffix.len()], number + 1),
                    index,
                    true,
                )?;
                if number == 10000 {
                    return Err(Error::new("file_exists", "无法生成不重复的文件名。"));
                }
            }
            for f in &files {
                let target = Path::new(text(f, "to"));
                mod_files::safe_relative(
                    &target.file_name().unwrap_or_default().to_string_lossy(),
                )?;
                if target.to_string_lossy().encode_utf16().count() >= 260 {
                    return Err(Error::new("invalid_name", "完整路径过长，请缩短文件名。"));
                }
                used.insert(path_key(target));
            }
            let new_id = folder
                .join(&name)
                .strip_prefix(&addons)
                .map_err(|_| Error::new("unsafe_path", "目标目录无效。"))?
                .to_string_lossy()
                .replace('\\', "/")
                .to_lowercase();
            let mut cleanup = Vec::new();
            if m["storage"] == "library" {
                let record = file.parent().unwrap().join("item.json");
                cleanup.push(json!({"from":record,"stamp":mod_files::full_stamp(&record)?}));
                if m["deploymentFile"].is_string() {
                    if m["error"].is_string() {
                        return Err(Error::new(
                            "deployment_conflict",
                            "旧部署文件已变化，请先处理。",
                        ));
                    }
                    let deployment = addons.join(text(m, "deploymentFile"));
                    if mod_files::present(&deployment)? {
                        cleanup.push(
                            json!({"from":deployment,"stamp":mod_files::full_stamp(&deployment)?}),
                        );
                    }
                }
            }
            let list_id = m["deploymentFile"].as_str().unwrap_or(text(m, "id"));
            changes.push(json!({"id":m["id"],"newId":new_id,"oldName":old_name,"newName":name,"title":m["title"],"files":files,"cleanup":cleanup,"listId":list_id,"enabled":list.values.get(&list_id.to_lowercase()).map(|v|v.enabled),"changed":file != folder.join(&name)}));
        }
        let signature = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&json!([
                root,
                changes,
                settings,
                list.original
            ]))?)
        );
        let plan = json!({"gameRoot":root,"changes":changes,"signature":signature,"automatic":automatic,"name":p["name"]});
        if command == "mod-rename-preview" {
            return Ok(plan);
        }
        if command != "mod-rename-apply" {
            return Err(Error::new("unknown_command", command));
        }
        approved(confirmation)?;
        if p["signature"] != plan["signature"] {
            return Err(Error::new(
                "file_changed",
                "文件、名称或关联资料已变化，请重新预览。",
            ));
        }
        let _guard = mod_files::GameGuard::acquire(Path::new(&root), &Value::Null, ctx)?;
        self.apply_rename(settings, &root, &mods, &changes, list.original, ctx)
    }

    fn apply_rename(
        &self,
        settings: &Value,
        root: &str,
        mods: &[Value],
        changes: &[Value],
        original_list: Option<Vec<u8>>,
        ctx: &Context,
    ) -> Result<Value> {
        let changes: Vec<_> = changes
            .iter()
            .filter(|c| c["changed"] == true)
            .cloned()
            .collect();
        if changes.is_empty() {
            return Ok(json!({"count":0,"changes":[]}));
        }
        let content = Path::new(root).join("left4dead2");
        let backup = tempfile::Builder::new()
            .prefix(".matcha-rename-")
            .tempdir_in(content.join("addons"))?;
        let files: Vec<_> = changes
            .iter()
            .flat_map(|c| array(&c["files"]).into_iter().chain(array(&c["cleanup"])))
            .collect();
        let mut saved = Vec::new();
        for f in &files {
            let source = PathBuf::from(text(f, "from"));
            if json!(mod_files::full_stamp(&source)?) != f["stamp"] {
                return Err(Error::new("file_changed", "文件已变化，请重新预览。"));
            }
        }
        for (i, f) in files.iter().enumerate() {
            let source = PathBuf::from(text(f, "from"));
            let copy = backup.path().join(i.to_string());
            let identity = Identity::read(&source)?;
            mod_files::link_or_copy(&source, &copy, ctx)?;
            saved.push((source, copy, identity));
        }
        let mut next = remap(settings, root, &changes, mods);
        let mut removed = Vec::new();
        let mut published = Vec::new();
        let mut settings_saved = false;
        let mut list_written = false;
        let result = (|| -> Result<()> {
            for (i, (source, _, identity)) in saved.iter().enumerate() {
                mod_files::idle(ctx)?;
                if Identity::read(source)? != *identity {
                    return Err(Error::new("file_changed", "文件已变化，请重新预览。"));
                }
                fs::remove_file(source)?;
                removed.push(i);
            }
            for (i, f) in files
                .iter()
                .enumerate()
                .filter(|(_, f)| f["to"].is_string())
            {
                mod_files::idle(ctx)?;
                let target = PathBuf::from(text(f, "to"));
                if sibling(
                    target.parent().unwrap(),
                    &target.file_name().unwrap_or_default().to_string_lossy(),
                )?
                .is_some()
                {
                    return Err(Error::new("file_exists", "目标文件刚被占用，请重新预览。"));
                }
                mod_files::link_or_copy(&saved[i].1, &target, ctx)?;
                published.push((target.clone(), Identity::read(&target)?));
            }
            for c in &changes {
                let inventory =
                    Vpk::open(&content.join("addons").join(text(c, "newId")))?.inventory();
                let original = mods
                    .iter()
                    .find(|m| m["id"] == c["id"])
                    .map(|m| m["packageVersion"].clone())
                    .unwrap_or(Value::Null);
                for r in next["favoriteRefs"]
                    .as_object_mut()
                    .into_iter()
                    .flat_map(|o| o.values_mut())
                {
                    if r["library"]["modId"] == c["newId"]
                        && !original.is_null()
                        && r["library"]["version"] == original
                        && game::same_path(
                            Path::new(text(&r["library"], "gameRoot")),
                            Path::new(root),
                        )
                    {
                        r["library"]["version"] = inventory["packageVersion"].clone();
                    }
                }
            }
            let updates = changes
                .iter()
                .map(|c| {
                    (
                        text(c, "newId").to_owned(),
                        c["enabled"].as_bool().unwrap_or(false),
                    )
                })
                .collect::<Vec<_>>();
            let new_keys: HashSet<_> = changes
                .iter()
                .map(|c| text(c, "newId").to_lowercase())
                .collect();
            let remove = changes
                .iter()
                .map(|c| text(c, "listId").to_owned())
                .filter(|id| !new_keys.contains(&id.to_lowercase()))
                .collect::<Vec<_>>();
            if addonlist::Document::read(&content.join("addonlist.txt"))?.original != original_list
            {
                return Err(Error::new(
                    "external_change",
                    "addonlist.txt 已被其他程序修改，请重新预览。",
                ));
            }
            addonlist::write(&content, &updates, &remove, ctx)?;
            list_written = true;
            self.save(settings, next.clone(), ctx)?;
            settings_saved = true;
            self.tasks.remap_mods(root, &changes)?;
            Ok(())
        })();
        if let Err(error) = result {
            let mut recovery = Vec::new();
            if settings_saved {
                if let Err(e) = storage::write_json(&self.data_dir.join("settings.json"), settings)
                {
                    recovery.push(e.to_string());
                } else if let Ok(mut current) = self.settings.lock() {
                    *current = settings.clone();
                } else {
                    recovery.push("无法恢复内存设置，请重新启动。".into());
                }
            }
            if list_written {
                let path = content.join("addonlist.txt");
                let result = if let Some(bytes) = original_list {
                    mod_files::write_bytes(&path, &bytes)
                } else {
                    fs::remove_file(path).map_err(Error::from)
                };
                if let Err(e) = result {
                    recovery.push(e.to_string());
                }
            }
            for (path, identity) in published.iter().rev() {
                if Identity::read(path).is_ok_and(|i| i == *identity) {
                    if let Err(e) = fs::remove_file(path) {
                        recovery.push(e.to_string());
                    }
                } else {
                    recovery.push(format!("目标已被外部修改：{}", path.display()));
                }
            }
            for i in removed.into_iter().rev() {
                if let Err(e) =
                    mod_files::link_or_copy(&saved[i].1, &saved[i].0, &Context::default())
                {
                    recovery.push(e.to_string());
                }
            }
            if recovery.is_empty() {
                return Err(error);
            }
            let path = backup.keep();
            return Err(Error::new(
                "rename_recovery_required",
                format!("重命名未完成，原件保留在 {}。", path.display()),
            )
            .with_details(json!({"cause":error,"errors":recovery,"backup":path})));
        }
        Ok(
            json!({"count":changes.len(),"changes":changes.iter().map(|c|json!({"id":c["id"],"newId":c["newId"]})).collect::<Vec<_>>()}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_swap_maps_each_reference_once_and_preserves_other_game_profiles() {
        let other = json!({"id":"other","modIds":[],"modsInitialized":false,"modsGameRoot":"C:/other-game"});
        let settings = json!({"profiles":[{"id":"current","modIds":["a.vpk","b.vpk"],"modsInitialized":true},other],"favoriteRefs":{"a.vpk":{"id":"a.vpk","absolutePath":"C:/game/left4dead2/addons/a.vpk"},"b.vpk":{"id":"b.vpk","absolutePath":"C:/game/left4dead2/addons/b.vpk"}}});
        let changes = [
            json!({"id":"a.vpk","newId":"b.vpk","files":[{"from":"C:/game/left4dead2/addons/a.vpk","to":"C:/game/left4dead2/addons/b.vpk"}]}),
            json!({"id":"b.vpk","newId":"a.vpk","files":[{"from":"C:/game/left4dead2/addons/b.vpk","to":"C:/game/left4dead2/addons/a.vpk"}]}),
        ];
        let mods = [
            json!({"id":"a.vpk","enabled":true}),
            json!({"id":"b.vpk","enabled":true}),
        ];
        let next = remap(&settings, "C:/game", &changes, &mods);
        assert_eq!(next["profiles"][0]["modIds"], json!(["b.vpk", "a.vpk"]));
        assert_eq!(next["profiles"][1], other);
        assert_eq!(
            next["favoriteRefs"]["b.vpk"]["absolutePath"],
            "C:/game/left4dead2/addons/b.vpk"
        );
        assert_eq!(
            next["favoriteRefs"]["a.vpk"]["absolutePath"],
            "C:/game/left4dead2/addons/a.vpk"
        );
    }
}
