use super::*;
use crate::{archives, favorites, vpk_tasks, Vpk};
use std::{collections::HashSet, fs};

impl Service {
    pub(super) fn favorite_path(&self, r: &Value) -> Result<PathBuf> {
        favorites::reference_path(&self.data_dir, r)
    }
    fn resolve(&self, settings: &Value, root: &str, id: &str, ctx: &Context) -> Result<PathBuf> {
        let favorite = id.starts_with("fav-asset:");
        let id = id.strip_prefix("fav-asset:").unwrap_or(id);
        if id.starts_with("favorite-file:") || favorite && settings["favoriteRefs"][id].is_object()
        {
            return self.favorite_path(&settings["favoriteRefs"][id]);
        }
        Ok(PathBuf::from(text(
            &self.core.call_native(
                "mod-resolve",
                json!({"gameRoot":root,"id":id}),
                Value::Null,
                ctx,
            )?,
            "file",
        )))
    }
    pub(super) fn trash(&self, settings: &Value, root: &str, ctx: &Context) -> Result<Vec<Value>> {
        let mut rows = if root.is_empty() || !Path::new(root).join("left4dead2").is_dir() {
            Vec::new()
        } else {
            array(&self.core.call_native(
                "mod-trash-list",
                json!({"gameRoot":root}),
                Value::Null,
                ctx,
            )?)
        };
        for r in array(&settings["favoriteTrash"]) {
            let bytes = array(&r["files"])
                .iter()
                .map(|f| f["size"].as_u64().unwrap_or_default())
                .sum::<u64>();
            rows.push(json!({"trashId":r["trashId"],"modId":r["ref"]["id"],"title":r["ref"]["title"],"file":r["ref"]["file"],"sizeBytes":bytes,"sizeMB":bytes as f64/1048576.0,"deletedAt":r["deletedAt"],"state":r["state"],"categoryId":"","profileIds":[],"files":r["files"],"favorite":{"collections":array(&r["memberships"]).iter().map(|m|m["name"].clone()).collect::<Vec<_>>(),"dirs":r["ref"]["dirs"],"hasThumbnail":r["ref"]["hasThumbnail"]==true&&bytes>0,"recordOnly":bytes==0}}));
        }
        rows.sort_by(|a, b| text(b, "deletedAt").cmp(text(a, "deletedAt")));
        Ok(rows)
    }
    pub(super) fn desktop(&self, ctx: &Context) -> Result<String> {
        self.native("desktop-dir", json!({}), ctx)?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::new("desktop_required", "请选择输出目录。"))
    }
    fn enable_new(&self, settings: &Value, root: &str, ids: Value, ctx: &Context) -> Result<Value> {
        let mods = self.scan(settings, root, false, ctx)?;
        let reply = self.core.call_native(
            "profile-enable-new",
            json!({"settings":settings,"gameRoot":root,"mods":mods["mods"],"modIds":ids}),
            Value::Null,
            ctx,
        )?;
        self.save(settings, reply["settings"].clone(), ctx)?;
        Ok(reply["result"].clone())
    }
    pub(super) fn import_file(
        &self,
        settings: &Value,
        root: &str,
        p: &Value,
        confirmation: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        approved(confirmation)?;
        if !text(p, "favoriteId").is_empty() {
            let source = self.favorite_path(&settings["favoriteRefs"][text(p, "favoriteId")])?;
            if !game::same_path(&source, Path::new(text(p, "file"))) {
                return Err(Error::new("favorite_missing", "收藏来源已变化。"));
            }
        }
        let mut input = p.clone();
        input["gameRoot"] = json!(root);
        let mut result = self
            .core
            .call_native("mod-import", input, confirmation.clone(), ctx)?;
        let id = text(&result, "id").to_owned();
        let mut next = settings.clone();
        next["modOrigins"].as_object_mut().map(|o| o.remove(&id));
        next["modSources"][super::mod_rename::root_key(root)]
            .as_object_mut()
            .map(|o| o.remove(&id));
        if !text(p, "favoriteId").is_empty() {
            let mods = self.scan(settings, root, false, ctx)?;
            let version = array(&mods["mods"])
                .into_iter()
                .find(|m| m["id"] == id)
                .map(|m| m["packageVersion"].clone());
            next["favoriteRefs"][text(p, "favoriteId")]["library"] =
                json!({"gameRoot":root,"modId":id,"version":version});
            self.save(settings, next, ctx)?;
            result["enabled"] = json!(false);
        } else {
            self.save(settings, next, ctx)?;
            let enabled = self.enable_new(&self.settings()?, root, json!([id]), ctx)?;
            result["enabled"] = json!(array(&enabled).contains(&json!(id)));
            result["applies"] = json!("next-launch");
        }
        Ok(result)
    }
    pub(super) fn mod_command(
        &self,
        command: &str,
        p: &Value,
        confirmation: &Value,
        settings: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        let root = self.root(settings)?;
        match command {
            "save-mod-collection" | "dissolve-mod-collection" => {
                self.mod_collection_command(command, p, settings, confirmation, ctx)
            }
            "mod-conflict-files"
            | "set-mod-conflict-reviewed"
            | "disable-mod-conflict-provider" => {
                conflicts::command(self, command, p, settings, ctx)
            }
            "gamemaps-download" => {
                approved(confirmation)?;
                gamemaps::valid_id(text(p, "id"))?;
                let root = self.require_root(settings, p)?;
                self.tasks.create(
                    "download",
                    json!({"id":p["id"],"source":"gamemaps","gameRoot":root}),
                    text(p, "id"),
                )
            }
            "save-profile"
            | "select-profile"
            | "delete-profile"
            | "remove-missing-profile-mods"
            | "apply-mod-profile" => {
                let native = match command {
                    "save-profile" => "profile-save",
                    "select-profile" => "profile-select",
                    "delete-profile" => "profile-delete",
                    "remove-missing-profile-mods" => "profile-remove-missing",
                    _ => "profile-prepare-apply",
                };
                let mut input = p.clone();
                input["settings"] = settings.clone();
                if ["remove-missing-profile-mods", "apply-mod-profile"].contains(&command) {
                    approved(confirmation)?;
                    let root = self.require_root(settings, p)?;
                    let inventory = self.scan(settings, &root, false, ctx)?;
                    input["gameRoot"] = json!(root);
                    input["mods"] = inventory["mods"].clone();
                }
                let reply = self
                    .core
                    .call_native(native, input, confirmation.clone(), ctx)?;
                if command == "apply-mod-profile" {
                    self.core.call_native(
                        "mod-apply",
                        json!({"gameRoot":root,"enabledIds":reply["result"]["enabledIds"]}),
                        confirmation.clone(),
                        ctx,
                    )?;
                }
                self.save(settings, reply["settings"].clone(), ctx)?;
                Ok(reply["result"].clone())
            }
            "save-categories" => {
                let categories = p["categories"]
                    .as_array()
                    .ok_or_else(|| Error::new("invalid_argument", "需要分类列表。"))?;
                let mut ids = HashSet::new();
                if categories.iter().any(|c| {
                    text(c, "id").is_empty()
                        || text(c, "name").trim().is_empty()
                        || !ids.insert(text(c, "id"))
                }) || !ids.contains("cat-none")
                {
                    return Err(Error::new(
                        "invalid_argument",
                        "分类需要唯一 ID 和名称，并保留未分类。",
                    ));
                }
                let mut next = settings.clone();
                next["categories"] = p["categories"].clone();
                let mut assignments = object(&next["assignments"]);
                for (k, v) in object(&p["assignments"]) {
                    if !v.as_str().is_some_and(|s| ids.contains(s)) {
                        return Err(Error::new("invalid_argument", "分类不存在。"));
                    }
                    if assignments.get(&k) != Some(&v) {
                        next["modMeta"][&k]["inbox"] = json!(false);
                    }
                    assignments.insert(k, v);
                }
                next["assignments"] = json!(assignments);
                self.save(settings, next, ctx)?;
                Ok(json!({"status":"saved"}))
            }
            "save-mod-meta" => {
                let patch = p["patch"]
                    .as_object()
                    .ok_or_else(|| Error::new("invalid_argument", "需要 Mod 标记。"))?;
                let mut next = settings.clone();
                let mut meta = object(&next["modMeta"]);
                let mut refs = object(&next["favoriteRefs"]);
                let mut unstarred = HashSet::new();
                for (id, v) in patch {
                    if id.is_empty()
                        || !v.is_null()
                            && !v.as_object().is_some_and(|o| {
                                o.iter().all(|(k, v)| {
                                    ["favorite", "inbox"].contains(&k.as_str()) && v.is_boolean()
                                })
                            })
                    {
                        return Err(Error::new(
                            "invalid_argument",
                            "标记需要 favorite / inbox 布尔值。",
                        ));
                    }
                    if p["scope"] == "inbox" {
                        let mut row = object(meta.get(id).unwrap_or(&Value::Null));
                        if v["inbox"] == true {
                            row.insert("inbox".into(), json!(true));
                        } else {
                            row.remove("inbox");
                        }
                        if row.is_empty() {
                            meta.remove(id);
                        } else {
                            meta.insert(id.clone(), json!(row));
                        }
                    } else {
                        if v.is_null() {
                            meta.remove(id);
                        } else {
                            meta.insert(id.clone(), v.clone());
                        }
                        if v["favorite"] != true
                            && (settings["modMeta"][id]["favorite"] == true || v.is_null())
                        {
                            refs.remove(id);
                            unstarred.insert(id.clone());
                        }
                    }
                }
                next["modMeta"] = json!(meta);
                next["favoriteRefs"] = json!(refs);
                if !unstarred.is_empty() {
                    for g in next["favoriteCollections"]
                        .as_array_mut()
                        .into_iter()
                        .flatten()
                    {
                        let values = array(&g["modIds"])
                            .into_iter()
                            .filter(|id| !unstarred.contains(id.as_str().unwrap_or_default()))
                            .collect::<Vec<_>>();
                        g["modIds"] = json!(values);
                    }
                }
                self.save(settings, next, ctx)?;
                Ok(json!({"status":"saved"}))
            }
            "rename-mod" => {
                approved(confirmation)?;
                self.require_root(settings, p)?;
                let inventory = self.scan(settings, &root, false, ctx)?;
                let m = array(&inventory["mods"])
                    .into_iter()
                    .find(|m| m["id"] == p["id"])
                    .ok_or_else(|| Error::new("mod_missing", "Mod 不存在。"))?;
                if m["title"] != p["expected"]["title"]
                    || m["sourceTitle"] != p["expected"]["sourceTitle"]
                {
                    return Err(Error::new("mod_name_changed", "名称刚有变化，请重新打开。"));
                }
                let plan = favorites::call(
                    "favorite-rename-plan",
                    &json!({"settings":settings,"mod":m,"name":p["name"],"gameRoot":root}),
                    ctx,
                )?;
                if plan["changeCount"] != 0 {
                    self.save(settings, plan["next"].clone(), ctx)?;
                }
                Ok(json!({"changeCount":plan["changeCount"]}))
            }
            "preview-mod-input" => {
                let file = Path::new(text(p, "file"));
                if !file.is_absolute() {
                    return Err(Error::new("invalid_argument", "需要完整文件路径。"));
                }
                let stat = fs::symlink_metadata(file)?;
                if stat.file_type().is_symlink() {
                    return Err(Error::new("unsafe_path", "请使用实际文件。"));
                }
                if stat.is_dir() {
                    let mut input = p.clone();
                    input["gameRoot"] = json!(self.require_root(settings, p)?);
                    return vpk_tasks::call("mod-folder-source", &input, ctx);
                }
                if !stat.is_file()
                    || !file
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("vpk"))
                {
                    return Ok(json!({"kind":"unsupported"}));
                }
                let name = file
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase();
                let numbered = regex::Regex::new(r"_\d{3}\.vpk$").unwrap();
                if numbered.is_match(&name)
                    && file
                        .with_file_name(numbered.replace(&name, "_dir.vpk").as_ref())
                        .exists()
                {
                    return Ok(json!({"kind":"shard"}));
                }
                let mut preview = self.core.call("preview-mod", p.clone())?;
                preview["kind"] = json!("vpk");
                preview["targetExists"] = json!(
                    p["replaceExisting"] == true
                        && Path::new(&root)
                            .join("left4dead2/addons")
                            .join(text(&preview, "name"))
                            .exists()
                );
                Ok(preview)
            }
            "import-mod" => self.import_file(
                settings,
                &self.require_root(settings, p)?,
                p,
                confirmation,
                ctx,
            ),
            "mod-thumbnail" | "mod-sounds" | "mod-sound" => {
                let file = self.resolve(settings, &root, text(p, "id"), ctx)?;
                self.core.call_native(match command{"mod-thumbnail"=>"mod-thumbnail-local","mod-sounds"=>"mod-audio-list",_=>"mod-audio"},json!({"file":file,"path":p["path"],"loose":text(p,"id").starts_with("fav-asset:"),"decoder":self.native("resource-path",json!({"path":"native/build-x86/dist/tools/flare_audio.exe"}),ctx).unwrap_or(Value::Null)}),Value::Null,ctx)
            }
            "copy-mod-files" => {
                self.require_root(settings, p)?;
                let mut paths = Vec::new();
                for id in array(&p["ids"]) {
                    let file = if p["favorites"] == true {
                        self.favorite_path(
                            &settings["favoriteRefs"][id.as_str().unwrap_or_default()],
                        )?
                    } else {
                        self.resolve(settings, &root, id.as_str().unwrap_or_default(), ctx)?
                    };
                    let vpk = Vpk::open(&file)?;
                    paths.extend(vpk.files().iter().map(|(file, _)| json!(file)));
                }
                Ok(json!({"paths":paths}))
            }
            "preview-bookmark-files"
            | "bookmark-files"
            | "preview-favorite-collection"
            | "edit-favorite-collection" => {
                let mods = if root.is_empty() {
                    Vec::new()
                } else {
                    array(&self.scan(settings, &root, false, ctx)?["mods"])
                };
                let plan = favorites::call(
                    if command.contains("bookmark") {
                        "favorite-bookmark-plan"
                    } else {
                        "favorite-collection-plan"
                    },
                    &json!({"settings":settings,"mods":mods,"edit":p,"gameRoot":root}),
                    ctx,
                )?;
                if command.starts_with("preview") {
                    return Ok(
                        json!({"duplicates":plan["duplicates"],"expected":plan["expected"]}),
                    );
                }
                if !array(&plan["duplicates"]).is_empty() {
                    approved(confirmation)?;
                    if p["expected"].is_null() {
                        return Err(Error::new("favorite_duplicate", "请先确认替换同名收藏。"));
                    }
                }
                if !p["expected"].is_null() && p["expected"] != plan["expected"] {
                    return Err(Error::new("favorite_changed", "收藏或来源文件已变化。"));
                }
                self.save(settings, plan["next"].clone(), ctx)?;
                if command == "bookmark-files" {
                    Ok(json!({"ids":plan["ids"],"count":plan["count"],"skipped":plan["skipped"]}))
                } else {
                    Ok(
                        json!({"id":plan["collectionId"],"favoriteCollections":self.settings()?["favoriteCollections"]}),
                    )
                }
            }
            "remove-favorites" | "trash-favorites" => {
                let ids = array(&p["ids"]);
                if ids.iter().any(|id| id.as_str().is_none_or(str::is_empty)) {
                    return Err(Error::new("invalid_argument", "请选择收藏。"));
                }
                let mut next = settings.clone();
                let mut refs = object(&next["favoriteRefs"]);
                let mut meta = object(&next["modMeta"]);
                for id in &ids {
                    let id = id.as_str().unwrap();
                    refs.remove(id);
                    if let Some(v) = meta.get_mut(id) {
                        v.as_object_mut().map(|o| o.remove("favorite"));
                    }
                }
                for g in next["favoriteCollections"]
                    .as_array_mut()
                    .into_iter()
                    .flatten()
                {
                    g["modIds"] = json!(array(&g["modIds"])
                        .into_iter()
                        .filter(|id| !ids.contains(id))
                        .collect::<Vec<_>>());
                }
                next["favoriteRefs"] = json!(refs);
                next["modMeta"] = json!(meta);
                let next = self.save(settings, next, ctx)?;
                let before = array(&settings["favoriteTrash"])
                    .into_iter()
                    .map(|r| r["trashId"].clone())
                    .collect::<Vec<_>>();
                let trashed = self
                    .trash(&next, "", ctx)?
                    .into_iter()
                    .filter(|r| !before.contains(&r["trashId"]))
                    .collect::<Vec<_>>();
                Ok(if command == "trash-favorites" {
                    json!({"count":trashed.len(),"trashed":trashed})
                } else {
                    json!({"count":ids.len()})
                })
            }
            "favorite-to-profiles" => {
                approved(confirmation)?;
                self.require_root(settings, p)?;
                let mods = self.scan(settings, &root, false, ctx)?;
                let plan = favorites::call(
                    "favorite-profile-plan",
                    &json!({"settings":settings,"mods":mods["mods"],"views":profiles::views(settings,&array(&mods["mods"])),"gameRoot":root,"edit":p}),
                    ctx,
                )?;
                if plan["changeCount"] != 0 {
                    self.save(settings, plan["next"].clone(), ctx)?;
                }
                Ok(json!({"added":plan["added"],"lines":plan["lines"]}))
            }
            "import-favorite" => {
                approved(confirmation)?;
                self.require_root(settings, p)?;
                let ref_entry = &settings["favoriteRefs"][text(p, "id")];
                let mut file = self.favorite_path(ref_entry)?;
                let stage = if ref_entry["referenceKind"] == "folder" {
                    let mut input =
                        vpk_tasks::call("mod-folder-source", &json!({"file":file}), ctx)?;
                    input["exportDir"] = json!(self.data_dir);
                    input["taskId"] = json!(uuid::Uuid::new_v4().to_string());
                    let stage = vpk_tasks::call("mod-pack-stage", &input, ctx)?;
                    file = PathBuf::from(text(&stage, "file"));
                    Some(stage)
                } else {
                    None
                };
                let imported = (|| -> Result<Value> {
                    let inventory = self.scan(settings, &root, false, ctx)?;
                    let name = file
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase();
                    let candidates = array(&inventory["mods"])
                        .into_iter()
                        .filter(|m| m["id"] == ref_entry["library"]["modId"] || m["id"] == name)
                        .collect::<Vec<_>>();
                    let mut chosen = None;
                    for m in &candidates {
                        if m["error"].is_null()
                            && favorites::call(
                                "favorite-same-package",
                                &json!({"source":file,"target":m["absolutePath"]}),
                                ctx,
                            )?["equal"]
                                == true
                        {
                            chosen = Some(m.clone());
                            break;
                        }
                    }
                    let result = if let Some(m) = chosen {
                        json!({"id":m["id"]})
                    } else {
                        self.core.call_native("mod-import",json!({"gameRoot":root,"file":file,"favoritePrefix":if candidates.iter().any(|m|m["id"]==name){format!("matcha-fav-{}-",uuid::Uuid::new_v4())}else{String::new()}}),confirmation.clone(),ctx)?
                    };
                    let mods = self.scan(settings, &root, false, ctx)?;
                    let m = array(&mods["mods"])
                        .into_iter()
                        .find(|m| m["id"] == result["id"])
                        .ok_or_else(|| {
                            Error::new("favorite_unavailable", "已导入文件，请重新扫描。")
                        })?;
                    let mut next = settings.clone();
                    next["favoriteRefs"][text(p, "id")]["library"] =
                        json!({"gameRoot":root,"modId":m["id"],"version":m["packageVersion"]});
                    self.save(settings, next, ctx)?;
                    Ok(json!({"id":m["id"]}))
                })();
                if let Some(stage) = stage {
                    vpk_tasks::call("mod-task-clean", &stage, &Context::default())?;
                }
                imported
            }
            "preview-delete-mods" | "delete-mods" => {
                self.require_root(settings, p)?;
                let reply=self.core.call_native(if command=="preview-delete-mods"{"mod-trash-preview"}else{"mod-trash-delete"},json!({"gameRoot":root,"ids":p["ids"],"settings":settings,"dataDir":self.data_dir,"settingsFile":self.data_dir.join("settings.json")}),confirmation.clone(),ctx)?;
                if let Some(next) = reply.get("settings") {
                    *self
                        .settings
                        .lock()
                        .map_err(|_| Error::new("service_poisoned", "设置需要重启。"))? =
                        next.clone();
                }
                Ok(if command == "preview-delete-mods" {
                    reply
                } else {
                    reply["result"].clone()
                })
            }
            "restore-mods" | "purge-trash" => {
                self.change_trash(command, p, confirmation, settings, ctx)
            }
            "trash-thumbnail" => {
                let id = text(p, "trashId");
                if id.starts_with("favorite-trash:") {
                    let r = array(&settings["favoriteTrash"])
                        .into_iter()
                        .find(|r| r["trashId"] == id)
                        .ok_or_else(|| Error::new("trash_missing", "回收条目不存在。"))?;
                    let mut result = if r["state"] == "trashed" && !array(&r["files"]).is_empty() {
                        self.core.call_native(
                            "mod-thumbnail-local",
                            json!({"file":self.favorite_path(&r["ref"])?}),
                            Value::Null,
                            ctx,
                        )?
                    } else {
                        json!({"dataUrl":null})
                    };
                    result["dirs"] = r["ref"]["dirs"].clone();
                    Ok(result)
                } else {
                    self.core.call_native(
                        "mod-trash-thumbnail",
                        json!({"gameRoot":self.require_root(settings,p)?,"trashId":id}),
                        Value::Null,
                        ctx,
                    )
                }
            }
            "workshop-browse" | "workshop-detail" | "workshop-resolve" | "workshop-preview" => {
                let known = if root.is_empty() || command == "workshop-preview" {
                    Vec::new()
                } else {
                    array(&self.core.call_native(
                        "mod-workshop-ids",
                        json!({"gameRoot":root,"sources":settings["modSources"][super::mod_rename::root_key(&root)]}),
                        Value::Null,
                        ctx,
                    )?)
                };
                let mut input = p.clone();
                input["params"] = p.clone();
                input["known"] = json!(known);
                input["gameRoot"] = json!(root);
                input["network"] = settings["workshopNetwork"].clone();
                self.core.call_native(command, input, Value::Null, ctx)
            }
            "workshop-preview-cancel" => Ok(json!({})),
            "workshop-download" => {
                approved(confirmation)?;
                let _guard = self
                    .mutation
                    .lock()
                    .map_err(|_| Error::new("service_poisoned", "服务需要重启。"))?;
                let current = self.settings()?;
                let root = self.require_root(&current, p)?;
                let ids = p["ids"]
                    .as_array()
                    .filter(|v| !v.is_empty() && v.len() <= 100)
                    .ok_or_else(|| Error::new("invalid_argument", "请选择工坊条目。"))?;
                let mut tasks = Vec::new();
                if ids.iter().any(|id| {
                    !id.as_str()
                        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
                }) {
                    return Err(Error::new("invalid_argument", "工坊 ID 无效。"));
                }
                self.remember_map_downloads(p, &root, &current, ctx)?;
                for id in ids {
                    let id = id.as_str().unwrap();
                    tasks.push(
                        self.tasks
                            .create("download", json!({"id":id,"gameRoot":root}), id)?["taskId"]
                            .clone(),
                    );
                }
                Ok(json!({"taskIds":tasks}))
            }
            "extract-mod" | "pack-mod-folder" | "pack-favorite-folder" => {
                approved(confirmation)?;
                let mut request = p.clone();
                if command == "pack-favorite-folder" {
                    request["favoriteExport"] = settings["favoriteRefs"][text(p, "id")].clone();
                    request["exportDir"] = json!(self.desktop(ctx)?);
                } else {
                    request["gameRoot"] = json!(self.require_root(settings, p)?);
                    if command == "extract-mod" {
                        let file = self.resolve(settings, &root, text(p, "id"), ctx)?;
                        request["source"] = json!(file);
                        request["sourceVersion"] = json!(Vpk::open(&file)?.versions());
                        if text(p, "target").is_empty() {
                            request["target"] = json!(self.desktop(ctx)?);
                        }
                    } else {
                        let input = vpk_tasks::call("mod-folder-source", &request, ctx)?;
                        if request["sourceStamp"] != input["sourceStamp"] {
                            return Err(Error::new("file_changed", "素材文件夹已变化。"));
                        }
                    }
                }
                self.tasks.create(
                    if command == "extract-mod" {
                        "extract"
                    } else {
                        "pack"
                    },
                    request,
                    text(p, "id"),
                )
            }
            "vpk-drop" => {
                approved(confirmation)?;
                let target = self.desktop(ctx)?;
                let mut seen = HashSet::new();
                let mut queued = 0;
                let mut errors = Vec::new();
                for path in array(&p["paths"]) {
                    let result = (|| {
                        let file = Path::new(path.as_str().unwrap_or_default());
                        let s = fs::symlink_metadata(file)?;
                        if s.file_type().is_symlink() {
                            return Err(Error::new("unsafe_path", "请使用实际路径。"));
                        }
                        if !seen.insert(dunce::canonicalize(file)?) {
                            return Ok(());
                        }
                        if s.is_dir() {
                            let input =
                                vpk_tasks::call("mod-folder-source", &json!({"file":file}), ctx)?;
                            self.tasks.create("pack",json!({"file":input["file"],"sourceStamp":input["sourceStamp"],"exportDir":target,"gameRoot":""}),text(&input,"name"))?;
                        } else {
                            let vpk = Vpk::open(file)?;
                            self.tasks.create("extract",json!({"source":file,"sourceVersion":vpk.versions(),"target":target,"gameRoot":"","title":file.file_stem().unwrap_or_default().to_string_lossy()}),&file.file_stem().unwrap_or_default().to_string_lossy())?;
                        }
                        queued += 1;
                        Ok(())
                    })();
                    if let Err(e) = result {
                        errors.push(format!("{}：{e}", path.as_str().unwrap_or_default()));
                    }
                }
                Ok(json!({"queued":queued,"errors":errors}))
            }
            "browser-archive" | "browser-import" => {
                if command == "browser-import" {
                    approved(confirmation)?;
                    self.require_root(settings, p)?;
                }
                let row = archives::call(
                    "browser-download-record",
                    &json!({"dataDir":self.data_dir,"id":p["id"],"roots":[self.downloads("browser")?]}),
                    ctx,
                )?;
                if command == "browser-archive" {
                    return archives::call("archive-list", &json!({"file":row["path"]}), ctx);
                }
                let extracted = archives::call(
                    "archive-extract",
                    &json!({"file":row["path"],"selected":p["selected"]}),
                    ctx,
                )?;
                let is_zip = text(&row, "path").to_lowercase().ends_with(".zip");
                let selected = if is_zip {
                    array(&p["selected"])
                } else {
                    vec![json!(Path::new(text(&row, "path"))
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy())]
                };
                let mut names = if row["selectionStamp"] == row["importStamp"] {
                    array(&row["importedNames"])
                } else {
                    Vec::new()
                };
                let creators = crate::mod_creators(p.get("creators").unwrap_or(&row["creators"]));
                let mut imported = Vec::new();
                let mut errors = Vec::new();
                for (name, file) in selected.iter().zip(array(&extracted["files"])) {
                    if names.contains(name) {
                        continue;
                    }
                    match self.import_file(
                        &self.settings()?,
                        &root,
                        &json!({"file":file}),
                        confirmation,
                        ctx,
                    ) {
                        Ok(result) => {
                            let id = text(&result, "id").to_owned();
                            let current = self.settings()?;
                            let mut next = current.clone();
                            next["modMeta"][&id]["inbox"] = json!(true);
                            next["modOrigins"][&id] = json!({"pageUrl":row["pageUrl"],"title":row["pageTitle"],"downloadId":row["id"],"creators":creators});
                            self.save(&current, next, ctx)?;
                            names.push(name.clone());
                            self.native("storage",json!({"action":"patch","rowId":row["id"],"oldPath":row["path"],"patch":{"selectionStamp":row["importStamp"],"importedNames":names}}),ctx)?;
                            imported.push(id);
                        }
                        Err(e) => errors.push(e.message),
                    }
                }
                if is_zip {
                    if let Err(e) = archives::call(
                        "archive-release",
                        &json!({"archive":row["path"],"files":extracted["files"]}),
                        &Context::default(),
                    ) {
                        errors.push(e.message);
                    }
                    if errors.is_empty()
                        && storage::read_json(
                            &self.data_dir.join("storage.json"),
                            json!({"deleteArchivesAfterImport":true}),
                        )?["deleteArchivesAfterImport"]
                            == true
                    {
                        let all =
                            archives::call("archive-list", &json!({"file":row["path"]}), ctx)?;
                        if array(&all["items"])
                            .iter()
                            .all(|r| names.contains(&r["name"]))
                        {
                            let archive = Path::new(text(&row, "path"));
                            if crate::mod_files::Identity::read(archive)?.stamp()
                                != text(&row, "importStamp")
                            {
                                return Err(Error::new(
                                    "file_changed",
                                    "导入后归档有外部修改，原件保留。",
                                ));
                            }
                            self.native("storage",json!({"action":"patch","rowId":row["id"],"oldPath":row["path"],"patch":{"cleanupPending":true}}),ctx)?;
                            fs::remove_file(archive)?;
                            self.native("storage",json!({"action":"patch","rowId":row["id"],"oldPath":row["path"],"patch":{"cleaned":true,"cleanupPending":false}}),&Context::default())?;
                        }
                    }
                }
                if imported.is_empty() && !errors.is_empty() {
                    return Err(Error::new("browser_import_failed", errors.join("\n")));
                }
                Ok(json!({"imported":imported,"errors":errors}))
            }
            _ => Err(Error::new(
                "unsupported_capability",
                format!("命令未接入：{command}"),
            )),
        }
    }
    fn change_trash(
        &self,
        command: &str,
        p: &Value,
        confirmation: &Value,
        settings: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        approved(confirmation)?;
        let root = self.root(settings)?;
        let ids = if p["trashIds"] == "all" {
            self.trash(settings, &root, ctx)?
                .into_iter()
                .map(|r| r["trashId"].clone())
                .collect::<Vec<_>>()
        } else {
            array(&p["trashIds"])
        };
        let shelf = ids
            .iter()
            .filter(|id| {
                id.as_str()
                    .is_some_and(|s| s.starts_with("favorite-trash:"))
            })
            .cloned()
            .collect::<Vec<_>>();
        let game_ids = ids
            .iter()
            .filter(|id| !shelf.contains(id))
            .cloned()
            .collect::<Vec<_>>();
        let restore = command == "restore-mods";
        let mut result = if restore {
            json!({"restored":[],"conflicts":[]})
        } else {
            json!({"purged":[]})
        };
        if !game_ids.is_empty() {
            let reply=self.core.call_native(if restore{"mod-trash-restore"}else{"mod-trash-purge"},json!({"gameRoot":root,"ids":game_ids,"settings":settings,"dataDir":self.data_dir,"settingsFile":self.data_dir.join("settings.json")}),confirmation.clone(),ctx)?;
            *self
                .settings
                .lock()
                .map_err(|_| Error::new("service_poisoned", "设置需要重启。"))? =
                reply["settings"].clone();
            result = reply["result"].clone();
        }
        if !shelf.is_empty() {
            let current = self.settings()?;
            let plan = favorites::call(
                "favorite-trash-plan",
                &json!({"settings":current,"ids":shelf,"op":if restore{"restore"}else{"purge-stage"}}),
                ctx,
            )?;
            self.save(&current, plan["next"].clone(), ctx)?;
            if restore {
                for key in ["restored", "conflicts"] {
                    let mut rows = array(&result[key]);
                    rows.extend(array(&plan[key]));
                    result[key] = json!(rows);
                }
            } else {
                let current = self.settings()?;
                let done = favorites::call(
                    "favorite-trash-plan",
                    &json!({"settings":current,"ids":shelf,"op":"purge-complete"}),
                    ctx,
                )?;
                self.save(&current, done["next"].clone(), ctx)?;
                let mut purged = array(&result["purged"]);
                purged.extend(shelf);
                result["purged"] = json!(purged);
            }
        }
        Ok(result)
    }
    pub(super) fn mod_task(&self, task: &Value, ctx: &Context) -> Result<Value> {
        let mut request = task["request"].clone();
        request["taskId"] = task["taskId"].clone();
        let kind = text(task, "kind");
        if kind == "download" && request["source"] != "gamemaps" {
            request["network"] = self.settings()?["workshopNetwork"].clone();
            let mut staged = self.core.call_native(
                "workshop-download-stage",
                request.clone(),
                Value::Null,
                ctx,
            )?;
            staged["gameRoot"] = request["gameRoot"].clone();
            staged["taskId"] = task["taskId"].clone();
            let result = (|| {
                let _guard = self
                    .mutation
                    .lock()
                    .map_err(|_| Error::new("service_poisoned", "服务需要重启。"))?;
                ctx.check()?;
                let settings = self.settings()?;
                let root = text(&request, "gameRoot");
                let inventory = self.scan(&settings, root, false, ctx)?;
                if array(&inventory["mods"])
                    .iter()
                    .any(|m| m["workshopId"] == request["id"])
                {
                    return Err(Error::new(
                        "already_in_library",
                        "此工坊条目已下载，请刷新 Mod 列表。",
                    ));
                }
                let mut result = self.core.call_native(
                    "mod-download-publish",
                    staged.clone(),
                    json!({"approved":true,"source":"user"}),
                    ctx,
                )?;
                let mut next = settings.clone();
                let id = format!("{}.vpk", text(&request, "id"));
                next["modMeta"][&id]["inbox"] = json!(true);
                next["modSources"][super::mod_rename::root_key(root)][&id] = json!({"source":"workshop","workshopId":request["id"],"title":staged["item"]["title"],"author":staged["item"]["author"]});
                let mods = array(&self.scan(&next, root, false, ctx)?["mods"]);
                super::mod_collections::auto_group(&mut next, root, &mods);
                self.save(&settings, next, ctx)?;
                self.enable_new(&self.settings()?, root, json!([id]), ctx)?;
                result["modId"] = json!(id);
                Ok(result)
            })();
            self.core
                .call_native("mod-task-clean", staged, Value::Null, &Context::default())?;
            return result;
        }
        if kind == "pack" && !request["favoriteExport"].is_null() {
            return favorites::call(
                "favorite-export",
                &json!({"dataDir":self.data_dir,"ref":request["favoriteExport"],"exportDir":request["exportDir"]}),
                ctx,
            );
        }
        if !["extract", "pack"].contains(&kind) {
            return Err(Error::new("unsupported_capability", "任务类型无效。"));
        }
        let staged = vpk_tasks::call(
            if kind == "extract" {
                "mod-extract-stage"
            } else {
                "mod-pack-stage"
            },
            &request,
            ctx,
        )?;
        let result = (|| {
            ctx.check()?;
            let _guard = self
                .mutation
                .lock()
                .map_err(|_| Error::new("service_poisoned", "服务需要重启。"))?;
            if kind == "extract" {
                return vpk_tasks::call("mod-extract-publish", &staged, ctx);
            }
            if request["exportDir"].is_string() {
                return vpk_tasks::call("mod-pack-publish", &staged, ctx);
            }
            let settings = self.settings()?;
            let mut p = request.clone();
            p["file"] = staged["file"].clone();
            let mut result = self.import_file(
                &settings,
                text(&request, "gameRoot"),
                &p,
                &json!({"approved":true,"source":"user"}),
                ctx,
            )?;
            result["modId"] = result["id"].clone();
            let current = self.settings()?;
            let mut next = current.clone();
            next["assignments"][text(&result, "id")] = request["categoryId"]
                .as_str()
                .map(|s| json!(s))
                .unwrap_or(json!("cat-none"));
            self.save(&current, next, ctx)?;
            Ok(result)
        })();
        vpk_tasks::call("mod-task-clean", &staged, &Context::default())?;
        result
    }
}
