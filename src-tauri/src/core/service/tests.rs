use super::*;
use crate::Vpk;
use std::{
    fs,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

fn pe(names: &[&str], dll: bool) -> Vec<u8> {
    fn u16at(b: &mut [u8], at: usize, n: u16) {
        b[at..at + 2].copy_from_slice(&n.to_le_bytes());
    }
    fn u32at(b: &mut [u8], at: usize, n: u32) {
        b[at..at + 4].copy_from_slice(&n.to_le_bytes());
    }
    let mut b = vec![0; 4096];
    u16at(&mut b, 0, 0x5a4d);
    u32at(&mut b, 0x3c, 0x80);
    u32at(&mut b, 0x80, 0x4550);
    u16at(&mut b, 0x84, 0x14c);
    u16at(&mut b, 0x86, 1);
    u16at(&mut b, 0x94, 0xe0);
    u16at(&mut b, 0x96, if dll { 0x2000 } else { 2 });
    u16at(&mut b, 0x98, 0x10b);
    u32at(&mut b, 0x98 + 60, 0x200);
    u32at(&mut b, 0x98 + 92, 16);
    u32at(&mut b, 0x98 + 96, 0x1000);
    u32at(&mut b, 0x98 + 100, 0x800);
    let section = 0x98 + 0xe0;
    b[section..section + 6].copy_from_slice(b".edata");
    u32at(&mut b, section + 8, 0x800);
    u32at(&mut b, section + 12, 0x1000);
    u32at(&mut b, section + 16, 0x800);
    u32at(&mut b, section + 20, 0x200);
    u32at(&mut b, 0x218, names.len() as u32);
    u32at(&mut b, 0x220, 0x1040);
    let mut cursor = 0x400;
    for (i, name) in names.iter().enumerate() {
        u32at(&mut b, 0x240 + i * 4, (cursor - 0x200 + 0x1000) as u32);
        b[cursor..cursor + name.len()].copy_from_slice(name.as_bytes());
        cursor += name.len() + 1;
    }
    b
}
fn fixture() -> (tempfile::TempDir, Arc<Service>, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("game");
    for sub in ["bin", "left4dead2/addons", "left4dead2/cfg"] {
        fs::create_dir_all(game.join(sub)).unwrap();
    }
    fs::write(game.join("left4dead2.exe"), pe(&[], false)).unwrap();
    let data = dir.path().join("data");
    fs::create_dir(&data).unwrap();
    let mut settings = defaults();
    settings["gameRoot"] = json!(game);
    storage::write_json(&data.join("settings.json"), &settings).unwrap();
    let service = Service::new(data, "0.1.0".into()).unwrap();
    let desktop = dir.path().join("desktop");
    fs::create_dir(&desktop).unwrap();
    service.set_native(Arc::new(move |action, _, _| {
        if action == "desktop-dir" {
            Ok(json!(desktop))
        } else {
            Err(Error::new("desktop_required", "offline fixture"))
        }
    }));
    (dir, service, game)
}

#[test]
fn one_click_dxvk_uses_the_same_render_route_in_preview_and_launch() {
    let (_dir, s, root) = fixture();
    let mut exe = pe(&[], false);
    exe.extend_from_slice(b"left4neko.dll\0-hide_neko\0");
    let mut dxvk = pe(&[], true);
    dxvk.extend_from_slice(b"DXVK: \0v2.7.1\0");
    let files = [
        ("left4dead2.exe", exe),
        ("bin/left4neko.dll", pe(&[], true)),
        ("dxgi.dll", pe(&[], true)),
        ("dxvk_d3d9.dll", dxvk.clone()),
        ("bin/dxvk_d3d9.dll", dxvk),
    ];
    for (name, bytes) in &files {
        fs::write(root.join(name), bytes).unwrap();
    }
    let settings = s.settings().unwrap();
    let ctx = Context::default();
    let preview = s.game_settings_reply(&settings, &ctx).unwrap();
    assert_eq!(preview["autoVulkan"], true);
    let libraries = libraries::Libraries::snapshot(&s, root.to_str().unwrap(), &settings).unwrap();
    assert_eq!(libraries["l4n"]["enabled"], true);
    assert_eq!(libraries["dxvk"]["installed"], true);
    assert_eq!(libraries["dxvk"]["autoVulkan"], true);
    assert_eq!(libraries["dxvk"]["version"], "v2.7.1");
    for mode in ["modded", "clean"] {
        let spec = s
            .core
            .call_native(
                "game-launch-spec",
                json!({"mode":mode,"gameRoot":root,"settings":settings["gameSettings"]}),
                Value::Null,
                &ctx,
            )
            .unwrap();
        assert_eq!(spec["launchOptions"], preview["effective"][mode]);
        assert!(array(&spec["launchOptions"]).contains(&json!("-vulkan")));
        assert_eq!(
            array(&spec["launchOptions"]).contains(&json!("-hide_neko")),
            mode == "clean"
        );
        let selected = call(&s, "set-launch-mode", json!({"mode":mode})).unwrap();
        assert_eq!(selected["launchOptions"], spec["launchOptions"]);
    }
    let mut custom = settings["gameSettings"].clone();
    custom["extraArgs"] = json!("-VULKAN -console");
    let spec = s
        .core
        .call_native(
            "game-launch-spec",
            json!({"mode":"modded","gameRoot":root,"settings":custom,"connect":"localhost:27015"}),
            Value::Null,
            &ctx,
        )
        .unwrap();
    let args = array(&spec["launchOptions"]);
    assert_eq!(
        args.iter()
            .filter(|arg| arg
                .as_str()
                .is_some_and(|a| a.eq_ignore_ascii_case("-vulkan")))
            .count(),
        1
    );
    assert_eq!(
        &args[args.len() - 2..],
        &[json!("+connect"), json!("localhost:27015")]
    );
    let automatic = s.core.call_native("game-launch-spec", json!({"mode":"modded","gameRoot":root,"settings":settings["gameSettings"],"connect":"localhost:27015"}), Value::Null, &ctx).unwrap();
    let args = array(&automatic["launchOptions"]);
    assert_eq!(
        &args[args.len() - 3..],
        &[
            json!("-vulkan"),
            json!("+connect"),
            json!("localhost:27015")
        ]
    );
    for (name, bytes) in &files {
        assert_eq!(fs::read(root.join(name)).unwrap(), *bytes);
    }
    assert!(!root.join("d3d9.dll").exists());
    assert_eq!(
        s.settings().unwrap()["gameSettings"],
        settings["gameSettings"]
    );
    s.close();
}

#[test]
fn automatic_dxvk_preserves_default_renderers_and_excludes_stock_or_invalid_dlls() {
    for (version, machine, default, expected) in [
        ("v2.7.1", 0x14cu16, false, true),
        ("native-1.9.1a", 0x14c, false, false),
        ("NATIVE-1.9.1a", 0x14c, false, false),
        ("v2.7.1", 0x8664, false, false),
        ("invalid", 0x14c, false, false),
        ("v2.7.1", 0x14c, true, false),
    ] {
        let (_dir, s, root) = fixture();
        let mut dll = pe(&[], true);
        dll[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        dll.extend_from_slice(format!("DXVK: \0{version}\0").as_bytes());
        fs::write(root.join("bin/dxvk_d3d9.dll"), &dll).unwrap();
        if default {
            fs::write(root.join("d3d9.dll"), pe(&[], true)).unwrap();
        }
        let settings = s.settings().unwrap();
        let reply = s
            .game_settings_reply(&settings, &Context::default())
            .unwrap();
        assert_eq!(
            reply["autoVulkan"], expected,
            "{version}, {machine:x}, {default}"
        );
        for mode in ["modded", "clean"] {
            assert_eq!(
                array(&reply["effective"][mode]).contains(&json!("-vulkan")),
                expected
            );
        }
        assert_eq!(fs::read(root.join("bin/dxvk_d3d9.dll")).unwrap(), dll);
        s.close();
    }
}
fn call(service: &Arc<Service>, command: &str, p: Value) -> Result<Value> {
    service.dispatch(
        command,
        p,
        json!({"approved":true,"source":"user"}),
        &Context::default(),
    )
}

#[test]
fn running_connections_submit_only_a_validated_steam_url() {
    let (_dir, service, root) = fixture();
    let files = [
        "left4dead2/addonlist.txt",
        "left4dead2/cfg/autoexec.cfg",
        "bin/runtime.dll",
    ];
    for file in files {
        fs::write(root.join(file), b"unchanged fixture").unwrap();
    }
    let settings = service.settings().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let sink = requests.clone();
    service.set_native(Arc::new(move |action, params, _| {
        assert_eq!(action, "steam-connect");
        sink.lock().unwrap().push(params);
        Ok(json!({"status":"opened"}))
    }));
    let processes = vec![json!({"pid":123,"path":root.join("left4dead2.exe")})];
    for (address, expected) in [
        ("EXAMPLE.COM:27017", "steam://connect/example.com:27017"),
        ("localhost", "steam://connect/localhost:27015"),
    ] {
        let result = launch::request_connection(
            &service,
            &root.to_string_lossy(),
            address,
            processes.clone(),
            &Context::default(),
        )
        .unwrap();
        assert_eq!(result["status"], "requested");
        assert!(result["pid"].is_null());
        assert_eq!(requests.lock().unwrap().last().unwrap()["url"], expected);
    }
    assert_eq!(
        launch::request_connection(
            &service,
            &root.to_string_lossy(),
            "steam://run/550",
            processes.clone(),
            &Context::default()
        )
        .unwrap_err()
        .code,
        "server_address_invalid"
    );
    assert_eq!(
        launch::request_connection(
            &service,
            &root.to_string_lossy(),
            "localhost",
            Vec::new(),
            &Context::default()
        )
        .unwrap_err()
        .code,
        "game_not_running"
    );
    let ctx = Context::default();
    ctx.cancelled.store(true, Ordering::Release);
    assert_eq!(
        launch::request_connection(
            &service,
            &root.to_string_lossy(),
            "localhost",
            processes,
            &ctx
        )
        .unwrap_err()
        .code,
        "operation_canceled"
    );
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert_eq!(service.settings().unwrap(), settings);
    for file in files {
        assert_eq!(fs::read(root.join(file)).unwrap(), b"unchanged fixture");
    }
    service.close();
}

#[test]
fn running_connection_requires_confirmation_and_does_not_launch_an_exited_game() {
    let (_dir, service, _) = fixture();
    assert_eq!(
        service
            .dispatch(
                "connect-running-server",
                json!({"address":"localhost"}),
                Value::Null,
                &Context::default()
            )
            .unwrap_err()
            .code,
        "confirmation_required"
    );
    assert_eq!(
        call(
            &service,
            "connect-running-server",
            json!({"address":"localhost"})
        )
        .unwrap_err()
        .code,
        "game_not_running"
    );
    service.close();
}

#[test]
fn acceleration_settings_persist_and_reject_invalid_addresses_atomically() {
    let (dir, service, _) = fixture();
    assert_eq!(
        call(&service, "community-status", json!({})).unwrap()["config"]["enabled"],
        false
    );
    let config = json!({"enabled":true,"apiLine":"backup","ipMode":"manual","fixedIp":"::ffff:23.59.72.42","dnsMode":"custom","customDns":"119.29.29.29"});
    let result = service
        .dispatch("community-set", config, Value::Null, &Context::default())
        .unwrap();
    assert_eq!(result["selection"]["ip"], "23.59.72.42");
    for invalid in [
        "https://dns.invalid",
        "119.29.29.29:53",
        "119.29.29.29,223.5.5.5",
        "0.0.0.0",
    ] {
        let mut next = result["config"].clone();
        next["customDns"] = json!(invalid);
        assert_eq!(
            call(&service, "community-set", next).unwrap_err().code,
            "acceleration_settings"
        );
        assert_eq!(
            service.settings().unwrap()["workshopNetwork"],
            result["config"]
        );
    }
    service.close();
    drop(service);
    let reopened = Service::new(dir.path().join("data"), "0.1.0".into()).unwrap();
    assert_eq!(
        call(&reopened, "community-status", json!({})).unwrap()["config"],
        result["config"]
    );
    reopened.close();
}

#[test]
fn workshop_membership_reads_ids_without_parsing_vpk_contents() {
    let (_dir, service, root) = fixture();
    let folder = root.join("left4dead2/addons/workshop");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("123.VPK"), b"unreadable VPK body").unwrap();
    fs::write(folder.join("not-an-id.vpk"), b"ignored").unwrap();
    let ids = service
        .core
        .call_native(
            "mod-workshop-ids",
            json!({"gameRoot":root}),
            Value::Null,
            &Context::default(),
        )
        .unwrap();
    assert_eq!(ids, json!(["123"]));
    let state = call(&service, "game-status", json!({})).unwrap();
    assert_eq!(state["running"], false);
    assert_eq!(state["root"], json!(root));
    service.close();
}
fn ended(s: &Service, id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let task = array(&s.tasks.list().unwrap())
            .into_iter()
            .find(|t| t["taskId"] == id)
            .unwrap();
        if matches!(text(&task, "state"), "done" | "failed" | "canceled") {
            return task;
        }
        assert!(Instant::now() < deadline, "task did not end: {task}");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn package(root: &Path, version: &str) -> Value {
    fs::create_dir_all(root).unwrap();
    let m = json!({"schemaVersion":1,"id":"test.package","name":"Test package","version":version,"apiVersion":1,"architecture":"x86","phase":"render-init","entry":"plugin.dll","dependencies":[],"config":[],"actions":[]});
    fs::write(root.join("plugin.dll"), pe(&["L4P_GetPluginApi"], true)).unwrap();
    storage::write_json(&root.join("manifest.json"), &m).unwrap();
    m
}

#[test]
fn closing_cancels_inflight_work_and_releases_the_data_directory() {
    let (_dir, s, _) = fixture();
    assert_eq!(
        Service::new(s.data_dir.clone(), "0.1.0".into())
            .err()
            .unwrap()
            .code,
        "service_busy"
    );
    let ctx = Context::default();
    let active = s.operation(&ctx, true).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        while !ctx.cancelled.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        assert_eq!(ctx.check().unwrap_err().code, "operation_canceled");
        tx.send(()).unwrap();
        drop(active);
    });
    s.close();
    rx.recv_timeout(Duration::from_secs(2)).unwrap();
    worker.join().unwrap();
    assert_eq!(
        call(&s, "snapshot", json!({})).unwrap_err().code,
        "service_closing"
    );
    Service::new(s.data_dir.clone(), "0.1.0".into())
        .unwrap()
        .close();
}

