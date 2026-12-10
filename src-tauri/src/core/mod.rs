//! Native launcher services. No JavaScript runtime or model service is involved.
mod addonlist;
mod archives;
mod audio;
mod bilibili;
mod creators;
mod favorites;
mod game;
mod game_config;
mod game_import;
mod game_settings;
mod keyvalues;
mod mod_exports;
mod mod_files;
mod mods;
mod pe;
mod processes;
mod profiles;
mod render;
mod server_vpk;
mod servers;
mod service;
mod steam;
mod storage;
mod tasks;
mod trash;
mod vpk;
mod vpk_tasks;
mod workshop;
mod workshop_network;

use serde::Serialize;
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Mutex, time::Duration};

pub use creators::clean as mod_creators;
pub use servers::Endpoint;
pub use service::Service;
pub use vpk::Vpk;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, Serialize)]
pub struct Error {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl Error {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} [{}]", self.message, self.code)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self::new("io_error", value.to_string())
    }
}
impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Self::new("data_invalid", value.to_string())
    }
}

pub fn envelope(result: Result<Value>) -> Value {
    match result {
        Ok(result) => json!({"ok":true,"result":result}),
        Err(error) => json!({"ok":false,"error":error}),
    }
}

pub struct Core {
    data_dir: PathBuf,
    version: String,
    servers: Mutex<servers::Servers>,
    mods: Mutex<mods::Mods>,
    game_import: Mutex<game_import::Imports>,
    workshop: workshop::Workshop,
    audio: audio::Audio,
    bilibili: bilibili::Bilibili,
}

impl Core {
    pub fn favorite_presence(&self, presence: Value) -> Result<Value> {
        self.servers
            .lock()
            .map_err(|_| Error::new("service_poisoned", "服务器服务需要重新启动。"))?
            .call("favorite-presence", &presence)
    }

    pub fn new(data_dir: PathBuf, version: String) -> Result<Self> {
        std::fs::create_dir_all(&data_dir)?;
        Ok(Self {
            servers: Mutex::new(servers::Servers::new(data_dir.join("servers.json"))),
            mods: Mutex::new(mods::Mods::default()),
            game_import: Mutex::new(game_import::Imports::default()),
            workshop: workshop::Workshop::default(),
            audio: audio::Audio::default(),
            bilibili: bilibili::Bilibili::new(data_dir.join("bilibili-anonymous.json")),
            data_dir,
            version,
        })
    }

    pub fn call_native(
        &self,
        command: &str,
        params: Value,
        confirmation: Value,
        context: &Context,
    ) -> Result<Value> {
        context.check()?;
        if matches!(command, "bilibili-search" | "bilibili-detail") {
            return self.bilibili.call(command, &params, context);
        }
        if command.starts_with("archive-") || command == "browser-download-record" {
            return archives::call(command, &params, context);
        }
        if command.starts_with("mod-trash-") {
            return self
                .mods
                .lock()
                .map_err(|_| Error::new("service_poisoned", "Mod 服务需要重新启动。"))?
                .trash_call(command, &params, &confirmation, context);
        }
        if command.starts_with("favorite-") && !Self::handles(command) {
            return favorites::call(command, &params, context);
        }
        if matches!(command, "mod-audio-list" | "mod-audio") {
            return self.audio.call(command, &params, context);
        }
        match command {
            "game-inspect" => {
                return game::inspect(std::path::Path::new(
                    params["gameRoot"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| Error::new("game_root_required", "请先选择游戏目录。"))?,
                ))
            }
            "inspect-pe" => {
                return Ok(json!(pe::Pe::open(std::path::Path::new(
                    params["file"].as_str().unwrap_or_default()
                ))?))
            }
            "game-processes" => return Ok(json!({"processes":processes::game_processes()?})),
            "game-process-stop" => {
                if confirmation["approved"] != true || confirmation["source"] != "user" {
                    return Err(Error::new("confirmation_required", "请确认停止游戏。"));
                }
                return processes::stop(&params["process"]);
            }
            "steam-running" => {
                return Ok(
                    json!({"running":processes::steam_running(std::path::Path::new(params["steamExe"].as_str().unwrap_or_default()))?}),
                )
            }
            _ => {}
        }
        if command.starts_with("workshop-") {
            return self.workshop.call(command, &params, context);
        }
        if Self::handles(command) {
            return self.call(command, params);
        }
        if command == "server-probe" {
            servers::Endpoint::parse(params["entry"]["addr"].as_str().unwrap_or_default())?;
            return Ok(servers::probe(&params["entry"]));
        }
        if command == "server-favorite-presence" {
            return self.favorite_presence(params["entry"].clone());
        }
        if command == "saved-game-settings" {
            return game_config::summary(std::path::Path::new(
                params["gameRoot"]
                    .as_str()
                    .ok_or_else(|| Error::new("game_root_required", "请先选择游戏目录。"))?,
            ));
        }
        if matches!(
            command,
            "game-settings-import-preview"
                | "game-settings-import-apply"
                | "game-settings-import-parse"
        ) {
            return self
                .game_import
                .lock()
                .map_err(|_| Error::new("service_poisoned", "游戏设置服务需要重新启动。"))?
                .call(command, &params, context);
        }
        if matches!(
            command,
            "game-settings-validate"
                | "game-settings-preview"
                | "game-launch-spec"
                | "game-settings-write"
        ) {
            return game_settings::call(command, &params, context);
        }
        if matches!(
            command,
            "mod-extract-stage"
                | "mod-extract-publish"
                | "mod-pack-stage"
                | "mod-pack-publish"
                | "mod-task-clean"
                | "mod-folder-source"
        ) {
            return vpk_tasks::call(command, &params, context);
        }
        if command.starts_with("profile-") {
            return profiles::call(command, &params, &confirmation);
        }
        self.mods
            .lock()
            .map_err(|_| Error::new("service_poisoned", "Mod 服务需要重新启动。"))?
            .call(command, &params, &confirmation, context)
    }

