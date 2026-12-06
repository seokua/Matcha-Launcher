use crate::{Error, Result};
use fs2::FileExt;
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::Path,
};

pub fn rebase_json(value: &mut Value, from: &Path, to: &Path) {
    match value {
        Value::String(text) => {
            if let Ok(relative) = Path::new(text).strip_prefix(from) {
                *text = to.join(relative).to_string_lossy().into_owned();
            }
        }
        Value::Array(a) => {
            for v in a {
                rebase_json(v, from, to);
            }
        }
        Value::Object(o) => {
            for v in o.values_mut() {
                rebase_json(v, from, to);
            }
            let changes = o
                .keys()
                .filter_map(|k| {
                    Path::new(k)
                        .strip_prefix(from)
                        .ok()
                        .map(|r| (k.clone(), to.join(r).to_string_lossy().into_owned()))
                })
                .collect::<Vec<_>>();
            for (old, new) in changes {
                if let Some(v) = o.remove(&old) {
                    o.insert(new, v);
                }
            }
        }
        _ => {}
    }
}

pub fn read_json(path: &Path, default: Value) -> Result<Value> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
            Error::new(
                "data_invalid",
                format!("{}：{e}；原文件已保留。", path.display()),
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(default),
        Err(e) => Err(e.into()),
    }
}

pub fn lock(path: &Path) -> Result<File> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::new("path_invalid", "数据文件缺少目录。"))?;
    fs::create_dir_all(parent)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("native.lock"))?;
    file.lock_exclusive()?;
    Ok(file)
}

pub fn write_json(path: &Path, value: &Value) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::new("path_invalid", "数据文件缺少目录。"))?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(path)
        .map_err(|e| Error::new("data_write_failed", e.to_string()))?;
    Ok(())
}