#[test]
fn shared_dependencies_follow_selection_and_block_incompatible_updates_or_removal() {
    let (dir, s, game) = fixture();
    let store = transactions::Store::new(&s.data_dir);
    for (id, deps, role) in [
        ("test.shared", json!([]), json!("dependency")),
        (
            "test.first",
            json!([{"id":"test.shared","version":"0.1.0"}]),
            Value::Null,
        ),
        (
            "test.second",
            json!([{"id":"test.shared","version":"0.1.0"}]),
            Value::Null,
        ),
    ] {
        let source = dir.path().join(id);
        let mut m = package(&source, "0.1.0");
        m["id"] = json!(id);
        m["dependencies"] = deps;
        if !role.is_null() {
            m["loadRole"] = role;
        }
        storage::write_json(&source.join("manifest.json"), &m).unwrap();
        let plan = plugins::Plugins::plan_plugin(
            &s,
            &game.to_string_lossy(),
            &json!({"pluginDirectory":source,"operation":"install"}),
            &Context::default(),
        )
        .unwrap();
        store.apply(plan, &Context::default()).unwrap();
    }
    for id in ["test.first", "test.second"] {
        call(
            &s,
            "set-plugin-enabled",
            json!({"pluginId":id,"enabled":true}),
        )
        .unwrap();
    }
    call(
        &s,
        "set-plugin-enabled",
        json!({"pluginId":"test.first","enabled":false}),
    )
    .unwrap();
    assert_eq!(
        plugins::enabled(&game).unwrap(),
        ["test.shared", "test.second"]
    );
    assert!(plugins::Plugins::maintenance(
        &s,
        &game.to_string_lossy(),
        &json!({"pluginId":"test.shared","operation":"uninstall"})
    )
    .is_err());
    let source = dir.path().join("next");
    let mut m = package(&source, "0.2.0");
    m["id"] = json!("test.shared");
    m["loadRole"] = json!("dependency");
    storage::write_json(&source.join("manifest.json"), &m).unwrap();
    assert_eq!(
        plugins::Plugins::plan_plugin(
            &s,
            &game.to_string_lossy(),
            &json!({"pluginDirectory":source,"operation":"update"}),
            &Context::default()
        )
        .err()
        .unwrap()
        .code,
        "dependency_version"
    );
    assert_eq!(
        plugins::enabled(&game).unwrap(),
        ["test.shared", "test.second"]
    );
    call(
        &s,
        "set-plugin-enabled",
        json!({"pluginId":"test.second","enabled":false}),
    )
    .unwrap();
    assert!(plugins::enabled(&game).unwrap().is_empty());
    let uninstall = plugins::Plugins::maintenance(
        &s,
        &game.to_string_lossy(),
        &json!({"pluginId":"test.shared","operation":"uninstall"}),
    )
    .unwrap();
    store.apply(uninstall, &Context::default()).unwrap();
    s.close();
}

