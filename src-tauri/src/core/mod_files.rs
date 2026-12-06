use crate::{processes, storage, Context, Error, Result};
use serde_json::{json, Value};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

pub fn regular(path: &Path) -> Result<Metadata> {
    let stat = fs::symlink_metadata(path)?;
    if !stat.is_file() || stat.file_type().is_symlink() {
        return Err(Error::new(
            "unsafe_path",
            format!("需要普通文件：{}", path.display()),
        ));
    }
    Ok(stat)
}
pub fn link_count(path: &Path) -> Result<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION},
        };
        let file = File::open(path)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
            .map_err(|e| Error::new("file_identity_failed", e.to_string()))?;
        Ok(u64::from(info.nNumberOfLinks))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(fs::metadata(path)?.nlink())
    }
}
pub fn directory(path: &Path, create: bool, allow_link: bool) -> Result<PathBuf> {
    if create {
        match fs::create_dir(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    let stat = fs::symlink_metadata(path)?;
    if stat.file_type().is_symlink() && !allow_link || !fs::metadata(path)?.is_dir() {
        return Err(Error::new(
            "unsafe_path",
            format!("需要真实文件夹：{}", path.display()),
        ));
    }
    Ok(path.to_path_buf())
}
pub fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
pub fn game_folder(content: &Path, name: &str) -> PathBuf {
    content.join(format!(".matcha-{name}"))
}
pub fn safe_relative(raw: &str) -> Result<PathBuf> {
    if raw.is_empty() || raw.len() > 2000 || raw.contains('\\') {
        return Err(Error::new("unsafe_path", "资源路径无效。"));
    }
    for part in raw.split('/') {
        let stem = part.split('.').next().unwrap_or_default().to_lowercase();
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with([' ', '.'])
            || part
                .chars()
                .any(|c| c.is_control() || "<>:\"|?*".contains(c))
            || ["con", "prn", "aux", "nul"].contains(&stem.as_str())
            || (stem.starts_with("com") || stem.starts_with("lpt"))
                && ["1", "2", "3", "4", "5", "6", "7", "8", "9", "¹", "²", "³"]
                    .contains(&stem[3..].as_ref())
        {
            return Err(Error::new(
                "unsafe_path",
                format!("资源路径无法安全写入 Windows：{raw}"),
            ));
        }
    }
    Ok(raw.split('/').collect())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Identity {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub modified_ms: f64,
}
impl Identity {
    pub fn read(path: &Path) -> Result<Self> {
        let stat = regular(path)?;
        Self::from_metadata(path, &stat)
    }
    pub fn from_metadata(path: &Path, stat: &Metadata) -> Result<Self> {
        #[cfg(windows)]
        let (dev, ino) = {
            use std::os::windows::fs::OpenOptionsExt;
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::{
                Foundation::HANDLE,
                Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION},
            };
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(0x02000000)
                .open(path)?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
                .map_err(|e| Error::new("file_identity_failed", e.to_string()))?;
            (
                u64::from(info.dwVolumeSerialNumber),
                (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            )
        };
        #[cfg(unix)]
        let (dev, ino) = {
            use std::os::unix::fs::MetadataExt;
            let _ = path;
            (stat.dev(), stat.ino())
        };
        let modified = stat
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_err(|e| Error::new("file_identity_failed", e.to_string()))?;
        let modified_ms =
            modified.as_secs() as f64 * 1000.0 + f64::from(modified.subsec_nanos()) / 1_000_000.0;
        Ok(Self {
            dev,
            ino,
            size: stat.len(),
            modified_ms,
        })
    }
    pub fn stamp(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.dev, self.ino, self.size, self.modified_ms
        )
    }
    pub fn matches_stamp(&self, stamp: &str) -> bool {
        let pieces: Vec<_> = stamp.split(':').collect();
        pieces.len() == 4
            && pieces[0].parse::<u64>().ok() == Some(self.dev)
            && pieces[1].parse::<u64>().ok() == Some(self.ino)
            && pieces[2].parse::<u64>().ok() == Some(self.size)
            && pieces[3]
                .parse::<f64>()
                .is_ok_and(|v| (v - self.modified_ms).abs() <= 0.00025)
    }
}

pub fn full_stamp(path: &Path) -> Result<String> {
    let stat = fs::symlink_metadata(path)?;
    let base = Identity::from_metadata(path, &stat)?;
    #[cfg(windows)]
    let changed_ms = {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO},
        };
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(0x02000000)
            .open(path)?;
        let mut info = FILE_BASIC_INFO::default();
        unsafe {
            GetFileInformationByHandleEx(
                HANDLE(file.as_raw_handle()),
                FileBasicInfo,
                &mut info as *mut _ as *mut _,
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        }
        .map_err(|e| Error::new("file_identity_failed", e.to_string()))?;
        let ticks = info.ChangeTime - 116444736000000000;
        (ticks / 10_000_000) as f64 * 1000.0 + (ticks % 10_000_000) as f64 / 10_000.0
    };
    #[cfg(unix)]
    let changed_ms = {
        use std::os::unix::fs::MetadataExt;
        stat.ctime() as f64 * 1000.0 + stat.ctime_nsec() as f64 / 1_000_000.0
    };
    Ok(format!("{}:{changed_ms}", base.stamp()))
}

pub fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| Error::new("path_invalid", "缺少输出目录。"))?,
    )?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)
        .map_err(|e| Error::new("write_failed", e.to_string()))?;
    Ok(())
}
pub fn create_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
pub fn copy_exclusive(source: &Path, target: &Path, ctx: &Context) -> Result<()> {
    let before = Identity::read(source)?;
    let mut input = File::open(source)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    let result = (|| {
        let mut buffer = vec![0; 512 * 1024];
        let mut done = 0;
        loop {
            ctx.check()?;
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            output.write_all(&buffer[..n])?;
            done += n as u64;
        }
        output.sync_all()?;
        if done != before.size || Identity::read(source)? != before {
            return Err(Error::new("file_changed", "复制期间来源文件已变化。"));
        }
        Ok(())
    })();
    drop(output);
    if result.is_err() {
        let _ = fs::remove_file(target);
    }
    result
}
pub fn link_or_copy(source: &Path, target: &Path, ctx: &Context) -> Result<()> {
    match fs::hard_link(source, target) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e.into()),
        Err(_) => copy_exclusive(source, target, ctx),
    }
}
pub fn idle(ctx: &Context) -> Result<()> {
    ctx.check()?;
    if processes::game_running()? {
        return Err(Error::new(
            "game_running",
            "请先退出游戏，再修改 Mod 文件或应用方案。",
        ));
    }
    Ok(())
}

