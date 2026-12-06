use crate::{keyvalues, storage, Result};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub(crate) fn roots(explicit: Option<&str>) -> Vec<PathBuf> {
    let mut roots = BTreeSet::new();
    if let Some(path) = explicit {
        roots.insert(PathBuf::from(path));
    }
    #[cfg(windows)]
    {
        use winreg::{
            enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
            RegKey,
        };
        for (hive, key, name) in [
            (HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
            (HKEY_LOCAL_MACHINE, r"Software\Valve\Steam", "InstallPath"),
            (
                HKEY_LOCAL_MACHINE,
                r"Software\WOW6432Node\Valve\Steam",
                "InstallPath",
            ),
        ] {
            if let Ok(key) = RegKey::predef(hive).open_subkey(key) {
                if let Ok(path) = key.get_value::<String, _>(name) {
                    if Path::new(&path).is_absolute() {
                        roots.insert(PathBuf::from(path));
                    }
                }
            }
        }
        for name in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Some(path) = std::env::var_os(name) {
                roots.insert(PathBuf::from(path).join("Steam"));
            }
        }
    }
    roots.into_iter().collect()
}

fn vdf(path: &Path) -> Result<Option<Value>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(keyvalues::parse(&text)?)),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}
fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value
        .as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

pub fn discover(explicit: Option<&str>) -> Result<Value> {
    let mut games = Vec::new();
    let mut seen = BTreeSet::new();
    let mut found_roots = Vec::new();
    let mut issues = Vec::new();
    for steam in roots(explicit) {
        if !steam.join("steam.exe").is_file() {
            continue;
        }
        found_roots.push(steam.clone());
        let mut libraries = BTreeSet::from([steam.clone()]);
        match vdf(&steam.join("steamapps/libraryfolders.vdf")) {
            Ok(Some(index)) => {
                if let Some(entries) = field(&index, "libraryfolders").and_then(Value::as_object) {
                    for (id, entry) in entries {
                        if !id.bytes().all(|b| b.is_ascii_digit()) {
                            continue;
                        }
                        let path = entry
                            .as_str()
                            .or_else(|| field(entry, "path").and_then(Value::as_str));
                        if let Some(path) = path.filter(|p| Path::new(p).is_absolute()) {
                            libraries.insert(PathBuf::from(path));
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(error) => issues.push(json!(error)),
        }
        for library in libraries {
            let manifest = library.join("steamapps/appmanifest_550.acf");
            let state = match vdf(&manifest) {
                Ok(Some(value)) => value,
                Ok(None) => continue,
                Err(error) => {
                    issues.push(json!(error));
                    continue;
                }
            };
            let Some(app) = field(&state, "appstate") else {
                continue;
            };
            if field(app, "appid").and_then(Value::as_str) != Some("550") {
                continue;
            }
            let Some(name) = field(app, "installdir").and_then(Value::as_str) else {
                continue;
            };
            // Manifest paths may choose one folder name, never an arbitrary path.
            if name.is_empty() || name == "." || name == ".." || name.contains(['\\', '/', ':']) {
                continue;
            }
            let game = library.join("steamapps/common").join(name);
            if !game.join("left4dead2.exe").is_file() || !game.join("left4dead2").is_dir() {
                continue;
            }
            let game = dunce::canonicalize(game)?;
            if !seen.insert(game.to_string_lossy().to_lowercase()) {
                continue;
            }
            games.push(json!({"gameRoot":game,"steamRoot":steam,"steamExe":steam.join("steam.exe"),
                "appId":550,"build":field(app,"buildid").and_then(Value::as_str).unwrap_or_default()}));
        }
    }
    Ok(json!({"games":games,"steamRoots":found_roots,"issues":issues}))
}

pub fn profile(data_dir: &Path) -> Result<Value> {
    let settings = storage::read_json(&data_dir.join("settings.json"), json!({}))?;
    let mut dirs: BTreeSet<_> = roots(None).into_iter().collect();
    if let Some(root) = settings["gameRoot"].as_str() {
        let path = Path::new(root);
        if let Some(apps) = path.parent().and_then(Path::parent) {
            if apps
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("steamapps"))
            {
                if let Some(steam) = apps.parent() {
                    dirs.insert(steam.to_path_buf());
                }
            }
        }
    }
    #[cfg(windows)]
    let active = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Valve\Steam\ActiveProcess")
        .and_then(|key| key.get_value::<u32, _>("ActiveUser"))
        .ok()
        .filter(|id| *id > 0)
        .map(|id| (76561197960265728u64 + u64::from(id)).to_string());
    #[cfg(not(windows))]
    let active: Option<String> = None;
    for root in dirs {
        let Some(db) = vdf(&root.join("config/loginusers.vdf"))? else {
            continue;
        };
        let Some(users) = field(&db, "users").and_then(Value::as_object) else {
            continue;
        };
        let mut users: Vec<_> = users
            .iter()
            .filter(|(id, v)| {
                id.len() == 17 && id.bytes().all(|b| b.is_ascii_digit()) && v.is_object()
            })
            .collect();
        users.sort_by_key(|(id, user)| {
            let recent = field(user, "MostRecent").and_then(Value::as_str) == Some("1");
            let timestamp = field(user, "Timestamp")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            (
                active.as_ref().is_some_and(|current| current == *id),
                recent,
                timestamp,
            )
        });
        let Some((steam_id, user)) = users.last() else {
            continue;
        };
        let name = field(user, "PersonaName")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Steam 玩家");
        let mut avatar = None;
        for ext in ["png", "jpg", "jpeg"] {
            let path = root
                .join("config/avatarcache")
                .join(format!("{steam_id}.{ext}"));
            let stat = match fs::symlink_metadata(&path) {
                Ok(stat) => stat,
                Err(_) => continue,
            };
            if !stat.is_file() || stat.file_type().is_symlink() || stat.len() > 1024 * 1024 {
                continue;
            }
            let bytes = fs::read(path)?;
            let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                "png"
            } else if bytes.starts_with(&[255, 216, 255]) {
                "jpeg"
            } else {
                continue;
            };
            avatar = Some(format!(
                "data:image/{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            ));
            break;
        }
        return Ok(json!({"profile":{"steamId":steam_id,"personaName":name,"avatar":avatar}}));
    }
    Ok(json!({"profile":null}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovers_external_library_and_rejects_manifest_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let steam = dir.path().join("Steam");
        let library = dir.path().join("Library");
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        fs::create_dir_all(library.join("steamapps/common/L4D2/left4dead2")).unwrap();
        fs::write(steam.join("steam.exe"), b"fixture").unwrap();
        fs::write(
            library.join("steamapps/common/L4D2/left4dead2.exe"),
            b"fixture",
        )
        .unwrap();
        let path = library.to_string_lossy().replace('\\', "/");
        fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            format!(r#""libraryfolders" {{ "1" {{ "path" "{path}" }} }}"#),
        )
        .unwrap();
        let manifest = library.join("steamapps/appmanifest_550.acf");
        fs::write(
            &manifest,
            r#""AppState" {"appid" "550" "installdir" "L4D2" "buildid" "42"}"#,
        )
        .unwrap();
        let result = discover(steam.to_str()).unwrap();
        assert!(result["games"]
            .as_array()
            .unwrap()
            .iter()
            .any(|game| game["build"] == "42"));
        fs::write(
            &manifest,
            r#""AppState" {"appid" "550" "installdir" "../outside"}"#,
        )
        .unwrap();
        let result = discover(steam.to_str()).unwrap();
        assert!(!result["games"]
            .as_array()
            .unwrap()
            .iter()
            .any(|game| game["gameRoot"].as_str().unwrap().contains("outside")));
    }
}
