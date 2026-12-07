use super::transactions as tx;
use super::*;
use crate::{addonlist, pe::Pe, processes, steam};
use std::process::{Command, Stdio};
pub(super) fn steam_exe() -> Result<PathBuf> {
    steam::roots(None)
        .into_iter()
        .map(|r| r.join("steam.exe"))
        .find(|p| p.exists())
        .ok_or_else(|| Error::new("steam_missing", "请先安装并打开 Steam。"))
}
pub(super) fn require_steam(s: &Service) -> Result<()> {
    let exe = steam_exe()?;
    if s.core.call_native(
        "steam-running",
        json!({"steamExe":exe}),
        Value::Null,
        &Context::default(),
    )?["running"]
        != true
    {
        return Err(Error::new("steam_not_running", "请先打开 Steam 并登录。"));
    }
    Ok(())
}
pub(super) fn spawn(file: &Path, args: &[String], root: &Path) -> Result<u32> {
    let mut command = Command::new(file);
    command
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x00000008 | 0x00000200);
    }
    Ok(command.spawn()?.id())
}
pub(super) fn assert_clean(root: &Path) -> Result<()> {
    let stop = |path: &str| {
        Error::new(
            "clean_game_modified",
            format!("纯净对抗检测到 {path}，请选择 Steam 原版目录，或退出游戏后处理。"),
        )
    };
    let exe = tx::bytes(root, "left4dead2.exe")?
        .ok_or_else(|| Error::new("game_missing", "游戏入口不存在。"))?;
    if exe
        .windows(b"left4neko.dll".len())
        .any(|s| s == b"left4neko.dll")
    {
        return Err(stop("L4N 启动入口"));
    }
    if tx::bytes(root, "left4dead2/bin/game_shader_generic_neko.dll")?.is_some() {
        return Err(stop("Neko 着色器入口"));
    }
    if root.join("bin/dxvk_d3d9.dll").exists()
        && Pe::open(&root.join("bin/dxvk_d3d9.dll"))?
            .exports
            .contains(&"L4P_PlatformShimVersion".into())
    {
        return Err(stop("bin/dxvk_d3d9.dll"));
    }
    for base in ["", "bin/", "left4dead2/bin/"] {
        for name in [
            "d3d9.dll",
            "dxgi.dll",
            "wininet.dll",
            "winmm.dll",
            "version.dll",
            "dinput8.dll",
            "dsound.dll",
            "left4neko.dll",
            "skeeto.dll",
        ] {
            let name = format!("{base}{name}");
            if tx::bytes(root, &name)?.is_some() {
                return Err(stop(&name));
            }
        }
    }
    let content = root.join("left4dead2");
    let doc = addonlist::Document::read(&content.join("addonlist.txt"))?;
    for (name, state) in &doc.values {
        if state.enabled {
            return Err(stop(&format!("已启用附加内容 {name}")));
        }
    }
    for base in ["addons", "addons/workshop"] {
        let folder = content.join(base);
        if !folder.exists() {
            continue;
        }
        mod_files::directory(&folder, false, false)?;
        for e in std::fs::read_dir(folder)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if base == "addons" && name.eq_ignore_ascii_case("workshop") {
                continue;
            }
            let relative = format!("{base}/{name}");
            let m = std::fs::symlink_metadata(e.path())?;
            let key = addonlist::key(relative.strip_prefix("addons/").unwrap_or(&relative));
            if m.file_type().is_symlink()
                || name.to_lowercase().ends_with(".vdf")
                || (name.to_lowercase().ends_with(".vpk")
                    || m.is_dir() && e.path().join("addoninfo.txt").exists())
                    && doc.values.get(&key).is_none_or(|v| v.enabled)
            {
                return Err(stop(&relative));
            }
        }
    }
    Ok(())
}
pub(super) fn request_connection(
    s: &Service,
    root: &str,
    address: &str,
    processes: Vec<Value>,
    ctx: &Context,
) -> Result<Value> {
    if game_process(root, processes).is_none() {
        return Err(Error::new(
            "game_not_running",
            "游戏已退出，请刷新后再连接。",
        ));
    }
    let endpoint = crate::Endpoint::parse(address)?;
    ctx.check()?;
    s.native(
        "steam-connect",
        json!({"url":format!("steam://connect/{}:{}", endpoint.host, endpoint.port)}),
        ctx,
    )?;
    Ok(json!({"status":"requested"}))
}

pub(super) fn connect_running(
    s: &Service,
    settings: &Value,
    p: &Value,
    confirmation: &Value,
    ctx: &Context,
) -> Result<Value> {
    approved(confirmation)?;
    let root = s.require_root(settings, p)?;
    let processes = s
        .core
        .call_native("game-processes", json!({}), Value::Null, ctx)?;
    request_connection(
        s,
        &root,
        text(p, "address"),
        array(&processes["processes"]),
        ctx,
    )
}

