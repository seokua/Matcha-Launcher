use super::*;
use crate::mod_exports;
use std::collections::HashSet;

fn protected_dirs(root: &str, data: &Path) -> Vec<PathBuf> {
    vec![PathBuf::from(root), data.to_owned()]
}

impl Service {
    pub(super) fn mod_export_command(
        &self,
        command: &str,
        p: &Value,
        confirmation: &Value,
        settings: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        let root = self.require_root(settings, p)?;
        let ids = p["ids"]
            .as_array()
            .filter(|v| !v.is_empty() && v.len() <= 1000)
            .ok_or_else(|| Error::new("invalid_argument", "请选择 1–1000 个本地 VPK。"))?;
        let name = text(p, "name").trim();
        if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
            return Err(Error::new(
                "invalid_argument",
                "导出名称需要 1–200 个单行字符。",
            ));
        }
        let mode = text(p, "mode");
        if !["distribution", "server"].contains(&mode) {
            return Err(Error::new(
                "invalid_argument",
                "请选择完整分发或服务器精简。",
            ));
        }
        let mods = array(&self.scan(settings, &root, false, ctx)?["mods"]);
        let mut sources = Vec::new();
        let mut selected = Vec::new();
        let mut seen = HashSet::new();
        let part = regex::Regex::new(r"(?i)(?:part|pt\.?|第)\s*[-_:：]?\s*(\d{1,3})").unwrap();
        let audio = regex::Regex::new(r"(?i)\b(?:sounds?|audio|music)\b|音频|音乐|声音").unwrap();
        for id in ids {
            let id = id
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::new("invalid_argument", "Mod 标识无效。"))?;
            if !seen.insert(id.to_owned()) {
                continue;
            }
            let entry = mods
                .iter()
                .find(|m| m["id"] == id && m["kind"] != "platform-package")
                .ok_or_else(|| Error::new("mod_missing", "所选 Mod 已不存在，请重新选择。"))?;
            if !entry["error"].is_null() {
                return Err(Error::new(
                    "invalid_vpk",
                    format!("{} 无法解析，请先检查本地文件。", text(entry, "title")),
                ));
            }
            let title = text(entry, "title")
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(200)
                .collect::<String>();
            let number = part
                .captures(&title)
                .and_then(|c| c[1].parse::<u64>().ok())
                .filter(|n| *n > 0);
            let role = if audio.is_match(&title) {
                "sound"
            } else if number.is_some() {
                "part"
            } else if sources.is_empty() {
                "main"
            } else {
                "dependency"
            };
            sources.push(json!({"file":entry["absolutePath"],"member":{"modId":id,"workshopId":entry["workshopId"],"title":title,"role":role,"part":number,"selected":true}}));
            selected.push(json!(id));
        }
        let selection = json!({"ids":selected,"gameRoot":root,"title":name,"prefix":mod_exports::clean_name(name)?,"mode":mode,"members":sources.iter().map(|s|s["member"].clone()).collect::<Vec<_>>()});
        let mut plan = mod_exports::preview(&selection, &sources, ctx)?;
        plan["needsAcknowledgment"] = json!(!array(&plan["warnings"]).is_empty());
        if command == "mod-export-preview" {
            return Ok(plan);
        }
        if command != "mod-export-start" {
            return Err(Error::new("unsupported_capability", "导出操作不存在。"));
        }
        approved(confirmation)?;
        if plan["signature"] != p["signature"] {
            return Err(Error::new(
                "file_changed",
                "所选文件或导出选项已变化，请重新预览。",
            ));
        }
        if plan["needsAcknowledgment"] == true && p["acknowledge"] != true {
            return Err(Error::new("export_warnings", "请核对导出提示后再继续。"));
        }
        let mut protected = protected_dirs(&root, &self.data_dir);
        protected.extend(
            sources
                .iter()
                .filter_map(|s| Path::new(text(s, "file")).parent().map(Path::to_owned)),
        );
        let target = mod_exports::target(Path::new(text(p, "target")), &protected)?;
        self.tasks.create(
            "export",
            json!({"plan":plan,"target":target,"gameRoot":root}),
            name,
        )
    }

    pub(super) fn mod_export_task(&self, task: &Value, ctx: &Context) -> Result<Value> {
        let request = &task["request"];
        let plan = &request["plan"];
        let root = text(request, "gameRoot");
        let mut protected = protected_dirs(root, &self.data_dir);
        protected.extend(
            array(&plan["files"])
                .iter()
                .filter_map(|f| Path::new(text(f, "source")).parent().map(Path::to_owned)),
        );
        let target = mod_exports::target(Path::new(text(request, "target")), &protected)?;
        if target != Path::new(text(request, "target")) {
            return Err(Error::new("file_changed", "输出目录已变化，请重新选择。"));
        }
        mod_exports::export(plan, &target, ctx)
    }
}
