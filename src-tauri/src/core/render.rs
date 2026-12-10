use crate::{game_config, pe::Pe, Result};
use serde_json::{json, Value};
use std::{path::Path, sync::OnceLock};

pub(super) fn entries(root: &Path) -> Result<Vec<Value>> {
    let mut entries = Vec::new();
    for (route, name) in [("default", "d3d9.dll"), ("vulkan", "bin/dxvk_d3d9.dll")] {
        let parts = name.split('/').collect::<Vec<_>>();
        let Some(file) = game_config::safe_file(root, &parts)? else {
            continue;
        };
        let bytes = game_config::read_bounded(&file, 64 * 1024 * 1024)?;
        let version = Pe::parse(&file, &bytes)
            .ok()
            .filter(|pe| pe.architecture == "x86" && pe.dll)
            .and_then(|_| version(&bytes));
        entries.push(json!({"route":route,"path":name,"kind":if version.is_some(){"dxvk"}else{"unknown"},"version":version}));
    }
    Ok(entries)
}

fn version(bytes: &[u8]) -> Option<String> {
    static PATTERN: OnceLock<regex::Regex> = OnceLock::new();
    let pattern = PATTERN
        .get_or_init(|| regex::Regex::new(r"(?i)^(?:v|native-)?\d+\.\d+[a-z0-9.+_-]*$").unwrap());
    let tag = b"DXVK: \0";
    bytes.windows(tag.len()).enumerate().find_map(|(at, s)| {
        if s != tag {
            return None;
        }
        let start = at + tag.len();
        let value = bytes[start..bytes.len().min(start + 80)]
            .split(|b| *b == 0)
            .next()
            .and_then(|b| std::str::from_utf8(b).ok())?;
        pattern.is_match(value).then(|| value.to_owned())
    })
}

/// One-click deployments use bin/dxvk_d3d9.dll and need -vulkan.
/// Keep an existing default renderer and do not auto-enable Valve's stock DLL.
pub(super) fn prefer_vulkan(entries: &[Value]) -> bool {
    !entries.iter().any(|entry| entry["route"] == "default")
        && entries.iter().any(|entry| {
            entry["route"] == "vulkan"
                && entry["kind"] == "dxvk"
                && entry["version"]
                    .as_str()
                    .is_some_and(|v| !v.to_ascii_lowercase().starts_with("native-"))
        })
}

pub(super) fn auto_vulkan(root: &Path) -> Result<bool> {
    Ok(prefer_vulkan(&entries(root)?))
}
