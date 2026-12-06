use super::transactions as tx;
use super::*;
use std::{collections::BTreeMap, fs};
fn file_hash(file: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    mod_files::regular(file)?;
    let before = mod_files::full_stamp(file)?;
    let mut input = fs::File::open(file)?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    if before != mod_files::full_stamp(file)? {
        return Err(Error::new("file_changed", "读取期间原件已变化。"));
    }
    Ok(format!("{before}:{:x}", digest.finalize()))
}

fn witness(file: &Path, folder: bool) -> Result<String> {
    if folder {
        mod_files::directory(file, false, false)?;
        let mut evidence = Vec::new();
        for r in tx::tree(file)? {
            let p = tx::path(file, &r, false)?;
            evidence.push(json!({"path":r,"stamp":file_hash(&p)?}));
        }
        Ok(tx::digest(&serde_json::to_vec(
            &json!({"root":mod_files::full_stamp(file)?,"files":evidence}),
        )?))
    } else {
        mod_files::regular(file)?;
        file_hash(file)
    }
}
pub(super) fn command(
    s: &Service,
    command: &str,
    p: &Value,
    confirmation: &Value,
    settings: &Value,
    ctx: &Context,
) -> Option<Result<Value>> {
    if !matches!(
        command,
        "preview-recycle-favorites" | "recycle-favorite-files"
    ) {
        return None;
    }
    Some((|| {
        if command == "recycle-favorite-files" {
            approved(confirmation)?;
        }
        let ids = p["ids"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 256)
            .ok_or_else(|| Error::new("invalid_argument", "请选择最多 256 个外部原件。"))?;
        let mut protected = vec![
            s.data_dir.clone(),
            s.resources
                .lock()
                .map_err(|_| Error::new("service_poisoned", "资源路径需要重启。"))?
                .clone(),
        ];
        let root = s.root(settings)?;
        if !root.is_empty() {
            protected.push(PathBuf::from(root));
        }
        protected.extend(
            ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)"]
                .into_iter()
                .filter_map(std::env::var_os)
                .map(PathBuf::from),
        );
        let desktop = PathBuf::from(s.desktop(ctx)?);
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
        let mut items = BTreeMap::new();
        for id in ids {
            ctx.check()?;
            let id = id
                .as_str()
                .filter(|id| id.starts_with("favorite-file:"))
                .ok_or_else(|| Error::new("favorite_missing", "请选择外部收藏原件。"))?;
            let r = &settings["favoriteRefs"][id];
            let file = PathBuf::from(text(r, "absolutePath"));
            if !file.is_absolute()
                || file.parent().is_none()
                || file
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return Err(Error::new("protected_path", "请选择独立原件。"));
            }
            let real = dunce::canonicalize(&file)?;
            if !game::same_path(&file, &real)
                || protected
                    .iter()
                    .any(|base| real.starts_with(base) || base.starts_with(&real))
                || desktop.starts_with(&real)
                || home.as_ref().is_some_and(|h| h.starts_with(&real))
            {
                return Err(Error::new(
                    "protected_path",
                    "游戏、应用、系统和个人主目录受保护。",
                ));
            }
            let folder = r["referenceKind"] == "folder";
            let sources = if !folder && file.to_string_lossy().to_lowercase().ends_with("_dir.vpk")
            {
                crate::Vpk::open(&file)?
                    .files()
                    .iter()
                    .map(|(f, _)| f.clone())
                    .collect::<Vec<_>>()
            } else {
                vec![file]
            };
            for f in sources {
                items.insert(
                    f.clone(),
                    json!({"file":f,"stamp":witness(&f, folder)?,"folder":folder}),
                );
            }
        }
        let plan = items.values().cloned().collect::<Vec<_>>();
        if items
            .iter()
            .any(|(a, v)| v["folder"] == true && items.keys().any(|b| a != b && b.starts_with(a)))
        {
            return Err(Error::new("invalid_argument", "请只选择外层文件夹。"));
        }
        if command == "preview-recycle-favorites" {
            return Ok(json!(plan));
        }
        if p["plan"] != json!(plan) {
            return Err(Error::new("file_changed", "原件已变化，请重新确认。"));
        }
        let mut done = 0;
        for item in &plan {
            ctx.check()?;
            let file = Path::new(text(item, "file"));
            if witness(file, item["folder"] == true)? != text(item, "stamp") {
                return Err(Error::new("file_changed", "原件已变化，请重新确认。"));
            }
            recycle(file).map_err(|e| {
                Error::new(
                    "recycle_failed",
                    format!(
                        "已回收 {done}/{} 项；{}：{}",
                        plan.len(),
                        file.display(),
                        e.message
                    ),
                )
            })?;
            done += 1;
        }
        Ok(json!({"done":done}))
    })())
}
#[cfg(windows)]
fn recycle(file: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        core::PCWSTR,
        Win32::UI::Shell::{
            SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            FO_DELETE, SHFILEOPSTRUCTW,
        },
    };
    let name = file
        .as_os_str()
        .encode_wide()
        .chain([0, 0])
        .collect::<Vec<_>>();
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(name.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16,
        ..Default::default()
    };
    let result = unsafe { SHFileOperationW(&mut operation) };
    if result != 0
        || operation.fAnyOperationsAborted.as_bool()
        || fs::symlink_metadata(file).is_ok()
    {
        return Err(Error::new(
            "recycle_failed",
            format!("Windows 未完成回收（{result}）。"),
        ));
    }
    Ok(())
}
#[cfg(not(windows))]
fn recycle(_: &Path) -> Result<()> {
    Err(Error::new(
        "unsupported_platform",
        "系统回收站需要 Windows。",
    ))
}
