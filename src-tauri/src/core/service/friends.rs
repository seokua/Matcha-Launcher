use super::*;
use std::{collections::BTreeMap, net::Ipv4Addr};
#[derive(Default)]
pub(super) struct Friends {
    rows: Mutex<BTreeMap<String, Value>>,
    #[cfg(windows)]
    libraries: Mutex<Option<SteamLibraries>>,
}
#[cfg(windows)]
struct SteamLibraries {
    // Drop the API wrappers before the client they call into.
    api: libloading::os::windows::Library,
    client: libloading::os::windows::Library,
}
fn public(ip: Ipv4Addr) -> bool {
    let n = u32::from(ip);
    let ranges = [
        (0, 8),
        (0x0a000000, 8),
        (0x64400000, 10),
        (0x7f000000, 8),
        (0xa9fe0000, 16),
        (0xac100000, 12),
        (0xc0000000, 24),
        (0xc0000200, 24),
        (0xc0a80000, 16),
        (0xc6120000, 15),
        (0xc6336400, 24),
        (0xcb007100, 24),
        (0xe0000000, 4),
        (0xf0000000, 4),
    ];
    !ranges
        .iter()
        .any(|(base, bits)| (n >> (32 - bits)) == (*base >> (32 - bits)))
}
fn group(rows: &[Value]) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for (i, p) in rows.iter().enumerate() {
        let endpoint = text(p, "ip")
            .parse::<Ipv4Addr>()
            .ok()
            .filter(|ip| public(*ip))
            .zip(p["port"].as_u64().filter(|p| (1..=65535).contains(p)));
        let connect = endpoint.map(|(ip, port)| format!("{ip}:{port}"));
        let query = endpoint.map(|(ip, port)| {
            format!(
                "{ip}:{}",
                p["query"]
                    .as_u64()
                    .filter(|p| (1..=65535).contains(p))
                    .unwrap_or(port)
            )
        });
        let lobby = text(p, "lobby");
        let id = format!(
            "friend:{}",
            connect
                .clone()
                .unwrap_or_else(|| if !lobby.is_empty() && lobby != "0" {
                    format!("lobby:{lobby}")
                } else {
                    format!("player:{i}")
                })
        );
        let row=out.entry(id.clone()).or_insert_with(||json!({"id":id,"addr":query.unwrap_or_default(),"connectAddr":connect,"name":connect.clone().unwrap_or_else(||if !lobby.is_empty()&&lobby!="0"{"游戏大厅".into()}else{"正在玩 Left 4 Dead 2".into()}),"label":"","favorite":false,"map":"","mode":"未知","modeId":"","players":null,"maxPlayers":null,"bots":null,"ping":null,"playerList":null,"tags":[],"vac":null,"password":null,"status":"unqueried","checkedAt":null,"lastSeen":null,"error":"","friends":[],"avatars":[]}));
        let name = text(p, "name")
            .chars()
            .filter(|c| !c.is_control())
            .take(128)
            .collect::<String>();
        row["friends"]
            .as_array_mut()
            .unwrap()
            .push(json!(if name.trim().is_empty() {
                "Steam 好友"
            } else {
                name.trim()
            }));
        row["avatars"]
            .as_array_mut()
            .unwrap()
            .push(p["avatar"].clone());
    }
    out
}
impl Friends {
    pub fn refresh(&self, s: &Service, ctx: &Context) -> Result<Value> {
        let presence = presence(s, ctx)?;
        let rows = group(&presence);
        let result = json!(rows.values().collect::<Vec<_>>());
        *self
            .rows
            .lock()
            .map_err(|_| Error::new("service_poisoned", "好友状态需要重启。"))? = rows;
        Ok(result)
    }
    pub fn detail(&self, s: &Service, id: &str, ctx: &Context) -> Result<Value> {
        let mut row = self
            .rows
            .lock()
            .map_err(|_| Error::new("service_poisoned", "好友状态需要重启。"))?
            .get(id)
            .cloned()
            .filter(|r| !text(r, "addr").is_empty())
            .ok_or_else(|| Error::new("friend_server_missing", "好友服务器已变化，请刷新。"))?;
        let connect = row["connectAddr"].clone();
        let status = s
            .core
            .call_native("server-probe", json!({"entry":row}), Value::Null, ctx)?;
        row.as_object_mut().unwrap().extend(object(&status));
        row["connectAddr"] = connect;
        row["playerList"] = Value::Null;
        self.rows.lock().unwrap().insert(id.into(), row.clone());
        Ok(row)
    }
    pub fn call(
        &self,
        s: &Service,
        command: &str,
        p: &Value,
        _settings: &Value,
        ctx: &Context,
    ) -> Option<Result<Value>> {
        match command {
            "friend-servers" => Some(self.refresh(s, ctx)),
            "friend-server-info" => Some(self.detail(s, text(p, "id"), ctx)),
            "favorite-friend-server" => {
                Some(self.detail(s, text(p, "id"), ctx).and_then(|entry| {
                    let result = s.core.favorite_presence(entry)?;
                    s.emit(json!({"type":"servers_changed"}));
                    Ok(result)
                }))
            }
            _ => None,
        }
    }
}
#[cfg(any(windows, test))]
fn client_path(roots: impl IntoIterator<Item = PathBuf>) -> Result<PathBuf> {
    roots
        .into_iter()
        .find(|root| root.join("steam.exe").is_file() && root.join("steamclient64.dll").is_file())
        .map(|root| root.join("steamclient64.dll"))
        .ok_or_else(|| {
            Error::new(
                "steam_offline",
                "未找到 Steam 客户端，请打开并登录 Steam 后刷新。",
            )
        })
}

