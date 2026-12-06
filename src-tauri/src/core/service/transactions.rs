use super::*;
use crate::{game_config, processes};
use sha2::{Digest, Sha256};
use std::{fs, io::Write};

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub(super) fn plugin_config(path: &str) -> bool {
    path.starts_with("bin/l4p/plugins/") && path.ends_with("/config.json")
}
pub(super) fn ensure_folder(p: &Path) -> Result<()> {
    if let Some(parent) = p.parent() {
        if parent != p {
            ensure_folder(parent)?;
        }
    }
    mod_files::directory(p, !mod_files::present(p)?, false)?;
    Ok(())
}
pub(super) fn path(root: &Path, relative: &str, create: bool) -> Result<PathBuf> {
    let relative = mod_files::safe_relative(relative)?;
    mod_files::directory(root, false, false)?;
    let mut current = root.to_owned();
    let parts = relative.components().collect::<Vec<_>>();
    for part in parts.iter().take(parts.len().saturating_sub(1)) {
        current.push(part.as_os_str());
        if create {
            mod_files::directory(&current, true, false)?;
        } else if !mod_files::present(&current)? {
            return Ok(root.join(relative));
        } else {
            mod_files::directory(&current, false, false)?;
        }
    }
    Ok(root.join(relative))
}
pub(super) fn bytes(root: &Path, relative: &str) -> Result<Option<Vec<u8>>> {
    let p = path(root, relative, false)?;
    if !mod_files::present(&p)? {
        return Ok(None);
    }
    mod_files::regular(&p)?;
    Ok(Some(game_config::read_bounded(&p, 64 * 1024 * 1024)?))
}
pub(super) fn file_hash(root: &Path, relative: &str) -> Result<Option<String>> {
    Ok(bytes(root, relative)?.map(|b| digest(&b)))
}
pub(super) fn idle(root: &Path) -> Result<()> {
    game::inspect(root)?;
    if !processes::game_processes()?.is_empty() {
        return Err(Error::new(
            "game_running",
            "请先退出游戏，再修改 DLL 或平台文件。",
        ));
    }
    Ok(())
}
pub(super) fn tree(root: &Path) -> Result<Vec<String>> {
    fn walk(root: &Path, folder: &Path, out: &mut Vec<String>) -> Result<()> {
        mod_files::directory(folder, false, false)?;
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let file = entry.path();
            let relative = file
                .strip_prefix(root)
                .map_err(|_| Error::new("unsafe_path", "包路径越界。"))?
                .to_string_lossy()
                .replace('\\', "/");
            mod_files::safe_relative(&relative)?;
            let m = fs::symlink_metadata(&file)?;
            if m.is_dir() {
                walk(root, &file, out)?;
            } else {
                mod_files::regular(&file)?;
                out.push(relative);
            }
            if out.len() > 4096 {
                return Err(Error::new("package_limit", "包内文件超过 4096 项。"));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort();
    Ok(out)
}
#[derive(Clone)]
pub(super) struct Change {
    pub path: String,
    pub before: Option<String>,
    pub data: Option<Vec<u8>>,
}
#[derive(Clone)]
pub(super) struct Plan {
    pub previous: Value,
    pub next: Value,
    pub changes: Vec<Change>,
}
impl Plan {
    pub fn view(&self) -> Value {
        fn normalize(v: &mut Value) {
            match v {
                Value::Object(map) => {
                    for k in ["transactionId", "installedAt", "restoredAt"] {
                        map.remove(k);
                    }
                    for v in map.values_mut() {
                        normalize(v);
                    }
                }
                Value::Array(a) => a.iter_mut().for_each(normalize),
                _ => {}
            }
        }
        let files=self.changes.iter().map(|c|{
            let after=c.data.as_ref().map(|b|{
                if c.path.ends_with("/platform-state.json")||c.path.ends_with("/.l4p-package.json"){
                    if let Ok(mut v)=serde_json::from_slice::<Value>(b){normalize(&mut v);return digest(&serde_json::to_vec(&v).expect("JSON"));}
                }digest(b)
            });
            json!({"path":c.path,"action":if c.data.is_none(){"restore/remove"}else if c.before.is_none(){"create"}else{"replace"},"bytes":c.data.as_ref().map_or(0,Vec::len),"before":c.before,"after":after})
        }).collect::<Vec<_>>();
        json!({"id":self.next["id"],"enabled":self.next["enabled"],"version":self.next["version"],"files":files})
    }
    pub fn change(&mut self, root: &Path, relative: &str, data: Option<Vec<u8>>) -> Result<()> {
        let before = file_hash(root, relative)?;
        let old = array(&self.previous["files"])
            .into_iter()
            .find(|f| text(f, "path").eq_ignore_ascii_case(relative));
        if relative != "bin/l4p/enabled.txt"
            && !plugin_config(relative)
            && old.as_ref().is_some_and(|f| f["hash"] != json!(before))
        {
            return Err(Error::new(
                "library_external_change",
                format!("文件有外部修改，已保留：{relative}"),
            ));
        }
        let after = data.as_ref().map(|b| digest(b));
        let list = self.next["files"]
            .as_array_mut()
            .ok_or_else(|| Error::new("platform_ledger_invalid", "文件账本无效。"))?;
        if let Some(row) = list
            .iter_mut()
            .find(|f| text(f, "path").eq_ignore_ascii_case(relative))
        {
            row["hash"] = json!(after);
        } else {
            list.push(json!({"path":relative,"hash":after}));
        }
        self.changes
            .retain(|c| !c.path.eq_ignore_ascii_case(relative));
        if before != after || old.is_none() || plugin_config(relative) {
            self.changes.push(Change {
                path: relative.into(),
                before,
                data,
            });
        }
        Ok(())
    }
}
pub(super) struct Store {
    base: PathBuf,
}
impl Store {
    pub fn new(data: &Path) -> Self {
        Self {
            base: data.join("platforms/installs"),
        }
    }
    fn folder(&self, id: &str) -> Result<PathBuf> {
        uuid::Uuid::parse_str(id)
            .map_err(|_| Error::new("platform_ledger_invalid", "安装账本标识无效。"))?;
        Ok(self.base.join(id))
    }
    pub fn read(&self, root: &Path, id: &str) -> Result<Option<Value>> {
        if !mod_files::present(&self.base)? {
            return Ok(None);
        }
        mod_files::directory(&self.base, false, false)?;
        let mut found = None;
        for entry in fs::read_dir(&self.base)? {
            let entry = entry?;
            let key = entry.file_name().to_string_lossy().into_owned();
            if uuid::Uuid::parse_str(&key).is_err() {
                continue;
            }
            let folder = mod_files::directory(&entry.path(), false, false)?;
            let file = folder.join("state.json");
            if !mod_files::present(&file)? {
                continue;
            }
            mod_files::regular(&file)?;
            let mut state = storage::read_json(&file, Value::Null)?;
            if state["schema"] != 1
                || state["storeId"] != key
                || !state["files"].is_array()
                || !state["createdDirs"].is_array()
            {
                return Err(Error::new("platform_ledger_invalid", "安装账本需要检查。"));
            }
            if state["id"] != id || !game::same_path(Path::new(text(&state, "gameRoot")), root) {
                continue;
            }
            state["pending"] = json!(mod_files::present(&folder.join("active.json"))?);
            if found.as_ref().is_some_and(|v: &Value| {
                (v["status"] == "installed" || v["pending"] == true)
                    && (state["status"] == "installed" || state["pending"] == true)
            }) {
                return Err(Error::new(
                    "platform_ledger_invalid",
                    "此游戏有多份活动账本。",
                ));
            }
            if found.is_none() || state["status"] == "installed" || state["pending"] == true {
                found = Some(state);
            }
        }
        Ok(found)
    }
    pub fn plan(&self, root: &Path, id: &str) -> Result<Plan> {
        idle(root)?;
        let prior = self.read(root, id)?;
        if prior.as_ref().is_some_and(|p| p["pending"] == true) {
            return Err(Error::new(
                "platform_recovery_required",
                "请先恢复上次操作。",
            ));
        }
        let previous=prior.unwrap_or_else(||json!({"schema":1,"id":id,"storeId":uuid::Uuid::new_v4().to_string(),"gameRoot":root,"status":"uninstalled","revision":null,"files":[],"createdDirs":[],"enabled":false}));
        let mut next = previous.clone();
        next.as_object_mut().unwrap().remove("pending");
        Ok(Plan {
            previous,
            next,
            changes: Vec::new(),
        })
    }
    pub fn stored(&self, store_id: &str, relative: &str, expected: &str) -> Result<Vec<u8>> {
        let folder = self.folder(store_id)?;
        let b = bytes(&folder, relative)?
            .ok_or_else(|| Error::new("platform_backup_missing", "恢复备份缺失。"))?;
        if digest(&b) != expected {
            return Err(Error::new("platform_backup_changed", "恢复备份发生变化。"));
        }
        Ok(b)
    }
    fn replace(
        &self,
        root: &Path,
        entry: &Value,
        data: Option<&[u8]>,
        journal: &mut Value,
        folder: &Path,
    ) -> Result<()> {
        let relative = mod_files::safe_relative(text(entry, "path"))?;
        let mut parent = root.to_owned();
        let parts = relative.components().collect::<Vec<_>>();
        for part in parts.iter().take(parts.len().saturating_sub(1)) {
            parent.push(part.as_os_str());
            if !mod_files::present(&parent)? {
                let rel = parent
                    .strip_prefix(root)
                    .map_err(|_| Error::new("unsafe_path", "恢复路径越界。"))?
                    .to_string_lossy()
                    .replace('\\', "/");
                if !array(&journal["createdDirs"]).contains(&json!(rel)) {
                    journal["createdDirs"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!(rel));
                    storage::write_json(&folder.join("journal.json"), journal)?;
                }
                fs::create_dir(&parent)?;
            }
            mod_files::directory(&parent, false, false)?;
        }
        let target = path(root, text(entry, "path"), false)?;
        if let Some(data) = data {
            if mod_files::present(&target)? {
                mod_files::regular(&target)?;
            }
            let mut temp = tempfile::NamedTempFile::new_in(&parent)?;
            temp.write_all(data)?;
            temp.as_file().sync_all()?;
            temp.persist(&target)
                .map_err(|e| Error::new("platform_write_failed", e.to_string()))?;
        } else if mod_files::present(&target)? {
            mod_files::regular(&target)?;
            fs::remove_file(&target)?;
        }
        Ok(())
    }
    fn rollback(&self, journal: &mut Value, folder: &Path) -> Result<()> {
        let root = PathBuf::from(text(journal, "gameRoot"));
        idle(&root)?;
        let entries = array(&journal["entries"]);
        for entry in &entries {
            let current = json!(file_hash(&root, text(entry, "path"))?);
            if current != entry["before"] && current != entry["after"] {
                return Err(Error::new(
                    "platform_recovery_required",
                    format!("操作后文件又有修改：{}", text(entry, "path")),
                ));
            }
            if let Some(expected) = entry["before"].as_str() {
                self.stored(
                    text(journal, "storeId"),
                    &format!("{}/{}", text(journal, "relative"), text(entry, "backup")),
                    expected,
                )?;
            }
        }
        for entry in entries.iter().rev() {
            idle(&root)?;
            let current = json!(file_hash(&root, text(entry, "path"))?);
            if current != entry["before"] && current != entry["after"] {
                return Err(Error::new(
                    "platform_recovery_required",
                    "恢复期间文件已变化。",
                ));
            }
            if current != entry["before"] {
                let data = entry["before"]
                    .as_str()
                    .map(|expected| {
                        self.stored(
                            text(journal, "storeId"),
                            &format!("{}/{}", text(journal, "relative"), text(entry, "backup")),
                            expected,
                        )
                    })
                    .transpose()?;
                self.replace(&root, entry, data.as_deref(), journal, folder)?;
            }
        }
        let mut dirs = array(&journal["createdDirs"]);
        dirs.sort_by_key(|v| std::cmp::Reverse(text(&json!({"p":v}), "p").len()));
        for dir in dirs {
            let dir = dir
                .as_str()
                .ok_or_else(|| Error::new("platform_ledger_invalid", "目录账本无效。"))?;
            let p = path(&root, &format!("{dir}/check"), false)?
                .parent()
                .unwrap()
                .to_owned();
            if mod_files::present(&p)? {
                mod_files::directory(&p, false, false)?;
                if fs::read_dir(&p)?.next().is_none() {
                    fs::remove_dir(p)?;
                }
            }
        }
        let store = self.folder(text(journal, "storeId"))?;
        storage::write_json(&store.join("state.json"), &journal["previous"])?;
        journal["status"] = json!("rolled-back");
        storage::write_json(&folder.join("journal.json"), journal)?;
        fs::remove_file(store.join("active.json"))?;
        Ok(())
    }
    pub fn apply(&self, mut plan: Plan, ctx: &Context) -> Result<Value> {
        ensure_folder(&self.base)?;
        let _lock = storage::lock(&self.base.join("operation.json"))?;
        let root = PathBuf::from(text(&plan.previous, "gameRoot"));
        idle(&root)?;
        let current = self.read(&root, text(&plan.previous, "id"))?;
        if current
            .as_ref()
            .is_some_and(|s| s["pending"] == true || s["revision"] != plan.previous["revision"])
        {
            return Err(Error::new(
                "platform_plan_stale",
                "安装记录已变化，请重新预览。",
            ));
        }
        let store = self.folder(text(&plan.previous, "storeId"))?;
        mod_files::directory(&store, true, false)?;
        if !mod_files::present(&store.join("state.json"))? {
            storage::write_json(&store.join("state.json"), &plan.previous)?;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let relative = format!("transactions/{id}");
        let folder = path(&store, &format!("{relative}/journal.json"), true)?
            .parent()
            .unwrap()
            .to_owned();
        let mut entries = Vec::new();
        for (index, change) in plan.changes.iter().enumerate() {
            ctx.check()?;
            let old = bytes(&root, &change.path)?;
            if old.as_ref().map(|b| digest(b)) != change.before {
                return Err(Error::new(
                    "platform_plan_stale",
                    format!("预览后文件已变化：{}", change.path),
                ));
            }
            let backup = format!("{index}-before.bin");
            if let Some(data) = old {
                mod_files::create_bytes(&folder.join(&backup), &data)?;
            }
            entries.push(json!({"path":change.path,"before":change.before,"after":change.data.as_ref().map(|b|digest(b)),"backup":backup}));
            if let Some(tracked) = plan.next["files"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|f| f["path"] == change.path)
            {
                if tracked.get("original").is_none() {
                    tracked["original"] = json!(change.before);
                    tracked["backup"] = if change.before.is_some() {
                        json!(format!("{relative}/{backup}"))
                    } else {
                        Value::Null
                    };
                }
            }
        }
        if plan.next["recordPrevious"] == true {
            let mut prior = Vec::new();
            for (index, row) in array(&plan.previous["files"]).iter().enumerate() {
                let name = text(row, "path");
                if name == "bin/l4p/enabled.txt" {
                    continue;
                }
                if let Some(b) = bytes(&root, name)? {
                    ctx.check()?;
                    if !plugin_config(name) && row["hash"] != digest(&b) {
                        return Err(Error::new("platform_plan_stale", "备份前原文件已变化。"));
                    }
                    let backup = format!("package-before-{index}.bin");
                    mod_files::create_bytes(&folder.join(&backup), &b)?;
                    prior.push(json!({"path":name,"hash":digest(&b),"backup":format!("{relative}/{backup}")}));
                }
            }
            plan.next["previousPackage"] = json!({"manifest":plan.previous["manifest"],"version":plan.previous["version"],"files":prior});
        }
        if let Some(id) = plan.next["backupPlugin"].as_str().map(str::to_owned) {
            if let Some(entry) = entries.iter().find(|e| e["before"].is_string()) {
                if let Some(plugin) = plan.next["plugins"]
                    .as_array_mut()
                    .into_iter()
                    .flatten()
                    .find(|p| p["id"] == id)
                {
                    plugin["previousBinary"] = json!({"file":format!("{relative}/{}",text(entry,"backup")),"hash":entry["before"]});
                }
            }
        }
        plan.next.as_object_mut().unwrap().remove("recordPrevious");
        plan.next.as_object_mut().unwrap().remove("backupPlugin");
        plan.next["revision"] = json!(uuid::Uuid::new_v4().to_string());
        let mut journal = json!({"schema":1,"id":id,"storeId":plan.previous["storeId"],"gameRoot":root,"relative":relative,"status":"prepared","previous":plan.previous,"next":plan.next,"createdDirs":[],"entries":entries});
        storage::write_json(&folder.join("journal.json"), &journal)?;
        storage::write_json(&store.join("active.json"), &json!({"transactionId":id}))?;
        let result = (|| {
            for (index, change) in plan.changes.iter().enumerate() {
                ctx.check()?;
                idle(&root)?;
                if file_hash(&root, &change.path)? != change.before {
                    return Err(Error::new("platform_plan_stale", "写入前文件已变化。"));
                }
                self.replace(
                    &root,
                    &entries[index],
                    change.data.as_deref(),
                    &mut journal,
                    &folder,
                )?;
                ctx.report(json!({"phase":"verifying","done":index+1,"total":plan.changes.len(),"unit":"files"}));
            }
            for entry in &entries {
                if json!(file_hash(&root, text(entry, "path"))?) != entry["after"] {
                    return Err(Error::new("platform_write_failed", "写入后校验失败。"));
                }
            }
            let mut dirs = array(&plan.previous["createdDirs"]);
            for dir in array(&journal["createdDirs"]) {
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
            plan.next["createdDirs"] = json!(dirs);
            storage::write_json(&store.join("state.json"), &plan.next)?;
            journal["status"] = json!("committed");
            journal["next"] = plan.next.clone();
            storage::write_json(&folder.join("journal.json"), &journal)?;
            fs::remove_file(store.join("active.json"))?;
            Ok(
                json!({"status":plan.next["status"],"enabled":plan.next["enabled"],"version":plan.next["version"],"ledger":store.join("state.json"),"backupDirectory":folder}),
            )
        })();
        match result {
            Ok(v) => Ok(v),
            Err(e) => {
                if storage::read_json(&store.join("state.json"), Value::Null)?["revision"]
                    == plan.next["revision"]
                {
                    return Err(Error::new(
                        "platform_recovery_required",
                        "操作已提交，请恢复以清理在途指针。",
                    ));
                }
                if let Err(recovery) = self.rollback(&mut journal, &folder) {
                    return Err(Error::new(
                        "platform_recovery_required",
                        format!("{e}；恢复待处理：{recovery}"),
                    ));
                }
                Err(e)
            }
        }
    }
    pub fn recover(&self, root: &Path, id: &str) -> Result<Value> {
        ensure_folder(&self.base)?;
        let _lock = storage::lock(&self.base.join("operation.json"))?;
        idle(root)?;
        let state = self
            .read(root, id)?
            .filter(|s| s["pending"] == true)
            .ok_or_else(|| Error::new("platform_recovery_empty", "没有待恢复操作。"))?;
        let store = self.folder(text(&state, "storeId"))?;
        let active = storage::read_json(&store.join("active.json"), Value::Null)?;
        let tx = text(&active, "transactionId");
        uuid::Uuid::parse_str(tx)
            .map_err(|_| Error::new("platform_ledger_invalid", "在途事务标识无效。"))?;
        let folder = path(&store, &format!("transactions/{tx}/journal.json"), false)?
            .parent()
            .unwrap()
            .to_owned();
        let mut journal = storage::read_json(&folder.join("journal.json"), Value::Null)?;
        if journal["schema"] != 1
            || journal["id"] != tx
            || journal["storeId"] != state["storeId"]
            || !game::same_path(root, Path::new(text(&journal, "gameRoot")))
            || journal["relative"] != format!("transactions/{tx}")
            || !journal["entries"].is_array()
        {
            return Err(Error::new(
                "platform_ledger_invalid",
                "恢复事务与所选游戏不符。",
            ));
        }
        if state["revision"] == journal["next"]["revision"] || journal["status"] == "committed" {
            for e in array(&journal["entries"]) {
                if json!(file_hash(root, text(&e, "path"))?) != e["after"] {
                    return Err(Error::new(
                        "platform_recovery_required",
                        "已提交文件有外部修改，保留现场。",
                    ));
                }
            }
            fs::remove_file(store.join("active.json"))?;
            Ok(json!({"status":"committed"}))
        } else {
            self.rollback(&mut journal, &folder)?;
            Ok(json!({"status":"rolled-back"}))
        }
    }
}