#[test]
fn plugin_manifest_rejects_unrenderable_catalogs_and_invalid_parameter_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let original = package(dir.path(), "0.1.0");
    let mut m = original.clone();
    m["presentation"] = json!({"schema":1,"catalog":{"id":"test.catalog","title":"Test","author":"Author","summary":"Summary"}});
    assert!(plugins::manifest(&m).is_err());
    m["presentation"]["collections"] =
        json!([{"id":"test.collection","title":"Test","author":"Author","summary":"Summary"}]);
    plugins::manifest(&m).unwrap();
    for field in [
        json!({"type":"number","minimum":"zero","default":0}),
        json!({"type":"integer","minimum":0.5,"default":1}),
        json!({"type":"number","minimum":5,"maximum":2,"default":3}),
        json!({"type":"string","maxLength":-1,"default":"value"}),
    ] {
        let mut m = original.clone();
        let mut f = field;
        f["id"] = json!("test.value");
        f["label"] = json!("Value");
        f["apply"] = json!("next-launch");
        m["config"] = json!([f]);
        assert!(plugins::manifest(&m).is_err());
    }
}

#[test]
fn service_settings_reopen_and_malformed_task_records_return_errors() {
    let (dir, s, _) = fixture();
    let profile = json!({"id":"second","name":"第二方案","modIds":[],"pluginIds":[]});
    call(&s, "save-profile", json!({"profile":profile})).unwrap();
    call(&s, "select-profile", json!({"id":"second"})).unwrap();
    call(&s, "set-launch-mode", json!({"mode":"clean"})).unwrap();
    s.close();
    let reopened = Service::new(s.data_dir.clone(), "0.1.0".into()).unwrap();
    assert_eq!(reopened.settings().unwrap()["activeProfileId"], "second");
    assert_eq!(*reopened.mode.lock().unwrap(), "clean");
    assert_eq!(
        reopened.settings().unwrap()["profiles"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        call(&reopened, "bilibili-search", json!({"keyword":"","page":1}))
            .unwrap_err()
            .code,
        "invalid_argument"
    );
    reopened.close();
    storage::write_json(
        &dir.path().join("data/tasks.json"),
        &json!({"version":1,"tasks":[{"taskId":"bad","request":{}}]}),
    )
    .unwrap();
    assert!(Service::new(s.data_dir.clone(), "0.1.0".into()).is_err());
}

#[test]
fn clean_campaign_bypasses_l4n_and_keeps_mods_rendering_and_cfg() {
    let (_dir, s, root) = fixture();
    let mut exe = pe(&[], false);
    exe.extend_from_slice(b"left4neko.dll\0-hide_neko\0");
    fs::write(root.join("left4dead2.exe"), &exe).unwrap();
    let files = [
        ("bin/left4neko.dll", pe(&[], true)),
        ("dxgi.dll", pe(&[], true)),
        ("d3d9.dll", pe(&[], true)),
        ("bin/dxvk_d3d9.dll", pe(&[], true)),
        (
            "left4dead2/cfg/autoexec.cfg",
            b"echo player config\n".to_vec(),
        ),
        (
            "left4dead2/addonlist.txt",
            b"\"AddonList\" { \"map.vpk\" \"1\" \"skin.vpk\" \"1\" }".to_vec(),
        ),
    ];
    for (file, bytes) in &files {
        fs::write(root.join(file), bytes).unwrap();
    }
    fs::create_dir_all(root.join("left4dead2/bin")).unwrap();
    fs::write(
        root.join("left4dead2/bin/game_shader_generic_neko.dll"),
        pe(&[], true),
    )
    .unwrap();
    for name in ["map.vpk", "skin.vpk"] {
        let data = b"fixture";
        let mut tree = b"txt\0 \0test\0".to_vec();
        tree.extend_from_slice(&crc32fast::hash(data).to_le_bytes());
        tree.extend_from_slice(&(data.len() as u16).to_le_bytes());
        tree.extend_from_slice(&0x7fffu16.to_le_bytes());
        tree.extend_from_slice(&[0; 8]);
        tree.extend_from_slice(&0xffffu16.to_le_bytes());
        tree.extend_from_slice(data);
        tree.extend_from_slice(&[0; 3]);
        let mut vpk = 0x55aa1234u32.to_le_bytes().to_vec();
        vpk.extend_from_slice(&1u32.to_le_bytes());
        vpk.extend_from_slice(&(tree.len() as u32).to_le_bytes());
        vpk.extend(tree);
        fs::write(root.join("left4dead2/addons").join(name), vpk).unwrap();
    }
    let mut settings = s.settings().unwrap();
    settings["gameSettings"]["autoexec"] =
        json!({"enabled":true,"values":{},"extra":"echo pending draft"});
    settings["gameSettings"]["extraArgs"] = json!("-insecure -VULKAN -hide_neko -console");
    let ctx = Context::default();
    launch::validate_clean_entry(&root).unwrap();
    launch::prepare_content(
        &s,
        &settings,
        root.to_str().unwrap(),
        "clean",
        "default",
        &ctx,
    )
    .unwrap();
    for (file, bytes) in files
        .iter()
        .filter(|(file, _)| !file.ends_with("addonlist.txt"))
    {
        assert_eq!(fs::read(root.join(file)).unwrap(), *bytes);
    }
    let list = crate::addonlist::Document::read(&root.join("left4dead2/addonlist.txt")).unwrap();
    assert!(list.values["skin.vpk"].enabled && list.values["map.vpk"].enabled);
    assert_eq!(fs::read(root.join("left4dead2.exe")).unwrap(), exe);
    let spec = game_settings::launch_spec(
        "clean",
        Some("localhost:27016"),
        Some(&settings["gameSettings"]),
    )
    .unwrap();
    assert_eq!(
        spec["launchOptions"],
        json!([
            "-steam",
            "-novid",
            "-hide_neko",
            "-vulkan",
            "+connect",
            "localhost:27016"
        ])
    );
    assert_eq!(spec["vacMode"], "game-default");

    settings["profiles"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"skin","name":"Skin","modIds":["skin.vpk"],"pluginIds":["keep.dll"]}));
    launch::prepare_content(&s, &settings, root.to_str().unwrap(), "clean", "skin", &ctx).unwrap();
    let list = crate::addonlist::Document::read(&root.join("left4dead2/addonlist.txt")).unwrap();
    assert!(list.values["skin.vpk"].enabled);
    assert!(!list.values["map.vpk"].enabled);
    for (file, bytes) in files
        .iter()
        .filter(|(file, _)| !file.ends_with("addonlist.txt"))
    {
        assert_eq!(fs::read(root.join(file)).unwrap(), *bytes);
    }
    assert_eq!(s.settings().unwrap()["activeProfileId"], "skin");
    assert_eq!(
        s.settings().unwrap()["profiles"][1]["pluginIds"],
        json!(["keep.dll"])
    );
    s.close();
}

