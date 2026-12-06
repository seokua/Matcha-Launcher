use super::transactions as tx;
use super::*;
use crate::mod_files::Identity;
use crate::storage::rebase_json as rebase;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    sync::{
        atomic::{AtomicBool, Ordering},
        Condvar,
    },
};
const CACHE: [&str; 3] = ["dll-intake", "dll-sources", "native-libraries"];
const KINDS: [&str; 7] = [
    "dll-intake",
    "dll-sources",
    "native-libraries",
    "downloads/browser",
    "downloads/gamemaps",
    "profiles/browser",
    "profiles/gamemaps",
];
pub(super) struct Storage {
    file: PathBuf,
    config: Mutex<Value>,
    running: AtomicBool,
    cancel: Context,
    ended: Condvar,
}
impl Storage {
    pub fn new(data: &Path) -> Result<Self> {
        let file = data.join("storage.json");
        let defaults =
            json!({"schema":1,"root":data,"custom":false,"deleteArchivesAfterImport":true});
        let mut config = storage::read_json(&file, defaults)?;
        if config["schema"] != 1
            || !Path::new(text(&config, "root")).is_absolute()
            || !config["deleteArchivesAfterImport"].is_boolean()
        {
            return Err(Error::new("storage_invalid", "存储配置需要检查。"));
        }
        if config["move"].is_object() {
            config["move"]["state"] = json!("failed");
            config["move"]["error"] = json!("上次搬家中断，请继续同一目标目录。");
        }
        tx::ensure_folder(Path::new(text(&config, "root")))?;
        Ok(Self {
            file,
            config: Mutex::new(config),
            running: AtomicBool::new(false),
            cancel: Context::default(),
            ended: Condvar::new(),
        })
    }
    pub fn moving(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }
    pub fn pending(&self) -> bool {
        self.moving() || self.config.lock().is_ok_and(|c| c["move"].is_object())
    }
    fn root(&self) -> Result<PathBuf> {
        let config = self
            .config
            .lock()
            .map_err(|_| Error::new("service_poisoned", "存储需要重启。"))?;
        Ok(PathBuf::from(text(&config, "root")))
    }
    pub fn cache(&self, data: &Path, kind: &str) -> Result<PathBuf> {
        if !CACHE.contains(&kind) {
            return Err(Error::new("storage_kind", "缓存分类无效。"));
        }
        let root = self.root()?;
        Ok(if game::same_path(&root, data) {
            root.join(kind)
        } else {
            root.join("cache").join(kind)
        })
    }
    pub fn downloads(&self, kind: &str) -> Result<PathBuf> {
        if !["browser", "gamemaps"].contains(&kind) {
            return Err(Error::new("storage_kind", "下载分类无效。"));
        }
        Ok(self.root()?.join("downloads").join(kind))
    }
    pub fn layout(&self) -> Result<Value> {
        let root = self.root()?;
        Ok(
            json!({"type":"storage_layout","browser":root.join("downloads/browser"),"gamemaps":root.join("downloads/gamemaps"),"profiles":[root.join("profiles/browser"),root.join("profiles/gamemaps")],"blocked":self.pending()}),
        )
    }
    fn status(&self, s: &Service, settings: &Value, ctx: &Context) -> Result<Value> {
        let cfg = self
            .config
            .lock()
            .map_err(|_| Error::new("service_poisoned", "存储需要重启。"))?
            .clone();
        let root = PathBuf::from(text(&cfg, "root"));
        let game = s.root(settings)?;
        let game_path = Path::new(&game);
        let library = game_path.join("left4dead2/.matcha-library");
        let trash = game_path.join("left4dead2/.matcha-trash");
        let mut usage = vec![
            json!({"id":"library","bytes":usage_bytes(&library).unwrap_or(0),"where":"game","path":library}),
            json!({"id":"trash","bytes":usage_bytes(&trash).unwrap_or(0),"where":"game","path":trash}),
            json!({"id":"downloads","bytes":usage_bytes(&root.join("downloads"))?,"where":"storage","path":root.join("downloads")}),
            json!({"id":"browser-cache","bytes":usage_bytes(&root.join("profiles"))?,"where":"storage","path":root.join("profiles")}),
        ];
        let component_bytes = CACHE
            .iter()
            .map(|kind| self.cache(&s.data_dir, kind).and_then(|p| usage_bytes(&p)))
            .collect::<Result<Vec<_>>>()?
            .iter()
            .sum::<u64>();
        usage.push(json!({"id":"components","bytes":component_bytes,"where":"storage","path":if game::same_path(&root,&s.data_dir){root.clone()}else{root.join("cache")}}));
        let mut app_bytes = 0;
        for e in fs::read_dir(&s.data_dir)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if !CACHE.contains(&name.as_str()) && !matches!(name.as_str(), "downloads" | "profiles")
            {
                app_bytes += usage_bytes(&e.path())?;
            }
        }
        usage.push(json!({"id":"app-data","bytes":app_bytes,"where":"appdata","path":s.data_dir}));
        let mut deployed_bytes = 0;
        let mut reclaimable = 0;
        if !game.is_empty() && game_path.join("left4dead2").exists() {
            let deployments = s.core.call_native(
                "mod-library-deployments",
                json!({"gameRoot":game,"verify":true}),
                Value::Null,
                ctx,
            )?;
            for e in array(&deployments) {
                let n = e["bytes"].as_u64().unwrap_or_default();
                deployed_bytes += n;
                if e["reclaimable"] == true {
                    reclaimable += n;
                }
            }
        }
        usage.push(json!({"id":"deployed","bytes":deployed_bytes,"where":"game","path":game_path.join("left4dead2/addons"),"mode":if deployed_bytes==0{"link"}else{"copy"},"reclaimableBytes":reclaimable}));
        let mut suggestions = Vec::new();
        if !game.is_empty() {
            let path = game_path.join("left4dead2/.matcha-data");
            suggestions.push(json!({"path":path,"label":"游戏所在磁盘","volume":volume(&path)?}));
        }
        let mut status = json!({"location":{"path":root,"custom":cfg["custom"],"volume":volume(&root)?},"suggestions":suggestions,"usage":usage,"deleteArchivesAfterImport":cfg["deleteArchivesAfterImport"],"scannedAt":now()});
        if !game.is_empty() {
            status["gameVolume"] = volume(game_path)?;
        }
        if let Some(m) = cfg.get("move") {
            status["move"] = m.clone();
        }
        Ok(status)
    }
    pub fn call(
        &self,
        s: &Service,
        command: &str,
        p: &Value,
        confirmation: &Value,
        settings: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        match command {
            "storage-get" => self.status(s, settings, ctx),
            "storage-set" => {
                let patch = p
                    .as_object()
                    .filter(|o| {
                        o.keys().all(|k| k == "deleteArchivesAfterImport")
                            && o.values().all(Value::is_boolean)
                    })
                    .ok_or_else(|| Error::new("invalid_argument", "需要归档清理开关。"))?;
                let mut cfg = self
                    .config
                    .lock()
                    .map_err(|_| Error::new("service_poisoned", "存储需要重启。"))?;
                let mut next = cfg.clone();
                for (k, v) in patch {
                    next[k] = v.clone();
                }
                storage::write_json(&self.file, &next)?;
                *cfg = next;
                drop(cfg);
                s.emit(json!({"type":"storage_changed"}));
                self.status(s, settings, ctx)
            }
            "storage-clean-preview" | "storage-clean" => self.clean(
                s,
                p,
                command == "storage-clean",
                confirmation,
                settings,
                ctx,
            ),
            "cache-status" | "cache-clear" => {
                self.caches(s, p, command == "cache-clear", confirmation, ctx)
            }
            _ => Err(Error::new("unsupported_capability", command)),
        }
    }
    pub fn start(&self, s: Arc<Service>, p: &Value, ctx: &Context) -> Result<Value> {
        let _guard = s
            .mutation
            .lock()
            .map_err(|_| Error::new("service_poisoned", "服务需要重启。"))?;
        if self.moving()
            || s.tasks.busy()
            || s.operations
                .lock()
                .is_ok_and(|active| active.iter().any(|(_, _, uses_storage)| *uses_storage))
        {
            return Err(Error::new("storage_busy", "有下载或导入正在运行。"));
        }
        let dest = PathBuf::from(text(p, "path"));
        if !dest.is_absolute()
            || dest
                .components()
                .any(|p| matches!(p, std::path::Component::ParentDir))
            || dest.parent().is_none()
        {
            return Err(Error::new("invalid_path", "请选择本机磁盘上的完整目录。"));
        }
        let old = self.root()?;
        if game::same_path(&old, &dest) {
            return Ok(json!({"status":"unchanged"}));
        }
        let settings = s.settings()?;
        let game = s.root(&settings)?;
        for protected in [
            std::env::var_os("SystemRoot"),
            std::env::var_os("ProgramFiles"),
            std::env::var_os("ProgramFiles(x86)"),
            Some(s.data_dir.clone().into_os_string()),
        ]
        .into_iter()
        .flatten()
        {
            let protected = PathBuf::from(protected);
            if dest.starts_with(&protected) || protected.starts_with(&dest) {
                return Err(Error::new("invalid_path", "目标与系统或应用数据目录重叠。"));
            }
        }
        if old.starts_with(&dest) || dest.starts_with(&old) {
            return Err(Error::new("invalid_path", "新旧存储位置重叠。"));
        }
        if !game.is_empty() {
            let game = Path::new(&game);
            if game.starts_with(&dest)
                || dest.starts_with(game) && dest != game.join("left4dead2/.matcha-data")
            {
                return Err(Error::new(
                    "invalid_path",
                    "请选择独立目录或游戏的 .matcha-data 目录。",
                ));
            }
        }
        let cfg = self
            .config
            .lock()
            .map_err(|_| Error::new("service_poisoned", "存储需要重启。"))?
            .clone();
        if cfg["move"].is_object() && !game::same_path(Path::new(text(&cfg["move"], "to")), &dest) {
            return Err(Error::new("storage_busy", "请先继续上次搬家。"));
        }
        match s.native("storage", json!({"action":"freeze"}), ctx) {
            Ok(_) => {}
            Err(e) if e.code == "desktop_required" => {}
            Err(e) => {
                let _ = s.native("storage", json!({"action":"thaw"}), ctx);
                return Err(e);
            }
        }
        let prepared = (|| {
            tx::ensure_folder(&dest)?;
            let marker = dest.join(".matcha-storage.json");
            if marker.exists() {
                let r = storage::read_json(&marker, Value::Null)?;
                if r["owner"] != "matcha-storage" || r["dataDir"] != json!(s.data_dir) {
                    return Err(Error::new("storage_conflict", "目标目录已有其他应用存储。"));
                }
            } else {
                if fs::read_dir(&dest)?.next().is_some() {
                    return Err(Error::new("storage_conflict", "请选择空目录。"));
                }
                storage::write_json(
                    &marker,
                    &json!({"owner":"matcha-storage","schema":1,"dataDir":s.data_dir}),
                )?;
            }
            let mut next = cfg.clone();
            next["move"] = json!({"from":old,"to":dest,"doneBytes":0,"totalBytes":KINDS.iter().map(|kind|unit(&s.data_dir,&old,kind)).map(|p|usage_bytes(&p)).collect::<Result<Vec<_>>>()?.iter().sum::<u64>(),"state":"moving"});
            storage::write_json(&self.file, &next)?;
            *self.config.lock().unwrap() = next;
            self.cancel.cancelled.store(false, Ordering::Release);
            self.running.store(true, Ordering::Release);
            Ok(())
        })();
        if let Err(e) = prepared {
            let _ = s.native("storage", json!({"action":"thaw"}), ctx);
            return Err(e);
        }
        s.emit(json!({"type":"storage_changed"}));
        drop(_guard);
        let service = s.clone();
        std::thread::spawn(move || {
            let result = service.storage.migrate(&service, &old, &dest);
            if let Err(e) = result {
                if let Ok(mut cfg) = service.storage.config.lock() {
                    cfg["move"]["state"] = json!("failed");
                    cfg["move"]["error"] = json!(e.message);
                    let _ = storage::write_json(&service.storage.file, &cfg);
                }
            }
            service.storage.running.store(false, Ordering::Release);
            service.storage.ended.notify_all();
            let _ = service.native("storage", json!({"action":"thaw"}), &Context::default());
            if let Ok(layout) = service.storage.layout() {
                service.emit(layout);
            }
            service.emit(json!({"type":"storage_changed"}));
        });
        Ok(json!({"status":"started"}))
    }
    fn migrate(&self, s: &Service, old: &Path, dest: &Path) -> Result<()> {
        for kind in KINDS {
            self.cancel.check()?;
            let from = unit(&s.data_dir, old, kind);
            let to = unit(&s.data_dir, dest, kind);
            let log = self.file.with_file_name("storage-transfer.json");
            let prior = storage::read_json(&log, Value::Null)?;
            if !from.exists() && (prior.is_null() || prior["from"] != json!(from)) {
                continue;
            }
            let mut proof = transfer(&from, &to, &log, &self.cancel)?;
            if proof["phase"] != "cleanup" {
                self.remap(s, kind, &from, &to, &mut proof)?;
                proof["destinationFiles"] = inventory(&to)?;
                proof["phase"] = json!("cleanup");
                storage::write_json(&log, &proof)?;
            }
            remove_source(&from, &proof, &self.cancel)?;
            let mut cfg = self
                .config
                .lock()
                .map_err(|_| Error::new("service_poisoned", "存储需要重启。"))?;
            cfg["move"]["doneBytes"] = json!(
                cfg["move"]["doneBytes"].as_u64().unwrap_or_default()
                    + proof["bytes"].as_u64().unwrap_or_default()
            );
            storage::write_json(&self.file, &cfg)?;
            drop(cfg);
            s.emit(json!({"type":"storage_changed"}));
            fs::remove_file(log)?;
        }
        let mut cfg = self
            .config
            .lock()
            .map_err(|_| Error::new("service_poisoned", "存储需要重启。"))?;
        let pairs = KINDS
            .iter()
            .map(|kind| (unit(&s.data_dir, old, kind), unit(&s.data_dir, dest, kind)))
            .collect::<Vec<_>>();
        s.tasks.rebase_paths(&pairs)?;
        cfg["root"] = json!(dest);
        cfg["custom"] = json!(true);
        cfg.as_object_mut().unwrap().remove("move");
        storage::write_json(&self.file, &cfg)?;
        Ok(())
    }
    fn remap(
        &self,
        s: &Service,
        kind: &str,
        from: &Path,
        to: &Path,
        proof: &mut Value,
    ) -> Result<()> {
        let log = self.file.with_file_name("storage-transfer.json");
        if !proof["transforms"].is_array() {
            let mut transforms = Vec::new();
            if kind == "downloads/browser" {
                let records =
                    storage::read_json(&s.data_dir.join("browser/downloads.json"), json!([]))?;
                for row in array(&records) {
                    let old = Path::new(text(&row, "path"));
                    if let Ok(relative) = old.strip_prefix(from) {
                        let new = to.join(relative);
                        let mut patch = json!({"path":new});
                        for field in ["archiveStamp", "selectionStamp"] {
                            if old.exists() && row[field] == json!(Identity::read(old)?.stamp()) {
                                patch[field] = json!(Identity::read(&new)?.stamp());
                            }
                        }
                        transforms.push(
                            json!({"browser":true,"rowId":row["id"],"oldPath":old,"patch":patch}),
                        );
                    }
                }
            }
            for relative in layout(to)?.0 {
                let file = tx::path(to, &relative, false)?;
                let name = file
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                let relevant = name == ".matcha-extracted.json"
                    || kind == "downloads/gamemaps" && name == "receipt.json"
                    || ["dll-intake", "dll-sources"].contains(&kind)
                        && relative.split('/').count() == 2
                        && name == "state.json";
                if !relevant {
                    continue;
                }
                let before = tx::bytes(to, &relative)?
                    .ok_or_else(|| Error::new("storage_conflict", "待重定位记录缺失。"))?;
                let mut record: Value = serde_json::from_slice(&before)?;
                if name == ".matcha-extracted.json" {
                    if record["owner"] != "matcha-archive" {
                        return Err(Error::new("storage_conflict", "解压回执归属需要检查。"));
                    }
                    let archive = PathBuf::from(text(&record, "archive"));
                    if let Ok(r) = archive.strip_prefix(from) {
                        let target = to.join(r);
                        if archive.exists()
                            && record["archiveStamp"] == json!(Identity::read(&archive)?.stamp())
                        {
                            record["archiveStamp"] = json!(Identity::read(&target)?.stamp());
                        }
                    }
                    let old_folder = from.join(Path::new(&relative).parent().unwrap());
                    let new_folder = file.parent().unwrap();
                    for r in record["files"].as_array_mut().into_iter().flatten() {
                        let original = tx::path(&old_folder, text(r, "name"), false)?;
                        let target = tx::path(new_folder, text(r, "name"), false)?;
                        if target.exists()
                            && original.exists()
                            && r["stamp"] == json!(Identity::read(&original)?.stamp())
                        {
                            r["stamp"] = json!(Identity::read(&target)?.stamp());
                        }
                    }
                } else if kind == "downloads/gamemaps" {
                    if record["owner"] != "matcha-gamemaps" {
                        return Err(Error::new("storage_conflict", "下载回执归属需要检查。"));
                    }
                    let archive = PathBuf::from(text(&record["download"], "path"));
                    if let Ok(r) = archive.strip_prefix(from) {
                        let target = to.join(r);
                        if archive.exists()
                            && target.exists()
                            && record["downloadStamp"] == json!(Identity::read(&archive)?.stamp())
                        {
                            record["downloadStamp"] = json!(Identity::read(&target)?.stamp());
                        }
                    }
                } else {
                    if record["owner"]
                        != if kind == "dll-intake" {
                            "matcha-dll-intake"
                        } else {
                            "matcha-dll-source"
                        }
                    {
                        return Err(Error::new("storage_conflict", "缓存记录归属需要检查。"));
                    }
                    if kind == "dll-intake" {
                        let original = file.parent().unwrap().join("original");
                        for r in record["files"].as_array_mut().into_iter().flatten() {
                            r["identity"] = json!(mod_files::full_stamp(&tx::path(
                                &original,
                                text(r, "path"),
                                false
                            )?)?);
                        }
                        let relative = text(&record["candidate"], "relative")
                            .trim_end_matches('/')
                            .to_owned();
                        if !relative.is_empty() {
                            let candidate = file.parent().unwrap().join(relative);
                            for r in record["candidate"]["files"]
                                .as_array_mut()
                                .into_iter()
                                .flatten()
                            {
                                r["identity"] = json!(mod_files::full_stamp(&tx::path(
                                    &candidate,
                                    text(r, "path"),
                                    false
                                )?)?);
                            }
                        }
                    }
                }
                rebase(&mut record, from, to);
                let cfg = self
                    .config
                    .lock()
                    .map_err(|_| Error::new("service_poisoned", "存储需要重启。"))?;
                if cfg["move"].is_object() {
                    for other in KINDS {
                        rebase(
                            &mut record,
                            &unit(&s.data_dir, Path::new(text(&cfg["move"], "from")), other),
                            &unit(&s.data_dir, Path::new(text(&cfg["move"], "to")), other),
                        );
                    }
                }
                drop(cfg);
                let mut after = serde_json::to_vec_pretty(&record)?;
                after.push(b'\n');
                transforms.push(json!({"file":relative,"before":tx::digest(&before),"after":tx::digest(&after),"record":record}));
            }
            proof["transforms"] = json!(transforms);
            storage::write_json(&log, proof)?;
        }
        for transform in array(&proof["transforms"]) {
            self.cancel.check()?;
            if transform["browser"] == true {
                let file = s.data_dir.join("browser/downloads.json");
                let rows = storage::read_json(&file, json!([]))?;
                let row = array(&rows)
                    .into_iter()
                    .find(|r| r["id"] == transform["rowId"])
                    .ok_or_else(|| Error::new("storage_conflict", "网页下载记录已移除。"))?;
                if row["path"] == transform["patch"]["path"] {
                    continue;
                }
                if row["path"] != transform["oldPath"] {
                    return Err(Error::new("storage_conflict", "网页下载位置有外部修改。"));
                }
                s.native("storage",json!({"action":"patch","rowId":transform["rowId"],"oldPath":transform["oldPath"],"patch":transform["patch"]}),&Context::default())?;
            } else {
                let file = tx::path(to, text(&transform, "file"), false)?;
                let current = hash(&file)?;
                if current == text(&transform, "after") {
                    continue;
                }
                if current != text(&transform, "before") {
                    return Err(Error::new("storage_changed", "待重定位的记录有外部修改。"));
                }
                storage::write_json(&file, &transform["record"])?;
                if hash(&file)? != text(&transform, "after") {
                    return Err(Error::new("storage_changed", "记录重定位后校验失败。"));
                }
            }
        }
        if CACHE.contains(&kind) {
            for (receipt, original, mut entry) in completed(s, from, kind)? {
                let relative = original
                    .strip_prefix(from)
                    .map_err(|_| Error::new("cache_receipt", "缓存路径越界。"))?;
                let target = to.join(relative);
                entry["files"] = inventory(&target)?;
                entry["dirs"] = json!(layout(&target)?.1);
                storage::write_json(&receipt, &entry)?;
            }
        }
        Ok(())
    }
    fn clean(
        &self,
        s: &Service,
        p: &Value,
        apply: bool,
        confirmation: &Value,
        settings: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        if apply {
            approved(confirmation)?;
            if self.moving() || s.tasks.busy() {
                return Err(Error::new("storage_busy", "请先等待传输结束。"));
            }
        }
        let kinds = p["kinds"]
            .as_array()
            .ok_or_else(|| Error::new("invalid_argument", "请选择清理项目。"))?;
        let mut items = Vec::new();
        let mut freed = 0u64;
        for kind in kinds {
            let kind = kind
                .as_str()
                .ok_or_else(|| Error::new("invalid_argument", "清理分类无效。"))?;
            let mut bytes = 0u64;
            let mut count = 0;
            match kind {
                "browser-cache" => {
                    bytes = usage_bytes(&self.root()?.join("profiles"))?;
                    if apply {
                        s.native("storage", json!({"action":"clear-cache"}), ctx)?;
                    }
                }
                "relink-deployed" => {
                    let root = s.require_root(settings, p)?;
                    for e in array(&s.core.call_native(
                        "mod-library-deployments",
                        json!({"gameRoot":root,"verify":true}),
                        Value::Null,
                        ctx,
                    )?) {
                        if e["reclaimable"] != true {
                            continue;
                        }
                        bytes += e["bytes"].as_u64().unwrap_or_default();
                        count += 1;
                        if apply {
                            s.core.call_native(
                                "mod-library-deploy",
                                json!({"gameRoot":root,"id":e["id"],"enabled":true}),
                                json!({"approved":true,"source":"user"}),
                                ctx,
                            )?;
                        }
                    }
                }
                "imported-downloads" => {
                    let root = self.downloads("gamemaps")?;
                    if root.exists() {
                        for e in fs::read_dir(&root)? {
                            let e = e?;
                            let receipt = e.path().join("receipt.json");
                            if !receipt.exists() {
                                continue;
                            }
                            let mut r = storage::read_json(&receipt, Value::Null)?;
                            let file = PathBuf::from(text(&r["download"], "path"));
                            if r["owner"] != "matcha-gamemaps"
                                || !r["result"].is_object()
                                || r["cleaned"] == true
                                || !file.starts_with(&root)
                                || !file
                                    .extension()
                                    .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
                                || !file.exists()
                                || Identity::read(&file)?.stamp() != text(&r, "downloadStamp")
                            {
                                continue;
                            }
                            bytes += mod_files::regular(&file)?.len();
                            count += 1;
                            if apply {
                                r["cleanupPending"] = json!(true);
                                storage::write_json(&receipt, &r)?;
                                if Identity::read(&file)?.stamp() != text(&r, "downloadStamp") {
                                    return Err(Error::new(
                                        "storage_changed",
                                        "归档发生变化，原件保留。",
                                    ));
                                }
                                fs::remove_file(file)?;
                                r["cleaned"] = json!(true);
                                r.as_object_mut().unwrap().remove("cleanupPending");
                                storage::write_json(&receipt, &r)?;
                            }
                        }
                    }
                }
                _ => return Err(Error::new("invalid_argument", "清理分类无效。")),
            }
            items.push(json!({"kind":kind,"label":match kind{"browser-cache"=>"浏览器缓存","relink-deployed"=>"重复部署文件",_=>"已导入归档"},"bytes":bytes,"files":count}));
            if apply {
                freed += bytes;
            }
        }
        if apply {
            s.emit(json!({"type":"storage_changed"}));
            Ok(json!({"freedBytes":freed}))
        } else {
            Ok(
                json!({"totalBytes":items.iter().map(|i|i["bytes"].as_u64().unwrap_or_default()).sum::<u64>(),"items":items}),
            )
        }
    }
    fn caches(
        &self,
        s: &Service,
        p: &Value,
        clear: bool,
        confirmation: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        if clear {
            approved(confirmation)?;
            if s.tasks.busy() {
                return Err(Error::new("storage_busy", "请等待任务结束。"));
            }
        }
        let ids = if clear {
            p["ids"]
                .as_array()
                .cloned()
                .ok_or_else(|| Error::new("cache_id", "请选择缓存。"))?
        } else {
            vec![
                json!("dll-intake"),
                json!("dll-sources"),
                json!("workshop-preview"),
                json!("discover-images"),
            ]
        };
        let mut items = Vec::new();
        for id in ids {
            let id = id
                .as_str()
                .ok_or_else(|| Error::new("cache_id", "缓存 ID 无效。"))?;
            let bytes = match id {
                "dll-intake" | "dll-sources" => {
                    let folder = self.cache(&s.data_dir, id)?;
                    if clear {
                        clear_completed(s, &folder, id, ctx)?;
                    }
                    completed(s, &folder, id)?
                        .iter()
                        .map(|(_, _, proof)| proof["bytes"].as_u64().unwrap_or_default())
                        .sum()
                }
                "workshop-preview" => s.core.call_native(
                    "workshop-cache",
                    json!({"clear":clear}),
                    Value::Null,
                    ctx,
                )?["bytes"]
                    .as_u64()
                    .unwrap_or_default(),
                "discover-images" => s.core.bilibili.cache(clear)? + s.gamemaps.cache(clear)?,
                _ => return Err(Error::new("cache_id", "缓存 ID 无效。")),
            };
            items.push(json!({"id":id,"label":match id{"dll-intake"=>"已导入的 DLL 整理暂存","dll-sources"=>"已导入的 DLL 下载副本","workshop-preview"=>"工坊预览（内存）",_=>"发现页列表（内存）"},"bytes":bytes}));
        }
        Ok(json!({"items":items,"checkedAt":now()}))
    }
    pub fn close(&self) {
        self.cancel.cancelled.store(true, Ordering::Release);
        if let Ok(mut cfg) = self.config.lock() {
            while self.running.load(Ordering::Acquire) {
                let Ok(next) = self.ended.wait(cfg) else {
                    return;
                };
                cfg = next;
            }
        }
    }
}
fn unit(data: &Path, root: &Path, kind: &str) -> PathBuf {
    if CACHE.contains(&kind) && !game::same_path(data, root) {
        root.join("cache").join(kind)
    } else {
        root.join(kind)
    }
}
fn usage_bytes(path: &Path) -> Result<u64> {
    if !path.exists() {
        return Ok(0);
    }
    let stat = fs::symlink_metadata(path)?;
    if stat.file_type().is_symlink() {
        return Ok(0);
    }
    if stat.is_file() {
        return Ok(stat.len());
    }
    let mut total = 0;
    mod_files::directory(path, false, false)?;
    for e in fs::read_dir(path)? {
        total += usage_bytes(&e?.path())?;
    }
    Ok(total)
}
fn volume(path: &Path) -> Result<Value> {
    let mut p = path;
    while !p.exists() {
        p = p
            .parent()
            .ok_or_else(|| Error::new("storage_volume", "磁盘路径无效。"))?;
    }
    let drive = path.ancestors().last().unwrap_or(path);
    let system = std::env::var_os("SystemRoot")
        .map(|p| {
            game::same_path(
                Path::new(&p).ancestors().last().unwrap_or(Path::new(&p)),
                drive,
            )
        })
        .unwrap_or(false);
    Ok(
        json!({"root":drive,"system":system,"freeBytes":fs2::available_space(p)?,"totalBytes":fs2::total_space(p)?}),
    )
}
fn hash(path: &Path) -> Result<String> {
    let before = mod_files::full_stamp(path)?;
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    if mod_files::full_stamp(path)? != before {
        return Err(Error::new("storage_changed", "文件在读取期间发生变化。"));
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn layout(root: &Path) -> Result<(Vec<String>, Vec<String>)> {
    fn walk(
        root: &Path,
        dir: &Path,
        files: &mut Vec<String>,
        dirs: &mut Vec<String>,
    ) -> Result<()> {
        mod_files::directory(dir, false, false)?;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .map_err(|_| Error::new("unsafe_path", "存储路径越界。"))?
                .to_string_lossy()
                .replace('\\', "/");
            mod_files::safe_relative(&relative)?;
            if fs::symlink_metadata(&path)?.is_dir() {
                mod_files::directory(&path, false, false)?;
                dirs.push(relative);
                walk(root, &path, files, dirs)?;
            } else {
                mod_files::regular(&path)?;
                files.push(relative);
            }
            if files.len() + dirs.len() > 200_000 {
                return Err(Error::new(
                    "storage_limit",
                    "存储文件过多，请先清理浏览器缓存。",
                ));
            }
        }
        Ok(())
    }
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    walk(root, root, &mut files, &mut dirs)?;
    files.sort();
    dirs.sort();
    Ok((files, dirs))
}
fn inventory(root: &Path) -> Result<Value> {
    let files = layout(root)?.0.into_iter().map(|r| {
        let path=tx::path(root,&r,false)?;
        Ok(json!({"r":r,"stamp":mod_files::full_stamp(&path)?,"sha256":hash(&path)?,"size":mod_files::regular(&path)?.len()}))
    }).collect::<Result<Vec<_>>>()?;
    Ok(json!(files))
}
fn transfer(from: &Path, to: &Path, log: &Path, ctx: &Context) -> Result<Value> {
    tx::ensure_folder(
        to.parent()
            .ok_or_else(|| Error::new("unsafe_path", "缺少目标父目录。"))?,
    )?;
    let mut j = storage::read_json(log, Value::Null)?;
    if j.is_null() {
        if to.exists() {
            return Err(Error::new(
                "storage_conflict",
                "目标已有同名内容，保留两边文件。",
            ));
        }
        j = json!({"owner":"matcha-storage-transfer","from":from,"to":to,"stage":format!(".matcha-moving-{}",uuid::Uuid::new_v4()),"files":inventory(from)?,"dirs":layout(from)?.1,"phase":"copying"});
        j["bytes"] = json!(array(&j["files"])
            .iter()
            .map(|f| f["size"].as_u64().unwrap_or_default())
            .sum::<u64>());
        storage::write_json(log, &j)?;
    }
    if j["owner"] != "matcha-storage-transfer" || j["from"] != json!(from) || j["to"] != json!(to) {
        return Err(Error::new("storage_conflict", "搬家记录与目录不符。"));
    }
    let stage_name = text(&j, "stage");
    uuid::Uuid::parse_str(
        stage_name
            .strip_prefix(".matcha-moving-")
            .unwrap_or_default(),
    )
    .map_err(|_| Error::new("storage_conflict", "搬家标识无效。"))?;
    if j["phase"] == "cleanup" {
        if inventory(to)? != j["destinationFiles"] {
            return Err(Error::new(
                "storage_changed",
                "清理原目录前，目标文件有外部修改。",
            ));
        }
        return Ok(j);
    }
    if inventory(from)? != j["files"] || json!(layout(from)?.1) != j["dirs"] {
        return Err(Error::new("storage_changed", "搬家期间来源文件已变化。"));
    }
    let stage = to.parent().unwrap().join(stage_name);
    if !to.exists() {
        tx::ensure_folder(&stage)?;
        for dir in array(&j["dirs"]) {
            tx::ensure_folder(
                &stage.join(
                    dir.as_str()
                        .ok_or_else(|| Error::new("storage_conflict", "目录记录无效。"))?,
                ),
            )?;
        }
        for f in array(&j["files"]) {
            ctx.check()?;
            let relative = text(&f, "r");
            let source = tx::path(from, relative, false)?;
            let target = tx::path(&stage, relative, true)?;
            if target.exists() {
                if hash(&target)? != text(&f, "sha256") {
                    return Err(Error::new("storage_changed", "搬家暂存文件已变化。"));
                }
            } else {
                mod_files::copy_exclusive(&source, &target, ctx)?;
            }
            if hash(&target)? != text(&f, "sha256")
                || mod_files::full_stamp(&source)? != text(&f, "stamp")
            {
                return Err(Error::new("storage_changed", "搬家复制校验失败。"));
            }
        }
        let (files, dirs) = layout(&stage)?;
        if files
            != array(&j["files"])
                .iter()
                .map(|f| text(f, "r").to_owned())
                .collect::<Vec<_>>()
            || json!(dirs) != j["dirs"]
        {
            return Err(Error::new("storage_changed", "搬家暂存出现未知内容。"));
        }
        fs::rename(&stage, to)?;
    }
    let (names, dirs) = layout(to)?;
    if names
        != array(&j["files"])
            .iter()
            .map(|f| text(f, "r").to_owned())
            .collect::<Vec<_>>()
        || json!(dirs) != j["dirs"]
    {
        return Err(Error::new(
            "storage_changed",
            "已发布的搬家目录有未知内容。",
        ));
    }
    for f in array(&j["files"]) {
        let path = text(&f, "r");
        let current = hash(&tx::path(to, path, false)?)?;
        let after = array(&j["transforms"])
            .into_iter()
            .find(|t| t["file"] == path)
            .map(|t| text(&t, "after").to_owned());
        if current != text(&f, "sha256") && after.as_deref() != Some(current.as_str()) {
            return Err(Error::new("storage_changed", "已发布的搬家文件有变化。"));
        }
    }
    Ok(j)
}
fn remove_source(from: &Path, proof: &Value, ctx: &Context) -> Result<()> {
    if !from.exists() {
        return Ok(());
    }
    let (files, mut dirs) = layout(from)?;
    let expected = array(&proof["files"]);
    for name in &files {
        let row = expected
            .iter()
            .find(|f| text(f, "r") == name)
            .ok_or_else(|| Error::new("storage_changed", "原目录出现新文件。"))?;
        if mod_files::full_stamp(&tx::path(from, name, false)?)? != text(row, "stamp") {
            return Err(Error::new("storage_changed", "清理原位置前文件已变化。"));
        }
    }
    if proof["dirs"].is_array()
        && dirs
            .iter()
            .any(|d| !array(&proof["dirs"]).contains(&json!(d)))
    {
        return Err(Error::new("storage_changed", "原目录出现新文件夹。"));
    }
    for f in &expected {
        ctx.check()?;
        let file = tx::path(from, text(f, "r"), false)?;
        if !file.exists() {
            continue;
        }
        if mod_files::full_stamp(&file)? != text(f, "stamp") {
            return Err(Error::new("storage_changed", "清理期间来源文件已变化。"));
        }
        fs::remove_file(file)?;
        ctx.report(json!({"phase":"cleanup","file":f["r"]}));
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    for dir in dirs {
        ctx.check()?;
        fs::remove_dir(from.join(dir))?;
    }
    fs::remove_dir(from)?;
    Ok(())
}
pub(super) fn mark_completed(s: &Service, kind: &str, target: &Path) -> Result<()> {
    let root = s.cache(kind)?;
    let relative = target
        .strip_prefix(&root)
        .map_err(|_| Error::new("cache_receipt", "缓存归属越界。"))?
        .to_string_lossy()
        .replace('\\', "/");
    mod_files::safe_relative(&relative)?;
    for part in relative.split('/') {
        uuid::Uuid::parse_str(part)
            .map_err(|_| Error::new("cache_receipt", "缓存目录标识无效。"))?;
    }
    let files = inventory(target)?;
    let dirs = layout(target)?.1;
    let bytes = array(&files)
        .iter()
        .map(|f| f["size"].as_u64().unwrap_or_default())
        .sum::<u64>();
    let receipts = s.data_dir.join("completed-cache");
    tx::ensure_folder(&receipts)?;
    let key = uuid::Uuid::new_v4().to_string();
    storage::write_json(
        &receipts.join(format!("{kind}_{key}.json")),
        &json!({"owner":"matcha-completed-cache","relative":relative,"files":files,"dirs":dirs,"bytes":bytes}),
    )
}
fn completed(s: &Service, folder: &Path, kind: &str) -> Result<Vec<(PathBuf, PathBuf, Value)>> {
    let receipts = s.data_dir.join("completed-cache");
    let mut out = Vec::new();
    if !folder.exists() || !receipts.exists() {
        return Ok(out);
    }
    let mut targets = std::collections::HashSet::new();
    for e in fs::read_dir(receipts)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let prefix = format!("{kind}_");
        let Some(id) = name
            .strip_prefix(&prefix)
            .and_then(|s| s.strip_suffix(".json"))
        else {
            continue;
        };
        uuid::Uuid::parse_str(id).map_err(|_| Error::new("cache_receipt", "清理回执标识无效。"))?;
        let proof = storage::read_json(&e.path(), Value::Null)?;
        if proof["owner"] != "matcha-completed-cache" {
            return Err(Error::new("cache_receipt", "清理回执归属无效。"));
        }
        let relative = text(&proof, "relative");
        mod_files::safe_relative(relative)?;
        for part in relative.split('/') {
            uuid::Uuid::parse_str(part)
                .map_err(|_| Error::new("cache_receipt", "缓存目录标识无效。"))?;
        }
        let target = folder.join(relative);
        if !target.exists()
            || inventory(&target)? != proof["files"]
            || json!(layout(&target)?.1) != proof["dirs"]
        {
            continue;
        }
        if targets.insert(target.clone()) {
            out.push((e.path(), target, proof));
        }
    }
    Ok(out)
}
fn clear_completed(s: &Service, folder: &Path, kind: &str, ctx: &Context) -> Result<()> {
    for (receipt, target, proof) in completed(s, folder, kind)? {
        remove_source(&target, &proof, ctx)?;
        fs::remove_file(receipt)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relocation_keeps_empty_directories_and_resumes_partial_source_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        let to = dir.path().join("to");
        let log = dir.path().join("transfer.json");
        fs::create_dir_all(from.join("empty/nested")).unwrap();
        fs::write(from.join("a"), b"a").unwrap();
        fs::write(from.join("b"), b"b").unwrap();
        let mut proof = transfer(&from, &to, &log, &Context::default()).unwrap();
        assert!(to.join("empty/nested").is_dir());
        proof["destinationFiles"] = inventory(&to).unwrap();
        proof["phase"] = json!("cleanup");
        storage::write_json(&log, &proof).unwrap();
        let ctx = Context::default();
        let cancel = ctx.cancelled.clone();
        let ctx = Context {
            progress: Some(Arc::new(move |_| cancel.store(true, Ordering::Release))),
            ..ctx
        };
        assert_eq!(
            remove_source(&from, &proof, &ctx).unwrap_err().code,
            "operation_canceled"
        );
        assert!(!from.join("a").exists());
        assert!(from.join("b").exists());
        let resumed = transfer(&from, &to, &log, &Context::default()).unwrap();
        remove_source(&from, &resumed, &Context::default()).unwrap();
        assert!(!from.exists());
        assert_eq!(fs::read(to.join("a")).unwrap(), b"a");
        assert_eq!(fs::read(to.join("b")).unwrap(), b"b");
    }
    #[test]
    fn relocation_journal_accepts_its_own_record_rewrite_and_preserves_external_changes() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let s = Service::new(data, "0.1.0".into()).unwrap();
        let from = dir.path().join("from");
        let to = dir.path().join("to");
        let log = s.data_dir.join("storage-transfer.json");
        let id = uuid::Uuid::new_v4().to_string();
        fs::create_dir_all(from.join(&id)).unwrap();
        storage::write_json(
            &from.join(&id).join("state.json"),
            &json!({"owner":"matcha-dll-source","sourceId":id,"target":from.join(&id)}),
        )
        .unwrap();
        let mut proof = transfer(&from, &to, &log, &Context::default()).unwrap();
        s.storage
            .remap(&s, "dll-sources", &from, &to, &mut proof)
            .unwrap();
        let resumed = transfer(&from, &to, &log, &Context::default()).unwrap();
        assert!(resumed["transforms"].is_array());
        s.storage
            .remap(&s, "dll-sources", &from, &to, &mut proof)
            .unwrap();
        let target = to.join(&id).join("state.json");
        assert_eq!(
            storage::read_json(&target, Value::Null).unwrap()["target"],
            json!(to.join(&id))
        );
        fs::write(&target, b"external edit").unwrap();
        assert_eq!(
            transfer(&from, &to, &log, &Context::default())
                .unwrap_err()
                .code,
            "storage_changed"
        );
        assert!(from.join(id).join("state.json").exists());
        s.close();
    }
}