pub struct GameGuard {
    pub root: PathBuf,
    pub content: PathBuf,
    lock: PathBuf,
    token: String,
    owned: bool,
}
impl GameGuard {
    pub fn acquire(root: &Path, lease: &Value, ctx: &Context) -> Result<Self> {
        idle(ctx)?;
        Self::acquire_library(root, lease, ctx)
    }
    pub fn acquire_library(root: &Path, lease: &Value, ctx: &Context) -> Result<Self> {
        Self::acquire_inner(root, lease, ctx, false)
    }
    pub fn acquire_recovery(root: &Path, lease: &Value, ctx: &Context) -> Result<Self> {
        idle(ctx)?;
        Self::acquire_inner(root, lease, ctx, true)
    }
    fn acquire_inner(root: &Path, lease: &Value, ctx: &Context, recovery: bool) -> Result<Self> {
        ctx.check()?;
        let root = dunce::canonicalize(directory(root, false, false)?)?;
        let content = directory(&root.join("left4dead2"), false, false)?;
        regular(&root.join("left4dead2.exe"))?;
        let lock = content.join(".matcha-mods.lock");
        let mut token = uuid::Uuid::new_v4().to_string();
        let owned = if !lease.is_null() {
            let existing = storage::read_json(&lock, Value::Null)?;
            if existing["owner"] != "matcha-mods"
                || existing["token"] != lease["token"]
                || existing["pid"] != lease["pid"]
                || !lease["token"].is_string()
            {
                return Err(Error::new(
                    "operation_in_progress",
                    "Mod 操作的锁已变化，请刷新。",
                ));
            }
            token = lease["token"].as_str().unwrap_or_default().to_owned();
            false
        } else {
            if present(&lock)? {
                regular(&lock)?;
                let old = storage::read_json(&lock, Value::Null)?;
                let stale = old["owner"] == "matcha-mods"
                    && old["pid"]
                        .as_u64()
                        .filter(|v| *v > 0 && *v <= u64::from(u32::MAX))
                        .is_some_and(|pid| !processes::alive(pid as u32));
                if !stale {
                    return Err(Error::new(
                        "operation_in_progress",
                        "另一项 Mod 操作尚未结束。",
                    ));
                }
                fs::remove_file(&lock)?;
            }
            create_bytes(
                &lock,
                &serde_json::to_vec(
                    &json!({"owner":"matcha-mods","pid":std::process::id(),"token":token}),
                )?,
            )?;
            true
        };
        let guard = Self {
            root,
            content,
            lock,
            token,
            owned,
        };
        let trash = game_folder(&guard.content, "trash");
        // A borrowed lease was already checked by the current transaction, including trash recovery.
        if owned && !recovery && present(&trash)? {
            directory(&trash, false, false)?;
            for row in fs::read_dir(trash)? {
                let path = row?.path();
                if path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok())
                {
                    directory(&path, false, false)?;
                    let record = path.join("record.json");
                    if present(&record)?
                        && storage::read_json(&record, Value::Null)?["state"] != "trashed"
                    {
                        return Err(Error::new(
                            "trash_recovery_required",
                            "回收站有未完成的操作，请先还原或继续删除。",
                        ));
                    }
                }
            }
        }
        Ok(guard)
    }
    pub fn lease(&self) -> Result<Value> {
        regular(&self.lock)?;
        let lease = storage::read_json(&self.lock, Value::Null)?;
        if lease["owner"] != "matcha-mods" || lease["token"] != self.token {
            return Err(Error::new("operation_in_progress", "Mod 操作的锁已变化。"));
        }
        Ok(lease)
    }
}
impl Drop for GameGuard {
    fn drop(&mut self) {
        if self.owned
            && storage::read_json(&self.lock, Value::Null).is_ok_and(|v| v["token"] == self.token)
        {
            let _ = fs::remove_file(&self.lock);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_stamps_preserve_the_full_integer_identity() {
        let identity = Identity {
            dev: 17,
            ino: 9007199254740993,
            size: 123,
            modified_ms: 1700000000123.25,
        };
        let exact_stamp = "17:9007199254740993:123:1700000000123.25";
        assert_eq!(identity.stamp(), exact_stamp);
        assert!(identity.matches_stamp(exact_stamp));
        assert!(!identity.matches_stamp("17:9007199254740992:123:1700000000123.25"));
        assert_ne!(
            identity,
            Identity {
                ino: 9007199254740992,
                ..identity.clone()
            }
        );
    }
}
