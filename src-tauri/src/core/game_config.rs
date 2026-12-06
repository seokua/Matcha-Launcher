use crate::{game_settings, keyvalues, steam, Error, Result};
use serde_json::{json, Value};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) const TEXT_LIMIT: u64 = 64 * 1024;
const VDF_LIMIT: u64 = 32 * 1024 * 1024;

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value
        .as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}
fn missing(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

pub(super) fn safe_file(root: &Path, parts: &[&str]) -> Result<Option<PathBuf>> {
    let mut path = std::path::absolute(root)?;
    for i in 0..=parts.len() {
        if i > 0 {
            path.push(parts[i - 1]);
        }
        let stat = match fs::symlink_metadata(&path) {
            Ok(stat) => stat,
            Err(e) if missing(&e) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if stat.file_type().is_symlink()
            || if i == parts.len() {
                !stat.is_file()
            } else {
                !stat.is_dir()
            }
        {
            return Err(Error::new(
                "unsafe_path",
                "配置路径需要普通文件和真实目录。",
            ));
        }
    }
    Ok(Some(path))
}

pub(super) fn read_bounded(file: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut input = fs::File::open(file)?;
    let size = input.metadata()?.len();
    if size > limit {
        return Err(Error::new(
            "platform_file_too_large",
            "配置文件超过读取上限。",
        ));
    }
    let mut bytes = Vec::new();
    input.by_ref().take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != size {
        return Err(Error::new(
            "file_changed",
            "配置文件在读取时发生变化，请刷新。",
        ));
    }
    Ok(bytes)
}

pub(super) fn decode(bytes: &[u8]) -> String {
    if let Some(bytes) = bytes.strip_prefix(&[0xff, 0xfe]) {
        return String::from_utf16_lossy(
            &bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect::<Vec<_>>(),
        );
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(_) => encoding_rs::GB18030.decode(bytes).0.into_owned(),
    }
}

pub(super) fn autoexec_state(root: &Path) -> Result<Value> {
    let mut dir = std::path::absolute(root)?;
    for part in ["", "left4dead2", "cfg"] {
        if !part.is_empty() {
            dir.push(part);
        }
        let reason = match fs::symlink_metadata(&dir) {
            Ok(stat) if stat.file_type().is_symlink() || !stat.is_dir() => Some(format!(
                "{} 不是普通目录",
                if part.is_empty() {
                    "游戏目录"
                } else {
                    part
                }
            )),
            Ok(_) => None,
            Err(e) if missing(&e) => Some(format!(
                "{} 不存在",
                if part.is_empty() {
                    "游戏目录"
                } else {
                    part
                }
            )),
            Err(e) => return Err(e.into()),
        };
        if let Some(reason) = reason {
            return Ok(json!({"path":dir.join("autoexec.cfg"),"exists":false,"reason":reason}));
        }
    }
    let file = dir.join("autoexec.cfg");
    let mut result = json!({"path":file,"exists":false});
    for name in ["autoexec.cfg.matcha.bak"] {
        let backup = dir.join(name);
        if fs::symlink_metadata(&backup)
            .is_ok_and(|stat| stat.is_file() && !stat.file_type().is_symlink())
        {
            result["backup"] = json!(backup);
            break;
        }
    }
    let stat = match fs::symlink_metadata(&file) {
        Ok(stat) => stat,
        Err(e) if missing(&e) => return Ok(result),
        Err(e) => return Err(e.into()),
    };
    result["exists"] = json!(true);
    if stat.file_type().is_symlink() || !stat.is_file() {
        result["reason"] = json!("autoexec.cfg 不是普通文件");
        return Ok(result);
    }
    let mut bytes = Vec::new();
    fs::File::open(&file)?
        .take(TEXT_LIMIT)
        .read_to_end(&mut bytes)?;
    result["bytes"] = json!(stat.len());
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) || bytes.contains(&0) {
        result["text"] = json!("");
        result["truncated"] = json!(false);
        result["unreadable"] = json!("文件是 UTF-16 或包含空字符，游戏可能读不了，请转成普通文本");
        result["managed"] = json!({"present":false,"text":""});
        return Ok(result);
    }
    let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let text = std::str::from_utf8(body)
        .map(str::to_owned)
        .unwrap_or_else(|_| body.iter().map(|b| char::from(*b)).collect());
    let lines: Vec<_> = game_settings::lines(text.as_bytes())
        .map(|(_, _, line)| line)
        .collect();
    let start = lines
        .iter()
        .position(|line| game_settings::marker(line) == Some(true));
    let end = lines
        .iter()
        .position(|line| game_settings::marker(line) == Some(false));
    let managed = match (start, end) {
        (None, None) => json!({"present":false,"text":""}),
        (Some(start), Some(end)) if end >= start => {
            json!({"present":true,"text":lines[start+1..end].iter().map(|line| std::str::from_utf8(line).expect("UTF-8 text")).collect::<Vec<_>>().join("\n")})
        }
        _ => json!({"present":true,"text":"","broken":"标记缺失或顺序异常"}),
    };
    result["text"] = json!(text);
    result["truncated"] = json!(stat.len() > TEXT_LIMIT);
    result["managed"] = managed;
    Ok(result)
}

pub(super) fn steam_candidates(root: Option<&Path>, explicit: Option<&Value>) -> Result<Value> {
    let mut dirs: Vec<PathBuf> = explicit
        .and_then(Value::as_array)
        .map(|roots| {
            roots
                .iter()
                .filter_map(Value::as_str)
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_else(|| {
            steam::roots(None)
                .into_iter()
                .filter(|dir| dir.is_dir())
                .collect()
        });
    // The installed game can identify a separate Steam library.
    if let Some(root) = root {
        if let Some(common) = root.parent() {
            if let Some(apps) = common.parent() {
                if common
                    .file_name()
                    .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case("common"))
                    && apps
                        .file_name()
                        .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case("steamapps"))
                {
                    if let Some(steam) = apps.parent() {
                        dirs.push(steam.to_path_buf());
                    }
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|dir| seen.insert(dir.to_string_lossy().to_lowercase()));
    let mut candidates: Vec<Value> = Vec::new();
    let mut order = Vec::new();
    let mut problems = Vec::new();
    for dir in &dirs {
        if let Ok(Some(file)) = safe_file(dir, &["config", "loginusers.vdf"]) {
            if let Ok(db) = read_bounded(&file, VDF_LIMIT)
                .and_then(|bytes| keyvalues::parse(&String::from_utf8_lossy(&bytes)))
            {
                let mut users = Vec::new();
                if let Some(users_db) = field(&db, "users").and_then(Value::as_object) {
                    for (id, user) in users_db {
                        if id.len() != 17 || !id.bytes().all(|c| c.is_ascii_digit()) {
                            continue;
                        }
                        let Some(account) = id
                            .parse::<u64>()
                            .ok()
                            .and_then(|id| id.checked_sub(76561197960265728))
                        else {
                            continue;
                        };
                        let recent = field(user, "MostRecent").and_then(Value::as_str) == Some("1");
                        let at = field(user, "Timestamp")
                            .and_then(Value::as_str)
                            .and_then(|s| s.parse::<u64>().ok())
                            .unwrap_or_default();
                        users.push((recent, at, account.to_string()));
                    }
                }
                users.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
                order.extend(users.into_iter().map(|(_, _, id)| id));
            }
        }
        let entries = match fs::read_dir(dir.join("userdata")) {
            Ok(entries) => entries,
            Err(e) if missing(&e) => continue,
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            let account = entry.file_name().to_string_lossy().into_owned();
            if !entry.file_type()?.is_dir()
                || account == "0"
                || !account.bytes().all(|c| c.is_ascii_digit())
            {
                continue;
            }
            let read = (|| -> Result<Option<Value>> {
                let Some(file) =
                    safe_file(dir, &["userdata", &account, "config", "localconfig.vdf"])?
                else {
                    return Ok(None);
                };
                let db =
                    keyvalues::parse(&String::from_utf8_lossy(&read_bounded(&file, VDF_LIMIT)?))?;
                let mut data = &db;
                for key in [
                    "UserLocalConfigStore",
                    "Software",
                    "Valve",
                    "Steam",
                    "apps",
                    "550",
                    "LaunchOptions",
                ] {
                    data = field(data, key).unwrap_or(&Value::Null);
                }
                Ok(Some(
                    json!({"accountId":account,"text":data.as_str().unwrap_or_default().trim(),"source":file}),
                ))
            })();
            match read {
                Ok(Some(candidate)) => {
                    if let Some(existing) = candidates
                        .iter_mut()
                        .find(|c| c["accountId"] == candidate["accountId"])
                    {
                        if existing["text"] == "" && candidate["text"] != "" {
                            *existing = candidate;
                        }
                    } else {
                        candidates.push(candidate);
                    }
                }
                Ok(None) => {}
                Err(e) => problems.push(e.message),
            }
        }
    }
    let rank = |candidate: &Value| {
        order
            .iter()
            .position(|id| candidate["accountId"] == *id)
            .unwrap_or(order.len())
    };
    candidates.sort_by_key(rank);
    for (i, candidate) in candidates.iter_mut().enumerate() {
        candidate["recent"] = json!(i == 0 && !order.is_empty() && rank(candidate) == 0);
    }
    let mut reply = json!({"candidates":candidates});
    if dirs.is_empty() {
        reply["reason"] = json!("没找到 Steam 安装目录");
    } else if reply["candidates"].as_array().is_some_and(Vec::is_empty) {
        reply["reason"] = json!(problems
            .first()
            .map(String::as_str)
            .unwrap_or("Steam 里还没有账号的本地配置"));
    }
    Ok(reply)
}

fn radar(root: &Path) -> Result<Value> {
    const LABELS: [(&str, &str); 9] = [
        ("Enabled", "启用雷达"),
        ("RangeMeters", "探测范围"),
        ("IconOpacity", "图标不透明度"),
        ("WeaponIconOpacity", "整体不透明度"),
        ("ClientItemGlow", "物品发光"),
        ("ClientGlowRangeMeters", "发光距离"),
        ("Scale", "整体大小"),
        ("Rows", "行数"),
        ("Columns", "列数"),
    ];
    let mut reply = json!({"source":"bin/l4p/data/ragdoll.supply-radar/settings.ini","status":"missing","rows":[]});
    let Some(file) = safe_file(
        root,
        &["bin", "l4p", "data", "ragdoll.supply-radar", "settings.ini"],
    )?
    else {
        return Ok(reply);
    };
    let text = decode(&read_bounded(&file, 256 * 1024)?);
    let mut section = false;
    let mut rows: Vec<Value> = Vec::new();
    for line in text.split(['\r', '\n']).map(str::trim) {
        if let Some(head) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = head.eq_ignore_ascii_case("supplyradar");
            continue;
        }
        if !section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            continue;
        }
        let label = LABELS.iter().find(|(k, _)| k.eq_ignore_ascii_case(key));
        let row = json!({"key":label.map_or(key, |(k,_)| k),"label":label.map_or(key, |(_,l)| l),"value":value.trim_start()});
        if let Some(existing) = rows.iter_mut().find(|r| r["key"] == row["key"]) {
            *existing = row;
        } else {
            rows.push(row);
        }
    }
    rows.sort_by_key(|row| !LABELS.iter().any(|(k, _)| row["key"] == *k));
    reply["status"] = json!("read");
    reply["rows"] = json!(rows);
    Ok(reply)
}

pub fn summary(root: &Path) -> Result<Value> {
    let cfg = autoexec_state(root)?;
    let text = if let Some(reason) = cfg["unreadable"]
        .as_str()
        .or_else(|| cfg["reason"].as_str())
    {
        reason
    } else if !cfg["managed"]["broken"].is_null() {
        "管理段标记异常"
    } else if cfg["managed"]["present"] == true {
        "已找到 Matcha 管理段"
    } else if cfg["truncated"] == true {
        "文件较大，管理段待核对"
    } else if cfg["exists"] == true {
        "已有玩家 CFG"
    } else {
        "尚无 autoexec.cfg"
    };
    let radar = radar(root).unwrap_or_else(|e| json!({"source":"bin/l4p/data/ragdoll.supply-radar/settings.ini","status":"error","error":e.message,"rows":[]}));
    Ok(json!({"root":root,"autoexec":text,"radar":radar}))
}