#[test]
fn clean_campaign_accepts_stock_entry_and_rejects_unsupported_l4n_entry() {
    let (_dir, s, root) = fixture();
    launch::validate_clean_entry(&root).unwrap();
    let mut exe = pe(&[], false);
    exe.extend_from_slice(b"left4neko.dll\0");
    fs::write(root.join("left4dead2.exe"), &exe).unwrap();
    assert_eq!(
        launch::validate_clean_entry(&root).unwrap_err().code,
        "l4n_launch_unsupported"
    );
    exe.extend("-hide_neko\0".encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(root.join("left4dead2.exe"), exe).unwrap();
    launch::validate_clean_entry(&root).unwrap();
    s.close();
}

#[test]
fn l4n_launch_preference_updates_host_state_without_changing_game_files() {
    let (_dir, s, root) = fixture();
    fs::create_dir_all(root.join("bin/neko/plugins")).unwrap();
    let mut exe = pe(&[], false);
    exe.extend_from_slice(b"left4neko.dll\0-hide_neko\0");
    let files = [
        ("left4dead2.exe", exe),
        ("bin/left4neko.dll", pe(&[], true)),
        (
            "bin/neko/plugins/example.dll",
            pe(&["GetL4NPluginInstance"], true),
        ),
        (
            "left4dead2/cfg/autoexec.cfg",
            b"echo player config\n".to_vec(),
        ),
    ];
    for (file, bytes) in &files {
        fs::write(root.join(file), bytes).unwrap();
    }
    let settings = s.settings().unwrap();
    let mut next = settings.clone();
    next["gameSettings"]["extraArgs"] = json!("-vulkan -console");
    s.save(&settings, next, &Context::default()).unwrap();
    for enabled in [false, true, false] {
        call(
            &s,
            "game-settings-l4n-launch",
            json!({"enabled":enabled,"gameRoot":root}),
        )
        .unwrap();
        let settings = s.settings().unwrap();
        let libraries =
            libraries::Libraries::snapshot(&s, root.to_str().unwrap(), &settings).unwrap();
        assert_eq!(libraries["l4n"]["launchEnabled"], enabled);
        assert_eq!(libraries["l4n"]["enabled"], true);
        let plugins = libraries::Libraries::plugin_snapshot(&s, &root, &settings).unwrap();
        assert_eq!(plugins["hostEnabled"], enabled);
        assert_eq!(plugins["plugins"][0]["enabled"], true);
        assert_eq!(
            plugins["plugins"][0]["loadStatus"]["nextLaunchEnabled"],
            enabled
        );
        assert_eq!(
            plugins["plugins"][0]["loadStatus"]["state"],
            if enabled { "pending" } else { "host-disabled" }
        );
        assert_eq!(
            settings["gameSettings"]["extraArgs"],
            if enabled {
                "-vulkan -console"
            } else {
                "-vulkan -console -hide_neko"
            }
        );
        for (file, bytes) in &files {
            assert_eq!(fs::read(root.join(file)).unwrap(), *bytes);
        }
    }
    s.close();
}

#[test]
fn service_folder_tasks_publish_real_vpks_and_import_to_the_profile() {
    let (dir, s, game) = fixture();
    let materials = dir.path().join("materials");
    fs::create_dir(&materials).unwrap();
    fs::write(materials.join("test.vmt"), b"LightmappedGeneric {}").unwrap();
    let input = call(
        &s,
        "preview-mod-input",
        json!({"file":materials,"replaceExisting":true}),
    )
    .unwrap();
    let task=call(&s,"pack-mod-folder",json!({"file":materials,"gameRoot":game,"sourceStamp":input["sourceStamp"],"categoryId":"cat-none"})).unwrap();
    let done = ended(&s, text(&task, "taskId"));
    assert_eq!(done["state"], "done", "{done}");
    let id = text(&done, "modId");
    let source = game.join("left4dead2/addons").join(id);
    assert!(Vpk::open(&source)
        .unwrap()
        .entry("materials/test.vmt")
        .is_some());
    assert_eq!(s.settings().unwrap()["profiles"][0]["modIds"], json!([id]));
    assert_eq!(
        fs::read(materials.join("test.vmt")).unwrap(),
        b"LightmappedGeneric {}"
    );
    let removed = call(
        &s,
        "task-remove",
        json!({"taskIds":[task["taskId"],uuid::Uuid::new_v4().to_string()]}),
    )
    .unwrap();
    assert_eq!(removed["removed"], json!([task["taskId"]]));
    assert!(source.exists());
    s.close();
}

#[test]
fn durable_file_transaction_rolls_back_cancel_and_rejects_external_changes() {
    let (_dir, s, game) = fixture();
    fs::write(game.join("bin/original.dll"), b"old").unwrap();
    let store = transactions::Store::new(&s.data_dir);
    let mut plan = store.plan(&game, "fixture").unwrap();
    plan.change(&game, "bin/original.dll", Some(b"new".to_vec()))
        .unwrap();
    plan.change(&game, "bin/second.dll", Some(b"second".to_vec()))
        .unwrap();
    plan.next["status"] = json!("installed");
    let ctx = Context::default();
    let cancel = ctx.cancelled.clone();
    let ctx = Context {
        progress: Some(Arc::new(move |_| cancel.store(true, Ordering::Release))),
        ..ctx
    };
    assert_eq!(
        store.apply(plan, &ctx).unwrap_err().code,
        "operation_canceled"
    );
    assert_eq!(fs::read(game.join("bin/original.dll")).unwrap(), b"old");
    assert!(!game.join("bin/second.dll").exists());
    let mut plan = store.plan(&game, "fixture").unwrap();
    plan.change(&game, "bin/original.dll", Some(b"new".to_vec()))
        .unwrap();
    fs::write(game.join("bin/original.dll"), b"player edit").unwrap();
    assert_eq!(
        store.apply(plan, &Context::default()).unwrap_err().code,
        "platform_plan_stale"
    );
    assert_eq!(
        fs::read(game.join("bin/original.dll")).unwrap(),
        b"player edit"
    );
    s.close();
}

#[test]
fn package_update_keeps_config_and_rollback_restores_the_previous_manifest() {
    let (dir, s, game) = fixture();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    for (source, version) in [(&first, "0.1.0"), (&second, "0.2.0")] {
        let mut m = package(source, version);
        m["config"] = json!([{"id":"level","label":"Level","type":"integer","default":1,"minimum":0,"maximum":10,"apply":"next-launch"}]);
        storage::write_json(&source.join("manifest.json"), &m).unwrap();
        fs::write(source.join("config.json"), b"{\"level\":1}").unwrap();
    }
    let store = transactions::Store::new(&s.data_dir);
    let install = plugins::Plugins::plan_plugin(
        &s,
        &game.to_string_lossy(),
        &json!({"pluginDirectory":first,"operation":"install"}),
        &Context::default(),
    )
    .unwrap();
    store.apply(install, &Context::default()).unwrap();
    let installed = game.join("bin/l4p/plugins/test.package");
    fs::write(installed.join("config.json"), b"{\"level\":2}").unwrap();
    call(
        &s,
        "set-plugin-enabled",
        json!({"pluginId":"test.package","enabled":true}),
    )
    .unwrap();
    let update = plugins::Plugins::plan_plugin(
        &s,
        &game.to_string_lossy(),
        &json!({"pluginDirectory":second,"operation":"update"}),
        &Context::default(),
    )
    .unwrap();
    store.apply(update, &Context::default()).unwrap();
    let m: Value =
        serde_json::from_slice(&fs::read(installed.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(m["version"], "0.2.0");
    assert_eq!(
        fs::read(installed.join("config.json")).unwrap(),
        b"{\"level\":2}"
    );
    fs::write(installed.join("config.json"), b"{\"level\":4}").unwrap();
    let rollback = plugins::Plugins::maintenance(
        &s,
        &game.to_string_lossy(),
        &json!({"pluginId":"test.package","operation":"rollback"}),
    )
    .unwrap();
    store.apply(rollback, &Context::default()).unwrap();
    let m: Value =
        serde_json::from_slice(&fs::read(installed.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(m["version"], "0.1.0");
    assert_eq!(
        fs::read(installed.join("config.json")).unwrap(),
        b"{\"level\":4}"
    );
    call(
        &s,
        "set-plugin-enabled",
        json!({"pluginId":"test.package","enabled":false}),
    )
    .unwrap();
    let mut m: Value = storage::read_json(&second.join("manifest.json"), Value::Null).unwrap();
    m["config"][0]["maximum"] = json!(1);
    storage::write_json(&second.join("manifest.json"), &m).unwrap();
    assert_eq!(
        plugins::Plugins::plan_plugin(
            &s,
            &game.to_string_lossy(),
            &json!({"pluginDirectory":second,"operation":"update"}),
            &Context::default()
        )
        .err()
        .unwrap()
        .code,
        "plugin_config_incompatible"
    );
    m["config"][0]["maximum"] = json!(10);
    storage::write_json(&second.join("manifest.json"), &m).unwrap();
    let update = plugins::Plugins::plan_plugin(
        &s,
        &game.to_string_lossy(),
        &json!({"pluginDirectory":second,"operation":"update"}),
        &Context::default(),
    )
    .unwrap();
    store.apply(update, &Context::default()).unwrap();
    assert!(plugins::enabled(&game).unwrap().is_empty());
    let uninstall = plugins::Plugins::maintenance(
        &s,
        &game.to_string_lossy(),
        &json!({"pluginId":"test.package","operation":"uninstall"}),
    )
    .unwrap();
    store.apply(uninstall, &Context::default()).unwrap();
    assert_eq!(
        fs::read(installed.join("config.json")).unwrap(),
        b"{\"level\":4}"
    );
    assert!(!installed.join("plugin.dll").exists());
    s.close();
}

#[test]
fn intake_previews_recheck_the_entire_package_before_import() {
    let (dir, s, _) = fixture();
    let source = dir.path().join("source");
    package(&source, "0.1.0");
    let intake = call(&s, "plugin-intake-inspect", json!({"file":source})).unwrap();
    assert_eq!(intake["outcome"], "sdk-ready", "{intake}");
    let candidate = PathBuf::from(text(&intake, "preparedDirectory"));
    fs::write(candidate.join("plugin.dll"), b"changed").unwrap();
    assert_eq!(
        call(
            &s,
            "plugin-intake-import-preview",
            json!({"intakeId":intake["intakeId"],"candidateId":intake["candidateId"]})
        )
        .unwrap_err()
        .code,
        "intake_stale"
    );
    assert_eq!(
        fs::read(source.join("plugin.dll")).unwrap(),
        pe(&["L4P_GetPluginApi"], true)
    );
    s.close();
}

#[test]
fn rate_budget_caps_idle_credit_and_cancel_releases_a_queued_reader() {
    let rate = Arc::new(crate::tasks::Bandwidth::default());
    rate.set(1000).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let ctx = Context {
        rate: Some(rate.clone()),
        ..Default::default()
    };
    let started = Instant::now();
    let bytes = rt.block_on(ctx.take_bytes(1000)).unwrap();
    assert_eq!(bytes, 100);
    assert!(started.elapsed() >= Duration::from_millis(90));
    let aborted = Context {
        rate: Some(rate.clone()),
        ..Default::default()
    };
    aborted.cancelled.store(true, Ordering::Release);
    assert_eq!(
        rt.block_on(aborted.take_bytes(1000)).unwrap_err().code,
        "operation_canceled"
    );
    saturate(rate, &rt);
}
fn saturate(rate: Arc<crate::tasks::Bandwidth>, rt: &tokio::runtime::Runtime) {
    rate.set(0).unwrap();
    let ctx = Context {
        rate: Some(rate),
        ..Default::default()
    };
    assert_eq!(rt.block_on(ctx.take_bytes(1024)).unwrap(), 1024);
}

#[test]
fn runtime_preview_applies_and_bundled_packages_can_be_updated_and_uninstalled() {
    let (dir, s, game) = fixture();
    let resources = dir.path().join("resources");
    let dist = resources.join("native/build-x86/dist");
    package(&dist.join("bin/l4p/plugins/test.package"), "0.1.0");
    fs::create_dir_all(dist.join("bin/neko/plugins")).unwrap();
    fs::write(
        dist.join("bin/neko/plugins/MatchaRuntime.dll"),
        pe(&["GetL4NPluginInstance"], true),
    )
    .unwrap();
    fs::write(
        dist.join("bin/l4p/l4p_runtime.dll"),
        pe(&["L4P_RuntimeInitialize", "L4P_RuntimeFactoryReady"], true),
    )
    .unwrap();
    fs::write(dist.join("bin/l4p/enabled.txt"), b"test.package\n").unwrap();
    let mut exe = pe(&[], false);
    exe.extend_from_slice(b"left4neko.dll");
    fs::write(game.join("left4dead2.exe"), exe).unwrap();
    fs::write(game.join("bin/left4neko.dll"), pe(&[], true)).unwrap();
    s.set_resources(resources);
    let preview = call(&s, "plan-install", json!({})).unwrap();
    call(&s, "apply-install", json!({"planId":preview["planId"]})).unwrap();
    let installed =
        plugins::Plugins::inventory(&s, &game.to_string_lossy(), &Context::default()).unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0]["managed"], true);
    let second = dir.path().join("new-package");
    package(&second, "0.2.0");
    let intake = call(&s, "plugin-intake-inspect", json!({"file":second})).unwrap();
    let preview = call(
        &s,
        "plugin-intake-import-preview",
        json!({"intakeId":intake["intakeId"],"candidateId":intake["candidateId"]}),
    )
    .unwrap();
    assert_eq!(preview["operation"], "update");
    call(
        &s,
        "plugin-intake-import",
        json!({"planId":preview["planId"]}),
    )
    .unwrap();
    let preview = call(
        &s,
        "plugin-maintenance-preview",
        json!({"pluginId":"test.package","operation":"uninstall"}),
    )
    .unwrap();
    let result = call(
        &s,
        "plugin-maintenance-apply",
        json!({"planId":preview["planId"]}),
    )
    .unwrap();
    assert!(Path::new(text(&result, "backupDirectory")).exists());
    assert!(
        plugins::Plugins::inventory(&s, &game.to_string_lossy(), &Context::default())
            .unwrap()
            .is_empty()
    );
    assert!(!plugins::enabled(&game)
        .unwrap()
        .contains(&"test.package".into()));
    s.close();
}

#[test]
fn quick_test_preparation_reuses_owned_environment_and_preserves_game_content() {
    let (dir, s, game) = fixture();
    let input = dir.path().join("campaign");
    fs::create_dir_all(input.join("maps")).unwrap();
    fs::write(input.join("maps/test_map.bsp"), b"map fixture").unwrap();
    let source = call(&s, "preview-mod-input", json!({"file":input})).unwrap();
    let task = call(
        &s,
        "pack-mod-folder",
        json!({"file":input,"gameRoot":game,"sourceStamp":source["sourceStamp"]}),
    )
    .unwrap();
    let done = ended(&s, text(&task, "taskId"));
    assert_eq!(done["state"], "done", "{done}");
    let id = text(&done, "modId");
    fs::create_dir_all(game.join("left4dead2/materials")).unwrap();
    fs::write(
        game.join("left4dead2/materials/keep.vmt"),
        b"player material",
    )
    .unwrap();
    let resources = dir.path().join("resources");
    fs::create_dir_all(resources.join("assets/runtime/quick-test")).unwrap();
    fs::write(
        resources.join("assets/runtime/quick-test/flare_quicktest.nut"),
        "print(\"__TOKEN__\");",
    )
    .unwrap();
    s.set_resources(resources);
    let preset = json!({"modIds":[id],"mapModId":id,"map":"test_map","width":960,"quiet":true,"infiniteAmmo":true});
    let first =
        quick_test::prepare(&s, &game.to_string_lossy(), &preset, &Context::default()).unwrap();
    let second =
        quick_test::prepare(&s, &game.to_string_lossy(), &preset, &Context::default()).unwrap();
    let a = storage::read_json(
        &Path::new(text(&first, "directory")).join("environment.json"),
        Value::Null,
    )
    .unwrap();
    let b = storage::read_json(
        &Path::new(text(&second, "directory")).join("environment.json"),
        Value::Null,
    )
    .unwrap();
    assert_eq!(a["plan"], b["plan"]);
    assert_eq!(first["directory"], second["directory"]);
    assert_eq!(second["cacheHit"], true);
    let folder = Path::new(text(&first, "directory"));
    assert!(game::same_path(
        &dunce::canonicalize(folder.join("left4dead2/materials")).unwrap(),
        &game.join("left4dead2/materials")
    ));
    assert_eq!(
        fs::read(game.join("left4dead2/materials/keep.vmt")).unwrap(),
        b"player material"
    );
    let cfg = fs::read_to_string(folder.join("flare/cfg/flare_test.cfg")).unwrap();
    assert!(cfg.contains("sv_lan 1"));
    assert!(cfg.contains("sv_infinite_ammo 1"));
    assert!(
        !fs::read_to_string(folder.join("flare/scripts/vscripts/flare_quicktest.nut"))
            .unwrap()
            .contains("__TOKEN__")
    );
    let cancel = Context::default();
    cancel.cancelled.store(true, Ordering::Release);
    assert!(quick_test::prepare(&s, &game.to_string_lossy(), &preset, &cancel).is_err());
    assert_eq!(
        fs::read(game.join("left4dead2/materials/keep.vmt")).unwrap(),
        b"player material"
    );
    s.close();
}

#[test]
fn recycle_preview_rejects_changed_sources_before_using_the_system_recycle_bin() {
    let (dir, s, _) = fixture();
    let file = dir.path().join("external.vpk");
    fs::write(&file, b"external fixture").unwrap();
    let mut settings = s.settings().unwrap();
    settings["favoriteRefs"]["favorite-file:fixture"] =
        json!({"absolutePath":file,"referenceKind":"file"});
    *s.settings.lock().unwrap() = settings;
    let preview = call(
        &s,
        "preview-recycle-favorites",
        json!({"ids":["favorite-file:fixture"]}),
    )
    .unwrap();
    fs::write(&file, b"changed original").unwrap();
    assert_eq!(
        call(
            &s,
            "recycle-favorite-files",
            json!({"ids":["favorite-file:fixture"],"plan":preview})
        )
        .unwrap_err()
        .code,
        "file_changed"
    );
    assert_eq!(fs::read(file).unwrap(), b"changed original");
    s.close();
}

fn fixture_vpk(path: &Path, data: &[u8], external: bool) {
    let mut tree = b"bin\0maps\0fixture\0".to_vec();
    tree.extend(crc32fast::hash(data).to_le_bytes());
    tree.extend(0u16.to_le_bytes());
    tree.extend(if external { 0u16 } else { 0x7fffu16 }.to_le_bytes());
    tree.extend(0u32.to_le_bytes());
    tree.extend((data.len() as u32).to_le_bytes());
    tree.extend(0xffffu16.to_le_bytes());
    tree.extend([0, 0, 0]);
    let mut vpk = Vec::new();
    vpk.extend(0x55aa1234u32.to_le_bytes());
    vpk.extend(1u32.to_le_bytes());
    vpk.extend((tree.len() as u32).to_le_bytes());
    vpk.extend(tree);
    if external {
        let name = path.file_name().unwrap().to_str().unwrap();
        fs::write(
            path.with_file_name(format!("{}_000.vpk", &name[..name.len() - 8])),
            data,
        )
        .unwrap();
    } else {
        vpk.extend(data);
    }
    fs::write(path, vpk).unwrap();
}

#[test]
fn vpk_rename_updates_profiles_metadata_covers_and_workshop_identity() {
    let (_dir, s, root) = fixture();
    let addons = root.join("left4dead2/addons");
    fixture_vpk(&addons.join("123.vpk"), b"original payload", false);
    let original = fs::read(addons.join("123.vpk")).unwrap();
    fs::write(addons.join("123.jpg"), b"cover").unwrap();
    crate::addonlist::write(
        &root.join("left4dead2"),
        &[("123.vpk".into(), true)],
        &[],
        &Context::default(),
    )
    .unwrap();
    let mut settings = s.settings().unwrap();
    settings["profiles"][0]["modIds"] = json!(["123.vpk"]);
    settings["profiles"][0]["modsInitialized"] = json!(true);
    settings["assignments"]["123.vpk"] = json!("campaigns");
    settings["modMeta"]["123.vpk"] = json!({"favorite":true,"inbox":true});
    settings["modOrigins"]["123.vpk"] = json!({"pageUrl":"https://example.com"});
    settings["modSources"][mod_rename::root_key(root.to_str().unwrap())]["123.vpk"] =
        json!({"source":"workshop","workshopId":"123","title":"Campaign: 中文?"});
    settings["favoriteCollections"] = json!([{"id":"f","modIds":["123.vpk"]}]);
    let previous = s.settings().unwrap();
    s.save(&previous, settings, &Context::default()).unwrap();
    let mut request = json!({"ids":["123.vpk"],"automatic":true});
    let plan = call(&s, "mod-rename-preview", request.clone()).unwrap();
    assert_eq!(plan["changes"][0]["newName"], "Campaign 中文.vpk");
    request["signature"] = plan["signature"].clone();
    let reply = call(&s, "mod-rename-apply", request).unwrap();
    assert_eq!(reply["count"], 1);
    assert!(!addons.join("123.vpk").exists());
    assert_eq!(
        fs::read(addons.join("Campaign 中文.vpk")).unwrap(),
        original
    );
    assert_eq!(
        fs::read(addons.join("Campaign 中文.jpg")).unwrap(),
        b"cover"
    );
    let settings = s.settings().unwrap();
    let id = "campaign 中文.vpk";
    assert_eq!(settings["profiles"][0]["modIds"], json!([id]));
    assert_eq!(settings["favoriteCollections"][0]["modIds"], json!([id]));
    assert_eq!(settings["assignments"][id], "campaigns");
    assert_eq!(settings["modMeta"][id]["favorite"], true);
    assert_eq!(settings["modOrigins"][id]["pageUrl"], "https://example.com");
    let list = crate::addonlist::Document::read(&root.join("left4dead2/addonlist.txt")).unwrap();
    assert!(list.values[id].enabled);
    assert!(!list.values.contains_key("123.vpk"));
    let mods = s
        .scan(
            &settings,
            root.to_str().unwrap(),
            false,
            &Context::default(),
        )
        .unwrap();
    assert_eq!(mods["mods"][0]["workshopId"], "123");
    let known=s.core.call_native("mod-workshop-ids",json!({"gameRoot":root,"sources":settings["modSources"][mod_rename::root_key(root.to_str().unwrap())]}),Value::Null,&Context::default()).unwrap();
    assert_eq!(known, json!(["123"]));
    s.close();
}

#[test]
fn vpk_rename_preserves_volumes_and_rejects_collisions_and_stale_previews() {
    let (_dir, s, root) = fixture();
    let addons = root.join("left4dead2/addons");
    fixture_vpk(&addons.join("old_dir.vpk"), b"external data", true);
    fs::write(addons.join("occupied.vpk"), b"keep existing").unwrap();
    assert_eq!(
        call(
            &s,
            "mod-rename-preview",
            json!({"ids":["old_dir.vpk"],"name":"occupied","automatic":false})
        )
        .unwrap()["changes"][0]["newName"],
        "occupied_dir.vpk"
    );
    fs::write(addons.join("occupied_dir.vpk"), b"keep index").unwrap();
    assert_eq!(
        call(
            &s,
            "mod-rename-preview",
            json!({"ids":["old_dir.vpk"],"name":"occupied","automatic":false})
        )
        .unwrap_err()
        .code,
        "file_exists"
    );
    let mut request = json!({"ids":["old_dir.vpk"],"name":"新地图","automatic":false});
    let plan = call(&s, "mod-rename-preview", request.clone()).unwrap();
    request["signature"] = plan["signature"].clone();
    fixture_vpk(&addons.join("old_dir.vpk"), b"changed volume", true);
    assert_eq!(
        call(&s, "mod-rename-apply", request.clone())
            .unwrap_err()
            .code,
        "file_changed"
    );
    let plan = call(&s, "mod-rename-preview", request.clone()).unwrap();
    request["signature"] = plan["signature"].clone();
    call(&s, "mod-rename-apply", request).unwrap();
    assert_eq!(
        fs::read(addons.join("新地图_000.vpk")).unwrap(),
        b"changed volume"
    );
    assert!(!addons.join("old_dir.vpk").exists());
    assert!(!addons.join("old_000.vpk").exists());
    Vpk::open(&addons.join("新地图_dir.vpk"))
        .unwrap()
        .entry("maps/fixture.bin")
        .unwrap()
        .read(1024)
        .unwrap();
    assert_eq!(
        fs::read(addons.join("occupied_dir.vpk")).unwrap(),
        b"keep index"
    );
    s.close();
}

#[test]
fn vpk_rename_restores_files_and_addonlist_if_settings_cannot_be_saved() {
    let (_dir, s, root) = fixture();
    let addons = root.join("left4dead2/addons");
    fixture_vpk(&addons.join("original.vpk"), b"rollback fixture", false);
    let before = s.settings().unwrap();
    let request = json!({"ids":["original.vpk"],"automatic":false,"name":"new"});
    let plan = call(&s, "mod-rename-preview", request.clone()).unwrap();
    // Preserve settings and make their atomic replacement fail after files move.
    let settings_file = s.data_dir.join("settings.json");
    fs::rename(&settings_file, s.data_dir.join("settings.backup.json")).unwrap();
    fs::create_dir(&settings_file).unwrap();
    let mut request = request;
    request["signature"] = plan["signature"].clone();
    assert!(call(&s, "mod-rename-apply", request).is_err());
    assert!(addons.join("original.vpk").exists());
    assert!(!addons.join("new.vpk").exists());
    assert_eq!(s.settings().unwrap(), before);
    assert!(!root.join("left4dead2/addonlist.txt").exists());
    s.close();
}

#[test]
fn workshop_download_publishes_into_addons_and_keeps_existing_files() {
    let (_dir, s, root) = fixture();
    let base = crate::mod_files::game_folder(&root.join("left4dead2"), "library");
    fs::create_dir(&base).unwrap();
    let task_id = uuid::Uuid::new_v4().to_string();
    let stage = crate::vpk_tasks::Stage::create(&base, &task_id, "download").unwrap();
    fixture_vpk(&stage.path.join("mod.vpk"), b"download payload", false);
    let p = json!({"gameRoot":root,"stage":stage.path,"taskId":task_id,"stamp":crate::mod_files::full_stamp(&stage.path.join("mod.vpk")).unwrap(),"item":{"id":"456","title":"Downloaded campaign","author":"author"},"done":10});
    let confirmation = json!({"approved":true,"source":"user"});
    let reply = s
        .core
        .call_native(
            "mod-download-publish",
            p.clone(),
            confirmation.clone(),
            &Context::default(),
        )
        .unwrap();
    assert_eq!(reply["modId"], "456.vpk");
    assert!(root.join("left4dead2/addons/456.vpk").is_file());
    assert!(!base.join("workshop/456/mod.vpk").exists());
    assert_eq!(
        s.core
            .call_native("mod-download-publish", p, confirmation, &Context::default())
            .unwrap_err()
            .code,
        "already_in_library"
    );
    stage.clean().unwrap();
    s.close();
}

#[test]
fn one_click_naming_disambiguates_titles_and_converts_existing_library_entries() {
    let (_dir, s, root) = fixture();
    let content = root.join("left4dead2");
    let folder = content.join(".matcha-library/workshop/789");
    fs::create_dir_all(&folder).unwrap();
    fixture_vpk(&folder.join("mod.vpk"), b"old download", false);
    let deployment = content.join("addons/matcha_ws_789.vpk");
    fs::hard_link(folder.join("mod.vpk"), &deployment).unwrap();
    storage::write_json(&folder.join("item.json"),&json!({"version":1,"id":"library:workshop:789","workshopId":"789","title":"Campaign","author":"Author","deployment":{"file":"matcha_ws_789.vpk","stamp":crate::mod_files::Identity::read(&deployment).unwrap().stamp()}})).unwrap();
    fixture_vpk(&content.join("addons/other.vpk"), b"other payload", false);
    let previous = s.settings().unwrap();
    let mut next = previous.clone();
    next["modSources"][mod_rename::root_key(root.to_str().unwrap())]["other.vpk"] =
        json!({"source":"workshop","workshopId":"790","title":"Campaign"});
    s.save(&previous, next, &Context::default()).unwrap();
    let mut request = json!({"ids":["library:workshop:789","other.vpk"],"automatic":true});
    let plan = call(&s, "mod-rename-preview", request.clone()).unwrap();
    assert_eq!(plan["changes"][0]["newName"], "Campaign.vpk");
    assert_eq!(plan["changes"][1]["newName"], "Campaign (2).vpk");
    request["signature"] = plan["signature"].clone();
    assert_eq!(call(&s, "mod-rename-apply", request).unwrap()["count"], 2);
    assert!(!folder.join("mod.vpk").exists());
    assert!(!folder.join("item.json").exists());
    assert!(!deployment.exists());
    assert!(content.join("addons/Campaign.vpk").is_file());
    assert!(content.join("addons/Campaign (2).vpk").is_file());
    let mods = s
        .scan(
            &s.settings().unwrap(),
            root.to_str().unwrap(),
            false,
            &Context::default(),
        )
        .unwrap();
    assert!(mods["mods"]
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["storage"] == "addons"));
    s.close();
}

#[test]
fn favorites_reference_original_files_and_folders_without_creating_copies() {
    let (dir, s, root) = fixture();
    let file = dir.path().join("reference.vpk");
    fixture_vpk(&file, b"first version", false);
    let folder = dir.path().join("materials");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("original.vmt"), b"original material").unwrap();
    let result = call(&s, "bookmark-files", json!({"paths":[file,folder]})).unwrap();
    assert_eq!(result["count"], 2);
    assert!(!s.data_dir.join("favorite-files").exists());
    let settings = s.settings().unwrap();
    let refs = settings["favoriteRefs"].as_object().unwrap();
    let vpk = refs.values().find(|r| r["referenceKind"] == "vpk").unwrap();
    let id = vpk["id"].as_str().unwrap();
    assert_eq!(s.favorite_path(vpk).unwrap(), file);
    assert!(vpk["vaultKey"].is_null());
    fixture_vpk(&file, b"second version", false);
    assert_eq!(
        Vpk::open(&s.favorite_path(vpk).unwrap())
            .unwrap()
            .entry("maps/fixture.bin")
            .unwrap()
            .read(1024)
            .unwrap(),
        b"second version"
    );
    let removed = call(&s, "trash-favorites", json!({"ids":[id]})).unwrap();
    assert_eq!(removed["trashed"][0]["files"], json!([]));
    assert!(file.is_file());
    assert_eq!(
        fs::read(folder.join("original.vmt")).unwrap(),
        b"original material"
    );
    let trash_id = removed["trashed"][0]["trashId"].clone();
    call(&s, "restore-mods", json!({"trashIds":[trash_id]})).unwrap();
    assert_eq!(
        s.favorite_path(&s.settings().unwrap()["favoriteRefs"][id])
            .unwrap(),
        file
    );
    fs::remove_file(&file).unwrap();
    assert!(call(
        &s,
        "edit-favorite-collection",
        json!({"action":"create","name":"missing sources"})
    )
    .is_ok());
    assert!(s.settings().unwrap()["favoriteRefs"][id].is_object());
    let folder_ref = refs
        .values()
        .find(|r| r["referenceKind"] == "folder")
        .unwrap();
    let import = call(&s, "import-favorite", json!({"id":folder_ref["id"]})).unwrap();
    assert!(root
        .join("left4dead2/addons")
        .join(import["id"].as_str().unwrap())
        .is_file());
    assert!(!s.data_dir.join("favorite-files").exists());
    s.close();
}
