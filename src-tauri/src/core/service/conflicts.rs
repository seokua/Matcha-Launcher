use super::*;
use std::collections::{BTreeMap, HashSet};
impl Service {
    pub(super) fn scan_with_files(
        &self,
        settings: &Value,
        root: &str,
        ctx: &Context,
    ) -> Result<(Value, Vec<Value>)> {
        let shared = Arc::new(Mutex::new(Vec::new()));
        let files = shared.clone();
        let outer = ctx.clone();
        let context = Context {
            progress: Some(Arc::new(move |event| {
                if let Some(rows) = event["sharedFiles"].as_array() {
                    files.lock().expect("files").extend(rows.clone());
                } else {
                    outer.report(event);
                }
            })),
            ..ctx.clone()
        };
        let inventory = self.scan(settings, root, true, &context)?;
        let mut files = shared
            .lock()
            .map_err(|_| Error::new("service_poisoned", "资源索引需要重启。"))?
            .clone();
        files.sort_by(|a, b| text(a, "path").cmp(text(b, "path")));
        Ok((inventory, files))
    }
}
fn revision(owners: &[Value], mods: &[Value]) -> Result<String> {
    let mut ids = owners
        .iter()
        .map(|o| text(o, "id").to_owned())
        .collect::<Vec<_>>();
    ids.sort();
    Ok(serde_json::to_string(
        &ids.iter()
            .map(|id| {
                json!([
                    id,
                    mods.iter()
                        .find(|m| m["id"] == *id)
                        .map(|m| m["packageVersion"].clone())
                ])
            })
            .collect::<Vec<_>>(),
    )?)
}
fn marks(settings: &Value, root: &str, profile: &Value) -> serde_json::Map<String, Value> {
    array(&settings["modConflictReviews"])
        .into_iter()
        .find(|r| {
            r["profileId"] == profile["id"]
                && game::same_path(Path::new(text(r, "gameRoot")), Path::new(root))
        })
        .map(|r| object(&r["paths"]))
        .unwrap_or_default()
}
fn active(row: &Value, ids: &[Value]) -> Vec<Value> {
    array(&row["owners"])
        .into_iter()
        .filter(|o| ids.contains(&o["id"]))
        .collect()
}
fn state(
    row: &Value,
    owners: &[Value],
    mods: &[Value],
    marks: &serde_json::Map<String, Value>,
) -> Result<(&'static str, String, usize)> {
    let count = owners
        .iter()
        .map(|o| text(o, "signature"))
        .collect::<HashSet<_>>()
        .len();
    let revision = revision(owners, mods)?;
    let state = if count == 1 {
        "overlap"
    } else if marks.get(text(row, "path")) == Some(&json!(revision)) {
        "reviewed"
    } else {
        "pending"
    };
    Ok((state, revision, count))
}
fn summary(
    profile: &Value,
    rows: &[Value],
    mods: &[Value],
    marks: &serde_json::Map<String, Value>,
) -> Result<Value> {
    let ids = array(&profile["modIds"]);
    let mut counts = json!({"pending":0,"overlap":0,"reviewed":0});
    let mut by_mod = serde_json::Map::new();
    let mut pairs = BTreeMap::<String, Value>::new();
    for row in rows {
        let owners = active(row, &ids);
        if owners.len() < 2 {
            continue;
        }
        let (status, _, _) = state(row, &owners, mods, marks)?;
        counts[status] = json!(counts[status].as_u64().unwrap_or_default() + 1);
        for (i, o) in owners.iter().enumerate() {
            let id = text(o, "id");
            let tally = by_mod
                .entry(id.to_owned())
                .or_insert_with(|| json!({"pending":0,"overlap":0,"reviewed":0}));
            tally[status] = json!(tally[status].as_u64().unwrap_or_default() + 1);
            if status == "pending" {
                for other in owners.iter().take(i) {
                    if other["signature"] == o["signature"] {
                        continue;
                    }
                    let a = text(other, "id");
                    let key = serde_json::to_string(&[a, id])?;
                    let pair = pairs
                        .entry(key.clone())
                        .or_insert_with(|| json!({"id":key,"a":a,"b":id,"paths":[],"pathCount":0}));
                    pair["pathCount"] = json!(pair["pathCount"].as_u64().unwrap_or_default() + 1);
                    if array(&pair["paths"]).len() < 3 {
                        pair["paths"]
                            .as_array_mut()
                            .unwrap()
                            .push(row["path"].clone());
                    }
                }
            }
        }
    }
    Ok(
        json!({"counts":counts,"byMod":by_mod,"pendingPairs":pairs.into_values().collect::<Vec<_>>()}),
    )
}
pub(super) fn summaries(
    settings: &Value,
    root: &str,
    mods: &[Value],
    profiles: &[Value],
    files: &[Value],
) -> Result<Value> {
    let mut out = serde_json::Map::new();
    for profile in profiles {
        if !text(profile, "modsGameRoot").is_empty()
            && !game::same_path(Path::new(text(profile, "modsGameRoot")), Path::new(root))
        {
            continue;
        }
        out.insert(
            text(profile, "id").into(),
            summary(profile, files, mods, &marks(settings, root, profile))?,
        );
    }
    Ok(json!(out))
}
pub(super) fn command(
    s: &Service,
    command: &str,
    p: &Value,
    settings: &Value,
    ctx: &Context,
) -> Result<Value> {
    let root = s.require_root(settings, p)?;
    let (inv, files) = s.scan_with_files(settings, &root, ctx)?;
    let mods = array(&inv["mods"]);
    let profile = if p["profileId"].is_string() {
        profiles::views(settings, &mods)
            .into_iter()
            .find(|r| r["id"] == p["profileId"])
            .ok_or_else(|| Error::new("profile_missing", "方案已不存在。"))?
    } else {
        json!({"modIds":p["modIds"]})
    };
    if !text(&profile, "modsGameRoot").is_empty()
        && !game::same_path(Path::new(text(&profile, "modsGameRoot")), Path::new(&root))
    {
        return Err(Error::new(
            "profile_game_mismatch",
            "此方案属于另一游戏目录。",
        ));
    }
    let ids = profile["modIds"]
        .as_array()
        .ok_or_else(|| Error::new("invalid_argument", "需要 Mod 列表。"))?;
    let mut review = marks(settings, &root, &profile);
    if command != "mod-conflict-files" {
        let path = text(p, "path");
        let row = files
            .iter()
            .find(|r| r["path"] == path)
            .ok_or_else(|| Error::new("conflict_changed", "重叠路径已变化。"))?;
        let owners = active(row, ids);
        if owners.len() < 2 || p["revision"] != revision(&owners, &mods)? {
            return Err(Error::new(
                "conflict_changed",
                "参与 Mod 或包版本已变更，请核对新结果。",
            ));
        }
        let mut next = settings.clone();
        if command == "disable-mod-conflict-provider" {
            if !owners.iter().any(|o| o["id"] == p["modId"]) {
                return Err(Error::new("conflict_changed", "此 Mod 已不参与重叠。"));
            }
            let mut selected = profile.clone();
            selected["modIds"] = json!(ids
                .iter()
                .filter(|id| **id != p["modId"])
                .cloned()
                .collect::<Vec<_>>());
            selected["modsInitialized"] = json!(true);
            selected["modsGameRoot"] = json!(root);
            selected["updatedAt"] = json!(now());
            let list = next["profiles"].as_array_mut().unwrap();
            if let Some(row) = list.iter_mut().find(|r| r["id"] == selected["id"]) {
                *row = selected;
            }
            s.save(settings, next, ctx)?;
            return Ok(json!({"status":"saved","applies":"draft"}));
        }
        let reviewed = p["reviewed"]
            .as_bool()
            .ok_or_else(|| Error::new("invalid_argument", "请选择确认状态。"))?;
        if reviewed {
            review.insert(path.into(), p["revision"].clone());
        } else {
            review.remove(path);
        }
        let mut rows = array(&next["modConflictReviews"]);
        rows.retain(|r| {
            !(r["profileId"] == profile["id"]
                && game::same_path(Path::new(text(r, "gameRoot")), Path::new(&root)))
        });
        if !review.is_empty() {
            rows.push(json!({"profileId":profile["id"],"gameRoot":root,"paths":review}));
        }
        next["modConflictReviews"] = json!(rows);
        s.save(settings, next, ctx)?;
        return Ok(json!({"reviewed":reviewed,"summary":summary(&profile,&files,&mods,&review)?}));
    }
    let term = p
        .get("query")
        .map_or(Some(""), Value::as_str)
        .ok_or_else(|| Error::new("invalid_argument", "查询需要文本。"))?
        .trim()
        .replace('\\', "/")
        .to_lowercase();
    let page = p
        .get("page")
        .map_or(Some(0), Value::as_u64)
        .filter(|p| *p < 1_000_000)
        .ok_or_else(|| Error::new("invalid_argument", "页码无效。"))?;
    let view = text(p, "view");
    if p["profileId"].is_string() && !matches!(view, "pending" | "overlap" | "reviewed") {
        return Err(Error::new("invalid_argument", "请选择重叠分类。"));
    }
    let focus = text(p, "modId");
    let named = mods
        .iter()
        .filter(|m| {
            ["title", "sourceTitle", "file"]
                .iter()
                .any(|k| text(m, k).to_lowercase().contains(&term))
        })
        .map(|m| text(m, "id"))
        .collect::<HashSet<_>>();
    let mut result = Vec::new();
    let mut total = 0u64;
    let mut counts = json!({"pending":0,"overlap":0,"reviewed":0});
    for row in files {
        let owners = active(&row, ids);
        if owners.len() < 2
            || !focus.is_empty() && !owners.iter().any(|o| o["id"] == focus)
            || !text(&row, "path").contains(&term)
                && !owners.iter().any(|o| named.contains(text(o, "id")))
        {
            continue;
        }
        let (status, revision, versions) = state(&row, &owners, &mods, &review)?;
        if p["profileId"].is_string() {
            counts[status] = json!(counts[status].as_u64().unwrap_or_default() + 1);
            if status != view {
                continue;
            }
        }
        if total >= page * 50 && result.len() < 50 {
            let mut mod_ids = owners.iter().map(|o| o["id"].clone()).collect::<Vec<_>>();
            if !focus.is_empty() {
                mod_ids.sort_by_key(|id| id != &json!(focus));
            }
            let mut file = json!({"path":row["path"],"modIds":mod_ids});
            if p["profileId"].is_string() {
                file["revision"] = json!(revision);
                file["contentVersions"] = json!(versions);
            }
            result.push(file);
        }
        total += 1;
    }
    let mut output = json!({"total":total,"pageSize":50,"files":result});
    if p["profileId"].is_string() {
        output["counts"] = counts;
    }
    Ok(output)
}