#[cfg(windows)]
fn presence(s: &Service, ctx: &Context) -> Result<Vec<Value>> {
    use base64::Engine;
    use std::{
        ffi::{c_char, c_void},
        io::Cursor,
    };
    type Ptr = *mut c_void;
    #[repr(C)]
    #[derive(Default)]
    struct Played {
        id: u64,
        ip: u32,
        port: u16,
        query: u16,
        lobby: u64,
    }
    // Steam pipe creation and teardown are not thread safe, including DLL shutdown.
    let mut libraries = s
        .friends
        .libraries
        .lock()
        .map_err(|_| Error::new("steam_friends_unavailable", "Steam 好友接口需要重启。"))?;
    ctx.check()?;
    unsafe {
        if libraries.is_none() {
            let client_path = client_path(crate::steam::roots(None))?;
            let api = s.resource("assets/runtime/steam/steam_api64.dll")?;
            mod_files::regular(&api)?;
            mod_files::regular(&client_path)?;
            let client =
                libloading::os::windows::Library::load_with_flags(client_path, 0x100 | 0x800)
                    .map_err(|e| Error::new("steam_friends_unavailable", e.to_string()))?;
            let api = libloading::os::windows::Library::load_with_flags(api, 0x100 | 0x800)
                .map_err(|e| Error::new("steam_friends_unavailable", e.to_string()))?;
            // Keep the DLLs loaded: repeated unloading leaks Steam's internal resources.
            *libraries = Some(SteamLibraries { api, client });
        }
        let libraries = libraries.as_ref().expect("Steam libraries");
        let client = &libraries.client;
        let api = &libraries.api;
        macro_rules! fun {
            ($name:literal,$ty:ty) => {
                *api.get::<$ty>(concat!($name, "\0").as_bytes())
                    .map_err(|e| Error::new("steam_friends_unavailable", e.to_string()))?
            };
        }
        let factory = *client
            .get::<unsafe extern "C" fn(*const c_char, Ptr) -> Ptr>(b"CreateInterface\0")
            .map_err(|e| Error::new("steam_friends_unavailable", e.to_string()))?;
        // These versions must match the bundled Steamworks flat API wrappers.
        let object = factory(c"SteamClient023".as_ptr(), std::ptr::null_mut());
        if object.is_null() {
            return Err(Error::new(
                "steam_friends_unavailable",
                "Steam 接口不可用。",
            ));
        }
        let create = fun!(
            "SteamAPI_ISteamClient_CreateSteamPipe",
            unsafe extern "C" fn(Ptr) -> i32
        );
        let connect = fun!(
            "SteamAPI_ISteamClient_ConnectToGlobalUser",
            unsafe extern "C" fn(Ptr, i32) -> i32
        );
        let release_user = fun!(
            "SteamAPI_ISteamClient_ReleaseUser",
            unsafe extern "C" fn(Ptr, i32, i32)
        );
        let release_pipe = fun!(
            "SteamAPI_ISteamClient_BReleaseSteamPipe",
            unsafe extern "C" fn(Ptr, i32) -> bool
        );
        let shutdown = fun!(
            "SteamAPI_ISteamClient_BShutdownIfAllPipesClosed",
            unsafe extern "C" fn(Ptr) -> bool
        );
        struct Session {
            object: Ptr,
            pipe: i32,
            user: i32,
            release_user: unsafe extern "C" fn(Ptr, i32, i32),
            release_pipe: unsafe extern "C" fn(Ptr, i32) -> bool,
            shutdown: unsafe extern "C" fn(Ptr) -> bool,
        }
        impl Drop for Session {
            fn drop(&mut self) {
                unsafe {
                    if self.user != 0 {
                        (self.release_user)(self.object, self.pipe, self.user);
                    }
                    if self.pipe != 0 {
                        (self.release_pipe)(self.object, self.pipe);
                    }
                    // Pipe release alone leaves internal resources alive; both DLLs must
                    // remain loaded until this global cleanup finishes.
                    (self.shutdown)(self.object);
                }
            }
        }
        let mut session = Session {
            object,
            pipe: create(object),
            user: 0,
            release_user,
            release_pipe,
            shutdown,
        };
        let pipe = session.pipe;
        if pipe == 0 {
            return Err(Error::new("steam_offline", "请打开并登录 Steam。"));
        }
        let user = connect(object, pipe);
        session.user = user;
        if user == 0 {
            return Err(Error::new("steam_offline", "请打开并登录 Steam。"));
        }
        let logged_on = fun!(
            "SteamAPI_ISteamClient_GetISteamUser",
            unsafe extern "C" fn(Ptr, i32, i32, *const c_char) -> Ptr
        )(object, user, pipe, c"SteamUser023".as_ptr());
        if logged_on.is_null()
            || !fun!(
                "SteamAPI_ISteamUser_BLoggedOn",
                unsafe extern "C" fn(Ptr) -> bool
            )(logged_on)
        {
            return Err(Error::new("steam_offline", "请打开并登录 Steam。"));
        }
        let friends = fun!(
            "SteamAPI_ISteamClient_GetISteamFriends",
            unsafe extern "C" fn(Ptr, i32, i32, *const c_char) -> Ptr
        )(object, user, pipe, c"SteamFriends018".as_ptr());
        let utils = fun!(
            "SteamAPI_ISteamClient_GetISteamUtils",
            unsafe extern "C" fn(Ptr, i32, *const c_char) -> Ptr
        )(object, pipe, c"SteamUtils011".as_ptr());
        if friends.is_null() {
            return Err(Error::new("steam_friends_unavailable", "好友接口不可用。"));
        }
        let count = fun!(
            "SteamAPI_ISteamFriends_GetFriendCount",
            unsafe extern "C" fn(Ptr, i32) -> i32
        )(friends, 4);
        if !(0..=4096).contains(&count) {
            return Err(Error::new("steam_offline", "好友状态不可读取。"));
        }
        let by_index = fun!(
            "SteamAPI_ISteamFriends_GetFriendByIndex",
            unsafe extern "C" fn(Ptr, i32, i32) -> u64
        );
        let played = fun!(
            "SteamAPI_ISteamFriends_GetFriendGamePlayed",
            unsafe extern "C" fn(Ptr, u64, *mut Played) -> bool
        );
        let name = fun!(
            "SteamAPI_ISteamFriends_GetFriendPersonaName",
            unsafe extern "C" fn(Ptr, u64) -> *const c_char
        );
        let avatar = fun!(
            "SteamAPI_ISteamFriends_GetSmallFriendAvatar",
            unsafe extern "C" fn(Ptr, u64) -> i32
        );
        let image_size = fun!(
            "SteamAPI_ISteamUtils_GetImageSize",
            unsafe extern "C" fn(Ptr, i32, *mut u32, *mut u32) -> bool
        );
        let rgba = fun!(
            "SteamAPI_ISteamUtils_GetImageRGBA",
            unsafe extern "C" fn(Ptr, i32, *mut u8, i32) -> bool
        );
        let mut budget = 1024 * 1024;
        let mut rows = Vec::new();
        for i in 0..count {
            ctx.check()?;
            let id = by_index(friends, i, 4);
            let mut g = Played::default();
            if id == 0 || !played(friends, id, &mut g) || g.id != 550 {
                continue;
            }
            let pointer = name(friends, id);
            let mut bytes = Vec::new();
            if !pointer.is_null() {
                for i in 0..512 {
                    let b = *pointer.add(i) as u8;
                    if b == 0 {
                        break;
                    }
                    bytes.push(b);
                }
            }
            let mut image = Value::Null;
            if !utils.is_null() && budget > 8192 {
                let h = avatar(friends, id);
                let (mut w, mut height) = (0, 0);
                if h > 0 && image_size(utils, h, &mut w, &mut height) && w == 32 && height == 32 {
                    let mut pixels = vec![0; 4096];
                    if rgba(utils, h, pixels.as_mut_ptr(), 4096) {
                        let image_data = image::RgbaImage::from_raw(w, height, pixels)
                            .ok_or_else(|| Error::new("steam_avatar", "头像数据无效。"))?;
                        let mut out = Cursor::new(Vec::new());
                        image::DynamicImage::ImageRgba8(image_data)
                            .write_to(&mut out, image::ImageFormat::Png)
                            .map_err(|e| Error::new("steam_avatar", e.to_string()))?;
                        let encoded = format!(
                            "data:image/png;base64,{}",
                            base64::engine::general_purpose::STANDARD.encode(out.into_inner())
                        );
                        budget -= encoded.len();
                        image = json!(encoded);
                    }
                }
            }
            rows.push(json!({"name":String::from_utf8_lossy(&bytes),"avatar":image,"ip":Ipv4Addr::from(g.ip).to_string(),"port":g.port,"query":g.query,"lobby":g.lobby.to_string()}));
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_missing_default_steam_paths_and_requires_the_client_library() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("Program Files/Steam");
        let incomplete = directory.path().join("old Steam");
        let installed = directory.path().join("Steam 客户端");
        std::fs::create_dir(&incomplete).unwrap();
        std::fs::write(incomplete.join("steam.exe"), b"fixture").unwrap();
        std::fs::create_dir(&installed).unwrap();
        std::fs::write(installed.join("steam.exe"), b"fixture").unwrap();
        std::fs::write(installed.join("steamclient64.dll"), b"fixture").unwrap();
        assert_eq!(
            client_path([missing.clone(), incomplete.clone(), installed.clone()]).unwrap(),
            installed.join("steamclient64.dll")
        );
        assert_eq!(
            client_path([missing, incomplete]).unwrap_err().code,
            "steam_offline"
        );
    }
}
#[cfg(not(windows))]
fn presence(_: &Service, _: &Context) -> Result<Vec<Value>> {
    Err(Error::new(
        "unsupported_platform",
        "Steam 好友读取需要 Windows。",
    ))
}
