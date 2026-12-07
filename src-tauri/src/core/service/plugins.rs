use super::transactions::{self as tx, Plan, Store};
use super::*;
use crate::{game_config, pe::Pe};
use base64::Engine;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{Read, Write},
    time::{Duration, Instant},
};
#[derive(Default)]
pub(super) struct Plugins {
    plans: Mutex<HashMap<String, (Instant, String, Value, Value)>>,
}
pub(super) fn valid_id(id: &str) -> Result<()> {
    mod_files::safe_relative(id)?;
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
        || !id.as_bytes()[0].is_ascii_alphanumeric()
    {
        return Err(Error::new("invalid_id", "组件 ID 需要可移植的小写标识。"));
    }
    Ok(())
}
fn invalid() -> Error {
    Error::new("invalid_manifest", "模组清单格式需要检查。")
}
fn value(field: &Value, v: &Value) -> Result<()> {
    let good = match text(field, "type") {
        "string" => v.as_str().is_some_and(|s| {
            !s.contains('\0')
                && field["maxLength"]
                    .as_u64()
                    .is_none_or(|n| s.chars().count() as u64 <= n)
        }),
        "boolean" => v.is_boolean(),
        "integer" => v.as_i64().is_some() || v.as_u64().is_some(),
        "number" => v.as_f64().is_some_and(f64::is_finite),
        "enum" => v.is_string() && array(&field["options"]).contains(v),
        _ => false,
    };
    if !good
        || v.as_f64().is_some_and(|v| {
            field["minimum"].as_f64().is_some_and(|n| v < n)
                || field["maximum"].as_f64().is_some_and(|n| v > n)
        })
    {
        return Err(Error::new(
            "invalid_parameter",
            "参数类型或范围不符合声明。",
        ));
    }
    Ok(())
}
pub(super) fn parameters(fields: &Value, args: &Value) -> Result<Value> {
    let args = args
        .as_object()
        .ok_or_else(|| Error::new("invalid_parameter", "参数需要对象。"))?;
    let fields = fields.as_object().ok_or_else(invalid)?;
    let mut out = serde_json::Map::new();
    for key in args.keys() {
        if !fields.contains_key(key) {
            return Err(Error::new(
                "invalid_parameter",
                format!("未声明参数：{key}"),
            ));
        }
    }
    for (key, field) in fields {
        if let Some(v) = args.get(key).or_else(|| field.get("default")) {
            value(field, v)?;
            out.insert(key.clone(), v.clone());
        } else if field["required"] == true {
            return Err(Error::new("invalid_parameter", format!("缺少参数：{key}")));
        }
    }
    Ok(json!(out))
}
fn configuration(manifest: &Value, bytes: &[u8]) -> Result<()> {
    let fields = array(&manifest["config"]);
    if fields.is_empty() {
        return Ok(());
    }
    let fields = fields
        .into_iter()
        .map(|f| (text(&f, "id").to_owned(), f))
        .collect::<serde_json::Map<_, _>>();
    let saved: Value = serde_json::from_slice(bytes)?;
    parameters(&json!(fields), &saved)
        .map(|_| ())
        .map_err(|e| Error::new("plugin_config_incompatible", e.message))
}
pub(super) fn manifest(m: &Value) -> Result<Value> {
    if m["schemaVersion"] != 1 || m["apiVersion"] != 1 {
        return Err(Error::new(
            "unsupported_version",
            "清单与 API 版本必须为 1。",
        ));
    }
    valid_id(text(m, "id"))?;
    let version = regex::Regex::new(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$").unwrap();
    if text(m, "name").trim().is_empty()
        || !version.is_match(text(m, "version"))
        || m["architecture"] != "x86"
        || m["phase"] != "render-init"
        || m["entry"] != "plugin.dll"
    {
        return Err(invalid());
    }
    if !m["loadRole"].is_null() && m["loadRole"] != "dependency"
        || !m["loadKind"].is_null() && !matches!(text(m, "loadKind"), "sdk" | "library")
    {
        return Err(invalid());
    }
    for key in ["dependencies", "config", "actions"] {
        if !m[key].is_array() {
            return Err(invalid());
        }
    }
    if m["loadKind"] == "library"
        && (!array(&m["actions"]).is_empty() || !array(&m["config"]).is_empty())
    {
        return Err(invalid());
    }
    let mut deps = HashSet::new();
    for d in array(&m["dependencies"]) {
        valid_id(text(&d, "id"))?;
        if d["id"] == m["id"]
            || !deps.insert(text(&d, "id").to_owned())
            || !version.is_match(text(&d, "version"))
        {
            return Err(invalid());
        }
    }
    fn field(f: &Value) -> Result<()> {
        if !matches!(
            text(f, "type"),
            "string" | "boolean" | "integer" | "number" | "enum"
        ) {
            return Err(invalid());
        }
        if !f["required"].is_null() && !f["required"].is_boolean() {
            return Err(invalid());
        }
        for key in ["minimum", "maximum"] {
            if let Some(v) = f.get(key) {
                if !matches!(text(f, "type"), "integer" | "number")
                    || !v.as_f64().is_some_and(f64::is_finite)
                    || f["type"] == "integer" && !v.is_i64() && !v.is_u64()
                {
                    return Err(invalid());
                }
            }
        }
        if f["minimum"]
            .as_f64()
            .zip(f["maximum"].as_f64())
            .is_some_and(|(min, max)| min > max)
            || f.get("maxLength")
                .is_some_and(|v| f["type"] != "string" || v.as_u64().is_none())
        {
            return Err(invalid());
        }
        if f["type"] == "enum" {
            let options = f["options"]
                .as_array()
                .filter(|v| !v.is_empty())
                .ok_or_else(invalid)?;
            let mut seen = HashSet::new();
            if options
                .iter()
                .any(|v| v.as_str().is_none_or(|s| !seen.insert(s)))
            {
                return Err(invalid());
            }
        }
        if let Some(v) = f.get("default") {
            value(f, v)?;
        }
        Ok(())
    }
    let mut ids = HashSet::new();
    for f in array(&m["config"]) {
        valid_id(text(&f, "id"))?;
        field(&f)?;
        if !ids.insert(text(&f, "id").to_owned())
            || text(&f, "label").trim().is_empty()
            || !matches!(text(&f, "apply"), "immediate" | "next-launch")
            || f.get("default").is_none()
        {
            return Err(invalid());
        }
    }
    ids.clear();
    for a in array(&m["actions"]) {
        valid_id(text(&a, "id"))?;
        if !ids.insert(text(&a, "id").to_owned())
            || text(&a, "label").trim().is_empty()
            || !a["description"].is_string()
            || !matches!(text(&a, "effect"), "read" | "write")
            || !a["requiresConfirmation"].is_boolean()
        {
            return Err(invalid());
        }
        for (k, f) in a["parameters"].as_object().ok_or_else(invalid)? {
            valid_id(k)?;
            field(f)?;
        }
    }
    if let Some(p) = m.get("presentation") {
        if p["schema"] != 1 {
            return Err(invalid());
        }
        for (name, max) in [("summary", 160), ("description", 12000)] {
            if p.get(name)
                .is_some_and(|v| v.as_str().is_none_or(|v| v.chars().count() > max))
            {
                return Err(invalid());
            }
        }
        fn collection(info: &Value) -> Result<()> {
            valid_id(text(info, "id"))?;
            for key in ["title", "author", "summary"] {
                if !info[key]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= 160)
                {
                    return Err(invalid());
                }
            }
            if info
                .get("description")
                .is_some_and(|v| v.as_str().is_none_or(|s| s.chars().count() > 12000))
            {
                return Err(invalid());
            }
            Ok(())
        }
        if let Some(catalog) = p.get("catalog") {
            collection(catalog)?;
            let collections = p["collections"]
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= 128)
                .ok_or_else(invalid)?;
            let mut seen = HashSet::new();
            for c in collections {
                collection(c)?;
                if !seen.insert(text(c, "id")) {
                    return Err(invalid());
                }
            }
        }
        for key in ["tags", "modes"] {
            if p.get(key).is_some_and(|v| {
                !v.as_array().is_some_and(|a| {
                    a.len() <= 32
                        && a.iter()
                            .all(|v| v.as_str().is_some_and(|s| s.chars().count() <= 80))
                })
            }) {
                return Err(invalid());
            }
        }
        for path in assets(p) {
            mod_files::safe_relative(&path)?;
        }
    }
    Ok(m.clone())
}
fn assets(p: &Value) -> HashSet<String> {
    let mut out = HashSet::new();
    fn visit(v: &Value, out: &mut HashSet<String>) {
        match v {
            Value::Object(map) => {
                for (k, v) in map {
                    if ["cover", "image", "src", "poster", "before", "after"].contains(&k.as_str())
                    {
                        if let Some(s) = v.as_str() {
                            if image_extension(s) {
                                out.insert(s.into());
                            }
                        }
                    }
                    visit(v, out);
                }
            }
            Value::Array(a) => {
                for v in a {
                    visit(v, out);
                }
            }
            _ => {}
        }
    }
    visit(p, &mut out);
    out
}
fn image_extension(p: &str) -> bool {
    ["png", "jpg", "jpeg", "webp", "gif"]
        .iter()
        .any(|ext| p.to_lowercase().ends_with(&format!(".{ext}")))
}
fn files(root: &Path) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut total = 0u64;
    for relative in tx::tree(root)? {
        let file = tx::path(root, &relative, false)?;
        let stat = mod_files::regular(&file)?;
        if stat.len() > 256 * 1024 * 1024 {
            return Err(Error::new("archive_limit", "单文件超过 256 MiB。"));
        }
        total += stat.len();
        if total > 2 * 1024 * 1024 * 1024 {
            return Err(Error::new("archive_limit", "包内文件超过 2 GiB。"));
        }
        out.push(
            json!({"path":relative,"bytes":stat.len(),"identity":mod_files::full_stamp(&file)?}),
        );
    }
    Ok(out)
}
pub(super) fn order(inventory: &[Value], enabled: &[String]) -> Result<Vec<String>> {
    fn visit(
        id: &str,
        inventory: &[Value],
        enabled: &[String],
        visiting: &mut HashSet<String>,
        done: &mut Vec<String>,
    ) -> Result<()> {
        if done.iter().any(|s| s == id) {
            return Ok(());
        }
        if !visiting.insert(id.into()) {
            return Err(Error::new("dependency_cycle", "模组依赖存在循环。"));
        }
        let m = inventory
            .iter()
            .find(|v| v["manifest"]["id"] == id)
            .ok_or_else(|| Error::new("dependency_missing", format!("缺少依赖：{id}")))?;
        for d in array(&m["manifest"]["dependencies"]) {
            let name = text(&d, "id");
            if !enabled.iter().any(|s| s == name)
                || inventory
                    .iter()
                    .find(|v| v["manifest"]["id"] == name)
                    .is_none_or(|v| v["manifest"]["version"] != d["version"])
            {
                return Err(Error::new(
                    "dependency_version",
                    format!("依赖未启用或版本不匹配：{name}"),
                ));
            }
            visit(name, inventory, enabled, visiting, done)?;
        }
        visiting.remove(id);
        done.push(id.into());
        Ok(())
    }
    let mut done = Vec::new();
    let mut sorted = enabled.to_owned();
    sorted.sort();
    for id in sorted {
        visit(&id, inventory, enabled, &mut HashSet::new(), &mut done)?;
    }
    Ok(done)
}
// Dependency-only components have no independent switch. Rebuild their closure
// from selected features so that disabling a feature also releases unused deps.
fn selection(inventory: &[Value], wanted: &[String]) -> Result<Vec<String>> {
    fn include(id: &str, inventory: &[Value], ids: &mut Vec<String>) -> Result<()> {
        if ids.iter().any(|v| v == id) {
            return Ok(());
        }
        let plugin = inventory
            .iter()
            .find(|v| v["manifest"]["id"] == id)
            .ok_or_else(|| Error::new("dependency_missing", format!("缺少依赖：{id}")))?;
        ids.push(id.into());
        for dependency in array(&plugin["manifest"]["dependencies"]) {
            include(text(&dependency, "id"), inventory, ids)?;
        }
        Ok(())
    }
    let mut ids = Vec::new();
    for id in wanted {
        let plugin = inventory
            .iter()
            .find(|v| v["manifest"]["id"] == *id)
            .ok_or_else(|| Error::new("dependency_missing", format!("缺少组件：{id}")))?;
        if plugin["manifest"]["loadRole"] != "dependency" {
            include(id, inventory, &mut ids)?;
        }
    }
    order(inventory, &ids)
}
fn selection_change(
    plan: &mut Plan,
    root: &Path,
    inventory: &[Value],
    wanted: &[String],
) -> Result<()> {
    let sorted = selection(inventory, wanted)?;
    plan.change(
        root,
        "bin/l4p/enabled.txt",
        Some(
            sorted
                .iter()
                .map(|id| format!("{id}\n"))
                .collect::<String>()
                .into_bytes(),
        ),
    )
}
pub(super) fn enabled(root: &Path) -> Result<Vec<String>> {
    let bytes = tx::bytes(root, "bin/l4p/enabled.txt")?.unwrap_or_default();
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::new("invalid_enabled_list", "启用清单编码无效。"))?;
    let mut ids = Vec::new();
    for line in text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
    {
        valid_id(line)?;
        if ids.iter().any(|s| s == line) {
            return Err(Error::new("invalid_enabled_list", "启用清单有重复项。"));
        }
        ids.push(line.into());
    }
    Ok(ids)
}
impl Plugins {
    fn verify(s: &Service, directory: &Path, root: &str, ctx: &Context) -> Result<Value> {
        let signed =
            directory.join("release.json").exists() || directory.join("release.p7s").exists();
        if !signed {
            return Ok(
                json!({"state":"unverified","channel":"local","signature":"absent","integrity":"unverified","source":{"visibility":"unknown"},"build":{"status":"unverified"},"behaviorReview":{"status":"pending"}}),
            );
        }
        if root.is_empty() {
            return Err(Error::new(
                "release_trust_policy_required",
                "签名包需要当前游戏的发行信任策略。",
            ));
        }
        let policy = Path::new(root).join("bin/l4p/release-trust.json");
        let program = s.resource("native/build-x86/dist/tools/beacon_verify.exe")?;
        let output = network::tool(
            &program,
            &[
                directory.as_os_str(),
                policy.as_os_str(),
                std::ffi::OsStr::new(""),
            ],
            ctx,
        )?;
        let result: Value = serde_json::from_str(&output)?;
        if result["ok"] != true {
            return Err(Error::new(
                "release_rejected",
                text(&result["error"], "message"),
            ));
        }
        Ok(result["verification"].clone())
    }
    pub(super) fn validate(
        s: &Service,
        directory: &Path,
        root: &str,
        ctx: &Context,
    ) -> Result<Value> {
        mod_files::directory(directory, false, false)?;
        files(directory)?;
        let m: Value =
            serde_json::from_slice(&tx::bytes(directory, "manifest.json")?.ok_or_else(invalid)?)?;
        let m = manifest(&m)?;
        let pe = Pe::open(&directory.join("plugin.dll"))?;
        let pe = pe.require(
            true,
            if m["loadKind"] == "library" {
                &[]
            } else {
                &["L4P_GetPluginApi"]
            },
        )?;
        for file in assets(&m["presentation"]) {
            if tx::bytes(directory, &file)?.is_none() {
                return Err(Error::new(
                    "file_missing",
                    format!("声明的素材缺失：{file}"),
                ));
            }
        }
        let verification = Self::verify(s, directory, root, ctx)?;
        Ok(json!({"directory":directory,"manifest":m,"pe":pe,"verification":verification}))
    }
    pub(super) fn inventory(s: &Service, root: &str, ctx: &Context) -> Result<Vec<Value>> {
        if root.is_empty() {
            return Ok(Vec::new());
        }
        let dir = tx::path(Path::new(root), "bin/l4p/plugins/.directory-check", false)?
            .parent()
            .unwrap()
            .to_owned();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        mod_files::directory(&dir, false, false)?;
        let enabled = enabled(Path::new(root))?;
        let mut out = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let id = entry.file_name().to_string_lossy().into_owned();
            valid_id(&id)?;
            if !entry.path().join("manifest.json").exists() {
                continue;
            }
            let mut p = Self::validate(s, &entry.path(), root, ctx)?;
            if p["manifest"]["id"] != id {
                return Err(Error::new("invalid_manifest", "目录与清单 ID 不一致。"));
            }
            p["enabled"] = json!(enabled.contains(&id));
            Self::adopt_bundled(s, root, &id, ctx)?;
            let ledger = Store::new(&s.data_dir).read(Path::new(root), &format!("plugin:{id}"))?;
            p["managed"] = json!(ledger.is_some());
            p["canRollback"] = json!(ledger.is_some_and(|v| v["previousPackage"].is_object()));
            out.push(p);
        }
        let load = order(&out, &enabled)?;
        for p in &mut out {
            p["loadOrder"] = json!(load
                .iter()
                .position(|id| p["manifest"]["id"] == *id)
                .map(|n| n as i64)
                .unwrap_or(-1));
        }
        Ok(out)
    }
    pub(super) fn plan_plugin(s: &Service, root: &str, p: &Value, ctx: &Context) -> Result<Plan> {
        let source = Path::new(text(p, "pluginDirectory"));
        let validated = Self::validate(s, source, root, ctx)?;
        let screening = Self::screen(s, source, root, ctx)?;
        allow_screen(&screening)?;
        let id = text(&validated["manifest"], "id");
        Self::adopt_bundled(s, root, id, ctx)?;
        let store = Store::new(&s.data_dir);
        let root_path = Path::new(root);
        let mut plan = store.plan(root_path, &format!("plugin:{id}"))?;
        let update = p["operation"] == "update";
        if update != (plan.previous["status"] == "installed") {
            return Err(Error::new(
                if update {
                    "plugin_missing"
                } else {
                    "plugin_exists"
                },
                "模组安装状态已变化，请重新核对。",
            ));
        }
        let dest = format!("bin/l4p/plugins/{id}");
        let existing = tx::path(root_path, &format!("{dest}/manifest.json"), false)?
            .parent()
            .unwrap()
            .to_owned();
        let retained_config = !update
            && plan.previous["storeId"].is_string()
            && plan.previous["revision"].is_string()
            && existing.exists()
            && tx::tree(&existing)?
                .iter()
                .all(|name| name == "config.json");
        if !update && existing.exists() && !retained_config {
            return Err(Error::new("plugin_unowned", "同名目录已存在，原目录保留。"));
        }
        let names = tx::tree(source)?;
        let new_names: HashSet<_> = names.iter().cloned().collect();
        for old in array(&plan.previous["files"]) {
            let relative = text(&old, "path");
            if let Some(local) = relative.strip_prefix(&format!("{dest}/")) {
                if !new_names.contains(local) && local != "config.json" {
                    plan.change(root_path, relative, None)?;
                }
            }
        }
        for name in names {
            if [".l4p-package.json", "platform-state.json"].contains(&name.as_str()) {
                return Err(Error::new("invalid_package", "导入包包含保留的归属标记。"));
            }
            if (update || retained_config)
                && name == "config.json"
                && tx::bytes(root_path, &format!("{dest}/{name}"))?.is_some()
            {
                let bytes = tx::bytes(root_path, &format!("{dest}/{name}"))?.ok_or_else(invalid)?;
                configuration(&validated["manifest"], &bytes)?;
                plan.change(root_path, &format!("{dest}/{name}"), Some(bytes))?;
                continue;
            }
            let b = tx::bytes(source, &name)?.ok_or_else(invalid)?;
            plan.change(root_path, &format!("{dest}/{name}"), Some(b))?;
        }
        let marker = json!({"platform":"l4p","transactionId":uuid::Uuid::new_v4().to_string(),"pluginId":id,"releaseSha256":validated["verification"]["releaseSha256"]});
        if !update {
            plan.change(
                root_path,
                &format!("{dest}/.l4p-package.json"),
                Some(serde_json::to_vec(&marker)?),
            )?;
        }
        plan.next["status"] = json!("installed");
        plan.next["manifest"] = validated["manifest"].clone();
        plan.next["version"] = validated["manifest"]["version"].clone();
        let wanted = enabled(root_path)?;
        plan.next["enabled"] = json!(wanted.iter().any(|v| v == id));
        if update {
            let mut inventory = Self::inventory(s, root, ctx)?;
            let current = inventory
                .iter_mut()
                .find(|v| v["manifest"]["id"] == id)
                .ok_or_else(invalid)?;
            current["manifest"] = validated["manifest"].clone();
            selection_change(&mut plan, root_path, &inventory, &wanted)?;
        }
        plan.next["recordPrevious"] = json!(update);
        if !new_names.contains("config.json") {
            if let Some(bytes) = tx::bytes(root_path, &format!("{dest}/config.json"))? {
                configuration(&validated["manifest"], &bytes)?;
                plan.change(root_path, &format!("{dest}/config.json"), Some(bytes))?;
            }
        }
        plan.next["verification"] = validated["verification"].clone();
        Ok(plan)
    }
    fn adopt_bundled(s: &Service, root: &str, id: &str, ctx: &Context) -> Result<()> {
        let root = Path::new(root);
        let store = Store::new(&s.data_dir);
        if store.read(root, &format!("plugin:{id}"))?.is_some() {
            return Ok(());
        }
        let Some(runtime) = store
            .read(root, "flare-runtime")?
            .filter(|r| r["status"] == "installed" && r["pending"] != true)
        else {
            return Ok(());
        };
        let prefix = format!("bin/l4p/plugins/{id}/");
        let tracked = array(&runtime["files"])
            .into_iter()
            .filter(|f| text(f, "path").starts_with(&prefix))
            .collect::<Vec<_>>();
        if tracked.is_empty() {
            return Ok(());
        }
        // The committed runtime transaction is the ownership evidence. Adoption
        // never accepts an arbitrary matching directory or an upstream package.
        if crate::processes::game_running()? {
            return Ok(());
        }
        let manifest_path = format!("{prefix}manifest.json");
        let m: Value =
            serde_json::from_slice(&tx::bytes(root, &manifest_path)?.ok_or_else(invalid)?)?;
        let m = manifest(&m)?;
        let mut plan = store.plan(root, &format!("plugin:{id}"))?;
        for f in tracked {
            let name = text(&f, "path");
            let data = tx::bytes(root, name)?.ok_or_else(invalid)?;
            if f["hash"] != tx::digest(&data) {
                return Err(Error::new(
                    "plugin_external_change",
                    "内置模组有外部修改，原文件已保留。",
                ));
            }
            plan.change(root, name, Some(data))?;
        }
        for f in plan.next["files"].as_array_mut().unwrap() {
            f["original"] = Value::Null;
            f["backup"] = Value::Null;
        }
        let marker = json!({"platform":"l4p","pluginId":id,"transactionId":uuid::Uuid::new_v4().to_string(),"runtimeStoreId":runtime["storeId"]});
        plan.change(
            root,
            &format!("{prefix}.l4p-package.json"),
            Some(serde_json::to_vec(&marker)?),
        )?;
        plan.next["status"] = json!("installed");
        plan.next["manifest"] = m.clone();
        plan.next["version"] = m["version"].clone();
        plan.next["enabled"] = json!(enabled(root)?.iter().any(|v| v == id));
        store.apply(plan, ctx)?;
        Ok(())
    }
    fn runtime_plan(s: &Service, root: &str, ctx: &Context) -> Result<Plan> {
        let root_path = Path::new(root);
        tx::idle(root_path)?;
        if libraries::local_l4n(root_path)?["enabled"] != true {
            return Err(Error::new("l4n_required", "请先启用 L4N。"));
        }
        let mut plan = Store::new(&s.data_dir).plan(root_path, "flare-runtime")?;
        if root_path.join("bin/l4p").exists() {
            return Err(Error::new(
                "existing_platform",
                "bin/l4p 已存在，保留原目录。",
            ));
        }
        let dist = s.resource("native/build-x86/dist")?;
        let bridge = tx::bytes(&dist, "bin/neko/plugins/MatchaRuntime.dll")?
            .ok_or_else(|| Error::new("distribution_missing", "随包运行时插件缺失。"))?;
        Pe::parse(&dist.join("bin/neko/plugins/MatchaRuntime.dll"), &bridge)?
            .require(true, &["GetL4NPluginInstance"])?;
        Pe::open(&dist.join("bin/l4p/l4p_runtime.dll"))?
            .require(true, &["L4P_RuntimeInitialize", "L4P_RuntimeFactoryReady"])?;
        let source = dist.join("bin/l4p");
        let mut plugins = serde_json::Map::new();
        for name in tx::tree(&source)? {
            ctx.check()?;
            if name == "platform-state.json" || name.starts_with("backups/") {
                return Err(Error::new("invalid_distribution", "分发目录包含保留路径。"));
            }
            if name.ends_with("/manifest.json") {
                let file = source.join(&name);
                let p = Self::validate(s, file.parent().unwrap(), root, ctx)?;
                plugins.insert(
                    text(&p["manifest"], "id").into(),
                    json!({"version":p["manifest"]["version"],"installedAt":now()}),
                );
            }
            plan.change(
                root_path,
                &format!("bin/l4p/{name}"),
                tx::bytes(&source, &name)?,
            )?;
        }
        let hash = tx::digest(&bridge);
        plan.change(
            root_path,
            "bin/l4p/backups/MatchaRuntime.dll",
            Some(bridge.clone()),
        )?;
        if tx::bytes(root_path, "bin/neko/plugins/MatchaRuntime.dll")?.is_some() {
            return Err(Error::new("existing_bridge", "同名 L4N 插件已存在。"));
        }
        plan.change(
            root_path,
            "bin/neko/plugins/MatchaRuntime.dll",
            Some(bridge),
        )?;
        let state = json!({"platform":"l4p","schemaVersion":2,"version":"0.4.0","gameRoot":root,"status":"installed","installedAt":now(),"bridgeSha256":hash,"plugins":plugins});
        plan.change(
            root_path,
            "bin/l4p/platform-state.json",
            Some(serde_json::to_vec(&state)?),
        )?;
        plan.next["status"] = json!("installed");
        plan.next["enabled"] = json!(true);
        plan.next["version"] = json!("0.4.0");
        Ok(plan)
    }
    fn preview(&self, root: &str, input: Value, view: Value) -> Result<Value> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut plans = self
            .plans
            .lock()
            .map_err(|_| Error::new("service_poisoned", "DLL 计划需要重启。"))?;
        plans.retain(|_, (at, _, _, _)| at.elapsed() < Duration::from_secs(900));
        if plans.len() >= 30 {
            return Err(Error::new("plans_busy", "未完成 DLL 计划过多。"));
        }
        plans.insert(
            id.clone(),
            (Instant::now(), root.into(), input, view.clone()),
        );
        let mut value = view;
        value["planId"] = json!(id);
        value["id"] = json!(id);
        value["gameRoot"] = json!(root);
        Ok(value)
    }
    pub(super) fn inspect(
        &self,
        s: &Service,
        source: &Path,
        settings: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        if !source.is_absolute() {
            return Err(Error::new("intake_invalid", "需要完整来源路径。"));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let base = s.cache("dll-intake")?;
        mod_files::directory(&base, true, false)?;
        let stage = tempfile::Builder::new()
            .prefix(".matcha-intake-")
            .tempdir_in(&base)?;
        let original = stage.path().join("original");
        fs::create_dir(&original)?;
        let result = (|| {
            let stat = fs::symlink_metadata(source)?;
            if stat.is_dir() {
                for name in tx::tree(source)? {
                    let target = tx::path(&original, &name, true)?;
                    mod_files::copy_exclusive(&source.join(name), &target, ctx)?;
                }
            } else if source
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
            {
                extract(source, &original, ctx)?;
            } else if source
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
            {
                let name = source.file_name().unwrap();
                mod_files::copy_exclusive(source, &original.join(name), ctx)?;
            } else {
                return Err(Error::new(
                    "archive_format",
                    "标准包导入使用 ZIP 或文件夹。",
                ));
            }
            let all = files(&original)?;
            let manifests = all
                .iter()
                .filter(|f| text(f, "path").rsplit('/').next() == Some("manifest.json"))
                .collect::<Vec<_>>();
            let mut record = json!({"owner":"matcha-dll-intake","id":id,"intakeId":id,"source":source,"files":all,"issues":[],"outcome":"unsupported-package","manifest":null,"host":null});
            let root = s.root(settings)?;
            if manifests.len() == 1 {
                let relative = Path::new(text(manifests[0], "path"))
                    .parent()
                    .unwrap_or(Path::new(""));
                let directory = original.join(relative);
                match Self::validate(s, &directory, &root, ctx) {
                    Ok(p) => {
                        let screening = Self::screen(s, &directory, &root, ctx)?;
                        record["screening"] = screening.clone();
                        record["manifest"] = p["manifest"].clone();
                        record["host"] = json!("flare");
                        if screening["tier"] != "blocked" {
                            record["outcome"] = json!("sdk-ready");
                            record["candidate"] = json!({"id":uuid::Uuid::new_v4().to_string(),"relative":format!("original/{}",relative.to_string_lossy().replace('\\',"/")),"files":files(&directory)?,"host":"flare"});
                        } else {
                            record["outcome"] = json!("rejected");
                            record["issues"] = json!([{"code":"dll_screen_blocked","message":"危险筛查阻止了此包。"}]);
                        }
                    }
                    Err(e) => {
                        record["issues"] = json!([e]);
                        record["screening"] = Self::screen(s, &directory, &root, ctx)?;
                    }
                }
            } else if manifests.is_empty()
                && all.len() == 1
                && text(&all[0], "path").to_lowercase().ends_with(".dll")
            {
                let name = text(&all[0], "path");
                let pe = Pe::open(&original.join(name))?;
                let screening = Self::screen(s, &original, &root, ctx)?;
                record["screening"] = screening.clone();
                if pe.architecture == "x86"
                    && pe.dll
                    && pe.exports.contains(&"GetL4NPluginInstance".into())
                    && screening["tier"] != "blocked"
                    && !name.eq_ignore_ascii_case("MatchaRuntime.dll")
                {
                    let filename = Path::new(name)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .ok_or_else(invalid)?;
                    record["host"] = json!("l4n");
                    record["outcome"] = json!("sdk-ready");
                    record["manifest"] = json!({"id":libraries::plugin_id(filename),"name":filename,"version":"","dependencies":[]});
                    record["candidate"] = json!({"id":uuid::Uuid::new_v4().to_string(),"relative":"original","file":name,"files":files(&original)?,"host":"l4n"});
                } else {
                    record["issues"] = json!([{"code":"plugin_package_incomplete","message":"请选择完整 SDK 包或 x86 L4N 子插件。"}]);
                }
            } else {
                record["issues"] = json!([{"code":"manifest_missing","message":"需要一个完整标准 SDK 包及唯一 manifest.json。"}]);
                record["screening"] = Self::screen(s, &original, &root, ctx)?;
            }
            Ok(record)
        })();
        ctx.check()?;
        let record = match result {
            Ok(v) => v,
            Err(e) => {
                json!({"owner":"matcha-dll-intake","id":id,"source":source,"files":[],"issues":[e],"outcome":"rejected"})
            }
        };
        storage::write_json(&stage.path().join("state.json"), &record)?;
        let final_dir = base.join(&id);
        fs::rename(stage.path(), &final_dir)?;
        let _ = stage.keep();
        Self::intake_view(&record, &final_dir)
    }
    pub(super) fn origin(
        &self,
        s: &Service,
        id: &str,
        source: Value,
        download: &Path,
    ) -> Result<()> {
        let (folder, mut record) = Self::record(s, id)?;
        record["sourceContext"] = json!({"source":source});
        record["download"] = json!(download);
        storage::write_json(&folder.join("state.json"), &record)
    }
    fn complete_intake(s: &Service, input: &Value, id: &str) -> Result<()> {
        let (folder, mut record) = Self::record(s, text(input, "intakeId"))?;
        let source = record["sourceContext"]["source"].clone();
        if source.is_object() {
            let file = s.data_dir.join("plugin-overlays.json");
            let mut rows = storage::read_json(&file, json!({}))?;
            rows[id]["source"] = source.clone();
            rows[id]["publisher"] = source["publisher"].clone();
            rows[id]["updatedAt"] = json!(now());
            storage::write_json(&file, &rows)?;
        }
        record["completedAt"] = json!(now());
        storage::write_json(&folder.join("state.json"), &record)?;
        storage_management::mark_completed(s, "dll-intake", &folder)?;
        let download = Path::new(text(&record, "download"));
        if download.starts_with(s.cache("dll-sources")?) {
            if let Some(parent) = download.parent() {
                storage_management::mark_completed(s, "dll-sources", parent)?;
            }
        }
        Ok(())
    }
    fn record(s: &Service, id: &str) -> Result<(PathBuf, Value)> {
        uuid::Uuid::parse_str(id).map_err(|_| Error::new("intake_invalid", "暂存 ID 无效。"))?;
        let folder = s.cache("dll-intake")?.join(id);
        mod_files::directory(&folder, false, false)?;
        let file = folder.join("state.json");
        mod_files::regular(&file)?;
        let record = storage::read_json(&file, Value::Null)?;
        if record["owner"] != "matcha-dll-intake" || record["id"] != id {
            return Err(Error::new("intake_invalid", "暂存记录需要检查。"));
        }
        Ok((folder, record))
    }
    fn intake_view(r: &Value, folder: &Path) -> Result<Value> {
        let mut v = json!({"intakeId":r["id"],"outcome":r["outcome"],"source":r["source"],"manifest":r["manifest"],"host":r["host"],"screening":r["screening"],"files":r["files"],"issues":r["issues"]});
        if r["candidate"].is_object() {
            let relative = text(&r["candidate"], "relative").trim_end_matches('/');
            let directory = tx::path(folder, &format!("{relative}/manifest.json"), false)?
                .parent()
                .unwrap()
                .to_owned();
            v["candidateId"] = r["candidate"]["id"].clone();
            v["preparedDirectory"] = json!(directory);
            v["candidateFiles"] = r["candidate"]["files"].clone();
        }
        Ok(v)
    }
    fn candidate(s: &Service, p: &Value) -> Result<(Value, PathBuf)> {
        let (folder, r) = Self::record(s, text(p, "intakeId"))?;
        if r["candidate"]["id"] != p["candidateId"] {
            return Err(Error::new("intake_stale", "候选包已变化。"));
        }
        let relative = text(&r["candidate"], "relative").trim_end_matches('/');
        if !relative.starts_with("original") {
            return Err(Error::new("intake_invalid", "候选包路径需要检查。"));
        }
        let directory = tx::path(&folder, &format!("{relative}/manifest.json"), false)?
            .parent()
            .unwrap()
            .to_owned();
        if json!(files(&directory)?) != r["candidate"]["files"] {
            return Err(Error::new("intake_stale", "确认前暂存文件已变化。"));
        }
        Ok((r, directory))
    }
    fn l4n_plan(s: &Service, root: &Path, input: &Value) -> Result<(Plan, Value)> {
        let (record, directory) = Self::candidate(s, input)?;
        if record["host"] != "l4n" {
            return Err(Error::new("intake_stale", "候选宿主已变化。"));
        }
        let file = tx::path(&directory, text(&record["candidate"], "file"), false)?;
        libraries::Libraries::build_plugin(
            s,
            root,
            &json!({"operation":if input["operation"]=="update"{"update"}else{"import"},"pluginId":record["manifest"]["id"],"file":file}),
        )
    }
    fn screen(s: &Service, directory: &Path, root: &str, ctx: &Context) -> Result<Value> {
        let verification = Self::verify(s, directory, root, ctx)
            .unwrap_or_else(|e| json!({"state":"rejected","error":e}));
        let mut findings = Vec::new();
        let mut hashes = Vec::new();
        for f in files(directory)? {
            ctx.check()?;
            let name = text(&f, "path");
            if !name.to_lowercase().ends_with(".dll") {
                continue;
            }
            let b = tx::bytes(directory, name)?.ok_or_else(invalid)?;
            hashes.push(json!({"path":name,"sha256":tx::digest(&b)}));
            findings.extend(static_screen(&b).into_iter().map(|mut v| {
                v["file"] = json!(name);
                v
            }));
        }
        if verification["state"] == "rejected" {
            findings.push(json!({"rule":"SIG001","severity":"block","category":"signature","title":"签名包核验失败"}));
        }
        if let Some(credential) = findings
            .iter()
            .find(|f| f["category"] == "credential" && f["severity"] == "review")
        {
            if findings
                .iter()
                .any(|f| f["category"] == "network" && f["file"] != credential["file"])
            {
                findings.push(json!({"rule":"CRED002","severity":"block","category":"credential","title":"同包 DLL 同时涉及账户资料和联网","file":credential["file"]}));
            }
        }
        let tier = if findings.iter().any(|f| f["severity"] == "block") {
            "blocked"
        } else {
            let signed = verification["state"] == "verified-development"
                && verification["signature"] == "verified"
                && verification["integrity"] == "verified";
            if signed && !hashes.is_empty() && !findings.iter().any(|f| f["severity"] == "review") {
                if matches!(
                    text(&verification["source"], "visibility"),
                    "private" | "closed"
                ) {
                    "closed"
                } else {
                    let policy = if root.is_empty() {
                        Value::Null
                    } else {
                        storage::read_json(
                            &Path::new(root).join("bin/l4p/release-trust.json"),
                            Value::Null,
                        )?
                    };
                    if verification["source"]["visibility"] == "public"
                        && array(&policy["reviewedReleases"]).iter().any(|r| {
                            r["releaseSha256"] == verification["releaseSha256"]
                                && r["commit"] == verification["source"]["commit"]
                                && r["independentlyReproduced"] == true
                                && r["maintainerReviewed"] == true
                        })
                    {
                        "verified"
                    } else {
                        "unverified"
                    }
                }
            } else {
                "unverified"
            }
        };
        Ok(
            json!({"tier":tier,"rulesVersion":"1.0","checkedAt":now(),"findings":findings,"files":hashes,"verification":verification,"fingerprint":tx::digest(&serde_json::to_vec(&findings)?)}),
        )
    }
    pub(super) fn snapshot(
        s: &Service,
        root: &str,
        ctx: &Context,
    ) -> Result<(Vec<Value>, Vec<Value>, Option<Value>)> {
        let installed = Self::inventory(s, root, ctx)?;
        let overlays = storage::read_json(&s.data_dir.join("plugin-overlays.json"), json!({}))?;
        let running = crate::processes::game_processes()?
            .iter()
            .find(|p| {
                !root.is_empty()
                    && game::same_path(
                        Path::new(text(p, "path")),
                        &Path::new(root).join("left4dead2.exe"),
                    )
            })
            .cloned();
        let runtime = running.as_ref().and_then(|p| {
            runtime_request(
                p["pid"].as_u64()? as u32,
                json!({"type":"status"}),
                &Context::default(),
            )
            .ok()
        });
        let modules = running
            .as_ref()
            .and_then(|p| crate::processes::modules(p).ok());
        let mut plugins = Vec::new();
        for p in installed {
            let mut v = p["manifest"].clone();
            let id = text(&v, "id").to_owned();
            v["host"] = json!("flare");
            v["installed"] = json!(true);
            v["enabled"] = p["enabled"].clone();
            v["loadOrder"] = p["loadOrder"].clone();
            v["verification"] = p["verification"].clone();
            v["managed"] = p["managed"].clone();
            v["update"] = s.updates.offer(root, &p, &overlays[&id]);
            v["canRollback"] = p["canRollback"].clone();
            v["directory"] = p["directory"].clone();
            v["api"] = json!("1");
            v["file"] = v["entry"].clone();
            v["screening"] = Self::screen(s, Path::new(text(&p, "directory")), root, ctx)?;
            v["source"] = overlays[&id]["source"].clone();
            v["author"] = v["author"].as_str().map(|a| json!(a)).unwrap_or(json!(""));
            for (k, value) in object(&overlays[&id]["fields"]) {
                if value.as_str().is_some_and(|v| v.trim().is_empty())
                    || value.as_array().is_some_and(Vec::is_empty)
                {
                    continue;
                }
                if matches!(k.as_str(), "name" | "author") {
                    v[&k] = value;
                } else {
                    if !v["presentation"].is_object() {
                        v["presentation"] = json!({"schema":1});
                    }
                    v["presentation"][&k] = value;
                }
                v["provenance"]["fields"][&k] = json!("user");
            }
            let observed = runtime.as_ref().and_then(|r| {
                array(&r["result"]["plugins"])
                    .into_iter()
                    .find(|p| p["id"] == id)
            });
            let mapped = modules.as_ref().map(|modules| {
                modules.iter().any(|m| {
                    game::same_path(
                        Path::new(text(m, "path")),
                        &Path::new(root)
                            .join("bin/l4p/plugins")
                            .join(&id)
                            .join("plugin.dll"),
                    )
                })
            });
            let state =
                observed
                    .as_ref()
                    .map(|p| text(p, "state"))
                    .unwrap_or(if mapped == Some(true) {
                        "loaded"
                    } else if p["enabled"] != true {
                        "disabled"
                    } else if running.is_some() {
                        "unobserved"
                    } else {
                        "pending"
                    });
            v["runtimeState"] = json!(state);
            v["loadStatus"] = json!({"state":state,"label":match state{"initialized"=>"初始化完成","loaded"=>"已装载","disabled"=>"已停用","failed"=>"加载失败","pending"=>"下次启动加载",_=>if mapped==Some(false){"本局未见加载"}else{"当前加载情况待确认"}},"host":"flare","nextLaunchEnabled":p["enabled"],"observed":observed.is_some()||mapped.is_some(),"mapped":observed.as_ref().map(|p|p["mapped"].clone()).unwrap_or(json!(mapped)),"initialized":observed.as_ref().map(|p|p["state"]=="initialized"),"pendingChange":running.is_some()&&mapped.is_some_and(|v|json!(v)!=p["enabled"]),"applies":"next-launch"});
            plugins.push(v);
        }
        let mut available = Vec::new();
        let bundled = s.resource("native/build-x86/dist/bin/l4p/plugins")?;
        if bundled.exists() {
            mod_files::directory(&bundled, false, false)?;
            for e in fs::read_dir(&bundled)? {
                let e = e?;
                if !e.path().is_dir() {
                    continue;
                }
                if let Ok(p) = Self::validate(s, &e.path(), root, ctx) {
                    let mut v = p["manifest"].clone();
                    v["host"] = json!("flare");
                    v["installed"] = json!(false);
                    v["enabled"] = json!(false);
                    v["packageDirectory"] = json!(e.path());
                    v["runtimeState"] = json!("available");
                    v["loadStatus"] = json!({"state":"available","label":"未安装"});
                    v["verification"] = p["verification"].clone();
                    if !plugins.iter().any(|p| p["id"] == v["id"]) {
                        available.push(v);
                    }
                }
            }
        }
        Ok((plugins, available, runtime))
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
            "plan-install",
            "apply-install",
            "restore",
            "resume-runtime",
            "recover",
            "validate-plugin",
            "install-plugin",
            "update-plugin",
            "set-plugin-enabled",
            "plugin-maintenance-preview",
            "plugin-maintenance-apply",
            "plugin-intake-inspect",
            "plugin-intake-details",
            "plugin-intake-import-preview",
            "plugin-intake-import",
            "plugin-overlay-save",
            "plugin-cover",
            "plugin-asset",
            "dll-screen",
            "invoke",
        ]
        .contains(&command)
        {
            return None;
        }
        Some((|| {
            let root = s.root(settings)?;
            let root_path = Path::new(&root);
            match command {
                "plan-install" => {
                    s.require_root(settings, p)?;
                    let plan = Self::runtime_plan(s, &root, ctx)?;
                    let mut view = plan.view();
                    view["changes"] = json!(plan
                        .changes
                        .iter()
                        .map(|c| c.path.clone())
                        .collect::<Vec<_>>());
                    self.preview(&root, json!({"runtime":true}), view)
                }
                "apply-install" | "plugin-intake-import" | "plugin-maintenance-apply" => {
                    approved(confirmation)?;
                    s.require_root(settings, p)?;
                    let (at, planned_root, input, view) = self
                        .plans
                        .lock()
                        .map_err(|_| Error::new("service_poisoned", "计划需要重启。"))?
                        .get(text(p, "planId"))
                        .cloned()
                        .ok_or_else(|| Error::new("stale_plan", "请重新预览。"))?;
                    if at.elapsed() > Duration::from_secs(900)
                        || !game::same_path(root_path, Path::new(&planned_root))
                    {
                        return Err(Error::new("stale_plan", "计划已过期或目录已切换。"));
                    }
                    let l4n = input["l4n"] == true;
                    let mut plan = if l4n {
                        Self::l4n_plan(s, root_path, &input)?.0
                    } else if input["runtime"] == true {
                        Self::runtime_plan(s, &root, ctx)?
                    } else if input["maintenance"] == true {
                        Self::maintenance(s, &root, &input)?
                    } else {
                        let (_, directory) = Self::candidate(s, &input)?;
                        let mut params = input.clone();
                        params["pluginDirectory"] = json!(directory);
                        Self::plan_plugin(s, &root, &params, ctx)?
                    };
                    let mut current_view = plan.view();
                    if input["runtime"] == true {
                        current_view["changes"] = json!(plan
                            .changes
                            .iter()
                            .map(|c| c.path.clone())
                            .collect::<Vec<_>>());
                    }
                    for key in [
                        "name",
                        "pluginId",
                        "operation",
                        "files",
                        "version",
                        "previousVersion",
                        "host",
                        "screening",
                        "targetVersion",
                        "directory",
                        "backupDirectory",
                    ] {
                        if let Some(v) = view.get(key) {
                            if key != "files" {
                                current_view[key] = v.clone();
                            }
                        }
                    }
                    if input["runtime"] == true && current_view != view {
                        return Err(Error::new("stale_plan", "游戏或分发文件已变化。"));
                    }
                    if input["runtime"] != true && current_view["files"] != view["files"] {
                        return Err(Error::new("stale_plan", "预览后的文件已变化。"));
                    }
                    if input["maintenance"] == true {
                        plan.next["recordPrevious"] = json!(false);
                    }
                    let mut result = Store::new(&s.data_dir).apply(plan, ctx)?;
                    if input["runtime"] != true {
                        result["id"] = view["pluginId"].clone();
                        result["host"] = json!(if l4n { "l4n" } else { "flare" });
                        result["enabled"] = if l4n {
                            view["enabled"].clone()
                        } else {
                            json!(enabled(root_path)?.iter().any(|id| view["pluginId"] == *id))
                        };
                        if input["maintenance"] != true {
                            if let Err(e) =
                                Self::complete_intake(s, &input, text(&view, "pluginId"))
                            {
                                result["metadataWarning"] = json!(e);
                            }
                        }
                    }
                    self.plans.lock().unwrap().remove(text(p, "planId"));
                    Ok(result)
                }
                "restore" | "resume-runtime" => {
                    approved(confirmation)?;
                    s.require_root(settings, p)?;
                    let state = game::load_state(root_path)?;
                    let mut plan = Store::new(&s.data_dir).plan(root_path, "flare-runtime")?;
                    let name = "bin/neko/plugins/MatchaRuntime.dll";
                    if command == "restore" {
                        let current = tx::bytes(root_path, name)?;
                        if current
                            .as_ref()
                            .is_some_and(|b| state["bridgeSha256"] != tx::digest(b))
                        {
                            return Err(Error::new("external_change", "运行时入口已变化。"));
                        }
                        plan.change(root_path, name, None)?;
                    } else {
                        if libraries::local_l4n(root_path)?["enabled"] != true {
                            return Err(Error::new("l4n_required", "请先启用 L4N。"));
                        }
                        let b = tx::bytes(root_path, "bin/l4p/backups/MatchaRuntime.dll")?
                            .ok_or_else(|| Error::new("backup_missing", "运行时副本缺失。"))?;
                        if state["bridgeSha256"] != tx::digest(&b)
                            || tx::bytes(root_path, name)?.is_some()
                        {
                            return Err(Error::new("external_change", "运行时副本或入口已变化。"));
                        }
                        plan.change(root_path, name, Some(b))?;
                    }
                    let mut state = state;
                    state["status"] = json!(if command == "restore" {
                        "restored"
                    } else {
                        "installed"
                    });
                    plan.change(
                        root_path,
                        "bin/l4p/platform-state.json",
                        Some(serde_json::to_vec(&state)?),
                    )?;
                    plan.next["enabled"] = json!(command != "restore");
                    Store::new(&s.data_dir).apply(plan, ctx)
                }
                "recover" => {
                    approved(confirmation)?;
                    s.require_root(settings, p)?;
                    Store::new(&s.data_dir)
                        .recover(root_path, p["id"].as_str().unwrap_or("flare-runtime"))
                }
                "validate-plugin" | "plugin-intake-inspect" => {
                    let source = Path::new(if command == "validate-plugin" {
                        text(p, "pluginDirectory")
                    } else {
                        text(p, "file")
                    });
                    self.inspect(s, source, settings, ctx)
                }
                "plugin-intake-details" => {
                    let (folder, r) = Self::record(s, text(p, "intakeId"))?;
                    let original = folder.join("original");
                    let mut result = Self::intake_view(&r, &folder)?;
                    let mut documents = Vec::new();
                    let mut dlls = Vec::new();
                    for file in array(&r["files"]) {
                        let name = text(&file, "path");
                        let low = name.to_lowercase();
                        let full = tx::path(&original, name, false)?;
                        if documents.len() < 6
                            && (low.ends_with(".md")
                                || low.ends_with("manifest.json")
                                || low
                                    .rsplit('/')
                                    .next()
                                    .is_some_and(|n| n.starts_with("readme")))
                        {
                            let b = game_config::read_bounded(&full, 16 * 1024 * 1024)?;
                            documents.push(json!({"path":name,"text":String::from_utf8_lossy(&b[..b.len().min(16000)]),"truncated":b.len()>16000}));
                        }
                        if dlls.len() < 32 && low.ends_with(".dll") {
                            match Pe::open(&full){Ok(pe)=>dlls.push(json!({"path":name,"architecture":pe.architecture,"exports":pe.exports.iter().take(64).collect::<Vec<_>>(),"host":if pe.exports.contains(&"GetL4NPluginInstance".into()){"l4n"}else if pe.exports.contains(&"L4P_GetPluginApi".into()){"flare-sdk"}else{"library"}})),Err(e)=>dlls.push(json!({"path":name,"error":e.message}))}
                        }
                    }
                    result["documents"] = json!(documents);
                    result["dlls"] = json!(dlls);
                    result["originalDirectory"] = json!(original);
                    Ok(result)
                }
                "plugin-intake-import-preview" => {
                    s.require_root(settings, p)?;
                    let (r, directory) = Self::candidate(s, p)?;
                    if r["host"] == "l4n" {
                        let mut input = p.clone();
                        input["l4n"] = json!(true);
                        let existing =
                            libraries::Libraries::plugin_snapshot(s, root_path, settings)?;
                        input["operation"] = json!(if array(&existing["plugins"])
                            .iter()
                            .any(|v| v["id"] == r["manifest"]["id"])
                        {
                            "update"
                        } else {
                            "install"
                        });
                        let (plan, selected) = Self::l4n_plan(s, root_path, &input)?;
                        let mut view = plan.view();
                        view["host"] = json!("l4n");
                        view["name"] = r["manifest"]["name"].clone();
                        view["pluginId"] = selected["id"].clone();
                        view["enabled"] = selected["enabled"].clone();
                        view["version"] = Value::Null;
                        view["previousVersion"] = Value::Null;
                        view["operation"] = input["operation"].clone();
                        view["screening"] = r["screening"].clone();
                        return self.preview(&root, input, view);
                    }
                    let mut input = p.clone();
                    input["pluginDirectory"] = json!(directory);
                    let id = text(&r["manifest"], "id");
                    input["operation"] = json!(if Store::new(&s.data_dir)
                        .read(root_path, &format!("plugin:{id}"))?
                        .is_some_and(|v| v["status"] == "installed")
                    {
                        "update"
                    } else {
                        "install"
                    });
                    let plan = Self::plan_plugin(s, &root, &input, ctx)?;
                    let mut view = plan.view();
                    view["name"] = r["manifest"]["name"].clone();
                    view["pluginId"] = json!(id);
                    view["operation"] = input["operation"].clone();
                    view["host"] = json!("flare");
                    view["screening"] = r["screening"].clone();
                    view["previousVersion"] = plan.previous["manifest"]["version"].clone();
                    self.preview(&root, input, view)
                }
                "install-plugin" | "update-plugin" => {
                    approved(confirmation)?;
                    s.require_root(settings, p)?;
                    game::load_state(root_path)?;
                    let mut input = p.clone();
                    input["operation"] = json!(if command == "update-plugin" {
                        "update"
                    } else {
                        "install"
                    });
                    let plan = Self::plan_plugin(s, &root, &input, ctx)?;
                    let id = plan.next["manifest"]["id"].clone();
                    let mut result = Store::new(&s.data_dir).apply(plan, ctx)?;
                    result["id"] = id;
                    result["host"] = json!("flare");
                    Ok(result)
                }
                "set-plugin-enabled" => {
                    approved(confirmation)?;
                    s.require_root(settings, p)?;
                    let id = text(p, "pluginId");
                    valid_id(id)?;
                    let on = p["enabled"]
                        .as_bool()
                        .ok_or_else(|| Error::new("invalid_parameter", "需要启停布尔值。"))?;
                    let inventory = Self::inventory(s, &root, ctx)?;
                    let selected = inventory
                        .iter()
                        .find(|m| m["manifest"]["id"] == id)
                        .ok_or_else(|| Error::new("plugin_missing", "模组不存在。"))?;
                    if selected["manifest"]["loadRole"] == "dependency" {
                        return Err(Error::new(
                            "dependency_only",
                            "此组件随依赖它的模组自动加载。",
                        ));
                    }
                    let mut wanted = enabled(root_path)?;
                    if on {
                        if !wanted.iter().any(|v| v == id) {
                            wanted.push(id.into());
                        }
                    } else {
                        wanted.retain(|s| s != id);
                    }
                    let sorted = selection(&inventory, &wanted)?;
                    if !on && sorted.iter().any(|v| v == id) {
                        return Err(Error::new(
                            "dependency_in_use",
                            "请先停用依赖此组件的模组。",
                        ));
                    }
                    let mut plan = Store::new(&s.data_dir).plan(root_path, "plugin-selection")?;
                    plan.change(
                        root_path,
                        "bin/l4p/enabled.txt",
                        Some(
                            sorted
                                .iter()
                                .map(|id| format!("{id}\n"))
                                .collect::<String>()
                                .into_bytes(),
                        ),
                    )?;
                    plan.next["status"] = json!("installed");
                    Store::new(&s.data_dir).apply(plan, ctx)?;
                    Ok(json!({"id":id,"enabled":on,"applies":"next-launch"}))
                }
                "plugin-maintenance-preview" => {
                    s.require_root(settings, p)?;
                    let plan = Self::maintenance(s, &root, p)?;
                    let mut view = plan.view();
                    view["pluginId"] = p["pluginId"].clone();
                    view["operation"] = p["operation"].clone();
                    view["name"] = plan.previous["manifest"]["name"].clone();
                    view["version"] = plan.previous["version"].clone();
                    if p["operation"] == "rollback" {
                        view["targetVersion"] = plan.next["version"].clone();
                    }
                    view["directory"] =
                        json!(root_path.join("bin/l4p/plugins").join(text(p, "pluginId")));
                    let mut input = p.clone();
                    input["maintenance"] = json!(true);
                    self.preview(&root, input, view)
                }
                "dll-screen" => {
                    let directory = if p["intakeId"].is_string() {
                        Self::record(s, text(p, "intakeId"))?.0.join("original")
                    } else {
                        let id = text(p, "pluginId");
                        valid_id(id)?;
                        root_path.join("bin/l4p/plugins").join(id)
                    };
                    Self::screen(s, &directory, &root, ctx)
                }
                "plugin-overlay-save" => {
                    approved(confirmation)?;
                    let id = text(p, "id");
                    valid_id(id)?;
                    let fields = normalize_fields(&p["fields"])?;
                    Self::inventory(s, &root, ctx)?
                        .into_iter()
                        .find(|v| v["manifest"]["id"] == id)
                        .ok_or_else(|| Error::new("plugin_missing", "请选择已安装模组。"))?;
                    let file = s.data_dir.join("plugin-overlays.json");
                    let mut rows = storage::read_json(&file, json!({}))?;
                    rows[id]["fields"] = fields;
                    rows[id]["updatedAt"] = json!(now());
                    storage::write_json(&file, &rows)?;
                    Ok(json!({"ok":true}))
                }
                "plugin-cover" | "plugin-asset" => {
                    let id = text(p, "id");
                    valid_id(id)?;
                    let mut directory = root_path.join("bin/l4p/plugins").join(id);
                    if !directory.exists() {
                        directory =
                            s.resource(&format!("native/build-x86/dist/bin/l4p/plugins/{id}"))?;
                    }
                    if !directory.exists() {
                        return Ok(json!({"dataUrl":null}));
                    }
                    let m: Value = serde_json::from_slice(
                        &tx::bytes(&directory, "manifest.json")?.ok_or_else(invalid)?,
                    )?;
                    let path = if command == "plugin-asset" {
                        let path = text(p, "path");
                        if !assets(&m["presentation"]).contains(path) {
                            return Err(Error::new("asset_undeclared", "图片未在包内声明。"));
                        }
                        path.to_owned()
                    } else {
                        let presentation = &m["presentation"];
                        match text(p, "kind") {
                            "catalog" => text(&presentation["catalog"], "cover").into(),
                            "collection" => array(&presentation["collections"])
                                .into_iter()
                                .find(|v| v["id"] == p["collectionId"])
                                .map(|v| text(&v, "cover").to_owned())
                                .unwrap_or_default(),
                            _ => text(presentation, "cover").into(),
                        }
                    };
                    if path.is_empty() {
                        return Ok(json!({"dataUrl":null}));
                    }
                    let bytes = tx::bytes(&directory, &path)?
                        .ok_or_else(|| Error::new("asset_missing", "图片不存在。"))?;
                    if bytes.len() > 4 * 1024 * 1024 {
                        return Err(Error::new("asset_limit", "图片超过大小限制。"));
                    }
                    let format = image::guess_format(&bytes)
                        .map_err(|_| Error::new("invalid_cover", "图片格式无效。"))?;
                    let mime = match format {
                        image::ImageFormat::Png => "image/png",
                        image::ImageFormat::Jpeg => "image/jpeg",
                        image::ImageFormat::Gif => "image/gif",
                        image::ImageFormat::WebP => "image/webp",
                        _ => return Err(Error::new("invalid_cover", "图片格式无效。")),
                    };
                    Ok(
                        json!({"dataUrl":format!("data:{mime};base64,{}",base64::engine::general_purpose::STANDARD.encode(bytes))}),
                    )
                }
                "invoke" => {
                    s.require_root(settings, p)?;
                    let id = text(p, "pluginId");
                    let action = text(p, "actionId");
                    valid_id(id)?;
                    valid_id(action)?;
                    let inventory = Self::inventory(s, &root, ctx)?;
                    let plugin = inventory
                        .iter()
                        .find(|v| v["manifest"]["id"] == id && v["enabled"] == true)
                        .ok_or_else(|| {
                            Error::new("plugin_unavailable", "模组需要已安装且启用。")
                        })?;
                    let spec = array(&plugin["manifest"]["actions"])
                        .into_iter()
                        .find(|v| v["id"] == action)
                        .ok_or_else(|| Error::new("action_missing", "模组未声明此动作。"))?;
                    if spec["effect"] == "write" || spec["requiresConfirmation"] == true {
                        approved(confirmation)?;
                    }
                    let pid = p["pid"]
                        .as_u64()
                        .filter(|n| *n > 0 && *n <= u32::MAX as u64)
                        .ok_or_else(|| Error::new("runtime_process_mismatch", "游戏 PID 无效。"))?
                        as u32;
                    if !crate::processes::game_processes()?.iter().any(|v| {
                        v["pid"] == pid
                            && game::same_path(
                                Path::new(text(v, "path")),
                                &root_path.join("left4dead2.exe"),
                            )
                    }) {
                        return Err(Error::new(
                            "runtime_process_mismatch",
                            "PID 不属于所选游戏。",
                        ));
                    }
                    let args = parameters(&spec["parameters"], &p["args"])?;
                    Ok(runtime_request(
                        pid,
                        json!({"type":"invoke","pluginId":id,"actionId":action,"params":args,"confirmation":confirmation}),
                        ctx,
                    )?["result"].clone())
                }
                _ => unreachable!(),
            }
        })())
    }
    pub(super) fn maintenance(s: &Service, root: &str, p: &Value) -> Result<Plan> {
        let id = text(p, "pluginId");
        valid_id(id)?;
        Self::adopt_bundled(s, root, id, &Context::default())?;
        let root = Path::new(root);
        let mut plan = Store::new(&s.data_dir).plan(root, &format!("plugin:{id}"))?;
        if plan.previous["status"] != "installed" {
            return Err(Error::new("plugin_unowned", "请选择受管模组。"));
        }
        let mut inventory = Self::inventory(s, &root.to_string_lossy(), &Context::default())?;
        let mut wanted = enabled(root)?;
        match text(p, "operation") {
            "uninstall" => {
                for f in array(&plan.previous["files"]) {
                    if tx::plugin_config(text(&f, "path")) {
                        continue;
                    }
                    plan.change(root, text(&f, "path"), None)?;
                }
                wanted.retain(|v| v != id);
                inventory.retain(|v| v["manifest"]["id"] != id);
                selection_change(&mut plan, root, &inventory, &wanted)?;
                plan.next["status"] = json!("uninstalled");
                plan.next["enabled"] = json!(false);
            }
            "rollback" => {
                let package = plan.previous["previousPackage"].clone();
                if !package.is_object() {
                    return Err(Error::new("backup_missing", "此模组没有版本备份。"));
                }
                let previous_files = array(&package["files"]);
                let config_path = format!("bin/l4p/plugins/{id}/config.json");
                if let Some(bytes) = tx::bytes(root, &config_path)? {
                    configuration(&package["manifest"], &bytes)?;
                    plan.change(root, &config_path, Some(bytes))?;
                }
                for f in array(&plan.previous["files"]) {
                    if tx::plugin_config(text(&f, "path")) {
                        continue;
                    }
                    if !previous_files.iter().any(|v| v["path"] == f["path"]) {
                        plan.change(root, text(&f, "path"), None)?;
                    }
                }
                for f in previous_files {
                    if tx::plugin_config(text(&f, "path")) {
                        continue;
                    }
                    let b = Store::new(&s.data_dir).stored(
                        text(&plan.previous, "storeId"),
                        text(&f, "backup"),
                        text(&f, "hash"),
                    )?;
                    plan.change(root, text(&f, "path"), Some(b))?;
                }
                plan.next["manifest"] = package["manifest"].clone();
                plan.next["version"] = package["version"].clone();
                plan.next["previousPackage"] = Value::Null;
                let current = inventory
                    .iter_mut()
                    .find(|v| v["manifest"]["id"] == id)
                    .ok_or_else(invalid)?;
                current["manifest"] = package["manifest"].clone();
                selection_change(&mut plan, root, &inventory, &wanted)?;
            }
            _ => {
                return Err(Error::new(
                    "plugin_maintenance_invalid",
                    "请选择回滚或卸载。",
                ))
            }
        }
        Ok(plan)
    }
}
fn allow_screen(screen: &Value) -> Result<()> {
    if screen["tier"] == "blocked" {
        Err(Error::new("dll_screen_blocked", "危险筛查阻止导入此包。"))
    } else {
        Ok(())
    }
}
fn normalize_fields(p: &Value) -> Result<Value> {
    let fields = p
        .as_object()
        .ok_or_else(|| Error::new("metadata_invalid", "资料需要对象。"))?;
    for (key, value) in fields {
        if ![
            "name",
            "author",
            "summary",
            "description",
            "tags",
            "modes",
            "hotkeys",
            "cover",
            "links",
        ]
        .contains(&key.as_str())
        {
            return Err(Error::new(
                "metadata_field_unknown",
                "此入口只整理简单资料。",
            ));
        }
        if let Some(text) = value.as_str() {
            if text.chars().count()
                > if key == "description" {
                    12000
                } else if key == "cover" {
                    2000
                } else {
                    160
                }
                || text
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t')
            {
                return Err(Error::new("metadata_invalid", "资料文本超过范围。"));
            }
        } else if !value.as_array().is_some_and(|a| a.len() <= 8) {
            return Err(Error::new("metadata_invalid", "资料数组最多 8 项。"));
        }
    }
    Ok(p.clone())
}
fn static_screen(bytes: &[u8]) -> Vec<Value> {
    let pe = Pe::parse(Path::new("screen.dll"), bytes);
    let latin = bytes.iter().map(|b| *b as char).collect::<String>();
    let wide = String::from_utf16_lossy(
        &bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect::<Vec<_>>(),
    );
    let all = format!("{latin}\n{wide}");
    let mut hits = Vec::new();
    let mut add = |rule, severity, category, title| {
        hits.push(json!({"rule":rule,"severity":severity,"category":category,"title":title}))
    };
    let Ok(pe) = pe else {
        add("PE001", "review", "packed", "导入表未能完整读取");
        return hits;
    };
    let imported = |name: &str| {
        pe.imports.iter().any(|i| {
            i.name
                .trim_end_matches(['A', 'W'])
                .eq_ignore_ascii_case(name)
        })
    };
    if imported("OpenProcess")
        && ["WriteProcessMemory", "VirtualAllocEx", "CreateRemoteThread"]
            .iter()
            .any(|v| imported(v))
    {
        add(
            "INJ001",
            "block",
            "injection",
            "可打开其他进程并操作其内存或线程",
        );
    }
    let network =
        pe.imports.iter().any(|i| {
            ["winhttp.dll", "wininet.dll", "ws2_32.dll"]
                .iter()
                .any(|lib| i.library.eq_ignore_ascii_case(lib))
        }) || regex::Regex::new(r"(?i)https?://|wss?://|Discord(?:app)?\.com/api/webhooks")
            .unwrap()
            .is_match(&all);
    if network {
        add("NET001", "review", "network", "含有网络通信能力或网络地址");
    }
    if imported("CryptUnprotectData")
        || regex::Regex::new(r"(?i)Login Data|Local State|ssfn|loginusers\.vdf|steamLoginSecure")
            .unwrap()
            .is_match(&all)
    {
        add(
            "CRED001",
            if network { "block" } else { "review" },
            "credential",
            "涉及账号或本机凭据资料",
        );
    }
    if regex::Regex::new(
        r"(?i)(?:powershell|pwsh)(?:\.exe)?[^\r\n\x00]{0,180}\s-(?:e|en|enc|encodedcommand)\s",
    )
    .unwrap()
    .is_match(&all)
    {
        add(
            "PROC002",
            "block",
            "process",
            "包含编码执行的 PowerShell 命令",
        );
    }
    if ["CreateProcess", "ShellExecute", "WinExec"]
        .iter()
        .any(|s| imported(s))
    {
        add("PROC001", "review", "process", "可启动外部程序");
    }
    if imported("SetWindowsHookEx") {
        add("HOOK001", "review", "input-hook", "可安装系统输入钩子");
    }
    if ["VirtualProtect", "MinHook", "Detours", "MH_CreateHook"]
        .iter()
        .any(|s| latin.contains(s))
    {
        add("MEM001", "info", "memory", "包含游戏插件常用的内存修改能力");
    }
    if pe.sections.iter().any(|s| {
        ["upx", "themida", "vmp", "winlice"]
            .iter()
            .any(|name| s.name.to_ascii_lowercase().contains(name))
            || s.size >= 4096 && s.entropy > 7.2
    }) || pe.imports.iter().any(|i| i.ordinal)
        || !pe.imports.is_empty()
            && pe.imports.iter().all(|i| {
                imported("LoadLibrary") && i.name.starts_with("LoadLibrary")
                    || i.name == "GetProcAddress"
            })
    {
        add("PACK001", "review", "packed", "部分代码或依赖难以静态检查");
    }
    hits
}
fn extract(source: &Path, out: &Path, ctx: &Context) -> Result<()> {
    let before = mod_files::full_stamp(source)?;
    let mut zip = zip::ZipArchive::new(fs::File::open(source)?)
        .map_err(|e| Error::new("archive_format", e.to_string()))?;
    if zip.len() > 4096 {
        return Err(Error::new("archive_limit", "包内条目超过 4096 项。"));
    }
    let mut seen = HashSet::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let e = zip
            .by_index_raw(i)
            .map_err(|e| Error::new("archive_format", e.to_string()))?;
        let name = e.name().trim_end_matches('/');
        mod_files::safe_relative(name)?;
        if e.unix_mode()
            .is_some_and(|m| ![0, 0o040000, 0o100000].contains(&(m & 0o170000)))
        {
            return Err(Error::new("unsafe_path", "包内包含链接或特殊文件。"));
        }
        if !seen.insert(name.to_lowercase()) || e.encrypted() {
            return Err(Error::new(
                "archive_duplicate",
                "包内存在重复路径或加密文件。",
            ));
        }
        if e.size() > 256 * 1024 * 1024 {
            return Err(Error::new("archive_limit", "包内单文件超过限制。"));
        }
        total += e.size();
        if total > 2 * 1024 * 1024 * 1024 {
            return Err(Error::new("archive_limit", "包内解压大小超过限制。"));
        }
    }
    for i in 0..zip.len() {
        ctx.check()?;
        let mut e = zip
            .by_index(i)
            .map_err(|e| Error::new("archive_corrupt", e.to_string()))?;
        if e.is_dir() {
            continue;
        }
        let target = tx::path(out, e.name(), true)?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)?;
        let mut buffer = [0; 65536];
        let mut nbytes = 0u64;
        loop {
            ctx.check()?;
            let n = e
                .read(&mut buffer)
                .map_err(|e| Error::new("archive_corrupt", e.to_string()))?;
            if n == 0 {
                break;
            }
            nbytes += n as u64;
            if nbytes > 256 * 1024 * 1024 {
                return Err(Error::new("archive_limit", "解压文件超过限制。"));
            }
            file.write_all(&buffer[..n])?;
        }
        if nbytes != e.size() {
            return Err(Error::new("archive_corrupt", "解压文件大小不符。"));
        }
        file.sync_all()?;
    }
    if mod_files::full_stamp(source)? != before {
        return Err(Error::new("file_changed", "来源包在解压期间已变化。"));
    }
    Ok(())
}
pub(super) fn runtime_request(pid: u32, mut request: Value, ctx: &Context) -> Result<Value> {
    #[cfg(windows)]
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let timeout_ms = if request["type"] == "status" {
            1200
        } else {
            5000
        };
        let id = uuid::Uuid::new_v4().to_string();
        request["id"] = json!(id);
        let mut bytes = serde_json::to_vec(&request)?;
        bytes.push(b'\n');
        if bytes.len() > 64 * 1024 {
            return Err(Error::new("runtime_request_limit", "运行时请求超过限制。"));
        }
        network::runtime(ctx, async {
            let name = format!("\\\\.\\pipe\\l4p.{pid}");
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            let mut pipe = loop {
                match tokio::net::windows::named_pipe::ClientOptions::new().open(&name) {
                    Ok(p) => break p,
                    Err(e) if e.raw_os_error() == Some(231) && Instant::now() < deadline => {
                        tokio::time::sleep(Duration::from_millis(25)).await
                    }
                    Err(e) => return Err(Error::new("runtime_unavailable", e.to_string())),
                }
            };
            let work = async {
                pipe.write_all(&bytes).await?;
                let mut output = Vec::new();
                let mut buffer = [0; 8192];
                loop {
                    let n = pipe.read(&mut buffer).await?;
                    if n == 0 {
                        return Err(Error::new("runtime_disconnected", "运行时提前关闭连接。"));
                    }
                    output.extend_from_slice(&buffer[..n]);
                    if output.len() > 256 * 1024 {
                        return Err(Error::new("runtime_response_limit", "运行时响应超过限制。"));
                    }
                    if let Some(end) = output.iter().position(|b| *b == b'\n') {
                        let result: Value = serde_json::from_slice(&output[..end])?;
                        if result["id"] != id {
                            return Err(Error::new(
                                "runtime_response_invalid",
                                "运行时响应 ID 不符。",
                            ));
                        }
                        if result["ok"] != true {
                            return Err(Error::new(
                                result["error"]["code"].as_str().unwrap_or("runtime_error"),
                                text(&result["error"], "message"),
                            ));
                        }
                        return Ok(result);
                    }
                }
            };
            tokio::time::timeout(Duration::from_millis(timeout_ms), work)
                .await
                .map_err(|_| Error::new("runtime_timeout", "运行时回应超时。"))?
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, request, ctx);
        Err(Error::new(
            "unsupported_platform",
            "运行时通信需要 Windows。",
        ))
    }
}
