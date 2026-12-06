use crate::{
    addonlist,
    mod_files::{self, GameGuard, Identity},
    storage, Context, Error, Result, Vpk,
};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone)]
struct Owner {
    id: Arc<str>,
    size: u64,
    crc: u32,
}

#[derive(Default)]
pub struct Mods {
    cache: HashMap<PathBuf, Arc<Vpk>>,
}
impl Mods {
    pub fn trash_call(
        &mut self,
        command: &str,
        params: &Value,
        confirmation: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        crate::trash::call(self, command, params, confirmation, ctx)
    }
    pub fn call(
        &mut self,
        command: &str,
        p: &Value,
        confirmation: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        let root = Path::new(p["gameRoot"].as_str().unwrap_or_default());
        match command {
            "mod-workshop-ids" => {
                let content = mod_files::directory(&root.join("left4dead2"), false, false)?;
                let mut ids = HashSet::new();
                let folder = content.join("addons/workshop");
                if mod_files::present(&folder)? {
                    mod_files::directory(&folder, false, false)?;
                    for entry in fs::read_dir(folder)? {
                        ctx.check()?;
                        let entry = entry?;
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if entry.file_type()?.is_file()
                            && name.to_ascii_lowercase().ends_with(".vpk")
                        {
                            let id = &name[..name.len() - 4];
                            if valid_workshop(id).is_ok() {
                                ids.insert(id.to_owned());
                            }
                        }
                    }
                }
                for row in library_rows(&content)? {
                    ctx.check()?;
                    ids.insert(row["workshopId"].as_str().expect("library ID").to_owned());
                }
                let mut ids: Vec<_> = ids.into_iter().collect();
                ids.sort();
                Ok(json!(ids))
            }
            "mod-library-entries" | "mod-library-deployments" => {
                let content = mod_files::directory(&root.join("left4dead2"), false, false)?;
                let mut rows = library_rows(&content)?;
                if command == "mod-library-entries" {
                    for row in &mut rows {
                        row["absolutePath"] = json!(mod_files::game_folder(&content, "library")
                            .join("workshop")
                            .join(row["workshopId"].as_str().unwrap_or_default())
                            .join("mod.vpk"));
                    }
                    return Ok(json!(rows));
                }
                let mut result = Vec::new();
                for row in rows.iter().filter(|row| row["deployed"] == true) {
                    let source = mod_files::game_folder(&content, "library")
                        .join("workshop")
                        .join(row["workshopId"].as_str().unwrap_or_default())
                        .join("mod.vpk");
                    let target = content
                        .join("addons")
                        .join(row["deployment"]["file"].as_str().unwrap_or_default());
                    let a = Identity::read(&source)?;
                    let b = Identity::read(&target)?;
                    let linked = a.dev == b.dev && a.ino == b.ino;
                    let reclaimable = !linked
                        && mod_files::link_count(&target)? == 1
                        && a.size == b.size
                        && (p["verify"] != true || equal_files(&source, &target)?);
                    result.push(json!({"id":row["id"],"linked":linked,"bytes":if linked {0} else {b.size},"reclaimable":reclaimable}));
                }
                Ok(json!(result))
            }
            "mod-library-read" => {
                let wid = p["id"].as_str().unwrap_or_default();
                valid_workshop(wid)?;
                let content = mod_files::directory(&root.join("left4dead2"), false, false)?;
                let folder = mod_files::directory(
                    &mod_files::game_folder(&content, "library")
                        .join("workshop")
                        .join(wid),
                    false,
                    false,
                )?;
                mod_files::regular(&folder.join("item.json"))?;
                let row = storage::read_json(&folder.join("item.json"), Value::Null)?;
                validate_library(&row, wid)?;
                Ok(row)
            }
            "mod-library-deploy" => {
                if confirmation["approved"] != true || confirmation["source"] != "user" {
                    return Err(Error::new("confirmation_required", "请确认此次 Mod 修改。"));
                }
                let guard = GameGuard::acquire(root, &p["lease"], ctx)?;
                let wid = p["id"]
                    .as_str()
                    .unwrap_or_default()
                    .strip_prefix("library:workshop:")
                    .ok_or_else(|| Error::new("invalid_argument", "独立库 ID 无效。"))?;
                valid_workshop(wid)?;
                let m = json!({"workshopId":wid});
                check_deployment(&guard.content, &m)?;
                let enabled = p["enabled"]
                    .as_bool()
                    .ok_or_else(|| Error::new("invalid_argument", "启停需要布尔值。"))?;
                deploy(&guard.content, &m, enabled, ctx)?;
                Ok(json!({"file":deployment_name(&m)}))
            }
            "vpk-inspect" => Ok(self
                .cached(Path::new(p["file"].as_str().unwrap_or_default()))?
                .info()),
            "vpk-validate" | "vpk-verify" => {
                let vpk = self.cached(Path::new(p["file"].as_str().unwrap_or_default()))?;
                let expected = p["versions"]
                    .as_array()
                    .ok_or_else(|| Error::new("invalid_argument", "缺少 VPK 文件版本。"))?;
                if expected.len() != vpk.versions().len()
                    || expected.iter().zip(vpk.versions()).any(|(a, b)| a != b)
                {
                    return Err(Error::new("file_changed", "VPK 文件已变化，请重新读取。"));
                }
                if command == "vpk-verify" {
                    let total = vpk.entries().map(|(_, e)| e.size).sum::<u64>();
                    let mut done = 0;
                    for (_, entry) in vpk.entries() {
                        let start = done;
                        done += entry.copy_to(&mut std::io::sink(), ctx, true, |n| ctx.report(json!({"state":"verifying","done":start+n,"total":total,"unit":"bytes"})))?;
                    }
                }
                vpk.validate_unchanged()?;
                Ok(json!({"valid":true}))
            }
            "mod-scan" => self.scan(
                root,
                &p["names"],
                p["conflicts"] != false,
                p["includeSharedFiles"] == true,
                ctx,
            ),
            "mod-resolve" => {
                Ok(json!({"file":self.resolve(root,p["id"].as_str().unwrap_or_default())?}))
            }
            "mod-library-publish" => {
                if confirmation["approved"] != true || confirmation["source"] != "user" {
                    return Err(Error::new("confirmation_required", "请确认此次 Mod 下载。"));
                }
                let guard = GameGuard::acquire_library(root, &p["lease"], ctx)?;
                self.publish_library(&guard, p, ctx)
            }
            "mod-thumbnail-local" => {
                self.thumbnail(Path::new(p["file"].as_str().unwrap_or_default()))
            }
            "mod-apply" | "mod-set-enabled" | "mod-import" | "mod-import-packed"
            | "mod-write-list" => {
                if confirmation["approved"] != true || confirmation["source"] != "user" {
                    return Err(Error::new("confirmation_required", "请确认此次 Mod 修改。"));
                }
                let guard = GameGuard::acquire(root, &p["lease"], ctx)?;
                match command {
                    "mod-write-list" => {
                        let changes = p["changes"]
                            .as_array()
                            .ok_or_else(|| Error::new("invalid_argument", "需要文件启停列表。"))?
                            .iter()
                            .map(|v| {
                                Ok((
                                    v[0].as_str()
                                        .ok_or_else(|| {
                                            Error::new("invalid_argument", "需要文件名称。")
                                        })?
                                        .to_owned(),
                                    v[1].as_bool().ok_or_else(|| {
                                        Error::new("invalid_argument", "启停需要布尔值。")
                                    })?,
                                ))
                            })
                            .collect::<Result<Vec<_>>>()?;
                        let remove = strings(&p["removeKeys"])?;
                        let (changed, backup) =
                            addonlist::write(&guard.content, &changes, &remove, ctx)?;
                        Ok(json!({"changed":changed,"backup":backup}))
                    }
                    "mod-apply" => self.apply(&guard, &strings(&p["enabledIds"])?, None, ctx),
                    "mod-set-enabled" => {
                        let enabled = p["enabled"]
                            .as_bool()
                            .ok_or_else(|| Error::new("invalid_argument", "启停需要布尔值。"))?;
                        let ids = strings(&p["modIds"])?;
                        self.apply(&guard, &ids, Some(enabled), ctx)
                    }
                    _ => self.import(
                        &guard,
                        Path::new(p["file"].as_str().unwrap_or_default()),
                        p["replaceExisting"] == true,
                        p["favoritePrefix"].as_str().unwrap_or_default(),
                        ctx,
                    ),
                }
            }
            _ => Err(Error::new("unknown_command", command)),
        }
    }
    fn publish_library(&mut self, guard: &GameGuard, p: &Value, ctx: &Context) -> Result<Value> {
        let id = p["item"]["id"]
            .as_str()
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 20
                    && !id.starts_with('0')
                    && id.bytes().all(|c| c.is_ascii_digit())
            })
            .ok_or_else(|| Error::new("invalid_argument", "工坊 ID 无效。"))?;
        let inventory = self.scan(&guard.root, &json!({}), false, false, ctx)?;
        if inventory["mods"]
            .as_array()
            .is_some_and(|mods| mods.iter().any(|m| m["workshopId"] == id))
        {
            return Err(Error::new(
                "already_in_library",
                "此条目已由另一项操作加入库中。",
            ));
        }
        let base = mod_files::directory(
            &mod_files::game_folder(&guard.content, "library"),
            true,
            false,
        )?;
        let stage = crate::vpk_tasks::Stage::open(
            Path::new(p["stage"].as_str().unwrap_or_default()),
            p["taskId"].as_str().unwrap_or_default(),
        )?;
        if stage.path.file_name().is_none_or(|name| {
            name != format!(
                ".matcha-download-{}",
                p["taskId"].as_str().unwrap_or_default()
            )
            .as_str()
        }) || stage
            .path
            .parent()
            .map(dunce::canonicalize)
            .transpose()?
            .as_deref()
            != Some(dunce::canonicalize(&base)?.as_path())
        {
            return Err(Error::new("unsafe_path", "下载暂存目录归属需要检查。"));
        }
        if p["stamp"] != mod_files::full_stamp(&stage.path.join("mod.vpk"))? {
            return Err(Error::new("file_changed", "下载文件已变化，请重新下载。"));
        }
        let parent = mod_files::directory(&base.join("workshop"), true, false)?;
        let target = parent.join(id);
        if mod_files::present(&target)? {
            mod_files::directory(&target, false, false)?;
            if fs::read_dir(&target)?.next().is_some() {
                return Err(Error::new(
                    "already_in_library",
                    "此工坊条目已在独立库或正在恢复，请刷新。",
                ));
            }
            fs::remove_dir(&target)?;
        }
        storage::write_json(
            &stage.path.join("item.json"),
            &json!({"version":1,"id":format!("library:workshop:{id}"),"workshopId":id,
            "title":p["item"]["title"],"author":p["item"]["author"],"downloadedAt":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true),
            "workshopUrl":format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")}),
        )?;
        for attempt in 0..=3 {
            ctx.check()?;
            match fs::rename(&stage.path, &target) {
                Ok(()) => break,
                Err(e)
                    if cfg!(windows)
                        && [Some(5), Some(32), Some(33)].contains(&e.raw_os_error())
                        && attempt < 3 =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(100 * (attempt + 1)));
                    if mod_files::present(&target)? {
                        return Err(Error::new(
                            "already_in_library",
                            "目标工坊目录已出现，请刷新后检查。",
                        ));
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        fs::remove_file(target.join(".matcha-task.json"))?;
        Ok(
            json!({"modId":format!("library:workshop:{id}"),"done":p["done"],"total":p["done"],"unit":"bytes"}),
        )
    }
    fn cached(&mut self, file: &Path) -> Result<Arc<Vpk>> {
        if let Some(vpk) = self.cache.get(file) {
            if vpk.validate_unchanged().is_ok() {
                return Ok(vpk.clone());
            }
        }
        let vpk = Arc::new(Vpk::open(file)?);
        self.cache.insert(file.to_path_buf(), vpk.clone());
        Ok(vpk)
    }
    pub fn resolve(&self, root: &Path, id: &str) -> Result<PathBuf> {
        let content = mod_files::directory(&root.join("left4dead2"), false, false)?;
        if let Some(wid) = id.strip_prefix("library:workshop:") {
            valid_workshop(wid)?;
            let folder = mod_files::game_folder(&content, "library")
                .join("workshop")
                .join(wid);
            mod_files::directory(&folder, false, false)?;
            let record = storage::read_json(&folder.join("item.json"), Value::Null)?;
            validate_library(&record, wid)?;
            let file = folder.join("mod.vpk");
            mod_files::regular(&file)?;
            return Ok(file);
        }
        let path = mod_files::safe_relative(id)?;
        let parts: Vec<_> = path.components().collect();
        if parts.len() > 2
            || parts.len() == 2 && !id.starts_with("workshop/")
            || !id.to_lowercase().ends_with(".vpk")
        {
            return Err(Error::new("invalid_argument", "Mod ID 无效。"));
        }
        let folder = content
            .join("addons")
            .join(if parts.len() == 2 { "workshop" } else { "" });
        mod_files::directory(&folder, false, true)?;
        let wanted = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let file = case_file(&folder, wanted)?
            .ok_or_else(|| Error::new("mod_missing", "选中的 Mod 已移除，请重新扫描。"))?;
        mod_files::regular(&file)?;
        Ok(file)
    }
    fn scan(
        &mut self,
        root: &Path,
        names: &Value,
        conflicts: bool,
        shared: bool,
        ctx: &Context,
    ) -> Result<Value> {
        let content = mod_files::directory(&root.join("left4dead2"), false, false)?;
        let list = content.join("addonlist.txt");
        let mut issues = Vec::new();
        let doc = match addonlist::Document::read(&list) {
            Ok(doc) => Some(doc),
            Err(e) => {
                issues.push(json!(e));
                None
            }
        };
        let library = library_rows(&content)?;
        let owned: HashSet<String> = library
            .iter()
            .filter(|r| r["deployed"] == true)
            .filter_map(|r| r["deployment"]["file"].as_str())
            .map(str::to_lowercase)
            .collect();
        let mut items = Vec::new();
        let mut paths = BTreeMap::<String, Vec<Owner>>::new();
        for sub in ["", "workshop"] {
            let folder = content.join("addons").join(sub);
            if !mod_files::present(&folder)? {
                continue;
            }
            if let Err(e) = mod_files::directory(&folder, false, true) {
                issues.push(json!(e));
                continue;
            }
            let mut filenames: Vec<_> = fs::read_dir(&folder)?
                .map(|r| r.map(|e| e.file_name().to_string_lossy().into_owned()))
                .collect::<std::io::Result<_>>()?;
            filenames.sort();
            let lower: HashSet<_> = filenames.iter().map(|s| s.to_lowercase()).collect();
            for name in filenames {
                ctx.check()?;
                if !name.to_lowercase().ends_with(".vpk")
                    || sub.is_empty() && owned.contains(&name.to_lowercase())
                    || shard_index(&name).is_some_and(|index| lower.contains(&index.to_lowercase()))
                {
                    continue;
                }
                let id = if sub.is_empty() {
                    name.to_lowercase()
                } else {
                    format!("{sub}/{}", name.to_lowercase())
                };
                let file = folder.join(&name);
                let enabled = doc
                    .as_ref()
                    .and_then(|d| d.values.get(&id))
                    .map(|v| v.enabled);
                let mut item = json!({"id":id,"file":if sub.is_empty(){name.clone()}else{format!("{sub}/{name}")},"absolutePath":file,
                    "storage":"addons","source":if sub.is_empty(){"local"}else{"workshop"},"enabled":enabled,"categoryId":"cat-none"});
                if !sub.is_empty() && valid_workshop(name.trim_end_matches(".vpk")).is_ok() {
                    item["workshopId"] = json!(name.trim_end_matches(".vpk"));
                }
                self.fill_item(&file, &mut item, names, &mut paths, ctx);
                items.push(item);
            }
        }
        for row in library {
            ctx.check()?;
            let wid = row["workshopId"].as_str().unwrap_or_default();
            let folder = mod_files::game_folder(&content, "library")
                .join("workshop")
                .join(wid);
            let file = folder.join("mod.vpk");
            let deployment = row["deployment"]["file"].as_str();
            let enabled = row["deployed"] == true
                && deployment
                    .and_then(|f| doc.as_ref().and_then(|d| d.values.get(&f.to_lowercase())))
                    .is_some_and(|v| v.enabled);
            let mut item = json!({"id":row["id"],"file":format!("{}/workshop/{wid}/mod.vpk",folder.parent().and_then(Path::parent).and_then(Path::file_name).unwrap_or_default().to_string_lossy()),
                "absolutePath":file,"storage":"library","source":"workshop","workshopId":wid,"categoryId":"cat-none","enabled":enabled,
                "deployed":row["deployed"],"deploymentFile":row["deployment"]["file"],"title":row["title"],"author":row["author"]});
            if let Some(error) = row.get("deploymentError") {
                item["error"] = error.clone();
            }
            self.fill_item(&file, &mut item, names, &mut paths, ctx);
            items.push(item);
        }
        let used: HashSet<PathBuf> = items
            .iter()
            .filter_map(|m| m["absolutePath"].as_str())
            .map(PathBuf::from)
            .collect();
        self.cache.retain(|path, _| used.contains(path));
        ctx.check()?;
        let mut pairs = BTreeMap::<(String, String), Value>::new();
        if conflicts || shared {
            let mut chunk = Vec::new();
            for (path, owners) in paths.iter().filter(|(_, owners)| owners.len() > 1) {
                ctx.check()?;
                if shared {
                    chunk.push(json!({"path":path,"owners":owners.iter().map(|o|json!({"id":o.id.as_ref(),"signature":format!("{}:{}",o.size,o.crc)})).collect::<Vec<_>>()}));
                    if chunk.len() >= 256 {
                        ctx.report(json!({"sharedFiles":chunk}));
                        chunk.clear();
                    }
                }
                if conflicts {
                    for i in 0..owners.len() {
                        for j in i + 1..owners.len() {
                            let a = owners[i].id.to_string();
                            let b = owners[j].id.to_string();
                            let row=pairs.entry((a.clone(),b.clone())).or_insert_with(||json!({"id":serde_json::to_string(&[&a,&b]).unwrap_or_default(),"a":a,"b":b,"paths":[],"pathCount":0}));
                            row["pathCount"] = json!(row["pathCount"].as_u64().unwrap_or(0) + 1);
                            if row["paths"].as_array().is_some_and(|v| v.len() < 200) {
                                row["paths"]
                                    .as_array_mut()
                                    .expect("path array")
                                    .push(json!(path));
                            }
                        }
                    }
                }
            }
            if !chunk.is_empty() {
                ctx.report(json!({"sharedFiles":chunk}));
            }
        }
        Ok(
            json!({"mods":items,"conflicts":pairs.into_values().collect::<Vec<_>>(),"issues":issues,"writable":doc.is_some(),"addonListPath":list}),
        )
    }
    fn fill_item(
        &mut self,
        file: &Path,
        item: &mut Value,
        names: &Value,
        paths: &mut BTreeMap<String, Vec<Owner>>,
        ctx: &Context,
    ) {
        let result = (|| -> Result<()> {
            if item["workshopId"] == "3787239937"
                || file.file_name().is_some_and(|n| n == "3787239937.vpk")
            {
                let stat = mod_files::regular(file)?;
                item.as_object_mut().expect("item").extend(json!({"kind":"platform-package","platformId":"skeeto","title":"Skeeto 平台更新包","version":"","author":"regoists",
                    "description":"由 Skeeto 平台更新器读取。","enabled":null,"sizeMB":stat.len() as f64/1048576.0,"fileCount":0,"dirs":[],"soundCount":0,"hasThumbnail":false,
                    "warning":"已识别 Skeeto 工坊条目；更新包标记待检查。"}).as_object().expect("object").clone());
                return Ok(());
            }
            let vpk = self.cached(file)?;
            let meta = vpk.inventory();
            let old_title = item["title"].clone();
            let old_author = item["author"].clone();
            item.as_object_mut()
                .expect("item")
                .extend(meta.as_object().expect("inventory").clone());
            if item["storage"] == "library" && meta["hasTitle"] != true && old_title.is_string() {
                item["title"] = old_title;
            }
            if item["author"] == "" && old_author.is_string() {
                item["author"] = old_author;
            }
            item.as_object_mut().expect("item").remove("hasTitle");
            if let Some(sidecar) = sidecar(file)? {
                item["hasThumbnail"] = json!(true);
                let stamp = Identity::read(&sidecar)?;
                let prior = item["updatedAt"]
                    .as_str()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .map(|t| t.timestamp_millis())
                    .unwrap_or(0);
                if stamp.modified_ms as i64 > prior {
                    item["updatedAt"] = json!(chrono::DateTime::from_timestamp_millis(
                        stamp.modified_ms as i64
                    )
                    .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
                    .unwrap_or_default());
                }
            }
            let owner: Arc<str> = Arc::from(item["id"].as_str().unwrap_or_default());
            for (path, entry) in vpk.entries() {
                ctx.check()?;
                if path == "addoninfo.txt"
                    || [
                        "addonimage.jpg",
                        "addonimage.jpeg",
                        "addonimage.png",
                        "addonimage.vtf",
                        "addonimage.vmt",
                    ]
                    .contains(&path)
                {
                    continue;
                }
                paths.entry(path.into()).or_default().push(Owner {
                    id: owner.clone(),
                    size: entry.size,
                    crc: entry.crc,
                });
            }
            Ok(())
        })();
        if let Err(error) = result {
            let name = file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if !item["title"].is_string() {
                item["title"] = json!(name);
            }
            item.as_object_mut().expect("item").extend(json!({"version":"","description":"","sizeMB":0,"fileCount":0,"dirs":[],"updatedAt":"","error":error.message}).as_object().expect("object").clone());
            if !item["author"].is_string() {
                item["author"] = json!("");
            }
            item["hasThumbnail"] = json!(sidecar(file).ok().flatten().is_some());
            item["soundCount"] = json!(0);
        }
        if item["kind"] != "platform-package" {
            item["sourceTitle"] = item["title"].clone();
            if let Some(name) = item["id"]
                .as_str()
                .and_then(|id| names.get(id))
                .filter(|v| v.is_string())
            {
                item["title"] = name.clone();
            }
        }
    }
    fn thumbnail(&mut self, file: &Path) -> Result<Value> {
        let mut bytes = None;
        if let Some(sidecar) = sidecar(file)? {
            if mod_files::regular(&sidecar)?.len() <= 8 * 1024 * 1024 {
                bytes = Some(fs::read(sidecar)?);
            }
        }
        if bytes
            .as_ref()
            .is_none_or(|b| !b.starts_with(&[255, 216, 255]))
        {
            match self.cached(file) {
                Ok(vpk) => {
                    bytes = vpk
                        .entry("addonimage.jpg")
                        .filter(|e| e.size <= 8 * 1024 * 1024)
                        .map(|e| e.read(8 * 1024 * 1024))
                        .transpose()?
                }
                Err(e) if e.code == "invalid_vpk" => bytes = None,
                Err(e) => return Err(e),
            }
        }
        Ok(
            json!({"dataUrl":bytes.filter(|b|b.starts_with(&[255,216,255])).map(|b|format!("data:image/jpeg;base64,{}",base64::engine::general_purpose::STANDARD.encode(b)))}),
        )
    }
    fn apply(
        &mut self,
        g: &GameGuard,
        ids: &[String],
        single: Option<bool>,
        ctx: &Context,
    ) -> Result<Value> {
        let inventory = self.scan(&g.root, &Value::Null, false, false, ctx)?;
        let mods = inventory["mods"].as_array().expect("inventory");
        let known: HashSet<_> = mods.iter().filter_map(|m| m["id"].as_str()).collect();
        let missing: Vec<_> = ids
            .iter()
            .filter(|id| !known.contains(id.as_str()))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(
                Error::new("mod_missing", "方案存在缺失 Mod，请先处理缺失项。")
                    .with_details(json!({"modIds":missing})),
            );
        }
        let selected: HashSet<_> = ids.iter().map(String::as_str).collect();
        let applicable: Vec<_> = mods
            .iter()
            .filter(|m| single.is_none() || selected.contains(m["id"].as_str().unwrap_or_default()))
            .collect();
        if single.is_some() && applicable.iter().any(|m| m["kind"] == "platform-package") {
            return Err(Error::new(
                "platform_package_readonly",
                "平台更新包不能按 VPK 启停。",
            ));
        }
        let applicable: Vec<_> = applicable
            .into_iter()
            .filter(|m| m["kind"] != "platform-package")
            .collect();
        for m in &applicable {
            let enabled =
                single.unwrap_or_else(|| selected.contains(m["id"].as_str().unwrap_or_default()));
            if enabled && m["error"].is_string() {
                return Err(Error::new("invalid_vpk", "请修复或停用解析失败的 VPK。"));
            }
            if m["storage"] == "library" {
                check_deployment(&g.content, m)?;
            }
        }
        let managed: Vec<_> = applicable
            .iter()
            .filter(|m| m["storage"] == "library")
            .map(|m| (deployment_name(m), false))
            .collect();
        let (prepared, backup) = if managed.is_empty() {
            (false, None)
        } else {
            addonlist::write(&g.content, &managed, &[], ctx)?
        };
        for m in &applicable {
            if m["storage"] == "library" {
                deploy(
                    &g.content,
                    m,
                    single
                        .unwrap_or_else(|| selected.contains(m["id"].as_str().unwrap_or_default())),
                    ctx,
                )?;
            }
        }
        let changes: Vec<_> = applicable
            .iter()
            .map(|m| {
                (
                    if m["storage"] == "library" {
                        deployment_name(m)
                    } else {
                        m["file"].as_str().unwrap_or_default().to_owned()
                    },
                    single
                        .unwrap_or_else(|| selected.contains(m["id"].as_str().unwrap_or_default())),
                )
            })
            .collect();
        let (changed, last) = addonlist::write(&g.content, &changes, &[], ctx)?;
        Ok(
            json!({"status":"applied","enabledCount":changes.iter().filter(|(_,on)|*on).count(),"count":changes.len(),"changed":prepared||changed,"backup":backup.or(last)}),
        )
    }
    fn import(
        &mut self,
        g: &GameGuard,
        source: &Path,
        replace: bool,
        prefix: &str,
        ctx: &Context,
    ) -> Result<Value> {
        if !prefix.is_empty() {
            mod_files::safe_relative(&format!("{prefix}file.vpk"))?;
        }
        let vpk = self.cached(source)?;
        let addons = mod_files::directory(&g.content.join("addons"), true, true)?;
        let stage = tempfile::Builder::new()
            .prefix(".matcha-import-")
            .tempdir_in(&addons)?;
        let mut files = Vec::new();
        for (source, _) in vpk.files() {
            let name = format!(
                "{prefix}{}",
                source.file_name().unwrap_or_default().to_string_lossy()
            );
            mod_files::safe_relative(&name)?;
            let target = stage.path().join(name);
            mod_files::copy_exclusive(source, &target, ctx)?;
            files.push(target);
        }
        vpk.validate_unchanged()?;
        Vpk::open(&files[0])?;
        let name = files[0]
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let existing = case_file(&addons, &name)?;
        let target = existing.clone().unwrap_or_else(|| addons.join(&name));
        let mut old = Vec::new();
        if let Some(existing) = &existing {
            if !replace {
                return Err(Error::new("file_exists", format!("已有同名文件：{name}。")));
            }
            if library_rows(&g.content)?.iter().any(|r| {
                r["deployment"]["file"]
                    .as_str()
                    .is_some_and(|f| f.eq_ignore_ascii_case(&name))
            }) || name == "3787239937.vpk"
            {
                return Err(Error::new(
                    "managed_package",
                    "请在对应的工坊库或平台中更新此文件。",
                ));
            }
            if name.to_lowercase().ends_with("_dir.vpk") {
                old = self
                    .cached(existing)?
                    .files()
                    .iter()
                    .map(|(f, _)| f.clone())
                    .collect();
            } else {
                old.push(existing.clone());
            }
        }
        let owned: HashSet<_> = old
            .iter()
            .filter_map(|f| f.file_name().and_then(|s| s.to_str()))
            .map(str::to_lowercase)
            .collect();
        for file in &files {
            let filename = file.file_name().unwrap_or_default().to_string_lossy();
            if case_file(&addons, &filename)?.is_some() && !owned.contains(&filename.to_lowercase())
            {
                return Err(Error::new(
                    "file_exists",
                    format!("分卷与已有文件重名：{filename}"),
                ));
            }
        }
        let backup = if existing.is_some() {
            let parent =
                mod_files::directory(&mod_files::game_folder(&g.content, "backups"), true, false)?;
            Some(mod_files::directory(
                &parent.join(format!("vpk-{}", uuid::Uuid::new_v4())),
                true,
                false,
            )?)
        } else {
            addonlist::write(&g.content, &[(name.clone(), false)], &[], ctx)?.1
        };
        let mut saved: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut published: Vec<(PathBuf, Identity)> = Vec::new();
        let result = (|| -> Result<()> {
            mod_files::idle(ctx)?;
            for old in &old {
                mod_files::regular(old)?;
                let copy = backup
                    .as_ref()
                    .expect("replacement backup")
                    .join(old.file_name().unwrap_or_default());
                fs::rename(old, &copy).map_err(|e| {
                    Error::new(
                        if e.raw_os_error() == Some(17) {
                            "cross_volume"
                        } else {
                            "io_error"
                        },
                        format!("替换失败，原文件保留：{e}"),
                    )
                })?;
                saved.push((old.clone(), copy));
            }
            for file in files.iter().skip(1).chain(files.first()) {
                mod_files::idle(ctx)?;
                let destination = if file == &files[0] {
                    target.clone()
                } else {
                    addons.join(file.file_name().unwrap_or_default())
                };
                mod_files::link_or_copy(file, &destination, ctx)?;
                published.push((destination.clone(), Identity::read(&destination)?));
            }
            Ok(())
        })();
        if let Err(error) = result {
            let mut recovery = Vec::new();
            for (file, expected) in published.iter().rev() {
                if Identity::read(file).is_ok_and(|s| s == *expected) {
                    if let Err(e) = fs::remove_file(file) {
                        recovery.push(e.to_string());
                    }
                } else {
                    recovery.push(format!("目标已变化：{}", file.display()));
                }
            }
            for (file, copy) in saved.iter().rev() {
                if let Err(e) = fs::hard_link(copy, file).and_then(|_| fs::remove_file(copy)) {
                    recovery.push(e.to_string());
                }
            }
            return Err(if recovery.is_empty() {
                error
            } else {
                error.with_details(
                    json!({"recoveryRequired":true,"errors":recovery,"backup":backup}),
                )
            });
        }
        self.cache.remove(&target);
        Ok(
            json!({"status":"imported","replaced":existing.is_some(),"id":name.to_lowercase(),"file":target,"enabled":false,"backup":backup}),
        )
    }
}
fn strings(value: &Value) -> Result<Vec<String>> {
    value
        .as_array()
        .ok_or_else(|| Error::new("invalid_argument", "需要 Mod ID 列表。"))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::new("invalid_argument", "Mod ID 需要文本。"))
        })
        .collect()
}
fn valid_workshop(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 20
        || id.starts_with('0')
        || !id.bytes().all(|b| b.is_ascii_digit())
    {
        Err(Error::new("invalid_argument", "工坊 ID 无效。"))
    } else {
        Ok(())
    }
}
fn case_file(folder: &Path, name: &str) -> Result<Option<PathBuf>> {
    if !mod_files::present(folder)? {
        return Ok(None);
    }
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
fn sidecar(file: &Path) -> Result<Option<PathBuf>> {
    let name = file
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
        + ".jpg";
    let image = case_file(
        file.parent()
            .ok_or_else(|| Error::new("path_invalid", "缺少目录。"))?,
        &name,
    )?;
    if let Some(file) = &image {
        mod_files::regular(file)?;
    }
    Ok(image)
}
fn shard_index(name: &str) -> Option<String> {
    let name_lower = name.to_lowercase();
    let stem = name_lower.strip_suffix(".vpk")?;
    let (prefix, number) = stem.rsplit_once('_')?;
    (number.len() == 3 && number.bytes().all(|b| b.is_ascii_digit()))
        .then(|| format!("{prefix}_dir.vpk"))
}
fn validate_library(row: &Value, wid: &str) -> Result<()> {
    if row["version"] != 1
        || row["workshopId"] != wid
        || row["id"] != format!("library:workshop:{wid}")
        || row
            .get("deployment")
            .is_some_and(|d| !d["stamp"].is_string() || d["file"] != format!("matcha_ws_{wid}.vpk"))
    {
        return Err(Error::new("library_invalid", "独立库记录需要检查。"));
    }
    Ok(())
}
fn library_rows(content: &Path) -> Result<Vec<Value>> {
    let parent = mod_files::game_folder(content, "library").join("workshop");
    if !mod_files::present(&parent)? {
        return Ok(Vec::new());
    }
    mod_files::directory(&parent, false, false)?;
    let mut rows = Vec::new();
    for entry in fs::read_dir(parent)? {
        let folder = entry?.path();
        let wid = folder.file_name().unwrap_or_default().to_string_lossy();
        if valid_workshop(&wid).is_err() {
            continue;
        }
        mod_files::directory(&folder, false, false)?;
        if !mod_files::present(&folder.join("item.json"))?
            || !mod_files::present(&folder.join("mod.vpk"))?
        {
            continue;
        }
        let mut row = storage::read_json(&folder.join("item.json"), Value::Null)?;
        validate_library(&row, &wid)?;
        row["deployed"] = json!(false);
        if let Some(name) = row["deployment"]["file"].as_str() {
            let target = content.join("addons").join(name);
            if mod_files::present(&target)? {
                if owns(&row["deployment"], &target)? {
                    row["deployed"] = json!(true);
                } else {
                    row["deploymentError"] =
                        json!(format!("部署副本已由外部修改：{}", target.display()));
                }
            }
        }
        rows.push(row);
    }
    Ok(rows)
}
fn owns(receipt: &Value, target: &Path) -> Result<bool> {
    let actual = Identity::read(target)?;
    Ok(["stamp", "previous"].iter().any(|k| {
        receipt[*k]
            .as_str()
            .is_some_and(|s| actual.matches_stamp(s))
    }))
}
fn deployment_name(m: &Value) -> String {
    m["deploymentFile"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!(
                "matcha_ws_{}.vpk",
                m["workshopId"].as_str().unwrap_or_default()
            )
        })
}
fn check_deployment(content: &Path, m: &Value) -> Result<()> {
    let wid = m["workshopId"].as_str().unwrap_or_default();
    valid_workshop(wid)?;
    let record = storage::read_json(
        &mod_files::game_folder(content, "library")
            .join("workshop")
            .join(wid)
            .join("item.json"),
        Value::Null,
    )?;
    validate_library(&record, wid)?;
    let target = content.join("addons").join(deployment_name(m));
    if mod_files::present(&target)? && !owns(&record["deployment"], &target)? {
        return Err(Error::new(
            "deployment_conflict",
            "同名部署文件已由外部修改；原文件已保留。",
        ));
    }
    Ok(())
}
fn equal_files(a: &Path, b: &Path) -> Result<bool> {
    if Identity::read(a)?.size != Identity::read(b)?.size {
        return Ok(false);
    }
    let mut a = fs::File::open(a)?;
    let mut b = fs::File::open(b)?;
    let mut x = vec![0; 256 * 1024];
    let mut y = vec![0; x.len()];
    loop {
        let n = a.read(&mut x)?;
        b.read_exact(&mut y[..n])?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}
fn deploy(content: &Path, m: &Value, enabled: bool, ctx: &Context) -> Result<()> {
    let wid = m["workshopId"].as_str().unwrap_or_default();
    let folder = mod_files::game_folder(content, "library")
        .join("workshop")
        .join(wid);
    let record = folder.join("item.json");
    let mut row = storage::read_json(&record, Value::Null)?;
    validate_library(&row, wid)?;
    let addons = mod_files::directory(&content.join("addons"), true, true)?;
    let name = deployment_name(m);
    let target = addons.join(&name);
    let present = mod_files::present(&target)?;
    if present && !owns(&row["deployment"], &target)? {
        return Err(Error::new(
            "deployment_conflict",
            "同名文件已变化，原文件已保留。",
        ));
    }
    if !enabled {
        if present {
            mod_files::idle(ctx)?;
            fs::remove_file(&target)?;
        }
        if row.get("deployment").is_some() {
            row.as_object_mut().expect("record").remove("deployment");
            storage::write_json(&record, &row)?;
        }
        return Ok(());
    }
    let source = folder.join("mod.vpk");
    let original = Identity::read(&source)?;
    let prior = if present {
        Some(Identity::read(&target)?)
    } else {
        None
    };
    if prior
        .as_ref()
        .is_some_and(|p| p.dev == original.dev && p.ino == original.ino)
    {
        return Ok(());
    }
    if present && !equal_files(&source, &target)? {
        return Ok(());
    }
    mod_files::idle(ctx)?;
    let stage = addons.join(format!(".matcha-deploy-{}.tmp", uuid::Uuid::new_v4()));
    if fs::hard_link(&source, &stage).is_err() {
        if present {
            return Ok(());
        }
        mod_files::copy_exclusive(&source, &target, ctx)?;
        row["deployment"] = json!({"file":name,"stamp":Identity::read(&target)?.stamp()});
        storage::write_json(&record, &row)?;
        return Ok(());
    }
    let result = (|| -> Result<()> {
        let stamp = Identity::read(&stage)?;
        if stamp != original {
            return Err(Error::new("file_changed", "独立库源文件已变化。"));
        }
        row["deployment"] = json!({"file":name,"stamp":stamp.stamp()});
        if let Some(prior) = &prior {
            row["deployment"]["previous"] = json!(prior.stamp());
        }
        storage::write_json(&record, &row)?;
        mod_files::idle(ctx)?;
        if let Some(prior) = &prior {
            if Identity::read(&target)? != *prior {
                return Err(Error::new("deployment_conflict", "部署文件已变化。"));
            }
            fs::rename(&stage, &target)?;
            row["deployment"]
                .as_object_mut()
                .expect("receipt")
                .remove("previous");
            storage::write_json(&record, &row)?;
        } else {
            fs::hard_link(&stage, &target)?;
        }
        Ok(())
    })();
    if stage.exists() {
        let _ = fs::remove_file(stage);
    }
    result
}
