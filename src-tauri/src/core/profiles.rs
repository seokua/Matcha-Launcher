use crate::{Error, Result};
use serde_json::{json, Value};
use std::collections::HashSet;

fn ids(value: &Value) -> Result<Vec<String>> {
    let values = value
        .as_array()
        .ok_or_else(|| Error::new("invalid_profile", "方案需要 Mod ID 列表。"))?;
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for value in values {
        let id = value
            .as_str()
            .ok_or_else(|| Error::new("invalid_profile", "Mod ID 需要文本。"))?;
        if seen.insert(id.to_owned()) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}
fn same_root(a: &str, b: &str) -> bool {
    a.replace('\\', "/")
        .trim_end_matches('/')
        .eq_ignore_ascii_case(b.replace('\\', "/").trim_end_matches('/'))
}
pub fn views(settings: &Value, mods: &[Value]) -> Vec<Value> {
    settings["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|profile| {
            let mut profile = profile.clone();
            if profile["modsInitialized"] != true
                && profile["modIds"].as_array().is_none_or(Vec::is_empty)
            {
                profile["modIds"] = json!(mods
                    .iter()
                    .filter(|m| m["kind"] != "platform-package"
                        && m["error"].is_null()
                        && m["storage"] != "library"
                        && m["enabled"] != false)
                    .map(|m| m["id"].clone())
                    .collect::<Vec<_>>());
            }
            profile
        })
        .collect()
}
pub fn call(command: &str, p: &Value, confirmation: &Value) -> Result<Value> {
    let mut settings = p["settings"].clone();
    if !settings.is_object() || settings["profiles"].as_array().is_none_or(Vec::is_empty) {
        return Err(Error::new("settings_invalid", "需要有效的现有方案数据。"));
    }
    let id = p["id"].as_str().unwrap_or_default();
    let mods = p["mods"].as_array().cloned().unwrap_or_default();
    let root = p["gameRoot"].as_str().unwrap_or_default();
    let mut profiles = views(&settings, &mods);
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let result = match command {
        "profile-views" => return Ok(json!(profiles)),
        "profile-save" => {
            let mut profile = p["profile"].clone();
            let id = profile["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::new("invalid_profile", "方案需要 ID。"))?
                .to_owned();
            let name = profile["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Error::new("invalid_profile", "方案需要名称。"))?
                .trim()
                .to_owned();
            let selected = ids(&profile["modIds"])?;
            let previous = settings["profiles"]
                .as_array()
                .and_then(|ps| ps.iter().find(|p| p["id"] == id));
            let kept: HashSet<String> = previous
                .and_then(|p| p["modIds"].as_array())
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            for selected in &selected {
                if !kept.contains(selected) && settings["modMeta"][selected]["inbox"] == true {
                    settings["modMeta"][selected]["inbox"] = json!(false);
                }
            }
            profile["name"] = json!(name);
            profile["modIds"] = json!(selected);
            let list = settings["profiles"]
                .as_array_mut()
                .expect("validated profiles");
            list.retain(|p| p["id"] != id);
            list.push(profile);
            json!({"status":"saved","applies":"draft"})
        }
        "profile-select" => {
            if !profiles.iter().any(|p| p["id"] == id) {
                return Err(Error::new("profile_missing", "方案已不存在。"));
            }
            settings["activeProfileId"] = json!(id);
            json!({"status":"saved"})
        }
        "profile-delete" => {
            let list = settings["profiles"]
                .as_array_mut()
                .expect("validated profiles");
            list.retain(|p| p["id"] != id);
            if list.is_empty() {
                return Err(Error::new("last_profile", "至少保留一个方案。"));
            }
            let first = list[0]["id"].clone();
            if settings["activeProfileId"] == id {
                settings["activeProfileId"] = first;
            }
            if let Some(reviews) = settings["modConflictReviews"].as_array_mut() {
                reviews.retain(|r| r["profileId"] != id);
            }
            json!({"status":"saved"})
        }
        "profile-prepare-apply" | "profile-enable-new" | "profile-remove-missing" => {
            let selected_id = if command == "profile-enable-new" {
                settings["activeProfileId"].as_str().unwrap_or_default()
            } else {
                id
            };
            let profile = profiles
                .iter_mut()
                .find(|p| p["id"] == selected_id)
                .ok_or_else(|| Error::new("profile_missing", "方案已不存在。"))?;
            if profile["modsGameRoot"]
                .as_str()
                .is_some_and(|r| !r.is_empty() && !same_root(r, root))
            {
                return Err(Error::new(
                    "profile_game_mismatch",
                    "此方案属于另一游戏目录。",
                ));
            }
            let current = ids(&profile["modIds"])?;
            let known: HashSet<String> = mods
                .iter()
                .filter_map(|m| m["id"].as_str())
                .map(str::to_owned)
                .collect();
            let usable: HashSet<String> = mods
                .iter()
                .filter(|m| m["kind"] != "platform-package" && m["error"].is_null())
                .filter_map(|m| m["id"].as_str())
                .map(str::to_owned)
                .collect();
            let mut next = current.clone();
            let result = if command == "profile-prepare-apply" {
                settings["activeProfileId"] = profile["id"].clone();
                json!({"enabledIds":current})
            } else if command == "profile-enable-new" {
                let requested = ids(&p["modIds"])?;
                let enabled: Vec<_> = requested
                    .into_iter()
                    .filter(|id| usable.contains(id))
                    .collect();
                for id in &enabled {
                    if !next.contains(id) {
                        next.push(id.clone());
                    }
                }
                json!(enabled)
            } else {
                if confirmation["approved"] != true || confirmation["source"] != "user" {
                    return Err(Error::new("confirmation_required", "请确认移出缺失 Mod。"));
                }
                let requested: HashSet<_> = ids(&p["modIds"])?.into_iter().collect();
                let removed: Vec<_> = current
                    .into_iter()
                    .filter(|id| !known.contains(id) && requested.contains(id))
                    .collect();
                next.retain(|id| !removed.contains(id));
                json!({"removed":removed})
            };
            profile["modIds"] = json!(next);
            profile["modsInitialized"] = json!(true);
            profile["modsGameRoot"] = json!(root);
            profile["updatedAt"] = json!(now);
            let updated = profile.clone();
            for profile in settings["profiles"]
                .as_array_mut()
                .expect("validated profiles")
            {
                if profile["id"] == updated["id"] {
                    *profile = updated.clone();
                }
            }
            result
        }
        _ => return Err(Error::new("unknown_command", command)),
    };
    Ok(json!({"settings":settings,"result":result}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_other_state_and_guards_last_profile() {
        let original = json!({"profiles":[{"id":"a","name":"默认","modIds":["one"],"modsInitialized":true}],"activeProfileId":"a","favoriteRefs":{"kept":{"file":"source"}},"modMeta":{"two":{"inbox":true}}});
        let reply=call("profile-save",&json!({"settings":original,"profile":{"id":"a","name":" 战役 ","modIds":["one","two","two"]}}),&Value::Null).unwrap();
        assert_eq!(
            reply["settings"]["profiles"][0]["modIds"],
            json!(["one", "two"])
        );
        assert_eq!(reply["settings"]["favoriteRefs"], original["favoriteRefs"]);
        assert_eq!(reply["settings"]["modMeta"]["two"]["inbox"], false);
        assert_eq!(
            call(
                "profile-delete",
                &json!({"settings":original,"id":"a"}),
                &Value::Null
            )
            .unwrap_err()
            .code,
            "last_profile"
        );
    }
}
