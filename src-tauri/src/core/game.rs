use crate::{game_config, mod_files, pe::Pe, processes, Error, Result};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    std::path::absolute(a)
        .ok()
        .zip(std::path::absolute(b).ok())
        .is_some_and(|(a, b)| {
            a.to_string_lossy()
                .eq_ignore_ascii_case(&b.to_string_lossy())
        })
}
pub fn inspect(root: &Path) -> Result<Value> {
    let root = dunce::canonicalize(mod_files::directory(root, false, false)?)?;
    Pe::open(&root.join("left4dead2.exe"))?.require(false, &[])?;
    mod_files::directory(&root.join("left4dead2"), false, false)?;
    let bin = mod_files::directory(&root.join("bin"), false, false)?;
    let mut dxvk = Value::Null;
    if mod_files::present(&bin.join("dxvk_d3d9.dll"))? {
        match Pe::open(&bin.join("dxvk_d3d9.dll")) {
            Ok(info) => dxvk = json!(info),
            Err(e) if e.code == "invalid_pe" => {}
            Err(e) => return Err(e),
        }
    }
    let mut platform = json!({"status":"absent"});
    if mod_files::present(&bin.join("l4p"))? {
        platform = match load_state(&root) {
            Ok(state) => {
                let mut p = json!({"status":state["status"],"host":"l4n"});
                for key in ["version", "installedAt", "lastError"] {
                    if let Some(v) = state.get(key) {
                        p[key] = v.clone();
                    }
                }
                if !state["pluginTransaction"].is_null() {
                    p["pendingPlugin"] = state["pluginTransaction"]["pluginId"].clone();
                }
                p
            }
            Err(e) => json!({"status":"unowned","error":e}),
        };
    }
    let mut pending = Vec::new();
    for entry in fs::read_dir(bin)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.starts_with(".l4p-install-") || name == ".l4p-operation.lock" {
            pending.push(name);
        }
    }
    Ok(
        json!({"gameRoot":root,"installed":true,"architecture":"x86","processes":processes::game_processes()?,"dxvk":dxvk,"platform":platform,"pendingOperations":pending}),
    )
}
pub(super) fn load_state(root: &Path) -> Result<Value> {
    let file =
        game_config::safe_file(root, &["bin", "l4p", "platform-state.json"])?.ok_or_else(|| {
            Error::new(
                "unowned_platform",
                "Existing bin/l4p has no valid L4P ownership record",
            )
        })?;
    let bytes = game_config::read_bounded(&file, 1024 * 1024)?;
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let state: Value = serde_json::from_slice(bytes).map_err(|e| {
        Error::new("invalid_json", "Invalid JSON document")
            .with_details(json!({"file":file,"reason":e.to_string()}))
    })?;
    let digest = |key: &str| {
        state[key].as_str().is_some_and(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        })
    };
    if state["platform"] != "l4p"
        || state["schemaVersion"] != 2
        || !state["gameRoot"]
            .as_str()
            .is_some_and(|s| same_path(&PathBuf::from(s), root))
        || !state["plugins"].is_object()
        || !digest("bridgeSha256")
    {
        return Err(Error::new(
            "unowned_platform",
            "Existing bin/l4p has no valid L4P ownership record",
        ));
    }
    Ok(state)
}
