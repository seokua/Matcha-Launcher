use crate::Result;
use serde_json::Value;
use std::path::Path;

#[cfg(windows)]
mod win {
    use super::*;
    use crate::Error;
    use serde_json::json;
    use windows::{
        core::PWSTR,
        Win32::{
            Foundation::{CloseHandle, FILETIME, HANDLE},
            System::{
                Diagnostics::ToolHelp::{
                    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                    TH32CS_SNAPPROCESS,
                },
                Threading::{
                    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                    PROCESS_QUERY_LIMITED_INFORMATION,
                },
            },
        },
    };

    pub(super) struct Handle(pub HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
    pub(super) fn identity(handle: HANDLE) -> Result<(String, String)> {
        let mut buffer = vec![0u16; 32768];
        let mut length = buffer.len() as u32;
        unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut length,
            )
        }
        .map_err(|e| Error::new("process_probe_failed", e.to_string()))?;
        let path = String::from_utf16_lossy(&buffer[..length as usize]);
        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) }
            .map_err(|e| Error::new("process_probe_failed", e.to_string()))?;
        let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        Ok((path, ticks.to_string()))
    }
    pub(super) fn matching(names: &[&str]) -> Result<Vec<Value>> {
        let snapshot = Handle(
            unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
                .map_err(|e| Error::new("process_probe_failed", e.to_string()))?,
        );
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        unsafe { Process32FirstW(snapshot.0, &mut entry) }
            .map_err(|e| Error::new("process_probe_failed", e.to_string()))?;
        let mut result = Vec::new();
        loop {
            let end = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if names
                .iter()
                .any(|expected| name.eq_ignore_ascii_case(expected))
            {
                let mut record =
                    json!({"pid":entry.th32ProcessID,"name":name[..name.len()-4],"path":null});
                if let Ok(handle) = unsafe {
                    OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION,
                        false,
                        entry.th32ProcessID,
                    )
                } {
                    let handle = Handle(handle);
                    if let Ok((path, started)) = identity(handle.0) {
                        record["path"] = json!(path);
                        record["startedAt"] = json!(started);
                    }
                }
                result.push(record);
            }
            if let Err(error) = unsafe { Process32NextW(snapshot.0, &mut entry) } {
                if error.code().0 != 0x80070012u32 as i32 {
                    return Err(Error::new("process_probe_failed", error.to_string()));
                }
                break;
            }
        }
        Ok(result)
    }
}
pub fn game_processes() -> Result<Vec<Value>> {
    #[cfg(windows)]
    {
        win::matching(&["left4dead2.exe", "l4d2bridge32.exe", "l4d2bridge64.exe"])
    }
    #[cfg(not(windows))]
    {
        Err(crate::Error::new(
            "unsupported_os",
            "Game operations require Windows",
        ))
    }
}
pub fn steam_running(exe: &Path) -> Result<bool> {
    #[cfg(windows)]
    {
        Ok(win::matching(&["steam.exe"])?.iter().any(|p| {
            p["path"]
                .as_str()
                .is_some_and(|path| crate::game::same_path(Path::new(path), exe))
        }))
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        Err(crate::Error::new(
            "unsupported_os",
            "Game operations require Windows",
        ))
    }
}
pub fn modules(process: &Value) -> Result<Vec<Value>> {
    use crate::Error;
    let pid = process["pid"]
        .as_u64()
        .filter(|n| *n > 0 && *n <= u32::MAX as u64)
        .ok_or_else(|| Error::new("process_changed", "进程 ID 无效。"))? as u32;
    let path = process["path"]
        .as_str()
        .map(Path::new)
        .filter(|p| {
            p.is_absolute()
                && p.file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("left4dead2.exe"))
        })
        .ok_or_else(|| Error::new("process_changed", "仅检查当前游戏的模块。"))?;
    let started = process["startedAt"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::new("process_changed", "进程身份不完整。"))?;
    #[cfg(windows)]
    {
        use serde_json::json;
        use windows::Win32::System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W,
                TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
            },
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        };
        let handle = win::Handle(
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
                .map_err(|e| Error::new("process_probe_failed", e.to_string()))?,
        );
        let identity = win::identity(handle.0)?;
        if identity.1 != started || !crate::game::same_path(Path::new(&identity.0), path) {
            return Err(Error::new("process_changed", "游戏进程已变化。"));
        }
        let snapshot = win::Handle(
            unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) }
                .map_err(|e| Error::new("process_probe_failed", e.to_string()))?,
        );
        let mut entry = MODULEENTRY32W {
            dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        unsafe { Module32FirstW(snapshot.0, &mut entry) }
            .map_err(|e| Error::new("process_probe_failed", e.to_string()))?;
        let mut modules = Vec::new();
        loop {
            let n = entry
                .szExePath
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExePath.len());
            modules.push(json!({"path":String::from_utf16_lossy(&entry.szExePath[..n]),"bytes":entry.modBaseSize}));
            if modules.len() > 4096 {
                return Err(Error::new("process_probe_limit", "游戏模块数量超过限制。"));
            }
            if let Err(e) = unsafe { Module32NextW(snapshot.0, &mut entry) } {
                if e.code().0 != 0x80070012u32 as i32 {
                    return Err(Error::new("process_probe_failed", e.to_string()));
                }
                break;
            }
        }
        if win::identity(handle.0)? != identity {
            return Err(Error::new("process_changed", "游戏进程已变化。"));
        }
        Ok(modules)
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, path, started);
        Err(Error::new(
            "unsupported_platform",
            "游戏模块读取需要 Windows。",
        ))
    }
}

