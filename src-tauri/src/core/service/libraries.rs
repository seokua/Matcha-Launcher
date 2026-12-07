use super::transactions::{self as tx, Plan, Store};
use super::*;
use crate::{game_config, pe::Pe};
use std::{
    collections::HashMap,
    fs,
    time::{Duration, Instant},
};
#[derive(Default)]
pub(super) struct Libraries {
    plans: Mutex<HashMap<String, (Instant, String, Value, Value)>>,
}
const LOADERS: [&str; 4] = [
    "left4dead2.exe",
    "bin/left4neko.dll",
    "left4dead2/bin/game_shader_generic_neko.dll",
    "left4dead2/bin/game_shader_generic_neko",
];
pub(super) fn plugin_id(name: &str) -> String {
    format!(
        "l4n.{}",
        name.to_lowercase()
            .as_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}
fn plugin_name(name: &str) -> Result<()> {
    mod_files::safe_relative(name)?;
    if name.contains(['/', '\\'])
        || !name.to_lowercase().ends_with(".dll")
        || name.eq_ignore_ascii_case("MatchaRuntime.dll")
    {
        return Err(Error::new("l4n_plugin_invalid", "请选择 L4N 子插件 DLL。"));
    }
    Ok(())
}
pub(super) fn supports_launch_toggle(exe: &[u8]) -> bool {
    exe.windows(10).any(|s| s == b"-hide_neko")
        || exe
            .windows(20)
            .any(|s| s == b"-\0h\0i\0d\0e\0_\0n\0e\0k\0o\0")
}
fn launch_enabled(settings: &Value) -> bool {
    !text(&settings["gameSettings"], "extraArgs")
        .split_whitespace()
        .any(|arg| arg.eq_ignore_ascii_case("-hide_neko"))
}
pub(super) fn local_l4n(root: &Path) -> Result<Value> {
    let dll = tx::bytes(root, "bin/left4neko.dll")?;
    let exe = tx::bytes(root, "left4dead2.exe")?;
    let valid = dll.as_ref().is_some_and(|b| {
        Pe::parse(&root.join("bin/left4neko.dll"), b)
            .is_ok_and(|p| p.architecture == "x86" && p.dll)
    });
    let neko = exe.as_ref().is_some_and(|b| {
        b.windows(b"left4neko.dll".len())
            .any(|s| s == b"left4neko.dll")
    });
    let toggle = exe.as_deref().is_some_and(supports_launch_toggle);
    Ok(
        json!({"installed":dll.is_some(),"enabled":valid&&neko,"version":dll.as_deref().and_then(product_version),"supportsLaunchToggle":valid&&neko&&toggle}),
    )
}
fn product_version(b: &[u8]) -> Option<String> {
    let key = "VS_VERSION_INFO\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let at = b.windows(key.len()).position(|s| s == key)?;
    let offset = (at + key.len()).div_ceil(4) * 4;
    let u32at = |at| {
        b.get(at..at + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    };
    if u32at(offset)? != 0xfeef04bd {
        return None;
    }
    let a = u32at(offset + 16)?;
    let z = u32at(offset + 20)?;
    let mut values = vec![a >> 16, a & 65535, z >> 16];
    if z & 65535 != 0 {
        values.push(z & 65535);
    }
    Some(
        values
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join("."),
    )
}
impl Libraries {
    fn catalog(s: &Service) -> Result<Value> {
        let file = s.resource("vendor/native-libraries.json")?;
        mod_files::regular(&file)?;
        let c: Value = serde_json::from_slice(&game_config::read_bounded(&file, 1024 * 1024)?)?;
        let v = text(&c["l4n"], "version");
        if c["schema"] != 1
            || !regex::Regex::new(r"^\d+\.\d+\.\d+$").unwrap().is_match(v)
            || c["l4n"]["folder"] != format!("l4n/{v}")
            || !c["l4n"]["files"].is_array()
        {
            return Err(Error::new(
                "library_package_invalid",
                "组件来源记录需要检查。",
            ));
        }
        for f in array(&c["l4n"]["files"]) {
            let p = f
                .as_str()
                .ok_or_else(|| Error::new("library_package_invalid", "组件文件名无效。"))?;
            mod_files::safe_relative(p)?;
            if ["d3d9.dll", "dxvk_d3d9.dll", "dxvk.conf", "dxvk.dll"]
                .contains(&p.rsplit('/').next().unwrap_or_default())
            {
                return Err(Error::new(
                    "library_package_invalid",
                    "L4N 清单包含渲染入口。",
                ));
            }
        }
        Ok(c)
    }
    fn location(
        s: &Service,
        item: &Value,
    ) -> Result<(Option<PathBuf>, Option<Value>, &'static str)> {
        let cache = s
            .data_dir
            .join("native-libraries")
            .join(text(item, "folder"));
        let mark = cache.join(".matcha-download.json");
        if mark.exists() {
            mod_files::regular(&mark)?;
            let receipt = storage::read_json(&mark, Value::Null)?;
            if receipt["sha256"] == item["sha256"]
                && receipt["files"].is_object()
                && cache.join("bin/left4neko.dll").exists()
            {
                return Ok((Some(cache), Some(receipt), "downloaded"));
            }
        }
        let bundled = s.resource(&format!("vendor/{}", text(item, "folder")))?;
        if bundled.join("bin/left4neko.dll").exists() {
            return Ok((Some(bundled), None, "bundled"));
        }
        Ok((None, None, "missing"))
    }
    fn build(s: &Service, root: &Path, p: &Value) -> Result<Plan> {
        if p["id"] != "l4n" {
            return Err(Error::new(
                "renderer_read_only",
                "渲染入口由游戏管理，Matcha 仅读取版本。",
            ));
        }
        let enabled = p["enabled"]
            .as_bool()
            .ok_or_else(|| Error::new("library_invalid", "请选择 L4N 启停状态。"))?;
        let store = Store::new(&s.data_dir);
        let mut plan = store.plan(root, "l4n")?;
        let c = Self::catalog(s)?;
        let item = &c["l4n"];
        if plan.previous["status"] != "installed" && local_l4n(root)?["enabled"] == true {
            return Err(Error::new(
                "l4n_unmanaged",
                "请先保存配置并还原 Steam 原版 EXE，再由 Matcha 接管 L4N。",
            ));
        }
        if !enabled && plan.previous["status"] != "installed" {
            return Err(Error::new("library_not_installed", "请先安装 L4N。"));
        }
        if enabled {
            let (location, receipt, _) = Self::location(s, item)?;
            let folder = location
                .ok_or_else(|| Error::new("library_package_missing", "请先下载 L4N 整包。"))?;
            let install = plan.previous["status"] != "installed"
                || plan.previous["version"] != item["version"];
            let mut total = 0usize;
            for name in array(&item["files"]) {
                let name = name.as_str().unwrap();
                if !install && !LOADERS.contains(&name) {
                    continue;
                }
                if name == "left4dead2/neko/config.vdf" && tx::bytes(root, name)?.is_some() {
                    continue;
                }
                let b = tx::bytes(&folder, name)?.ok_or_else(|| {
                    Error::new("library_package_missing", format!("组件文件缺失：{name}"))
                })?;
                total += b.len();
                if total > 512 * 1024 * 1024 {
                    return Err(Error::new(
                        "library_package_invalid",
                        "组件解压大小超过限制。",
                    ));
                }
                if let Some(receipt) = &receipt {
                    if receipt["files"][name] != tx::digest(&b) {
                        return Err(Error::new(
                            "library_digest",
                            "缓存文件校验失败，请重新下载。",
                        ));
                    }
                }
                plan.change(root, name, Some(b))?;
            }
            plan.next["version"] = item["version"].clone();
        } else {
            for row in array(&plan.previous["files"]) {
                let relative = text(&row, "path");
                if !LOADERS.contains(&relative) {
                    continue;
                }
                let data = row["original"]
                    .as_str()
                    .map(|expected| {
                        store.stored(
                            text(&plan.previous, "storeId"),
                            text(&row, "backup"),
                            expected,
                        )
                    })
                    .transpose()?;
                plan.change(root, relative, data)?;
            }
        }
        plan.next["status"] = json!("installed");
        plan.next["enabled"] = json!(enabled);
        Ok(plan)
    }
    fn plugin_entries(s: &Service, root: &Path) -> Result<Vec<Value>> {
        let state = Store::new(&s.data_dir).read(root, "l4n-plugins")?;
        let mut entries = state
            .as_ref()
            .map(|s| array(&s["plugins"]))
            .unwrap_or_default();
        let dir = tx::path(root, "bin/neko/plugins/.directory-check", false)?
            .parent()
            .unwrap()
            .to_owned();
        if dir.exists() {
            mod_files::directory(&dir, false, false)?;
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if plugin_name(&name).is_err() {
                    continue;
                }
                let id = plugin_id(&name);
                if entries.iter().any(|p| p["id"] == id) {
                    continue;
                }
                if Pe::open(&entry.path()).is_ok_and(|p| {
                    p.architecture == "x86"
                        && p.dll
                        && p.exports.contains(&"GetL4NPluginInstance".into())
                }) {
                    entries.push(json!({"id":id,"file":name,"enabled":true,"managed":false}));
                }
            }
        }
        entries.sort_by(|a, b| text(a, "id").cmp(text(b, "id")));
        Ok(entries)
    }
    pub(super) fn build_plugin(s: &Service, root: &Path, p: &Value) -> Result<(Plan, Value)> {
        let store = Store::new(&s.data_dir);
        let mut plan = store.plan(root, "l4n-plugins")?;
        if !plan.next["plugins"].is_array() {
            plan.next["plugins"] = json!([]);
        }
        let op = text(p, "operation");
        let mut selected = if op == "import" {
            let file = Path::new(text(p, "file"));
            let name = file
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| Error::new("l4n_plugin_invalid", "文件名无效。"))?;
            plugin_name(name)?;
            let id = plugin_id(name);
            if Self::plugin_entries(s, root)?.iter().any(|v| v["id"] == id) {
                return Err(Error::new("l4n_plugin_exists", "同名子插件已存在。"));
            }
            json!({"id":id,"file":name,"enabled":false,"managed":true})
        } else {
            Self::plugin_entries(s, root)?
                .into_iter()
                .find(|v| v["id"] == p["pluginId"])
                .ok_or_else(|| Error::new("l4n_plugin_missing", "子插件不存在。"))?
        };
        let name = text(&selected, "file").to_owned();
        plugin_name(&name)?;
        let active = format!("bin/neko/plugins/{name}");
        let parked = format!(".matcha-l4n-plugins/disabled/{name}");
        let from = if selected["enabled"] == true {
            &active
        } else {
            &parked
        };
        let to = if selected["enabled"] == true {
            &parked
        } else {
            &active
        };
        let validate = |file: &Path| -> Result<Vec<u8>> {
            Pe::open(file)?.require(true, &["GetL4NPluginInstance"])?;
            game_config::read_bounded(file, 64 * 1024 * 1024)
        };
        match op {
            "import" => {
                if tx::bytes(root, &active)?.is_some() || tx::bytes(root, &parked)?.is_some() {
                    return Err(Error::new("l4n_plugin_exists", "同名插件文件已存在。"));
                }
                plan.change(root, &parked, Some(validate(Path::new(text(p, "file")))?))?;
            }
            "set-enabled" => {
                let on = p["enabled"]
                    .as_bool()
                    .ok_or_else(|| Error::new("l4n_plugin_invalid", "需要启停开关。"))?;
                let b = validate(&tx::path(root, from, false)?)?;
                if on != (selected["enabled"] == true) {
                    if tx::bytes(root, to)?.is_some() {
                        return Err(Error::new("l4n_plugin_conflict", "目标位置已有同名文件。"));
                    }
                    plan.change(root, from, None)?;
                    plan.change(root, to, Some(b))?;
                } else {
                    plan.change(root, from, Some(b))?;
                }
                selected["enabled"] = json!(on);
                selected["managed"] = json!(true);
            }
            "update" | "rollback" | "uninstall" => {
                if selected["managed"] == false {
                    return Err(Error::new("l4n_plugin_unowned", "请选择受管子插件。"));
                }
                if tx::bytes(root, to)?.is_some() {
                    return Err(Error::new("l4n_plugin_conflict", "两处存在同名插件文件。"));
                }
                let replacement = match op {
                    "update" => {
                        let file = Path::new(text(p, "file"));
                        if file.file_name().map(plugin_id_os) != Some(plugin_id(&name)) {
                            return Err(Error::new("l4n_plugin_invalid", "请选择同名新版 DLL。"));
                        }
                        Some(validate(file)?)
                    }
                    "rollback" => Some(store.stored(
                        text(&plan.previous, "storeId"),
                        text(&selected["previousBinary"], "file"),
                        text(&selected["previousBinary"], "hash"),
                    )?),
                    _ => None,
                };
                if replacement.as_ref().is_some_and(|b| {
                    Some(tx::digest(b)) == tx::file_hash(root, from).ok().flatten()
                }) {
                    return Err(Error::new(
                        "l4n_plugin_unchanged",
                        "选中的文件与当前版本相同。",
                    ));
                }
                plan.change(root, from, replacement)?;
            }
            _ => return Err(Error::new("l4n_plugin_invalid", "子插件操作无效。")),
        }
        let id = selected["id"].clone();
        let plugins = plan.next["plugins"].as_array_mut().unwrap();
        plugins.retain(|v| v["id"] != id);
        if op != "uninstall" {
            plugins.push(selected.clone());
        }
        plan.next["status"] = json!("installed");
        plan.next["enabled"] = json!(true);
        plan.next["backupPlugin"] = if ["update", "rollback"].contains(&op) {
            id
        } else {
            Value::Null
        };
        Ok((plan, selected))
    }
    fn preview(&self, root: &str, p: Value, view: Value) -> Result<Value> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut plans = self
            .plans
            .lock()
            .map_err(|_| Error::new("service_poisoned", "组件计划需要重启。"))?;
        plans.retain(|_, (at, _, _, _)| at.elapsed() < Duration::from_secs(900));
        if plans.len() >= 30 {
            return Err(Error::new("plans_busy", "未完成计划过多，请完成现有操作。"));
        }
        plans.insert(id.clone(), (Instant::now(), root.into(), p, view.clone()));
        let mut view = view;
        view["planId"] = json!(id);
        Ok(view)
    }
    pub(super) fn call(
        &self,
        s: &Service,
        command: &str,
        p: &Value,
        confirmation: &Value,
        settings: &Value,
        ctx: &Context,
    ) -> Option<Result<Value>> {
        if ![
            "library-preview",
            "library-apply",
            "library-recover",
            "library-download-preview",
            "library-download",
            "l4n-plugins-list",
            "l4n-plugin-preview",
            "l4n-plugin-apply",
            "l4n-plugin-recover",
        ]
        .contains(&command)
        {
            return None;
        }
        Some((|| {
            let root = s.require_root(settings, p)?;
            let root_path = Path::new(&root);
            match command {
                "library-preview" => {
                    let plan = Self::build(s, root_path, p)?;
                    self.preview(&root, p.clone(), plan.view())
                }
                "l4n-plugin-preview" => {
                    let (plan, selected) = Self::build_plugin(s, root_path, p)?;
                    let mut view = plan.view();
                    view["operation"] = p["operation"].clone();
                    view["plugin"] = selected;
                    view["applies"] = json!("next-launch");
                    self.preview(&root, p.clone(), view)
                }
                "library-apply" | "l4n-plugin-apply" => {
                    approved(confirmation)?;
                    let row = self
                        .plans
                        .lock()
                        .map_err(|_| Error::new("service_poisoned", "组件计划需要重启。"))?
                        .get(text(p, "planId"))
                        .cloned()
                        .ok_or_else(|| Error::new("library_plan_stale", "请重新预览组件操作。"))?;
                    if row.0.elapsed() > Duration::from_secs(900)
                        || !game::same_path(root_path, Path::new(&row.1))
                    {
                        return Err(Error::new("library_plan_stale", "计划已过期或目录已切换。"));
                    }
                    let (plan, view, plugin) = if command == "library-apply" {
                        let plan = Self::build(s, root_path, &row.2)?;
                        let view = plan.view();
                        (plan, view, None)
                    } else {
                        let (plan, plugin) = Self::build_plugin(s, root_path, &row.2)?;
                        let mut view = plan.view();
                        view["operation"] = row.2["operation"].clone();
                        view["plugin"] = plugin.clone();
                        view["applies"] = json!("next-launch");
                        (plan, view, Some(plugin))
                    };
                    if view != row.3 {
                        return Err(Error::new(
                            "library_plan_stale",
                            "预览后的文件或开关已变化。",
                        ));
                    }
                    let mut result = Store::new(&s.data_dir).apply(plan, ctx)?;
                    if let Some(plugin) = plugin {
                        result["pluginId"] = plugin["id"].clone();
                        result["enabled"] = plugin["enabled"].clone();
                        result["applies"] = json!("next-launch");
                    }
                    self.plans.lock().unwrap().remove(text(p, "planId"));
                    Ok(result)
                }
                "library-recover" | "l4n-plugin-recover" => {
                    approved(confirmation)?;
                    Store::new(&s.data_dir).recover(
                        root_path,
                        if command == "l4n-plugin-recover" {
                            "l4n-plugins"
                        } else {
                            text(p, "id")
                        },
                    )
                }
                "library-download-preview" => {
                    if p["id"] != "l4n" {
                        return Err(Error::new("renderer_read_only", "DXVK 由游戏管理。"));
                    }
                    let c = Self::catalog(s)?;
                    let item = &c["l4n"];
                    let view = json!({"id":"l4n","version":item["version"],"url":item["downloadUrl"],"source":item["source"],"sizeBytes":item["sizeBytes"],"sha256":item["sha256"],"target":s.cache("native-libraries")?.join(text(item,"folder"))});
                    self.preview(&root, json!({"download":true}), view)
                }
                "library-download" => {
                    approved(confirmation)?;
                    let row = self
                        .plans
                        .lock()
                        .unwrap()
                        .remove(text(p, "planId"))
                        .ok_or_else(|| Error::new("library_plan_stale", "请重新预览下载。"))?;
                    if row.0.elapsed() > Duration::from_secs(900) || row.2["download"] != true {
                        return Err(Error::new("library_plan_stale", "下载计划已过期。"));
                    }
                    s.tasks.create(
                        "platform-download",
                        json!({"id":"l4n","sourceId":"native:l4n","plan":row.3,"gameRoot":root}),
                        "L4N",
                    )
                }
                "l4n-plugins-list" => Self::plugin_snapshot(s, root_path, settings),
                _ => unreachable!(),
            }
        })())
    }
    pub(super) fn snapshot(s: &Service, root: &str, settings: &Value) -> Result<Value> {
        let c = Self::catalog(s)?;
        let (_, _, availability) = Self::location(s, &c["l4n"])?;
        let mut l4n = json!({"id":"l4n","name":"L4N","availableVersion":c["l4n"]["version"],"source":c["l4n"]["source"],"sourceKind":c["l4n"]["sourceKind"],"features":c["l4n"]["features"],"availability":availability,"installed":false,"enabled":false,"version":null,"pending":false});
        l4n["launchEnabled"] = json!(launch_enabled(settings));
        let mut entries = Vec::new();
        if !root.is_empty() {
            let root = Path::new(root);
            let local = local_l4n(root)?;
            l4n.as_object_mut().unwrap().extend(object(&local));
            let state = Store::new(&s.data_dir).read(root, "l4n")?;
            l4n["unmanaged"] = json!(
                local["installed"] == true
                    && state.as_ref().is_none_or(|s| s["status"] != "installed")
            );
            l4n["pending"] = json!(state.as_ref().is_some_and(|s| s["pending"] == true));
            if let Some(state) = state {
                if state["status"] == "installed" && state["enabled"] == false {
                    l4n["installed"] = json!(true);
                    l4n["version"] = state["version"].clone();
                }
            }
            let version_pattern =
                regex::Regex::new(r"(?i)^(?:v|native-)?\d+\.\d+[a-z0-9.+_-]*$").unwrap();
            for (route, name) in [("default", "d3d9.dll"), ("vulkan", "bin/dxvk_d3d9.dll")] {
                if let Some(b) = tx::bytes(root, name)? {
                    let tag = b"DXVK: \0";
                    let version = b.windows(tag.len()).position(|s| s == tag).and_then(|at| {
                        let value = String::from_utf8_lossy(
                            &b[at + tag.len()..b.len().min(at + tag.len() + 80)],
                        )
                        .split('\0')
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                        version_pattern.is_match(&value).then_some(value)
                    });
                    entries.push(json!({"route":route,"path":name,"kind":if version.is_some(){"dxvk"}else{"unknown"},"version":version}));
                }
            }
        }
        let dxvk = json!({"id":"dxvk","name":"DXVK","readOnly":true,"installed":entries.iter().any(|v|v["kind"]=="dxvk"&&!text(v,"version").starts_with("native-")),"enabled":false,"version":entries.iter().find(|v|v["route"]=="default").map(|v|v["version"].clone()),"entries":entries,"pending":false});
        if availability == "missing" {
            l4n["download"] = json!({"version":c["l4n"]["version"],"url":c["l4n"]["downloadUrl"],"sizeBytes":c["l4n"]["sizeBytes"],"sha256":c["l4n"]["sha256"],"source":c["l4n"]["source"]});
        }
        Ok(json!({"packaged":availability=="bundled","l4n":l4n,"dxvk":dxvk}))
    }
    pub(super) fn plugin_snapshot(s: &Service, root: &Path, settings: &Value) -> Result<Value> {
        let host = local_l4n(root)?["enabled"] == true && launch_enabled(settings);
        let process = crate::processes::game_processes()?
            .into_iter()
            .find(|p| game::same_path(Path::new(text(p, "path")), &root.join("left4dead2.exe")));
        let running = process.is_some();
        let modules = process
            .as_ref()
            .and_then(|p| crate::processes::modules(p).ok());
        let mut plugins = Self::plugin_entries(s, root)?;
        for p in &mut plugins {
            let name = text(p, "file").to_owned();
            let entry = format!("bin/neko/plugins/{name}");
            let parked = format!(".matcha-l4n-plugins/disabled/{name}");
            let active = tx::bytes(root, &entry)?.is_some();
            let parked_exists = tx::bytes(root, &parked)?.is_some();
            let error = active && parked_exists
                || if p["enabled"] == true {
                    !active
                } else {
                    !parked_exists
                };
            p["host"] = json!("l4n");
            p["name"] = json!(name.trim_end_matches(".dll"));
            p["loadKind"] = json!("l4n-sdk");
            p["installed"] = json!(true);
            p["managed"] = json!(p["managed"] != false);
            p["entry"] = json!(entry);
            p["parkedPath"] = json!(parked);
            p["version"] = Value::Null;
            p["runtimeState"] = json!("unobserved");
            let mapped = modules.as_ref().map(|list| {
                list.iter()
                    .any(|m| game::same_path(Path::new(text(m, "path")), &root.join(&entry)))
            });
            let next_enabled = host && p["enabled"] == true;
            p["canRollback"] = json!(p["previousBinary"].is_object());
            let (state, label) = if mapped == Some(true) {
                ("loaded", "已装载")
            } else if error {
                ("failed", "文件状态需要检查")
            } else if p["enabled"] != true {
                ("disabled", "已停用")
            } else if !host {
                ("host-disabled", "随 L4N 停用")
            } else if running {
                ("unobserved", "当前加载情况待确认")
            } else {
                ("pending", "下次启动加载")
            };
            p["loadStatus"] = json!({"state":state,"label":label,"host":"l4n","nextLaunchEnabled":next_enabled,"observed":mapped.is_some(),"mapped":if running{json!(mapped)}else{json!(false)},"initialized":null,"pendingChange":mapped.is_some_and(|v|v!=next_enabled),"applies":"next-launch"});
            if error {
                p["error"] = json!("加载目录和停用目录与记录不符，请保留文件并核对。");
            }
        }
        Ok(
            json!({"hostEnabled":host,"pending":Store::new(&s.data_dir).read(root,"l4n-plugins")?.is_some_and(|v|v["pending"]==true),"plugins":plugins,"issues":[]}),
        )
    }
    pub(super) fn download(&self, s: &Service, request: &Value, ctx: &Context) -> Result<Value> {
        let c = Self::catalog(s)?;
        let item = &c["l4n"];
        let plan = &request["plan"];
        for (key, source) in [
            ("version", "version"),
            ("sha256", "sha256"),
            ("sizeBytes", "sizeBytes"),
            ("url", "downloadUrl"),
        ] {
            if plan[key] != item[source] {
                return Err(Error::new("library_plan_stale", "下载资料已变化。"));
            }
        }
        let size = item["sizeBytes"]
            .as_u64()
            .filter(|n| *n > 0 && *n <= 256 * 1024 * 1024)
            .ok_or_else(|| Error::new("library_source", "组件下载资料需要检查。"))?;
        let base = s.cache("native-libraries")?;
        mod_files::directory(&base, true, false)?;
        let stage = tempfile::Builder::new()
            .prefix(".matcha-native-")
            .tempdir_in(&base)?;
        let archive = stage.path().join("archive.7z");
        let done = network::download(
            text(item, "downloadUrl"),
            &[
                "github.com",
                "release-assets.githubusercontent.com",
                "objects.githubusercontent.com",
                "cdn.steamusercontent.com",
            ],
            &archive,
            size,
            ctx,
        )?;
        if done != size
            || tx::digest(&game_config::read_bounded(&archive, 256 * 1024 * 1024)?)
                != text(item, "sha256")
        {
            return Err(Error::new(
                "library_digest",
                "下载大小或 SHA-256 校验失败。",
            ));
        }
        let tar =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
                .join("System32/tar.exe");
        let names = network::tool(
            &tar,
            &[std::ffi::OsStr::new("-tf"), archive.as_os_str()],
            ctx,
        )?;
        for name in names.lines() {
            mod_files::safe_relative(name.trim_end_matches('/'))?;
        }
        let types = network::tool(
            &tar,
            &[std::ffi::OsStr::new("-tvf"), archive.as_os_str()],
            ctx,
        )?;
        if types.lines().any(|line| !line.starts_with(['-', 'd'])) {
            return Err(Error::new("library_archive", "组件包包含链接或特殊文件。"));
        }
        let out = stage.path().join("payload");
        fs::create_dir(&out)?;
        network::tool(
            &tar,
            &[
                std::ffi::OsStr::new("-xf"),
                archive.as_os_str(),
                std::ffi::OsStr::new("-C"),
                out.as_os_str(),
            ],
            ctx,
        )?;
        let mut files = serde_json::Map::new();
        for file in array(&item["files"]) {
            let name = file.as_str().unwrap();
            let b = tx::bytes(&out, name)?
                .ok_or_else(|| Error::new("library_archive", format!("组件包缺少文件：{name}")))?;
            files.insert(name.into(), json!(tx::digest(&b)));
        }
        tx::tree(&out)?;
        storage::write_json(
            &out.join(".matcha-download.json"),
            &json!({"version":item["version"],"sha256":item["sha256"],"files":files}),
        )?;
        let target = tx::path(
            &base,
            &format!("{}/.matcha-download.json", text(item, "folder")),
            true,
        )?
        .parent()
        .unwrap()
        .to_owned();
        ctx.check()?;
        if target.exists() {
            if fs::read_dir(&target)?.next().is_some() {
                return Err(Error::new(
                    "library_cache_exists",
                    "目标已有组件缓存，已保留。",
                ));
            }
            fs::remove_dir(&target)?;
        }
        fs::rename(out, target)?;
        Ok(json!({"sourceId":"native:l4n"}))
    }
}
fn plugin_id_os(name: &std::ffi::OsStr) -> String {
    plugin_id(&name.to_string_lossy())
}