fn launch(
    s: &Service,
    settings: &Value,
    p: &Value,
    connect: Option<String>,
    ctx: &Context,
) -> Result<Value> {
    let root = s.require_root(settings, p)?;
    let root_path = Path::new(&root);
    let mode = p
        .get("mode")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| s.mode.lock().expect("mode").clone());
    let mut spec = s.core.call_native(
        "game-launch-spec",
        json!({"mode":mode,"connect":connect,"settings":settings["gameSettings"]}),
        Value::Null,
        ctx,
    )?;
    tx::idle(root_path)?;
    require_steam(s)?;
    if mode == "clean" {
        let discovery = s.core.call("discover", json!({}))?;
        if !array(&discovery["games"])
            .iter()
            .any(|g| game::same_path(Path::new(text(g, "gameRoot")), root_path))
        {
            return Err(Error::new(
                "clean_steam_required",
                "请选择 Steam 登记的 L4D2 目录。",
            ));
        }
        assert_clean(root_path)?;
    } else {
        let host = libraries::local_l4n(root_path)?;
        let tracked = root_path.join("bin/l4p").exists();
        if host["enabled"] != true {
            return Err(Error::new(
                "platform_not_installed",
                "请先启用 L4N 或配置 Matcha 运行时。",
            ));
        }
        if tracked {
            let state = game::load_state(root_path)?;
            let skip = array(&spec["launchOptions"]).iter().any(|a| {
                a.as_str()
                    .is_some_and(|a| a.eq_ignore_ascii_case("-hide_neko"))
            });
            if state["status"] == "installed" && !skip {
                if tx::file_hash(root_path, "bin/neko/plugins/MatchaRuntime.dll")?
                    != state["bridgeSha256"].as_str().map(str::to_owned)
                {
                    return Err(Error::new(
                        "external_change",
                        "运行时入口已变化，请先核对。",
                    ));
                }
                let plugins = plugins::Plugins::inventory(s, &root, ctx)?;
                plugins::order(&plugins, &plugins::enabled(root_path)?)?;
            }
        }
        s.core.call_native(
            "game-settings-write",
            json!({"gameRoot":root,"settings":settings["gameSettings"],"beforeLaunch":true}),
            Value::Null,
            ctx,
        )?;
        let profile = p["profileId"]
            .as_str()
            .unwrap_or(text(settings, "activeProfileId"));
        s.mod_command(
            "apply-mod-profile",
            &json!({"id":profile,"gameRoot":root}),
            &json!({"approved":true,"source":"user"}),
            settings,
            ctx,
        )?;
    }
    ctx.check()?;
    tx::idle(root_path)?;
    let args = array(&spec["launchOptions"])
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::new("launch_arguments", "启动参数无效。"))
        })
        .collect::<Result<Vec<_>>>()?;
    let exe = root_path.join("left4dead2.exe");
    let pid = spawn(&exe, &args, root_path)?;
    spec["status"] = json!("requested");
    spec["pid"] = json!(pid);
    spec["gameRoot"] = json!(root);
    spec["appId"] = json!(550);
    spec["executable"] = json!(exe);
    Ok(spec)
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
        "launch" | "connect-server" | "stop-game" | "game-settings-l4n-launch"
    ) {
        return None;
    }
    Some((|| match command {
        "launch" => {
            approved(confirmation)?;
            launch(s, settings, p, None, ctx)
        }
        "connect-server" => {
            approved(confirmation)?;
            let id = text(p, "id");
            let server = if id.starts_with("friend:") {
                s.friends.refresh(s, ctx)?;
                s.friends.detail(s, id, ctx)?
            } else {
                array(&s.core.call("server-state", json!({}))?["servers"])
                    .into_iter()
                    .find(|r| r["id"] == id)
                    .ok_or_else(|| Error::new("server_missing", "服务器已不存在。"))?
            };
            let connect = server["connectAddr"]
                .as_str()
                .unwrap_or(text(&server, "addr"));
            crate::Endpoint::parse(connect)?;
            launch(s, settings, p, Some(connect.into()), ctx)
        }
        "stop-game" => {
            approved(confirmation)?;
            let root = s.require_root(settings, p)?;
            let games = processes::game_processes()?
                .into_iter()
                .filter(|v| {
                    game::same_path(
                        Path::new(text(v, "path")),
                        &Path::new(&root).join("left4dead2.exe"),
                    ) || quick_test::owned_process(&root, v)
                })
                .collect::<Vec<_>>();
            let target = games
                .iter()
                .find(|v| v["pid"] == p["pid"] && v["startedAt"] == p["startedAt"]);
            if let Some(target) = target {
                s.core.call_native(
                    "game-process-stop",
                    json!({"process":target}),
                    confirmation.clone(),
                    ctx,
                )
            } else if games.is_empty() {
                Ok(json!({"status":"exited"}))
            } else {
                Err(Error::new(
                    "game_process_changed",
                    "游戏进程已变化，请刷新后再试。",
                ))
            }
        }
        "game-settings-l4n-launch" => {
            let enabled = p["enabled"]
                .as_bool()
                .ok_or_else(|| Error::new("invalid_argument", "需要启动开关。"))?;
            let root = s.require_root(settings, p)?;
            if libraries::local_l4n(Path::new(&root))?["supportsLaunchToggle"] != true {
                return Err(Error::new(
                    "l4n_launch_unsupported",
                    "此 L4N 版本没有启动开关。",
                ));
            }
            let mut next = settings.clone();
            let mut args = text(&next["gameSettings"], "extraArgs")
                .split_whitespace()
                .filter(|a| !a.eq_ignore_ascii_case("-hide_neko"))
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if !enabled {
                args.push("-hide_neko".into());
            }
            next["gameSettings"]["extraArgs"] = json!(args.join(" "));
            s.save(settings, next, ctx)?;
            s.game_settings_reply(&s.settings()?, ctx)
        }
        _ => unreachable!(),
    })())
}