pub fn stop(p: &Value) -> Result<Value> {
    use crate::Error;
    let pid = p["pid"]
        .as_u64()
        .filter(|pid| *pid > 0 && *pid <= 0x7fffffff);
    let path = p["path"].as_str().map(Path::new).filter(|path| {
        path.is_absolute()
            && path.file_name().is_some_and(|name| {
                name.to_string_lossy()
                    .eq_ignore_ascii_case("left4dead2.exe")
            })
    });
    let started = p["startedAt"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()));
    let (pid, path, started) = pid
        .zip(path)
        .zip(started)
        .map(|((pid, path), started)| (pid as u32, path, started))
        .ok_or_else(|| Error::new("game_process_changed", "游戏进程信息已变化，请刷新后再试。"))?;
    #[cfg(windows)]
    {
        use serde_json::json;
        use windows::Win32::{
            Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
            System::Threading::{
                OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_ACCESS_RIGHTS,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
            },
        };
        let handle = match unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION
                    | PROCESS_TERMINATE
                    | PROCESS_ACCESS_RIGHTS(0x100000),
                false,
                pid,
            )
        } {
            Ok(handle) => win::Handle(handle),
            Err(e) if e.code().0 == 0x80070057u32 as i32 => return Ok(json!({"status":"exited"})),
            Err(e) => return Err(Error::new("game_stop_failed", e.to_string())),
        };
        if unsafe { WaitForSingleObject(handle.0, 0) } == WAIT_OBJECT_0 {
            return Ok(json!({"status":"exited"}));
        }
        let (actual_path, actual_started) = win::identity(handle.0)?;
        if actual_started != started || !crate::game::same_path(Path::new(&actual_path), path) {
            return Err(Error::new(
                "game_process_changed",
                "游戏进程已变化，请刷新后再试。",
            ));
        }
        unsafe { TerminateProcess(handle.0, 1) }
            .map_err(|e| Error::new("game_stop_failed", e.to_string()))?;
        match unsafe { WaitForSingleObject(handle.0, 5000) } {
            WAIT_OBJECT_0 => Ok(json!({"status":"stopped"})),
            WAIT_TIMEOUT => Err(Error::new(
                "game_stop_timeout",
                "游戏已收到停止请求，进程仍在退出。",
            )),
            _ => Err(Error::new(
                "game_stop_failed",
                "未收到游戏退出结果，请刷新后检查。",
            )),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, path, started);
        Err(Error::new("unsupported_os", "强制停止游戏需要 Windows。"))
    }
}

#[cfg(windows)]
pub fn game_running() -> Result<bool> {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        },
    };
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
            .map_err(|e| crate::Error::new("process_probe_failed", e.to_string()))?;
        let result = (|| {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            Process32FirstW(snapshot, &mut entry)
                .map_err(|e| crate::Error::new("process_probe_failed", e.to_string()))?;
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_lowercase();
                if ["left4dead2.exe", "l4d2bridge32.exe", "l4d2bridge64.exe"]
                    .contains(&name.as_str())
                {
                    return Ok(true);
                }
                if let Err(error) = Process32NextW(snapshot, &mut entry) {
                    if error.code().0 != 0x80070012u32 as i32 {
                        return Err(crate::Error::new("process_probe_failed", error.to_string()));
                    }
                    break;
                }
            }
            Ok(false)
        })();
        let _ = CloseHandle(snapshot);
        result
    }
}
#[cfg(not(windows))]
pub fn game_running() -> Result<bool> {
    Ok(false)
}

#[cfg(windows)]
pub fn alive(pid: u32) -> bool {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    unsafe {
        let handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => handle,
            // Access denied is not evidence of a dead owner.
            Err(error) => return error.code().0 != 0x80070057u32 as i32,
        };
        let mut code = 259;
        let result = GetExitCodeProcess(handle, &mut code).is_err() || code == 259;
        let _ = CloseHandle(handle);
        result
    }
}
#[cfg(not(windows))]
pub fn alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}
