use crate::{game_config, game_settings, mod_files, processes, Context, Error, Result};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant},
};

const TTL: Duration = Duration::from_secs(10 * 60);
const FIELDS: [(&str, &str); 12] = [
    ("display.mode", "窗口模式"),
    ("display.width", "分辨率宽"),
    ("display.height", "分辨率高"),
    ("display.refreshHz", "刷新率"),
    ("fpsMax", "帧率上限"),
    ("novid", "跳过开场动画"),
    ("console", "开局打开控制台"),
    ("lowViolence", "低血腥度"),
    ("consoleLog", "控制台输出写入 console.log"),
    ("highPriority", "高优先级"),
    ("extraArgs", "自定义启动项"),
    ("autoexec.enabled", "写入 autoexec.cfg 管理段"),
];

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn stale(message: &str) -> Error {
    Error::new("settings_plan_stale", message)
}

#[derive(Clone)]
struct Token {
    value: String,
    quoted: bool,
}

pub(super) fn parse_launch_options(text: &str) -> Result<Value> {
    static TOKEN: OnceLock<Regex> = OnceLock::new();
    let regex = TOKEN.get_or_init(|| Regex::new(r#""([^"]*)"|(\S+)"#).expect("token expression"));
    let mut tokens: Vec<_> = regex
        .captures_iter(text)
        .map(|capture| Token {
            value: capture
                .get(1)
                .or_else(|| capture.get(2))
                .expect("matched token")
                .as_str()
                .into(),
            quoted: capture.get(1).is_some(),
        })
        .collect();
    let mut skipped = Vec::new();
    if let Some(at) = tokens
        .iter()
        .position(|t| t.value.eq_ignore_ascii_case("%command%"))
    {
        if at > 0 {
            skipped.push(json!({"text":format!("{} %command%", tokens[..at].iter().map(|t| t.value.as_str()).collect::<Vec<_>>().join(" ")),"reason":"%command% 前面的包装命令只对 Steam 启动有效"}));
        }
        tokens.drain(..=at);
    }
    let mut groups: Vec<Vec<Token>> = Vec::new();
    for token in tokens {
        if groups.is_empty() || !token.quoted && game_settings::argument_start(&token.value) {
            groups.push(Vec::new());
        }
        groups.last_mut().expect("argument group").push(token);
    }
    let mut patch = json!({});
    let mut display = json!({});
    let mut extra: Vec<String> = Vec::new();
    let mut mode = None;
    let mut noborder = false;
    let mut width = None;
    let mut height = None;
    let mut refresh = None;
    for group in groups {
        let key = group[0].value.to_ascii_lowercase();
        let raw = group
            .iter()
            .map(|t| {
                if t.quoted {
                    format!("\"{}\"", t.value)
                } else {
                    t.value.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let values = &group[1..];
        if key == "-steam" {
            continue;
        }
        if [
            "+connect",
            "-secure",
            "-game",
            "-defaultgamedir",
            "-applaunch",
        ]
        .contains(&key.split('=').next().unwrap_or_default())
        {
            skipped.push(json!({"text":raw,"reason":"连接目标、游戏路径和安全模式由启动流程管理"}));
            continue;
        }
        let flag = match key.as_str() {
            "-novid" => Some("novid"),
            "-console" => Some("console"),
            "-lv" => Some("lowViolence"),
            "-condebug" => Some("consoleLog"),
            "-high" => Some("highPriority"),
            _ => None,
        };
        if values.is_empty() {
            if let Some(flag) = flag {
                patch[flag] = json!(true);
                continue;
            }
            if ["-fullscreen", "-full"].contains(&key.as_str()) {
                mode = Some("fullscreen");
                continue;
            }
            if ["-windowed", "-sw", "-window", "-win", "-startwindowed"].contains(&key.as_str()) {
                mode = Some("windowed");
                continue;
            }
            if key == "-noborder" {
                noborder = true;
                continue;
            }
        }
        let int = |min, max| {
            values.first().filter(|_| values.len() == 1).and_then(|v| {
                if v.value.is_empty() || !v.value.bytes().all(|c| c.is_ascii_digit()) {
                    return None;
                }
                v.value
                    .parse::<u64>()
                    .ok()
                    .filter(|n| *n >= min && *n <= max)
            })
        };
        if ["-w", "-width"].contains(&key.as_str()) {
            if let Some(n) = int(320, 7680) {
                width = Some((n, raw));
                continue;
            }
        }
        if ["-h", "-height"].contains(&key.as_str()) {
            if let Some(n) = int(320, 7680) {
                height = Some((n, raw));
                continue;
            }
        }
        if ["-refresh", "-freq"].contains(&key.as_str()) {
            if let Some(n) = int(24, 1000) {
                refresh = Some((n, raw));
                continue;
            }
        }
        if key == "+fps_max" {
            if let Some(n) = int(0, 1000) {
                patch["fpsMax"] = json!(n);
                continue;
            }
        }
        if group
            .iter()
            .any(|t| t.quoted && t.value.chars().any(char::is_whitespace))
            || raw.chars().any(|c| c == ';' || c.is_ascii_control())
        {
            skipped.push(json!({"text":raw,"reason":"含空格引号或分号，Matcha 的自定义启动项放不下，请手动处理"}));
            continue;
        }
        let plain = group
            .iter()
            .map(|t| t.value.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if game_settings::extra_tokens(&json!(plain)).is_ok() {
            extra.push(plain);
        } else {
            skipped.push(json!({"text":raw,"reason":"不是 - 或 + 开头的参数"}));
        }
    }
    if noborder {
        mode = Some("noborder");
    }
    if let Some(mode) = mode {
        display["mode"] = json!(mode);
    }
    match (width, height) {
        (Some((w, _)), Some((h, _))) => {
            display["width"] = json!(w);
            display["height"] = json!(h);
        }
        (Some((_, raw)), None) | (None, Some((_, raw))) => extra.push(raw),
        _ => {}
    }
    if let Some((n, raw)) = refresh {
        if mode == Some("fullscreen") {
            display["refreshHz"] = json!(n);
        } else {
            extra.push(raw);
        }
    }
    if !display.as_object().expect("display").is_empty() {
        patch["display"] = display;
    }
    Ok(json!({"patch":patch,"extra":extra,"skipped":skipped}))
}

fn split_groups(text: &str) -> Vec<String> {
    let mut groups = Vec::<String>::new();
    for token in text.split_whitespace() {
        if groups.is_empty() || game_settings::argument_start(token) {
            groups.push(token.into());
        } else {
            let group = groups.last_mut().expect("argument group");
            group.push(' ');
            group.push_str(token);
        }
    }
    groups
}
fn merge_extra(current: &str, imported: &[Value]) -> String {
    let key = |group: &str| {
        group
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let keys: Vec<_> = imported.iter().filter_map(Value::as_str).map(key).collect();
    split_groups(current)
        .into_iter()
        .filter(|g| !keys.contains(&key(g)))
        .chain(imported.iter().filter_map(Value::as_str).map(str::to_owned))
        .collect::<Vec<_>>()
        .join(" ")
}

fn paired(line: &str) -> bool {
    let mut quoted = false;
    let bytes = line.as_bytes();
    for (i, c) in bytes.iter().enumerate() {
        if !quoted && *c == b'/' && bytes.get(i + 1) == Some(&b'/') {
            break;
        }
        if *c == b'"' {
            quoted = !quoted;
        }
    }
    !quoted
}

pub(super) fn adopt_text(text: &str, enabled: bool, managed: &str) -> Value {
    let mut adopted: Vec<String> = Vec::new();
    let mut kept = Vec::new();
    let mut inside = false;
    let mut placed = false;
    let mut outside = 0;
    let place = |adopted: &mut Vec<String>, placed: &mut bool| {
        if !*placed && enabled && !managed.trim().is_empty() {
            adopted.extend(managed.split('\n').map(str::to_owned));
        }
        *placed = true;
    };
    for (_, _, line) in game_settings::lines(text.as_bytes()) {
        let line = std::str::from_utf8(line).expect("UTF-8 text");
        if let Some(open) = game_settings::marker(line.as_bytes()) {
            inside = open;
            if inside {
                place(&mut adopted, &mut placed);
            }
            continue;
        }
        if inside {
            continue;
        }
        if line.trim().is_empty() {
            if adopted.last().is_some_and(|s| !s.trim().is_empty()) {
                adopted.push(String::new());
            }
            continue;
        }
        if !paired(line) {
            kept.push(line.to_owned());
            continue;
        }
        adopted.push(line.trim().into());
        if !line.trim().starts_with("//") {
            outside += 1;
        }
    }
    place(&mut adopted, &mut placed);
    let draft = !enabled && !managed.trim().is_empty();
    if draft {
        adopted.extend(managed.split('\n').map(str::to_owned));
    }
    while adopted.last().is_some_and(|s| s.trim().is_empty()) {
        adopted.pop();
    }
    json!({"text":adopted.join("\n"),"kept":kept,"outside":outside,"draftLines":if draft {managed.split('\n').filter(|s| !s.trim().is_empty()).count()} else {0}})
}

fn describe(field: &str, value: &Value) -> String {
    if value.is_null() {
        return if field == "fpsMax" {
            "不加"
        } else {
            "自动"
        }
        .into();
    }
    if let Some(b) = value.as_bool() {
        return if b { "开" } else { "关" }.into();
    }
    if field == "display.mode" {
        if let Some(s) = value.as_str() {
            return match s {
                "default" => "默认",
                "fullscreen" => "全屏",
                "windowed" => "窗口",
                "noborder" => "无边框",
                _ => s,
            }
            .into();
        }
    }
    if field == "fpsMax" && value == 0 {
        return "不限制".into();
    }
    if value == "" {
        return "（空）".into();
    }
    value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string())
}
fn launch_changes(before: &Value, next: &Value) -> Vec<Value> {
    let get =
        |value: &Value, field: &str| field.split('.').fold(value.clone(), |v, k| v[k].clone());
    FIELDS.iter().filter_map(|(field,label)| {
        if field.is_empty() { return None; }
        let a = get(before,field); let b = get(next,field);
        (a != b).then(|| json!({"field":field,"label":label,"before":a,"after":b,"beforeText":describe(field,&a),"afterText":describe(field,&b)}))
    }).collect()
}
fn effective(settings: &Value, root: &str) -> Result<Value> {
    let auto_vulkan = !root.is_empty() && crate::render::auto_vulkan(Path::new(root))?;
    Ok(
        json!({"modded":game_settings::launch_spec_with_render("modded",None,Some(settings),auto_vulkan)?["launchOptions"],"clean":game_settings::launch_spec_with_render("clean",None,Some(settings),auto_vulkan)?["launchOptions"]}),
    )
}
fn managed_text(config: &Value) -> String {
    let mut lines: Vec<_> = config["values"]
        .as_object()
        .expect("validated autoexec")
        .iter()
        .filter_map(|(k, v)| {
            v.as_str()
                .filter(|s| !s.is_empty())
                .map(|s| format!("{k} \"{s}\""))
        })
        .collect();
    if let Some(extra) = config["extra"].as_str().filter(|s| !s.is_empty()) {
        lines.push(extra.into());
    }
    lines.join("\n")
}

struct ConfigPlan {
    file: PathBuf,
    hash: String,
    backup: PathBuf,
    kept: Vec<String>,
}
struct Plan {
    created: Instant,
    base: Value,
    next: Value,
    root: String,
    config: Option<ConfigPlan>,
}
#[derive(Default)]
pub struct Imports {
    plans: HashMap<String, Plan>,
}

impl Imports {
    pub fn call(&mut self, command: &str, p: &Value, ctx: &Context) -> Result<Value> {
        ctx.check()?;
        match command {
            "game-settings-import-parse" => {
                parse_launch_options(p["text"].as_str().unwrap_or_default())
            }
            "game-settings-import-preview" => self.preview(p, ctx),
            "game-settings-import-apply" => self.apply(p, ctx),
            _ => Err(Error::new("unknown_command", "未知设置导入命令。")),
        }
    }
    fn preview(&mut self, p: &Value, ctx: &Context) -> Result<Value> {
        let params = p.get("params").cloned().unwrap_or_else(|| json!({}));
        for key in params
            .as_object()
            .ok_or_else(|| Error::new("invalid_argument", "导入参数需要对象。"))?
            .keys()
        {
            if !["accountId", "launch", "cfg"].contains(&key.as_str()) {
                return Err(
                    Error::new("invalid_argument", format!("不认识的参数：{key}"))
                        .with_details(json!({"field":key})),
                );
            }
        }
        let root = p["gameRoot"].as_str().unwrap_or_default();
        let before = game_settings::validate(&p["settings"])?;
        let mut next = before.clone();
        let steam = game_config::steam_candidates(
            (!root.is_empty()).then(|| Path::new(root)),
            p.get("steamRoots"),
        )?;
        let candidates = steam["candidates"].as_array().expect("Steam candidates");
        let account_id = params.get("accountId").map(|id| {
            id.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| id.to_string())
        });
        let chosen = if let Some(account_id) = &account_id {
            candidates.iter().find(|c| c["accountId"] == *account_id)
        } else {
            candidates.iter().find(|c| c["text"] != "")
        };
        if account_id.is_some() && chosen.is_none() {
            return Err(
                Error::new("invalid_argument", "没有这个 Steam 账号的启动选项。")
                    .with_details(json!({"field":"accountId"})),
            );
        }
        let mut launch = json!({"candidates":candidates,"accountId":chosen.map(|c| &c["accountId"]),"text":chosen.map_or("",|c| c["text"].as_str().unwrap_or_default())});
        if !steam["reason"].is_null() {
            launch["reason"] = steam["reason"].clone();
        }
        if let Some(text) = chosen
            .and_then(|c| c["text"].as_str())
            .filter(|s| !s.is_empty() && params["launch"] != false)
        {
            let parsed = parse_launch_options(text)?;
            for (key, v) in parsed["patch"].as_object().expect("launch patch") {
                if key == "display" {
                    for (key, v) in v.as_object().expect("display patch") {
                        next["display"][key] = v.clone();
                    }
                } else {
                    next[key] = v.clone();
                }
            }
            next["extraArgs"] = json!(merge_extra(
                before["extraArgs"].as_str().expect("extra args"),
                parsed["extra"].as_array().expect("extra groups")
            ));
            if !parsed["patch"]["display"]["mode"].is_null()
                && parsed["patch"]["display"]["mode"] != "fullscreen"
            {
                next["display"]["refreshHz"] = Value::Null;
            }
            next = game_settings::validate(&next)?;
            launch["changes"] = json!(launch_changes(&before, &next));
            launch["added"] = parsed["extra"].clone();
            launch["skipped"] = parsed["skipped"].clone();
        }
        ctx.check()?;
        let mut cfg = Value::Null;
        let mut config_plan = None;
        if !root.is_empty() {
            let state = game_config::autoexec_state(Path::new(root))?;
            cfg = json!({"path":state["path"],"exists":state["exists"]});
            if !state["reason"].is_null() {
                cfg["reason"] = state["reason"].clone();
            } else if state["exists"] == true && params["cfg"] != false {
                let file = PathBuf::from(state["path"].as_str().expect("autoexec path"));
                let bytes = game_config::read_bounded(&file, game_config::TEXT_LIMIT);
                match bytes {
                    Err(e) if e.code == "platform_file_too_large" => {
                        cfg["reason"] = json!("文件超过 64 KiB，请手动整理")
                    }
                    Err(e) => return Err(e),
                    Ok(bytes)
                        if bytes.starts_with(&[0xff, 0xfe])
                            || bytes.starts_with(&[0xfe, 0xff])
                            || bytes.contains(&0) =>
                    {
                        cfg["reason"] =
                            json!("文件是 UTF-16 或包含空字符，游戏读不了，请先转成普通文本")
                    }
                    Ok(bytes) => {
                        let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
                        let (text, encoding) = match std::str::from_utf8(body) {
                            Ok(text) => (text.to_owned(), "utf-8"),
                            Err(_) => (encoding_rs::GBK.decode(body).0.into_owned(), "gbk"),
                        };
                        let adopted = adopt_text(
                            &text,
                            before["autoexec"]["enabled"] == true,
                            &managed_text(&before["autoexec"]),
                        );
                        if adopted["outside"].as_u64().unwrap_or_default() > 0 {
                            next["autoexec"] =
                                json!({"enabled":true,"values":{},"extra":adopted["text"]});
                            next = game_settings::validate(&next)?;
                            let name = format!(
                                "autoexec.cfg.matcha-import-{}.bak",
                                chrono::Local::now().format("%Y%m%d-%H%M%S")
                            );
                            let backup = file.with_file_name(name);
                            let digest = hash(&bytes);
                            for (key, v) in [
                                ("lines", adopted["outside"].clone()),
                                ("kept", adopted["kept"].clone()),
                                ("draftLines", adopted["draftLines"].clone()),
                                ("encoding", json!(encoding)),
                                ("text", adopted["text"].clone()),
                                ("hash", json!(digest)),
                                ("backup", json!(backup)),
                            ] {
                                cfg[key] = v;
                            }
                            config_plan = Some(ConfigPlan {
                                file,
                                hash: digest,
                                backup,
                                kept: adopted["kept"]
                                    .as_array()
                                    .expect("kept lines")
                                    .iter()
                                    .map(|v| v.as_str().expect("kept line").into())
                                    .collect(),
                            });
                        }
                    }
                }
            }
        }
        let mut result = json!({"planId":null,"launch":launch,"cfg":cfg});
        if result["launch"]["changes"]
            .as_array()
            .is_none_or(Vec::is_empty)
            && config_plan.is_none()
        {
            result["status"] = json!("nothing");
            return Ok(result);
        }
        self.plans.retain(|_, plan| plan.created.elapsed() <= TTL);
        let id = uuid::Uuid::new_v4().to_string();
        result["planId"] = json!(id);
        result["effective"] =
            json!({"before":effective(&before,root)?,"after":effective(&next,root)?});
        self.plans.insert(
            id,
            Plan {
                created: Instant::now(),
                base: before,
                next,
                root: root.into(),
                config: config_plan,
            },
        );
        Ok(result)
    }
    fn apply(&mut self, p: &Value, ctx: &Context) -> Result<Value> {
        let id = p["planId"].as_str().unwrap_or_default();
        let plan = self
            .plans
            .remove(id)
            .filter(|plan| plan.created.elapsed() <= TTL)
            .ok_or_else(|| {
                Error::new(
                    "settings_plan_missing",
                    "这次导入的预览已过期，请重新预览。",
                )
            })?;
        if game_settings::validate(&p["settings"])? != plan.base {
            return Err(stale("启动设置在预览后被改过了，请重新预览。"));
        }
        if p["gameRoot"] != plan.root {
            return Err(stale("游戏目录在预览后换过了，请重新预览。"));
        }
        let mut result = json!({"settings":plan.next,"result":{"applied":true}});
        if let Some(config) = plan.config {
            if processes::game_running()? {
                return Err(Error::new("game_running", "请先退出游戏再导入 CFG。"));
            }
            let root = Path::new(&plan.root);
            if game_settings::file_path(root, false)?.as_ref() != Some(&config.file) {
                return Err(stale("配置目录已变化，请重新预览。"));
            }
            let _lock = game_settings::FileLock::acquire(&config.file, ctx)?;
            let bytes = game_config::read_bounded(&config.file, game_config::TEXT_LIMIT)?;
            if hash(&bytes) != config.hash {
                return Err(stale("autoexec.cfg 在预览后被改过了，请重新预览。"));
            }
            ctx.check()?;
            mod_files::create_bytes(&config.backup, &bytes)?;
            let outside = if config.kept.is_empty() {
                String::new()
            } else {
                format!("{}\r\n", config.kept.join("\r\n"))
            };
            let content =
                game_settings::patch_autoexec(outside.as_bytes(), &result["settings"]["autoexec"])?;
            let mut temp =
                tempfile::NamedTempFile::new_in(config.file.parent().expect("cfg directory"))?;
            temp.write_all(&content)?;
            temp.as_file().sync_all()?;
            ctx.check()?;
            if processes::game_running()? {
                return Err(Error::new("game_running", "请先退出游戏再导入 CFG。"));
            }
            game_settings::file_path(root, false)?;
            if hash(&game_config::read_bounded(
                &config.file,
                game_config::TEXT_LIMIT,
            )?) != config.hash
            {
                return Err(stale(
                    "autoexec.cfg 刚被其他程序改过，原文件没动，请重新预览。",
                ));
            }
            temp.persist(&config.file)
                .map_err(|e| Error::new("write_failed", e.to_string()))?;
            result["result"]["backup"] = json!(config.backup);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn steam_parameters_and_adoption_preserve_groups_and_user_commands() {
        let parsed =
            parse_launch_options("X=1 %command% -sw -noborder -freq 60 -w 1920 -insecure -secure")
                .unwrap();
        assert_eq!(parsed["patch"], json!({"display":{"mode":"noborder"}}));
        assert_eq!(parsed["extra"], json!(["-insecure", "-w 1920", "-freq 60"]));
        assert_eq!(parsed["skipped"].as_array().unwrap().len(), 2);
        let adopted = adopt_text("// 注释\nrate 30000\n// >>> Matcha\nfps_max 0\n// <<< Matcha\nbad \"x\nalias st \"a;b\"\n",true,"fps_max \"144\"");
        assert_eq!(
            adopted["text"],
            "// 注释\nrate 30000\nfps_max \"144\"\nalias st \"a;b\""
        );
        assert_eq!(adopted["kept"], json!(["bad \"x"]));
        assert_eq!(adopted["outside"], 2);
    }
}
