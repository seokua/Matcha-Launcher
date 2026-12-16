mod conflicts;
mod friends;
mod gamemaps;
mod launch;
mod libraries;
mod mod_collections;
mod mod_rename;
mod mods;
mod network;
mod plugins;
mod quick_test;
mod recycle;
mod sources;
mod storage_management;
#[cfg(test)]
mod tests;
mod transactions;
mod updates;
use crate::{
    game, game_settings, mod_files, profiles, storage, tasks::Tasks, workshop_network, Context,
    Core, Error, Result,
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
};

pub type EventSink = Arc<dyn Fn(Value) + Send + Sync>;
pub type NativeHook = Arc<dyn Fn(&str, Value, &Context) -> Result<Value> + Send + Sync>;
pub struct Service {
    pub core: Core,
    pub(super) tasks: Tasks,
    pub data_dir: PathBuf,
    settings: Mutex<Value>,
    mutation: Mutex<()>,
    mode: Mutex<String>,
    events: Mutex<Option<EventSink>>,
    native: Mutex<Option<NativeHook>>,
    gamemaps: gamemaps::GameMaps,
    resources: Mutex<PathBuf>,
    libraries: libraries::Libraries,
    plugins: plugins::Plugins,
    sources: sources::Sources,
    storage: storage_management::Storage,
    friends: friends::Friends,
    updates: updates::Updates,
    operations: Mutex<Vec<(String, Context, bool)>>,
    ended: Condvar,
    closing: AtomicBool,
    lease: Mutex<Option<std::fs::File>>,
}
struct Operation {
    service: Arc<Service>,
    id: String,
}
impl Drop for Operation {
    fn drop(&mut self) {
        if let Ok(mut active) = self.service.operations.lock() {
            active.retain(|(id, _, _)| id != &self.id);
            self.service.ended.notify_all();
        }
    }
}
fn defaults() -> Value {
    json!({"version":1,"gameRoot":"","profiles":[{"id":"default","name":"默认方案","note":"Matcha · 原生 DLL 模组","modIds":[],"pluginIds":[],"launchOptions":""}],"activeProfileId":"default","categories":[{"id":"cat-none","name":"未分类","builtin":true}],"assignments":{},"modMeta":{},"favoriteCollections":[],"favoriteRefs":{},"modOrigins":{},"gameSettings":game_settings::defaults(),"workshopNetwork":workshop_network::Config::default()})
}
pub(super) fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
pub(super) fn array(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}
pub(super) fn object(v: &Value) -> serde_json::Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}
pub(super) fn approved(v: &Value) -> Result<()> {
    if v["approved"] == true && v["source"] == "user" {
        Ok(())
    } else {
        Err(Error::new("confirmation_required", "请确认这次操作。"))
    }
}
pub(super) fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
fn game_process(root: &str, processes: Vec<Value>) -> Option<Value> {
    processes.into_iter().find(|p| {
        game::same_path(
            Path::new(text(p, "path")),
            &Path::new(root).join("left4dead2.exe"),
        ) || quick_test::owned_process(root, p)
    })
}
impl Service {
    pub fn new(data_dir: PathBuf, version: String) -> Result<Arc<Self>> {
        use fs2::FileExt;
        std::fs::create_dir_all(&data_dir)?;
        let lease = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(data_dir.join("service.lock"))?;
        lease
            .try_lock_exclusive()
            .map_err(|_| Error::new("service_busy", "此数据目录正在使用，请先退出对应 Matcha。"))?;
        let core = Core::new(data_dir.clone(), version)?;
        let mut settings = defaults();
        let saved = storage::read_json(&data_dir.join("settings.json"), Value::Null)?;
        if !saved.is_null() {
            if saved["version"] != 1 || saved["profiles"].as_array().is_none_or(Vec::is_empty) {
                return Err(Error::new(
                    "settings_invalid",
                    "Matcha 设置文件格式需要检查；原文件已保留。",
                ));
            }
            settings.as_object_mut().unwrap().extend(object(&saved));
        }
        game_settings::validate(&settings["gameSettings"])?;
        workshop_network::Config::parse(&settings["workshopNetwork"])?;
        let launch = storage::read_json(
            &data_dir.join("launch.json"),
            json!({"version":1,"mode":"modded"}),
        )?;
        if launch["version"] != 1 || !["modded", "clean"].contains(&text(&launch, "mode")) {
            return Err(Error::new(
                "launch_settings_invalid",
                "启动设置格式需要检查。",
            ));
        }
        let tasks = Tasks::new(data_dir.clone())?;
        let managed_storage = storage_management::Storage::new(&data_dir)?;
        let updates = updates::Updates::new(&data_dir)?;
        let service = Arc::new(Self {
            core,
            tasks,
            data_dir,
            settings: Mutex::new(settings),
            mutation: Mutex::new(()),
            mode: Mutex::new(text(&launch, "mode").into()),
            events: Mutex::new(None),
            native: Mutex::new(None),
            gamemaps: gamemaps::GameMaps::default(),
            resources: Mutex::new(if cfg!(debug_assertions) {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .to_owned()
            } else {
                std::env::current_exe()?
                    .parent()
                    .ok_or_else(|| Error::new("resource_path", "无法定位应用资源。"))?
                    .to_owned()
            }),
            libraries: libraries::Libraries::default(),
            plugins: plugins::Plugins::default(),
            sources: sources::Sources::default(),
            storage: managed_storage,
            friends: friends::Friends::default(),
            updates,
            operations: Mutex::default(),
            ended: Condvar::new(),
            closing: AtomicBool::new(false),
            lease: Mutex::new(Some(lease)),
        });
        service.tasks.attach(Arc::downgrade(&service));
        Ok(service)
    }
    pub fn set_events(&self, sink: EventSink) {
        *self.events.lock().expect("events") = Some(sink);
    }
    fn operation(self: &Arc<Self>, ctx: &Context, uses_storage: bool) -> Result<Operation> {
        let mut active = self
            .operations
            .lock()
            .map_err(|_| Error::new("service_poisoned", "服务需要重启。"))?;
        if self.closing.load(Ordering::Acquire) {
            return Err(Error::new("service_closing", "服务正在关闭。"));
        }
        let id = uuid::Uuid::new_v4().to_string();
        active.push((id.clone(), ctx.clone(), uses_storage));
        Ok(Operation {
            service: self.clone(),
            id,
        })
    }
    pub fn set_native(&self, hook: NativeHook) {
        *self.native.lock().expect("native") = Some(hook);
    }
    pub fn start(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        std::thread::spawn(move || loop {
            let Some(s) = weak.upgrade() else {
                break;
            };
            if s.closing.load(Ordering::Acquire) {
                break;
            }
            let ctx = s.updates.context();
            if let Ok(_active) = s.operation(&ctx, true) {
                if !s.storage.moving() {
                    let _ = s.updates.check(&s, false, &ctx);
                }
            }
            drop(s);
            for _ in 0..2400 {
                std::thread::sleep(std::time::Duration::from_millis(250));
                if weak
                    .upgrade()
                    .is_none_or(|s| s.closing.load(Ordering::Acquire))
                {
                    return;
                }
            }
        });
    }
    pub fn set_resources(&self, path: PathBuf) {
        *self.resources.lock().expect("resources") = path;
    }
    pub(super) fn resource(&self, path: &str) -> Result<PathBuf> {
        mod_files::safe_relative(path)?;
        Ok(self
            .resources
            .lock()
            .map_err(|_| Error::new("service_poisoned", "资源目录需要重启。"))?
            .join(path))
    }
    pub fn emit(&self, event: Value) {
        let sink = self.events.lock().ok().and_then(|s| s.clone());
        if let Some(sink) = sink {
            sink(event);
        }
    }
    pub(super) fn native(&self, action: &str, p: Value, ctx: &Context) -> Result<Value> {
        self.native
            .lock()
            .map_err(|_| Error::new("service_poisoned", "桌面服务需要重启。"))?
            .clone()
            .ok_or_else(|| Error::new("desktop_required", "请在桌面应用中执行。"))?(
            action, p, ctx,
        )
    }
    pub fn settings(&self) -> Result<Value> {
        Ok(self
            .settings
            .lock()
            .map_err(|_| Error::new("service_poisoned", "设置需要重启。"))?
            .clone())
    }
    pub(super) fn save(&self, previous: &Value, next: Value, ctx: &Context) -> Result<Value> {
        let reply = self.core.call_native("favorite-settings-save", json!({"dataDir":self.data_dir,"settingsFile":self.data_dir.join("settings.json"),"previous":previous,"next":next,"gameRoot":self.root(previous)?}), Value::Null, ctx)?;
        *self
            .settings
            .lock()
            .map_err(|_| Error::new("service_poisoned", "设置需要重启。"))? =
            reply["settings"].clone();
        if !reply["cleanupError"].is_null() {
            self.emit(json!({"type":"bridge_fault","error":reply["cleanupError"]}));
        }
        Ok(reply["settings"].clone())
    }
    pub(super) fn root(&self, settings: &Value) -> Result<String> {
        if !text(settings, "gameRoot").is_empty() {
            return Ok(text(settings, "gameRoot").into());
        }
        Ok(self.core.call("discover", json!({}))?["games"]
            .as_array()
            .and_then(|g| g.first())
            .map(|g| text(g, "gameRoot").to_owned())
            .unwrap_or_default())
    }
    pub(super) fn require_root(&self, settings: &Value, p: &Value) -> Result<String> {
        let root = self.root(settings)?;
        if root.is_empty() {
            return Err(Error::new("game_root_required", "请先选择游戏目录。"));
        }
        if !text(p, "gameRoot").is_empty()
            && !game::same_path(Path::new(&root), Path::new(text(p, "gameRoot")))
        {
            return Err(Error::new("game_changed", "游戏目录已切换，请重新选择。"));
        }
        Ok(root)
    }
    pub(super) fn scan(
        &self,
        settings: &Value,
        root: &str,
        conflicts: bool,
        ctx: &Context,
    ) -> Result<Value> {
        let key = root.replace('/', "\\").to_lowercase();
        let mut result = self.core.call_native("mod-scan",json!({"gameRoot":root,"names":settings["modNames"][&key],"conflicts":conflicts,"includeSharedFiles":true}),Value::Null,ctx)?;
        for m in result["mods"].as_array_mut().into_iter().flatten() {
            let source = &settings["modSources"][&key][text(m, "id")];
            if source.is_object() {
                for field in ["workshopId", "source"] {
                    if !source[field].is_null() {
                        m[field] = source[field].clone();
                    }
                }
                let basename = Path::new(text(m, "file"))
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy();
                if (m["sourceTitle"] == m["file"] || m["sourceTitle"] == basename.as_ref())
                    && source["title"].is_string()
                {
                    m["sourceTitle"] = source["title"].clone();
                    if settings["modNames"][&key][text(m, "id")].is_null() {
                        m["title"] = source["title"].clone();
                    }
                }
                if m["author"] == "" && source["author"].is_string() {
                    m["author"] = source["author"].clone();
                }
            }
        }
        Ok(result)
    }
    pub fn dispatch(
        self: &Arc<Self>,
        command: &str,
        p: Value,
        confirmation: Value,
        ctx: &Context,
    ) -> Result<Value> {
        if !p.is_object() {
            return Err(Error::new("invalid_argument", "请求参数需要对象。"));
        }
        let mut ctx = ctx.clone();
        if ctx.rate.is_none() {
            ctx.rate = Some(self.tasks.rate.clone());
        }
        let _operation = self.operation(
            &ctx,
            matches!(
                command,
                "dll-updates-check"
                    | "plugin-update-fetch"
                    | "dll-source-download"
                    | "gamemaps-browse"
                    | "gamemaps-detail"
            ),
        )?;
        let ctx = &ctx;
        ctx.check()?;
        if command == "game-status" {
            let root = self.root(&self.settings()?)?;
            let processes = self
                .core
                .call_native("game-processes", json!({}), Value::Null, ctx)?;
            let process = game_process(&root, array(&processes["processes"]));
            return Ok(
                json!({"root":root,"running":process.is_some(),"pid":process.as_ref().map(|p|p["pid"].clone()),"startedAt":process.as_ref().map(|p|p["startedAt"].clone())}),
            );
        }
        if command == "connect-running-server" {
            return launch::connect_running(self, &self.settings()?, &p, &confirmation, ctx);
        }
        if let Some(suffix) = command
            .strip_prefix("community-")
            .filter(|suffix| ["status", "check", "select", "candidates"].contains(suffix))
        {
            let mut input = p.clone();
            input["network"] = if suffix == "candidates" && p.get("config").is_some() {
                json!(workshop_network::Config::parse(&p["config"])?)
            } else {
                self.settings()?["workshopNetwork"].clone()
            };
            return self.core.call_native(
                &format!("workshop-network-{suffix}"),
                input,
                Value::Null,
                ctx,
            );
        }
        if command == "storage-move" {
            approved(&confirmation)?;
            return self.storage.start(self.clone(), &p, ctx);
        }
        if self.storage.pending()
            && !matches!(
                command,
                "snapshot"
                    | "storage-get"
                    | "task-list"
                    | "download-settings-get"
                    | "storage-clean-preview"
            )
            && !Core::handles(command)
        {
            return Err(Error::new("storage_busy", "请先完成下载与缓存搬家。"));
        }
        if Core::handles(command) {
            let result = self.core.call(command, p);
            if result.is_ok() && command.contains("server") {
                self.emit(json!({"type":"servers_changed"}));
            }
            return result;
        }
        if command.starts_with("task-") || command.starts_with("download-settings-") {
            if command == "task-retry" {
                approved(&confirmation)?;
            }
            return self.tasks.call(command, &p);
        }
        if command.starts_with("bilibili-") {
            return self.core.call_native(command, p, confirmation, ctx);
        }
        if matches!(command, "dll-updates-check" | "plugin-update-fetch") {
            return self.updates.call(self, command, &p, &confirmation, ctx);
        }
        if command == "dll-source-download" {
            return self.sources.begin(self, &p, &confirmation, ctx);
        }
        if matches!(command, "gamemaps-browse" | "gamemaps-detail") {
            return self.gamemaps.metadata(self, command, &p, ctx);
        }
        if matches!(
            command,
            "workshop-browse"
                | "workshop-detail"
                | "workshop-resolve"
                | "workshop-preview"
                | "workshop-download"
        ) {
            return self.mod_command(command, &p, &confirmation, &self.settings()?, ctx);
        }
        let _guard = self
            .mutation
            .lock()
            .map_err(|_| Error::new("service_poisoned", "服务需要重启。"))?;
        let settings = self.settings()?;
        let result = self.execute(command, &p, &confirmation, &settings, ctx);
        if result.is_ok()
            && ![
                "snapshot",
                "mod-thumbnail",
                "mod-sounds",
                "mod-sound",
                "game-settings-get",
                "saved-game-settings",
                "workshop-browse",
                "workshop-detail",
                "workshop-preview",
            ]
            .contains(&command)
        {
            self.emit(json!({"type":"objects_changed"}));
        }
        result
    }
    fn execute(
        &self,
        command: &str,
        p: &Value,
        confirmation: &Value,
        settings: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        if command.starts_with("mod-rename-") {
            return self.mod_rename_command(command, p, confirmation, settings, ctx);
        }
        if let Some(result) = recycle::command(self, command, p, confirmation, settings, ctx) {
            return result;
        }
        if let Some(result) = self.friends.call(self, command, p, settings, ctx) {
            return result;
        }
        if let Some(result) = quick_test::command(self, command, p, confirmation, settings, ctx) {
            return result;
        }
        if let Some(result) = launch::command(self, command, p, confirmation, settings, ctx) {
            return result;
        }
        if command.starts_with("storage-") || command.starts_with("cache-") {
            return self
                .storage
                .call(self, command, p, confirmation, settings, ctx);
        }
        if let Some(result) = self
            .libraries
            .call(self, command, p, confirmation, settings, ctx)
        {
            return result;
        }
        if let Some(result) = self
            .sources
            .call(self, command, p, confirmation, settings, ctx)
        {
            return result;
        }
        if let Some(result) = self
            .plugins
            .call(self, command, p, confirmation, settings, ctx)
        {
            return result;
        }
        match command {
            "community-set" => {
                let config = workshop_network::Config::parse(p)?;
                let mut next = settings.clone();
                next["workshopNetwork"] = json!(config);
                self.save(settings, next, ctx)?;
                self.core.call_native(
                    "workshop-network-status",
                    json!({"network":config}),
                    Value::Null,
                    ctx,
                )
            }
            "snapshot" => self.snapshot(settings, ctx),
            "select-game" => {
                let game = game::inspect(Path::new(text(p, "gameRoot")))?;
                let mut next = settings.clone();
                next["gameRoot"] = game["gameRoot"].clone();
                self.save(settings, next, ctx)?;
                self.snapshot(&self.settings()?, ctx)
            }
            "set-launch-mode" => {
                let spec = self.core.call_native(
                    "game-launch-spec",
                    json!({"mode":p["mode"],"settings":settings["gameSettings"],"gameRoot":self.root(settings)?}),
                    Value::Null,
                    ctx,
                )?;
                storage::write_json(
                    &self.data_dir.join("launch.json"),
                    &json!({"version":1,"mode":spec["mode"]}),
                )?;
                *self
                    .mode
                    .lock()
                    .map_err(|_| Error::new("service_poisoned", "启动设置需要重启。"))? =
                    text(&spec, "mode").into();
                Ok(spec)
            }
            "game-settings-get" => self.game_settings_reply(settings, ctx),
            "game-settings-set" => {
                let validated = self.core.call_native(
                    "game-settings-validate",
                    json!({"settings":p}),
                    Value::Null,
                    ctx,
                )?;
                let root = self.root(settings)?;
                if !root.is_empty() {
                    self.core.call_native(
                        "game-settings-write",
                        json!({"gameRoot":root,"settings":validated}),
                        Value::Null,
                        ctx,
                    )?;
                }
                let mut next = settings.clone();
                next["gameSettings"] = validated;
                self.save(settings, next, ctx)?;
                self.game_settings_reply(&self.settings()?, ctx)
            }
            "saved-game-settings" => self.core.call_native(
                command,
                json!({"gameRoot":self.require_root(settings,p)?}),
                Value::Null,
                ctx,
            ),
            "game-settings-import-preview" | "game-settings-import-apply" => {
                if command.ends_with("apply") {
                    approved(confirmation)?;
                }
                let mut params = p.clone();
                params["gameRoot"] = json!(self.require_root(settings, p)?);
                params["settings"] = settings["gameSettings"].clone();
                let reply = self
                    .core
                    .call_native(command, params, confirmation.clone(), ctx)?;
                if command.ends_with("apply") {
                    let mut next = settings.clone();
                    next["gameSettings"] = reply["settings"].clone();
                    self.save(settings, next, ctx)?;
                }
                Ok(reply)
            }
            "reveal-path" => {
                let file = Path::new(text(p, "path"));
                if !file.is_absolute() || !file.exists() {
                    return Err(Error::new("path_missing", "路径已不存在。"));
                }
                self.native("reveal-path", p.clone(), ctx)
            }
            "workshop-open" => {
                let id = text(p, "id");
                if !id.is_empty() && !id.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(Error::new("invalid_argument", "工坊 ID 无效。"));
                }
                self.native("open-url",json!({"url":if id.is_empty(){"https://steamcommunity.com/app/550/workshop/".into()}else{format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")}}),ctx)
            }
            _ => self.mod_command(command, p, confirmation, settings, ctx),
        }
    }
    fn game_settings_reply(&self, settings: &Value, ctx: &Context) -> Result<Value> {
        self.core.call_native(
            "game-settings-preview",
            json!({"settings":settings["gameSettings"],"gameRoot":self.root(settings)?}),
            Value::Null,
            ctx,
        )
    }
    fn snapshot(&self, settings: &Value, ctx: &Context) -> Result<Value> {
        let discovery = self.core.call("discover", json!({}))?;
        let root = self.root(settings)?;
        let mut issues = array(&discovery["issues"]);
        let inspection = if root.is_empty() {
            Value::Null
        } else {
            match game::inspect(Path::new(&root)) {
                Ok(v) => v,
                Err(e) => {
                    issues.push(json!(e));
                    Value::Null
                }
            }
        };
        let (inventory, shared) = if inspection.is_null() {
            (
                json!({"mods":[],"conflicts":[],"issues":[],"writable":false,"addonListPath":""}),
                Vec::new(),
            )
        } else {
            self.scan_with_files(settings, &root, ctx)?
        };
        let mut mods = array(&inventory["mods"]);
        for m in &mut mods {
            let id = text(m, "id").to_owned();
            m["origin"] = settings["modOrigins"][&id].clone();
            m["categoryId"] = settings["assignments"][&id]
                .as_str()
                .map(|s| json!(s))
                .unwrap_or(json!("cat-none"));
        }
        let profiles = profiles::views(settings, &mods);
        let servers = self.core.call("server-state", json!({}))?;
        let mut refs = object(&settings["favoriteRefs"]);
        for r in refs.values_mut() {
            r["missing"] = json!(true);
            if let Ok(file) = self.favorite_path(r) {
                r["absolutePath"] = json!(file);
                let available = if r["referenceKind"] == "folder" {
                    file.is_dir()
                } else {
                    mod_files::regular(&file).is_ok()
                };
                r["missing"] = json!(!available);
                if !available {
                    r["hasThumbnail"] = json!(false);
                }
            }
            r.as_object_mut().map(|o| o.remove("ownedPath"));
        }
        let process = game_process(&root, array(&inspection["processes"]));
        let trash = self.trash(settings, &root, ctx)?;
        let result: Result<Value> = Ok(
            json!({"game":{"installed":!inspection.is_null(),"root":root,"steamId":"550","build":"—","running":process.is_some(),"pid":process.as_ref().map(|p|p["pid"].clone()),"startedAt":process.as_ref().map(|p|p["startedAt"].clone())},
            "launch":self.core.call_native("game-launch-spec",json!({"mode":*self.mode.lock().map_err(|_| Error::new("service_poisoned","启动设置需要重启。"))?,"settings":settings["gameSettings"],"gameRoot":root}),Value::Null,ctx)?,
            "installations":array(&discovery["games"]).into_iter().map(|g|json!({"root":g["gameRoot"],"build":g["build"]})).collect::<Vec<_>>(),
            "runtime":{"installed":inspection["platform"]["status"]=="installed","status":inspection["platform"]["status"].as_str().unwrap_or("absent"),"version":inspection["platform"]["version"].as_str().unwrap_or("—"),"dir":"bin\\l4p","apiVersion":"1","connected":false,"phase":"render-init","pendingOperations":inspection["pendingOperations"]},
            "dxvk":{"installed":!inspection["dxvk"].is_null(),"enabled":false,"version":"—","dll":"","configured":false},"plugins":[],"availablePlugins":[],
            "profiles":profiles,"activeProfileId":settings["activeProfileId"],"categories":settings["categories"],"mods":mods,"modMeta":settings["modMeta"],"favoriteCollections":settings["favoriteCollections"],"favoriteRefs":refs,"trash":trash,
            "conflicts":inventory["conflicts"],"servers":servers["servers"],"serverLayout":servers["serverLayout"],"conflictReviews":{},"modState":{"writable":inventory["writable"],"addonListPath":inventory["addonListPath"]},"tasks":self.tasks.list()?,"capabilities":{"plugins":false,"mods":true,"servers":true,"config":true},"issues":issues,"checkedAt":now()}),
        );
        let mut result: Value = result?;
        let mut grouped = settings.clone();
        mod_collections::auto_group(&mut grouped, &root, &mods);
        result["modCollections"] = grouped["modCollections"][mod_rename::root_key(&root)].clone();

        result["conflictReviews"] =
            conflicts::summaries(settings, &root, &mods, &profiles, &shared)?;
        if array(&inventory["issues"]).is_empty() {
            let mut missing = serde_json::Map::new();
            for profile in &profiles {
                if !text(profile, "modsGameRoot").is_empty()
                    && !game::same_path(Path::new(text(profile, "modsGameRoot")), Path::new(&root))
                {
                    continue;
                }
                let ids = array(&profile["modIds"])
                    .into_iter()
                    .filter(|id| !mods.iter().any(|m| m["id"] == *id))
                    .collect::<Vec<_>>();
                if !ids.is_empty() {
                    missing.insert(text(profile, "id").into(), json!(ids));
                }
            }
            result["modState"]["missingByProfile"] = json!(missing);
        }
        if !inspection.is_null() {
            match libraries::Libraries::snapshot(self, &root, settings) {
                Ok(v) => {
                    result["dxvk"] = v["dxvk"].clone();
                    result["dxvk"]["configured"] = json!(false);
                    result["nativeLibraries"] = v;
                }
                Err(e) => result["issues"].as_array_mut().unwrap().push(json!(e)),
            }
            match libraries::Libraries::plugin_snapshot(self, Path::new(&root), settings) {
                Ok(v) => result["l4nPlugins"] = v,
                Err(e) => result["issues"].as_array_mut().unwrap().push(json!(e)),
            }
        }
        match plugins::Plugins::snapshot(self, &root, ctx) {
            Ok((plugins, available, runtime)) => {
                result["plugins"] = json!(plugins);
                result["availablePlugins"] = json!(available);
                result["capabilities"]["plugins"] = json!(true);
                result["runtime"]["host"] = json!("l4n");
                result["runtime"]["installed"] = json!(matches!(
                    text(&inspection["platform"], "status"),
                    "installed" | "restored"
                ));
                result["runtime"]["connected"] = json!(runtime.as_ref().is_some_and(|r| process
                    .as_ref()
                    .is_some_and(|p| r["result"]["pid"] == p["pid"])));
            }
            Err(e) => result["issues"].as_array_mut().unwrap().push(json!(e)),
        }
        Ok(result)
    }
    pub fn close(&self) {
        self.closing.store(true, Ordering::Release);
        self.updates.close();
        if let Ok(operations) = self.operations.lock() {
            for (_, ctx, _) in operations.iter() {
                ctx.cancelled.store(true, Ordering::Release);
            }
        }
        self.storage.close();
        self.tasks.close();
        if let Ok(mut active) = self.operations.lock() {
            while !active.is_empty() {
                let Ok(next) = self.ended.wait(active) else {
                    return;
                };
                active = next;
            }
        }
        if let Ok(mut lease) = self.lease.lock() {
            lease.take();
        }
    }
    pub(super) fn cache(&self, kind: &str) -> Result<PathBuf> {
        self.storage.cache(&self.data_dir, kind)
    }
    pub(super) fn downloads(&self, kind: &str) -> Result<PathBuf> {
        self.storage.downloads(kind)
    }
    pub fn storage_layout(&self) -> Result<Value> {
        self.storage.layout()
    }
    pub(super) fn run_task(&self, task: &Value, ctx: &Context) -> Result<Value> {
        if task["kind"] == "plugin-update" {
            return self.updates.download(self, &task["request"], ctx);
        }
        if task["kind"] == "dll-source-download" {
            return self.sources.task(self, &task["request"], ctx);
        }
        if task["kind"] == "platform-download" && task["request"]["sourceId"] == "native:l4n" {
            return self.libraries.download(self, &task["request"], ctx);
        }
        if task["request"]["source"] == "gamemaps" {
            return self.gamemaps.download(self, task, ctx);
        }
        self.mod_task(task, ctx)
    }
}
