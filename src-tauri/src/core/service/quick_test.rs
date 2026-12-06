use super::transactions as tx;
use super::*;
use crate::{mod_files::Identity, Vpk};
use std::{collections::HashSet, fs, time::Instant};
pub(super) fn owned_process(root: &str, process: &Value) -> bool {
    let file = Path::new(text(process, "path"));
    let Some(folder) = file.parent() else {
        return false;
    };
    if !game::same_path(
        folder.parent().unwrap_or(Path::new("")),
        &Path::new(root).join(".matcha-tests"),
    ) || file.file_name().is_none_or(|n| n != "left4dead2.exe")
        || uuid::Uuid::parse_str(
            folder
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default(),
        )
        .is_err()
    {
        return false;
    }
    storage::read_json(&folder.join("environment.json"), Value::Null)
        .is_ok_and(|v| v["owner"] == "matcha-quick-test" && v["gameRoot"] == root)
}
fn preset(p: &Value) -> Result<Value> {
    let ids = p["modIds"]
        .as_array()
        .filter(|v| v.len() <= 64 && v.iter().all(Value::is_string))
        .ok_or_else(|| Error::new("test_selection_invalid", "请选择最多 64 个测试 Mod。"))?;
    let map = text(p, "map");
    if !regex::Regex::new(r"(?i)^[a-z0-9_][a-z0-9_-]{0,95}$")
        .unwrap()
        .is_match(map)
        || text(p, "mapModId").is_empty()
    {
        return Err(Error::new("test_map_invalid", "请选择地图包中的地图。"));
    }
    if !p["width"]
        .as_u64()
        .is_some_and(|w| [960, 1280, 1600].contains(&w))
        || !p["quiet"].is_boolean()
        || !p["infiniteAmmo"].is_boolean()
    {
        return Err(Error::new("test_options_invalid", "测试窗口或开关无效。"));
    }
    let mut unique = Vec::new();
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    Ok(
        json!({"modIds":unique,"mapModId":p["mapModId"],"map":map,"width":p["width"],"quiet":p["quiet"],"infiniteAmmo":p["infiniteAmmo"]}),
    )
}
fn source(s: &Service, root: &str, id: &str, ctx: &Context) -> Result<PathBuf> {
    Ok(PathBuf::from(text(
        &s.core.call_native(
            "mod-resolve",
            json!({"gameRoot":root,"id":id}),
            Value::Null,
            ctx,
        )?,
        "file",
    )))
}
fn maps(id: &str, vpk: &Vpk) -> Vec<Value> {
    vpk.entries()
        .filter_map(|(path, _)| {
            path.strip_prefix("maps/")
                .and_then(|p| p.strip_suffix(".bsp"))
                .filter(|p| !p.contains('/'))
                .map(|map| json!({"id":map,"source":vpk.info()["title"],"modId":id}))
        })
        .collect()
}
fn status(s: &Service, root: &str) -> Result<Value> {
    let mut saved = storage::read_json(&s.data_dir.join("quick-test.json"), json!({}))?;
    let games = crate::processes::game_processes()?;
    if saved["gameRoot"] != root || !saved["last"].is_object() {
        return Ok(json!({"state":if games.is_empty(){"idle"}else{"busy"}}));
    }
    let last = &saved["last"];
    let directory = PathBuf::from(text(last, "directory"));
    if !directory.starts_with(Path::new(root).join(".matcha-tests"))
        || uuid::Uuid::parse_str(
            directory
                .file_name()
                .and_then(|p| p.to_str())
                .unwrap_or_default(),
        )
        .is_err()
    {
        return Err(Error::new("test_session_invalid", "测试环境归属需要检查。"));
    }
    let process = games.iter().find(|p| {
        p["pid"] == last["pid"]
            && game::same_path(
                Path::new(text(p, "path")),
                &directory.join("left4dead2.exe"),
            )
    });
    let mut ready = last["readyAt"].is_string();
    let mut configured = false;
    let mut log_path = Value::Null;
    for base in ["flare", "left4dead2", "update", "bin", ""] {
        let file = directory.join(base).join("console.log");
        if !file.exists() {
            continue;
        }
        use std::io::{Read, Seek, SeekFrom};
        mod_files::regular(&file)?;
        let mut input = fs::File::open(&file)?;
        let length = input.metadata()?.len();
        input.seek(SeekFrom::Start(length.saturating_sub(256 * 1024)))?;
        let mut b = Vec::new();
        input.take(256 * 1024).read_to_end(&mut b)?;
        let text = String::from_utf8_lossy(&b);
        if text.contains(&format!("FLARE_TEST_CONFIG_{}", super::text(last, "token"))) {
            configured = true;
            log_path = json!(file);
        }
        ready |= text.contains(&format!("FLARE_TEST_READY_{}", super::text(last, "token")));
    }
    let mut result = last.clone();
    result["state"] = json!(if process.is_some() {
        if ready {
            "ready"
        } else {
            "loading"
        }
    } else if games.is_empty() {
        "exited"
    } else {
        "busy"
    });
    result["configured"] = json!(configured);
    result["processRunning"] = json!(process.is_some());
    result["failure"] = json!(if process.is_none() && !ready && games.is_empty() {
        "游戏在进场前退出，请查看测试日志。"
    } else {
        ""
    });
    result["logFile"] = log_path;
    if ready && saved["last"]["readyAt"].is_null() {
        saved["last"]["readyAt"] = json!(now());
        storage::write_json(&s.data_dir.join("quick-test.json"), &saved)?;
        result["readyAt"] = saved["last"]["readyAt"].clone();
    }
    Ok(result)
}
fn environment(root: &Path, selected: &[(String, Vpk)]) -> Result<Value> {
    let mut files = Vec::new();
    let mut dirs = HashSet::<String>::from_iter(
        [
            "bin",
            "platform/config",
            "left4dead2/addons",
            "left4dead2/cfg",
            "flare/cfg",
            "flare/addons",
            "flare/maps",
            "flare/scripts/vscripts",
            "update",
        ]
        .map(str::to_owned),
    );
    let add = |source: PathBuf, target: String, kind: &str, files: &mut Vec<Value>| -> Result<()> {
        let stamp = if kind == "junction" {
            mod_files::directory(&source, false, false)?;
            mod_files::full_stamp(&source)?
        } else {
            Identity::read(&source)?.stamp()
        };
        files.push(json!({"source":source,"target":target,"kind":kind,"stamp":stamp}));
        Ok(())
    };
    add(
        root.join("left4dead2.exe"),
        "left4dead2.exe".into(),
        "link",
        &mut files,
    )?;
    if root.join("steam_appid.txt").exists() {
        add(
            root.join("steam_appid.txt"),
            "steam_appid.txt".into(),
            "copy",
            &mut files,
        )?;
    }
    let excluded = regex::Regex::new(
        r"(?i)^(dxvk.*|d3d9|dinput8|winmm|winhttp|wininet|version|shaderapivk)\.dll$",
    )
    .unwrap();
    for base in ["bin", "left4dead2/bin"] {
        let folder = root.join(base);
        if !folder.exists() {
            continue;
        }
        mod_files::directory(&folder, false, false)?;
        dirs.insert(base.into());
        for e in fs::read_dir(folder)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if !e.file_type()?.is_file() || excluded.is_match(&name) {
                continue;
            }
            let ext = name
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if ["dll", "flt", "asi", "cfg", "txt", "bin"].contains(&ext.as_str()) {
                add(
                    e.path(),
                    format!("{base}/{name}"),
                    if ["cfg", "txt", "bin"].contains(&ext.as_str()) {
                        "copy"
                    } else {
                        "link"
                    },
                    &mut files,
                )?;
            }
        }
    }
    let platform = root.join("platform");
    if platform.exists() {
        for name in tx::tree(&platform)? {
            if name.starts_with("config/") {
                continue;
            }
            add(
                platform.join(&name),
                format!("platform/{name}"),
                "copy",
                &mut files,
            )?;
        }
    }
    let mut mounts = Vec::new();
    for (i, (_, vpk)) in selected.iter().enumerate() {
        let base = format!("mounts/mod-{i}");
        dirs.insert(base.clone());
        mounts.push(base.clone());
        for (index, (file, _)) in vpk.files().iter().enumerate() {
            let name = if index == 0 {
                "pak01_dir.vpk".into()
            } else {
                let stem = file.file_stem().unwrap_or_default().to_string_lossy();
                let shard = stem.rsplit('_').next().unwrap_or_default();
                format!("pak01_{shard}.vpk")
            };
            add(file.clone(), format!("{base}/{name}"), "link", &mut files)?;
        }
    }
    let pak = regex::Regex::new(r"(?i)^pak\d+_(dir|\d{3})\.vpk$").unwrap();
    for base in [
        "update",
        "left4dead2_dlc3",
        "left4dead2_dlc2",
        "left4dead2_dlc1",
        "left4dead2",
        "hl2",
    ] {
        let folder = root.join(base);
        if !folder.exists() {
            continue;
        }
        mod_files::directory(&folder, false, false)?;
        dirs.insert(base.into());
        mounts.push(base.into());
        for e in fs::read_dir(&folder)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if pak.is_match(&name) || name.ends_with(".cache") {
                add(
                    e.path(),
                    format!("{base}/{name}"),
                    if name.ends_with(".cache") {
                        "copy"
                    } else {
                        "link"
                    },
                    &mut files,
                )?;
            }
        }
        for name in [
            "maps",
            "materials",
            "models",
            "resource",
            "scenes",
            "particles",
            "expressions",
            "scripts",
            "shaders",
            "gfx",
        ] {
            let from = folder.join(name);
            if from.exists() {
                add(from, format!("{base}/{name}"), "junction", &mut files)?;
            }
        }
        let sound = folder.join("sound");
        if sound.exists() {
            mod_files::directory(&sound, false, false)?;
            dirs.insert(format!("{base}/sound"));
            for e in fs::read_dir(sound)? {
                let e = e?;
                let name = e.file_name().to_string_lossy().into_owned();
                let kind = if e.file_type()?.is_dir() {
                    "junction"
                } else if name.ends_with(".cache") {
                    "copy"
                } else {
                    "link"
                };
                add(e.path(), format!("{base}/sound/{name}"), kind, &mut files)?;
            }
        }
    }
    for name in [
        "steam.inf",
        "dxsupport_override.cfg",
        "glbaseshaders.cfg",
        "shader_cache.cfg",
    ] {
        let p = root.join("left4dead2").join(name);
        if p.exists() {
            add(p, format!("left4dead2/{name}"), "copy", &mut files)?;
        }
    }
    let defaults=regex::Regex::new(r"(?i)^(config_default\.cfg|moddefaults\.txt|settings_default\.scr|user_default\.scr|(?:cpu|gpu|gpu_mem|mem)_level_\d_pc(?:_ss)?\.ekv)$").unwrap();
    let cfg = root.join("left4dead2/cfg");
    if cfg.exists() {
        for e in fs::read_dir(cfg)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if defaults.is_match(&name) {
                add(e.path(), format!("flare/cfg/{name}"), "copy", &mut files)?;
            }
        }
    }
    let mut dirs = dirs.into_iter().collect::<Vec<_>>();
    dirs.sort();
    Ok(json!({"version":4,"files":files,"dirs":dirs,"mounts":mounts}))
}
fn intact(folder: &Path, plan: &Value) -> Result<bool> {
    for f in array(&plan["files"]) {
        let target = folder.join(text(&f, "target"));
        if f["kind"] == "junction" {
            if !target.exists()
                || !game::same_path(
                    &dunce::canonicalize(&target)?,
                    Path::new(text(&f, "source")),
                )
            {
                return Ok(false);
            }
        } else if !target.exists()
            || f["kind"] == "link" && Identity::read(&target)?.stamp() != text(&f, "stamp")
        {
            return Ok(false);
        }
    }
    Ok(true)
}
pub(super) fn prepare(s: &Service, root: &str, raw: &Value, ctx: &Context) -> Result<Value> {
    let started = Instant::now();
    let preset = preset(raw)?;
    tx::idle(Path::new(root))?;
    let mut ids = array(&preset["modIds"])
        .into_iter()
        .filter(|id| *id != preset["mapModId"])
        .collect::<Vec<_>>();
    ids.push(preset["mapModId"].clone());
    let mut selected = Vec::new();
    for id in ids {
        let id = id.as_str().unwrap();
        selected.push((id.to_owned(), Vpk::open(&source(s, root, id, ctx)?)?));
    }
    if !selected
        .iter()
        .filter(|(id, _)| preset["mapModId"] == *id)
        .flat_map(|(id, vpk)| maps(id, vpk))
        .any(|m| m["id"] == preset["map"])
    {
        return Err(Error::new("test_map_missing", "指定地图包内没有这张地图。"));
    }
    let plan = environment(Path::new(root), &selected)?;
    let key = tx::digest(&serde_json::to_vec(&plan)?);
    let cache_file = s.data_dir.join("quick-test-cache.json");
    let mut cache = storage::read_json(&cache_file, json!([]))?;
    let mut hit = false;
    let mut directory = None;
    struct Prepared {
        folder: Option<PathBuf>,
    }
    impl Drop for Prepared {
        fn drop(&mut self) {
            if let Some(folder) = &self.folder {
                let _ = fs::remove_dir_all(folder);
            }
        }
    }
    let mut cleanup = Prepared { folder: None };
    for row in array(&cache) {
        if row["gameRoot"] == root && row["fingerprint"] == key {
            let folder = PathBuf::from(text(&row, "directory"));
            if folder.starts_with(Path::new(root).join(".matcha-tests"))
                && folder.exists()
                && intact(&folder, &plan)?
            {
                directory = Some(folder);
                hit = true;
                break;
            }
        }
    }
    let folder = if let Some(directory) = directory {
        directory
    } else {
        let parent = Path::new(root).join(".matcha-tests");
        tx::ensure_folder(&parent)?;
        let folder = parent.join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&folder)?;
        cleanup.folder = Some(folder.clone());
        storage::write_json(
            &folder.join("environment.json"),
            &json!({"owner":"matcha-quick-test","gameRoot":root,"plan":plan}),
        )?;
        for dir in array(&plan["dirs"]) {
            tx::ensure_folder(&folder.join(dir.as_str().unwrap()))?;
        }
        for f in array(&plan["files"]) {
            ctx.check()?;
            let from = Path::new(text(&f, "source"));
            let to = tx::path(&folder, text(&f, "target"), true)?;
            match text(&f, "kind") {
                "junction" => {
                    #[cfg(windows)]
                    junction::create(from, to)?;
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(from, to)?;
                }
                "copy" => mod_files::copy_exclusive(from, &to, ctx)?,
                _ => {
                    mod_files::regular(from)?;
                    fs::hard_link(from, to)?;
                }
            }
        }
        let quote = |p: &Path| format!("\"{}\"", p.to_string_lossy().replace('\\', "/"));
        let mut search = vec!["flare".to_owned()];
        search.extend(
            array(&plan["mounts"])
                .iter()
                .map(|v| v.as_str().unwrap().to_owned()),
        );
        search.push(".".into());
        let info=format!("\"GameInfo\" {{ game \"Matcha - Quick Test\" type multiplayer_only nomodels 1 nohimodel 1 l4dcrosshair 1 nodegraph 0 SupportsDX8 0\nFileSystem {{ SteamAppId 550 ToolsAppId 563\nSearchPaths {{\nMOD {}\nDEFAULT_WRITE_PATH {}\nBASE_PATH {}\n{}\nGameBin {}\n}} }} }}\n",quote(&folder.join("flare")),quote(&folder.join("flare")),quote(&folder),search.iter().map(|p|format!("Game {}",quote(&folder.join(p)))).collect::<Vec<_>>().join("\n"),quote(&folder.join("left4dead2/bin")));
        for base in ["left4dead2", "update"] {
            fs::write(folder.join(base).join("gameinfo.txt"), &info)?;
        }
        fs::write(
            folder.join("flare/cfg/config.cfg"),
            "exec config_default.cfg\n",
        )?;
        fs::write(
            folder.join("left4dead2/addonlist.txt"),
            "\"AddonList\" { }\n",
        )?;
        let records = cache
            .as_array_mut()
            .ok_or_else(|| Error::new("test_cache_invalid", "测试缓存记录无效。"))?;
        records.retain(|v| !(v["gameRoot"] == root && v["fingerprint"] == key));
        records.push(json!({"gameRoot":root,"fingerprint":key,"directory":folder}));
        storage::write_json(&cache_file, &cache)?;
        folder
    };
    let token = uuid::Uuid::new_v4().to_string();
    storage::write_json(
        &folder.join("session.json"),
        &json!({"owner":"matcha-quick-test","environmentVersion":4,"gameRoot":root,"preset":preset,"token":token}),
    )?;
    fs::write(
        folder.join("flare/cfg/valve.rc"),
        "exec config.cfg\nexec autoexec.cfg\nstuffcmds\n",
    )?;
    let cfg=format!("echo FLARE_TEST_CONFIG_{token}\nsv_lan 1\nsv_cheats 1\nsv_infinite_ammo {}\n{}bind F7 \"thirdpersonshoulder\"\nbind F8 \"firstperson\"\nbind F10 \"quit\"\npath\n",if preset["infiniteAmmo"]==true{1}else{0},if preset["quiet"]==true{"director_stop\nz_common_limit 0\n"}else{""});
    fs::write(folder.join("flare/cfg/flare_test.cfg"), cfg)?;
    fs::write(
        folder.join("flare/cfg/autoexec.cfg"),
        "exec flare_test.cfg\n",
    )?;
    fs::write(
        folder.join("flare/cfg/listenserver.cfg"),
        "exec flare_test.cfg\nwait 10\nscript_execute flare_quicktest\n",
    )?;
    let script = String::from_utf8(crate::game_config::read_bounded(
        &s.resource("assets/runtime/quick-test/flare_quicktest.nut")?,
        1024 * 1024,
    )?)
    .map_err(|_| Error::new("test_asset_invalid", "测试脚本编码无效。"))?
    .replace("__TOKEN__", &token);
    fs::write(
        folder.join("flare/scripts/vscripts/flare_quicktest.nut"),
        script,
    )?;
    for (_, vpk) in &selected {
        vpk.validate_hard_link_creation(ctx)?;
    }
    tx::idle(Path::new(root))?;
    cleanup.folder = None;
    Ok(
        json!({"directory":folder,"preset":preset,"token":token,"cacheHit":hit,"preparationMs":started.elapsed().as_millis()}),
    )
}
pub(super) fn command(
    s: &Service,
    command: &str,
    p: &Value,
    confirmation: &Value,
    settings: &Value,
    ctx: &Context,
) -> Option<Result<Value>> {
    if !matches!(command, "test-options" | "test-status" | "start-test") {
        return None;
    }
    Some((|| {
        let root = s.require_root(settings, p)?;
        match command {
            "test-status" => status(s, &root),
            "test-options" => {
                let saved = storage::read_json(&s.data_dir.join("quick-test.json"), json!({}))?;
                let preset = if saved["gameRoot"] == root {
                    saved["preset"].clone()
                } else {
                    json!({"modIds":[],"mapModId":"","map":"","width":960,"quiet":true,"infiniteAmmo":true})
                };
                let inventory = s.scan(settings, &root, true, ctx)?;
                let mut choices = Vec::new();
                for m in array(&inventory["mods"]) {
                    if m["error"].is_null() && m["kind"] != "platform-package" {
                        let id = text(&m, "id");
                        choices.extend(maps(id, &Vpk::open(&source(s, &root, id, ctx)?)?));
                    }
                }
                let selected = p
                    .get("modIds")
                    .unwrap_or(&preset["modIds"])
                    .as_array()
                    .filter(|v| v.len() <= 64 && v.iter().all(Value::is_string))
                    .ok_or_else(|| {
                        Error::new("test_selection_invalid", "请选择最多 64 个测试 Mod。")
                    })?;
                let map_mod = p.get("mapModId").unwrap_or(&preset["mapModId"]);
                let conflicts = array(&inventory["conflicts"])
                    .into_iter()
                    .filter(|c| {
                        (selected.contains(&c["a"]) || &c["a"] == map_mod)
                            && (selected.contains(&c["b"]) || &c["b"] == map_mod)
                    })
                    .collect::<Vec<_>>();
                Ok(
                    json!({"preset":preset,"maps":choices,"conflicts":conflicts,"status":status(s,&root)?}),
                )
            }
            "start-test" => {
                approved(confirmation)?;
                launch::require_steam(s)?;
                let prepared = prepare(s, &root, &p["preset"], ctx)?;
                let directory = PathBuf::from(text(&prepared, "directory"));
                let preset = &prepared["preset"];
                let width = preset["width"].as_u64().unwrap();
                let args = [
                    "-steam",
                    "-insecure",
                    "-novid",
                    "-windowed",
                    "-noborder",
                    "-w",
                    &width.to_string(),
                    "-h",
                    &(width * 9 / 16).to_string(),
                    "-defaultgamedir",
                    "left4dead2",
                    "-game",
                    "left4dead2",
                    "-NoVConfig",
                    "-skiploadingworkshopaddons",
                    "-nojoy",
                    "-condebug",
                    "-conclearlog",
                    "+sv_lan",
                    "1",
                    "+sv_cheats",
                    "1",
                    "+exec",
                    "flare_test.cfg",
                    "+map",
                    text(preset, "map"),
                ]
                .map(str::to_owned);
                ctx.check()?;
                tx::idle(Path::new(&root))?;
                let pid = launch::spawn(&directory.join("left4dead2.exe"), &args, &directory)?;
                let last = json!({"pid":pid,"directory":directory,"environmentVersion":4,"token":prepared["token"],"map":preset["map"],"cacheHit":prepared["cacheHit"],"preparationMs":prepared["preparationMs"],"startedAt":now()});
                storage::write_json(
                    &s.data_dir.join("quick-test.json"),
                    &json!({"gameRoot":root,"preset":preset,"last":last}),
                )?;
                let mut result = last;
                result["state"] = json!("loading");
                Ok(result)
            }
            _ => unreachable!(),
        }
    })())
}