    pub fn handles(command: &str) -> bool {
        matches!(
            command,
            "app-info"
                | "update-check"
                | "preview-mod"
                | "steam-profile"
                | "discover"
                | "server-state"
                | "list-servers"
                | "add-server"
                | "update-server"
                | "remove-server"
                | "favorite-server"
                | "save-server-layout"
                | "query-servers"
        )
    }

    pub fn call(&self, command: &str, params: Value) -> Result<Value> {
        match command {
            "steam-profile" => steam::profile(&self.data_dir),
            "discover" => steam::discover(params["steamRoot"].as_str()),
            "preview-mod" => {
                Vpk::open(std::path::Path::new(params["file"].as_str().ok_or_else(
                    || Error::new("invalid_argument", "请选择 VPK 文件。"),
                )?))?
                .preview()
            }
            "app-info" => {
                let storage = storage::read_json(
                    &self.data_dir.join("storage.json"),
                    json!({"root":self.data_dir}),
                )?;
                Ok(json!({"version":self.version,"dataDir":self.data_dir,
                    "storageDir":storage["root"],"logsDir":self.data_dir.join("logs"),"runtime":"rust"}))
            }
            "update-check" => self.check_update(),
            _ if Self::handles(command) => self
                .servers
                .lock()
                .map_err(|_| Error::new("service_poisoned", "服务器服务需要重新启动。"))?
                .call(command, &params),
            _ => Err(Error::new(
                "unknown_command",
                format!("未知原生命令：{command}"),
            )),
        }
    }

    fn update_failure(error: reqwest::Error) -> Error {
        let status = error
            .status()
            .map(|status| format!("(HTTP{})", status.as_u16()))
            .unwrap_or_default();
        Error::new(
            "update_http",
            format!("GitHub检查更新失败{status}，请稍后再试。"),
        )
    }

    fn check_update(&self) -> Result<Value> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent(format!("Matcha/{}", self.version))
            .build()
            .map_err(Self::update_failure)?;
        let release: Value = client
            .get("https://api.github.com/repos/seokua/Matcha-Launcher/releases/latest")
            .header("accept", "application/vnd.github+json")
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(|r| r.json())
            .map_err(Self::update_failure)?;
        fn version(s: &str) -> Option<Vec<u64>> {
            let parts: Vec<_> = s.trim_start_matches('v').split('.').collect();
            if parts.len() != 3 {
                return None;
            }
            parts.into_iter().map(|p| p.parse().ok()).collect()
        }
        let tag = release["tag_name"].as_str().unwrap_or_default();
        let latest =
            version(tag).ok_or_else(|| Error::new("update_format", "发行版本格式有误。"))?;
        let current = version(&self.version)
            .ok_or_else(|| Error::new("update_format", "当前版本格式有误。"))?;
        if release["draft"] == true || release["prerelease"] == true {
            return Err(Error::new("update_format", "此发行包不是正式版本。"));
        }
        Ok(
            json!({"current":self.version,"latest":tag.trim_start_matches('v'),"hasUpdate":latest>current,
            "url":format!("https://github.com/seokua/Matcha-Launcher/releases/tag/{tag}"),
            "notes":release["body"],"publishedAt":release["published_at"],
            "checkedAt":chrono::Utc::now().to_rfc3339()}),
        )
    }
}

#[derive(Clone, Default)]
pub struct Context {
    pub cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub progress: Option<std::sync::Arc<dyn Fn(Value) + Send + Sync>>,
    pub rate: Option<std::sync::Arc<tasks::Bandwidth>>,
}
impl Context {
    pub async fn take_bytes(&self, max: usize) -> Result<usize> {
        self.check()?;
        if let Some(rate) = &self.rate {
            return rate.take(max, self).await;
        }
        Ok(max.min(256 * 1024))
    }
    pub fn check(&self) -> Result<()> {
        if self.cancelled.load(std::sync::atomic::Ordering::Acquire) {
            Err(Error::new("operation_canceled", "操作已取消。"))
        } else {
            Ok(())
        }
    }
    pub fn report(&self, value: Value) {
        if let Some(progress) = &self.progress {
            progress(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn update_errors_keep_http_status_without_exposing_request_urls() {
        for status in [403, 429] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!(
                "http://{}/download.exe?key=fixture",
                listener.local_addr().unwrap()
            );
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                assert!(stream.read(&mut [0; 4096]).unwrap() > 0);
                write!(stream, "HTTP/1.1 {status} Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            });
            let error = reqwest::blocking::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(&url)
                .send()
                .unwrap()
                .error_for_status()
                .unwrap_err();
            assert!(error.to_string().contains(&url));
            let message = envelope(Err(Core::update_failure(error))).to_string();
            assert!(message.contains(&format!("GitHub检查更新失败(HTTP{status})，请稍后再试。")));
            assert!(!message.contains("http://") && !message.contains("key=fixture"));
            server.join().unwrap();
        }
    }
}
