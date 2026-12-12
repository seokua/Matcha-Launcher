#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager, WindowEvent};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::oneshot;
mod browser;
#[cfg(windows)]
mod clipboard;
mod gamemaps;
mod launcher;
#[cfg(windows)]
mod shell;
mod vpk_drop;

type Reply = Result<Value, String>;

struct DesktopState {
    service: Arc<matcha_core::Service>,
    remote: Remote,
    closing: AtomicBool,
}
type NativeReply = matcha_core::Result<Value>;
struct Remote {
    pending: Mutex<HashMap<String, (oneshot::Sender<NativeReply>, matcha_core::Context)>>,
}
impl Remote {
    fn receive(&self, app: &tauri::AppHandle, value: Value) {
        let id = value["id"].as_str().unwrap_or_default();
        if value["type"] == "gamemaps_response" {
            if let Some((tx, _)) = self.pending.lock().expect("remote").remove(id) {
                let result = if value["error"].is_object() {
                    Err(matcha_core::Error::new(
                        value["error"]["code"].as_str().unwrap_or("gamemaps_error"),
                        value["error"]["message"]
                            .as_str()
                            .unwrap_or("GameMaps 请求失败。"),
                    ))
                } else {
                    Ok(value["result"].clone())
                };
                let _ = tx.send(result);
            }
        } else if value["type"] == "gamemaps_progress" {
            let context = self
                .pending
                .lock()
                .ok()
                .and_then(|pending| pending.get(id).map(|(_, ctx)| ctx.clone()));
            if let Some(ctx) = context {
                ctx.report(value["progress"].clone());
            }
        } else if value["type"] == "gamemaps_budget" {
            let context = self
                .pending
                .lock()
                .ok()
                .and_then(|pending| pending.get(id).map(|(_, ctx)| ctx.clone()));
            if let Some(ctx) = context {
                let handle = app.clone();
                let id = id.to_owned();
                let max = value["bytes"]
                    .as_u64()
                    .filter(|n| *n > 0 && *n <= 256 * 1024)
                    .unwrap_or(0) as usize;
                tauri::async_runtime::spawn(async move {
                    let granted = if max > 0 {
                        ctx.take_bytes(max).await.ok()
                    } else {
                        None
                    };
                    #[cfg(windows)]
                    if let Some(bytes) = granted {
                        gamemaps::transfer::grant(&id, bytes as u64);
                    }
                    if granted.is_none() {
                        gamemaps::cancel(&handle, &id, false);
                    }
                });
            }
        }
    }
    fn request(
        &self,
        app: &tauri::AppHandle,
        mut params: Value,
        ctx: &matcha_core::Context,
    ) -> NativeReply {
        ctx.check()?;
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, mut rx) = oneshot::channel();
        params["id"] = json!(id);
        self.pending
            .lock()
            .map_err(|_| matcha_core::Error::new("service_poisoned", "浏览器服务需要重启。"))?
            .insert(id.clone(), (tx, ctx.clone()));
        gamemaps::register(&id);
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            gamemaps::handle(handle, params).await;
        });
        let started = Instant::now();
        let mut canceled = false;
        let result = loop {
            match rx.try_recv() {
                Ok(result) => break result,
                Err(oneshot::error::TryRecvError::Closed) => {
                    break Err(matcha_core::Error::new(
                        "gamemaps_closed",
                        "浏览器请求已关闭。",
                    ))
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
            if !canceled
                && (ctx.check().is_err() || started.elapsed() > Duration::from_secs(45 * 60))
            {
                canceled = true;
                gamemaps::cancel(app, &id, false);
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        self.pending.lock().expect("remote").remove(&id);
        if canceled {
            ctx.check()?;
        }
        result
    }
    fn close(&self, app: &tauri::AppHandle) {
        for (id, (_, ctx)) in self.pending.lock().expect("remote").iter() {
            ctx.cancelled.store(true, Ordering::Release);
            gamemaps::cancel(app, id, false);
        }
    }
}
#[tauri::command]
async fn beacon_call(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
    command: String,
    params: Option<Value>,
    confirmation: Option<Value>,
) -> Reply {
    browser::require_shell(&webview)?;
    if matches!(
        command.as_str(),
        "launcher-behavior-get" | "launcher-behavior-set"
    ) {
        return Ok(
            match launcher::behavior(webview.app_handle(), &command, params.as_ref()) {
                Ok(v) => json!({"ok":true,"result":v}),
                Err(e) => {
                    json!({"ok":false,"error":{"code":"launcher_settings","message":e.to_string()}})
                }
            },
        );
    }
    if state.closing.load(Ordering::Acquire) {
        return Ok(matcha_core::envelope(Err(matcha_core::Error::new(
            "service_closing",
            "服务正在关闭。",
        ))));
    }
    let service = state.service.clone();
    let input = params.unwrap_or_else(|| json!({}));
    if serde_json::to_vec(&input).map_err(|e| e.to_string())?.len() > 32 * 1024 * 1024 {
        return Err("请求超过 32 MiB。".into());
    }
    let result = tauri::async_runtime::spawn_blocking(move || {
        service.dispatch(
            &command,
            input,
            confirmation.unwrap_or(Value::Null),
            &matcha_core::Context::default(),
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(matcha_core::envelope(result))
}

#[tauri::command]
async fn clipboard_text_read(webview: tauri::Webview) -> Result<String, String> {
    browser::require_shell(&webview)?;
    #[cfg(debug_assertions)]
    if let Ok(text) = std::env::var("BEACON_TEST_CLIPBOARD_TEXT") {
        return Ok(text);
    }
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(clipboard::text)
            .await
            .map_err(|e| e.to_string())?
    }
    #[cfg(not(windows))]
    {
        Ok(String::new())
    }
}

#[tauri::command]
async fn mod_clipboard_read(webview: tauri::Webview) -> Result<Vec<PathBuf>, String> {
    browser::require_shell(&webview)?;
    #[cfg(windows)]
    return tauri::async_runtime::spawn_blocking(clipboard::file_list)
        .await
        .map_err(|e| e.to_string())?;
    #[cfg(not(windows))]
    Ok(Vec::new())
}

#[tauri::command]
async fn mod_clipboard_write(webview: tauri::Webview, paths: Vec<PathBuf>) -> Result<(), String> {
    browser::require_shell(&webview)?;
    #[cfg(windows)]
    {
        let owner = webview.window().hwnd().map_err(|e| e.to_string())?.0 as isize;
        tauri::async_runtime::spawn_blocking(move || clipboard::write_file_list(owner, &paths))
            .await
            .map_err(|e| e.to_string())?
    }
    #[cfg(not(windows))]
    Err("请在 Windows 桌面版复制 VPK 文件。".into())
}

/// Mod 卡片拖出窗口：交给系统拖放复制 VPK 到桌面 / 资源管理器。拖放循环必须跑在窗口的 UI 线程上，
/// 松手后才返回；true 表示目标接收了复制。
#[tauri::command]
async fn mod_drag_out(webview: tauri::Webview, paths: Vec<PathBuf>) -> Result<bool, String> {
    browser::require_shell(&webview)?;
    #[cfg(windows)]
    {
        let window = webview.window();
        let (tx, rx) = oneshot::channel();
        webview
            .app_handle()
            .run_on_main_thread(move || {
                let result = window
                    .hwnd()
                    .map_err(|e| e.to_string())
                    .and_then(|hwnd| clipboard::drag_file_list(hwnd.0 as isize, &paths));
                let _ = tx.send(result);
            })
            .map_err(|e| e.to_string())?;
        rx.await.map_err(|e| e.to_string())?
    }
    #[cfg(not(windows))]
    Err("请在 Windows 桌面版拖出 VPK 文件。".into())
}

/// 动态壁纸只记本机视频路径（不复制进 WebView 存储，C 盘紧张）。选择窗口放行只管本次运行，
/// 重启后主窗口用这个命令再放行一次；只认视频文件。
#[tauri::command]
fn wallpaper_video(webview: tauri::Webview, path: PathBuf) -> Result<u64, String> {
    browser::require_shell(&webview)?;
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if !path.is_absolute() || !matches!(ext.as_str(), "mp4" | "webm" | "m4v" | "mov") {
        return Err("动态壁纸支持 MP4、WebM 视频".into());
    }
    let meta =
        std::fs::metadata(&path).map_err(|_| "找不到这个视频，可能被移动或删除了".to_string())?;
    if !meta.is_file() {
        return Err("找不到这个视频，可能被移动或删除了".into());
    }
    webview
        .app_handle()
        .asset_protocol_scope()
        .allow_file(&path)
        .map_err(|e| e.to_string())?;
    Ok(meta.len())
}

/// 壁纸轮播：桌面版也只记本机图片路径，不复制（C 盘紧张）。传图片或文件夹（只看第一层），
/// 放行其中的图片给主窗口读；重启后用同一个命令再放行一次。返回放行的图片和找不到的路径。
#[tauri::command]
fn wallpaper_images(webview: tauri::Webview, paths: Vec<PathBuf>) -> Result<Value, String> {
    browser::require_shell(&webview)?;
    const EXTS: [&str; 8] = ["jpg", "jpeg", "png", "webp", "gif", "bmp", "avif", "jfif"];
    let is_image = |p: &std::path::Path| {
        p.extension()
            .map(|e| EXTS.contains(&e.to_string_lossy().to_lowercase().as_str()))
            .unwrap_or(false)
    };
    let mut files: Vec<(PathBuf, u64)> = Vec::new();
    let mut missing: Vec<PathBuf> = Vec::new();
    for path in paths.into_iter().take(500) {
        match std::fs::metadata(&path) {
            Ok(m) if path.is_absolute() && m.is_dir() => {
                let mut found: Vec<(PathBuf, u64)> = std::fs::read_dir(&path)
                    .map_err(|_| "这个文件夹打不开".to_string())?
                    .filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let p = e.path();
                        let m = e.metadata().ok()?;
                        (m.is_file() && is_image(&p)).then_some((p, m.len()))
                    })
                    .collect();
                found.sort_by(|a, b| a.0.cmp(&b.0));
                files.extend(found.into_iter().take(200));
            }
            Ok(m) if path.is_absolute() && m.is_file() && is_image(&path) => {
                files.push((path, m.len()))
            }
            _ => missing.push(path),
        }
    }
    let scope = webview.app_handle().asset_protocol_scope();
    for (p, _) in &files {
        scope.allow_file(p).map_err(|e| e.to_string())?;
    }
    Ok(json!({
        "files": files.iter().map(|(p, size)| json!({ "path": p, "size": size })).collect::<Vec<_>>(),
        "missing": missing,
    }))
}

fn main() {
    let context = tauri::generate_context!();
    let vpk_drop::LaunchRequest { paths, show_window } =
        vpk_drop::launch_request(std::env::args_os());
    let builder = tauri::Builder::default().manage(vpk_drop::Drops::new(paths));
    #[cfg(windows)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _| {
        vpk_drop::forward(app, args)
    }));
    let app = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .setup(move |app| {
            launcher::setup(app)?;
            let handle = app.handle().clone();
            app.notification().on_action(move |action| {
                if action.action_id() != "tap"
                    || action
                        .notification()
                        .and_then(|n| n.extra().get("route"))
                        .and_then(Value::as_str)
                        != Some("downloads")
                {
                    return;
                }
                if let Some(main) = handle.get_webview_window("main") {
                    let _ = main.show();
                    let _ = main.unminimize();
                    let _ = main.set_focus();
                    let _ = main.emit_to("main", "beacon-event", json!({"type":"open_downloads"}));
                }
            })?;
            app.manage(browser::BrowserState::new(app.handle())?);

            let service = matcha_core::Service::new(
                browser::data_dir(app.handle())?,
                app.package_info().version.to_string(),
            )?;
            let resources = if cfg!(debug_assertions) {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .to_owned()
            } else {
                app.path().resource_dir()?
            };
            service.set_resources(resources.clone());
            let handle = app.handle().clone();
            service.set_events(Arc::new(move |event| {
                if event["type"] == "storage_layout" {
                    browser::storage::layout(&handle, &event);
                }
                let _ = handle.emit_to("main", "beacon-event", event);
            }));
            app.manage(DesktopState {
                service: service.clone(),
                remote: Remote {
                    pending: Mutex::new(HashMap::new()),
                },
                closing: AtomicBool::new(false),
            });
            let handle = app.handle().clone();
            service.set_native(Arc::new(move |action, params, ctx| match action {
                "gamemaps" => handle
                    .state::<DesktopState>()
                    .remote
                    .request(&handle, params, ctx),
                "storage" => {
                    tauri::async_runtime::block_on(browser::storage::request(&handle, &params))
                        .map_err(|(code, message)| matcha_core::Error::new(&code, message))
                }
                "storage-layout" => {
                    browser::storage::layout(&handle, &params);
                    Ok(json!({}))
                }
                "desktop-dir" => handle
                    .path()
                    .desktop_dir()
                    .map(|p| json!(p))
                    .map_err(|e| matcha_core::Error::new("desktop_required", e.to_string())),
                "resource-path" => {
                    let path = params["path"].as_str().unwrap_or_default();
                    if PathBuf::from(path)
                        .components()
                        .any(|c| !matches!(c, std::path::Component::Normal(_)))
                    {
                        return Err(matcha_core::Error::new("resource_path", "资源路径无效。"));
                    }
                    Ok(json!(resources.join(path)))
                }
                "reveal-path" => {
                    #[cfg(windows)]
                    shell::reveal(std::path::Path::new(
                        params["path"].as_str().unwrap_or_default(),
                    ))
                    .map_err(|e| matcha_core::Error::new("shell_open", e))?;
                    Ok(json!({"status":"opened"}))
                }
                "steam-connect" => {
                    #[cfg(windows)]
                    shell::open_url(params["url"].as_str().unwrap_or_default())
                        .map_err(|e| matcha_core::Error::new("steam_connect", e))?;
                    Ok(json!({"status":"opened"}))
                }
                "open-url" => {
                    let mut command = std::process::Command::new("rundll32.exe");
                    command.args([
                        "url.dll,FileProtocolHandler",
                        params["url"].as_str().unwrap_or_default(),
                    ]);
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        command.creation_flags(0x08000000);
                    }
                    command
                        .spawn()
                        .map_err(|e| matcha_core::Error::new("shell_open", e.to_string()))?;
                    Ok(json!({"status":"opened"}))
                }
                _ => Err(matcha_core::Error::new(
                    "native_action",
                    format!("未知桌面操作：{action}"),
                )),
            }));
            browser::storage::layout(app.handle(), &service.storage_layout()?);
            service.start();
            if show_window {
                launcher::show(app.handle());
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            launcher::restore_after_game,
            mod_clipboard_read,
            clipboard_text_read,
            mod_clipboard_write,
            mod_drag_out,
            vpk_drop::take_vpk_drops,
            wallpaper_video,
            wallpaper_images,
            beacon_call,
            browser::browser_call
        ])
        .on_window_event(|window, event| {
            if let ("main", WindowEvent::CloseRequested { api, .. }) = (window.label(), event) {
                api.prevent_close();
                if window.hide().is_err() {
                    let _ = window.minimize();
                }
            }
        })
        .build(context)
        .expect("Matcha desktop initialization failed");
    app.run(|app, event| {
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            let state = app.state::<DesktopState>();
            if !state.closing.swap(true, Ordering::AcqRel) {
                api.prevent_exit();
                state.remote.close(app);
                let service = state.service.clone();
                let handle = app.clone();
                std::thread::spawn(move || {
                    service.close();
                    handle.exit(0);
                });
            }
        }
    });
}
