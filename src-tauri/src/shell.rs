use std::{
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::Path,
    process::Command,
    ptr,
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED},
        UI::{
            Shell::{
                Common::ITEMIDLIST, ILFindLastID, SHOpenFolderAndSelectItems, SHParseDisplayName,
                ShellExecuteW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
};

struct Apartment(bool);
impl Apartment {
    fn enter() -> Result<Self, String> {
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if result == RPC_E_CHANGED_MODE {
            return Ok(Self(false));
        }
        result.ok().map_err(|e| e.to_string())?;
        Ok(Self(true))
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}
struct ItemIdList(*mut ITEMIDLIST);
impl ItemIdList {
    fn parse(path: &Path) -> Result<Self, String> {
        let mut name: Vec<u16> = dunce::simplified(path)
            .as_os_str()
            .encode_wide()
            .map(|c| {
                if c == u16::from(b'/') {
                    u16::from(b'\\')
                } else {
                    c
                }
            })
            .collect();
        if name.contains(&0) {
            return Err("路径包含无效字符。".into());
        }
        name.push(0);
        let mut list = Self(ptr::null_mut());
        unsafe { SHParseDisplayName(PCWSTR(name.as_ptr()), None, &mut list.0, 0, None) }
            .map_err(|e| e.to_string())?;
        if list.0.is_null() {
            return Err("无法解析文件位置。".into());
        }
        Ok(list)
    }
}
impl Drop for ItemIdList {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0.cast())) };
        }
    }
}

pub fn reveal(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !path.exists() {
        return Err("路径已不存在。".into());
    }
    if path.is_dir() {
        return Command::new("explorer.exe")
            .arg(dunce::simplified(path))
            .creation_flags(0x08000000)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string());
    }
    let _apartment = Apartment::enter()?;
    let file = ItemIdList::parse(path)?;
    let parent = path.parent().ok_or("无法定位父目录。")?;
    let folder = ItemIdList::parse(parent)?;
    let child = unsafe { ILFindLastID(file.0) };
    unsafe { SHOpenFolderAndSelectItems(folder.0, Some(&[child.cast_const()]), 0) }
        .map_err(|e| e.to_string())
}

pub fn open_url(url: &str) -> Result<(), String> {
    if url.contains('\0') {
        return Err("连接地址无效。".into());
    }
    let _apartment = Apartment::enter()?;
    let name: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(name.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    let code = result.0 as isize;
    if code <= 32 {
        return Err(format!(
            "无法提交连接请求，请确认 Steam 已安装（系统错误 {code}）。"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::{SHGetPathFromIDListEx, GPFIDL_DEFAULT};

    #[test]
    fn shell_item_keeps_spaces_commas_and_unicode() {
        let _apartment = Apartment::enter().unwrap();
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("示例 库, test");
        std::fs::create_dir(&folder).unwrap();
        let file = folder.join("模型 pack, 01.vpk");
        std::fs::write(&file, b"fixture").unwrap();
        for path in [&folder, &file] {
            let item = ItemIdList::parse(path).unwrap();
            let mut result = vec![0u16; 32768];
            unsafe { SHGetPathFromIDListEx(item.0, &mut result, GPFIDL_DEFAULT) }
                .ok()
                .unwrap();
            let end = result.iter().position(|c| *c == 0).unwrap();
            assert_eq!(
                String::from_utf16(&result[..end]).unwrap().to_lowercase(),
                path.to_string_lossy().to_lowercase()
            );
        }
    }
}
