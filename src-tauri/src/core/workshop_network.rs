//! Workshop API routing and CDN selection, following LytVPK's network design.
use crate::{Error, Result};
use hickory_resolver::{
    config::{NameServerConfigGroup, ResolverConfig, ResolverOpts},
    name_server::TokioConnectionProvider,
    TokioResolver,
};
use reqwest::{dns, Client, ClientBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const PRIMARY: &str = "https://l4d2-workshop-api.laoyutang.cn/v1";
const BACKUP: &str = "https://lytvpk-backup.laoyutang.cn";
const CDN: &str = "cdn.steamusercontent.com";
const SAMPLE: &str = "https://cdn.steamusercontent.com/ugc/1852675168601248369/F20C8BCDE3535FB6415810D1B0A3BD7B404E4346/";
const BUILTIN: [&str; 6] = [
    "23.59.72.59",
    "23.59.72.42",
    "23.206.175.162",
    "23.206.175.170",
    "23.55.51.221",
    "23.67.75.74",
];
pub(super) const ASSET_HOSTS: [&str; 4] = [
    CDN,
    "images.steamusercontent.com",
    "steamusercontent-a.akamaihd.net",
    "steamuserimages-a.akamaihd.net",
];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    pub enabled: bool,
    pub api_line: String,
    pub ip_mode: String,
    pub fixed_ip: String,
    pub dns_mode: String,
    pub custom_dns: String,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            api_line: "primary".into(),
            ip_mode: "auto".into(),
            fixed_ip: String::new(),
            dns_mode: "dnspod".into(),
            custom_dns: String::new(),
        }
    }
}
impl Config {
    pub fn parse(value: &Value) -> Result<Self> {
        let mut config: Self = if value.is_null() {
            Self::default()
        } else {
            serde_json::from_value(value.clone()).map_err(|_| invalid("社区加速设置格式无效。"))?
        };
        if !["primary", "backup"].contains(&config.api_line.as_str())
            || !["auto", "manual"].contains(&config.ip_mode.as_str())
            || !["dnspod", "alidns", "system", "custom"].contains(&config.dns_mode.as_str())
        {
            return Err(invalid("请选择有效的线路、IP 和 DNS 模式。"));
        }
        config.fixed_ip = if config.ip_mode == "manual" {
            normalize_ip(&config.fixed_ip)?
        } else {
            String::new()
        };
        config.custom_dns = if config.dns_mode == "custom" {
            normalize_ip(&config.custom_dns)?
        } else {
            String::new()
        };
        if config.ip_mode == "manual" && config.fixed_ip.is_empty() {
            return Err(invalid("请输入加速 IP。"));
        }
        if config.dns_mode == "custom" && config.custom_dns.is_empty() {
            return Err(invalid("请输入 DNS 地址。"));
        }
        Ok(config)
    }
    pub fn base(&self) -> &'static str {
        if self.api_line == "backup" {
            BACKUP
        } else {
            PRIMARY
        }
    }
    fn label(&self) -> &'static str {
        if self.api_line == "backup" {
            "备用线路"
        } else {
            "主线路"
        }
    }
    fn timeout(&self) -> Duration {
        Duration::from_secs(if self.api_line == "backup" { 12 } else { 20 })
    }
    fn dns_server(&self) -> Option<IpAddr> {
        match self.dns_mode.as_str() {
            "system" => None,
            "alidns" => Some("223.5.5.5".parse().expect("DNS IP")),
            "custom" => self.custom_dns.parse().ok(),
            _ => Some("119.29.29.29".parse().expect("DNS IP")),
        }
    }
    pub fn error(&self) -> Error {
        Error::new(
            "workshop_network",
            format!("{}连接失败，请重试或切换线路。", self.label()),
        )
    }
}
fn invalid(message: &str) -> Error {
    Error::new("acceleration_settings", message)
}
fn normalize_ip(value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    let ip: IpAddr = value
        .parse()
        .map_err(|_| invalid("请输入单个 IPv4 或 IPv6 地址。"))?;
    if ip.is_unspecified() || ip.is_multicast() {
        return Err(invalid("IP 地址不能是未指定或组播地址。"));
    }
    Ok(ip.to_canonical().to_string())
}

struct Resolver(Arc<TokioResolver>);
impl Resolver {
    fn new(server: SocketAddr) -> Self {
        let servers = NameServerConfigGroup::from_ips_clear(&[server.ip()], server.port(), false);
        let mut options = ResolverOpts::default();
        options.timeout = Duration::from_secs(3);
        options.attempts = 1;
        Self(Arc::new(
            TokioResolver::builder_with_config(
                ResolverConfig::from_parts(None, Vec::new(), servers),
                TokioConnectionProvider::default(),
            )
            .with_options(options)
            .build(),
        ))
    }
}
impl dns::Resolve for Resolver {
    fn resolve(&self, name: dns::Name) -> dns::Resolving {
        let resolver = self.0.clone();
        Box::pin(async move {
            let result =
                tokio::time::timeout(Duration::from_secs(5), resolver.ipv4_lookup(name.as_str()))
                    .await??;
            let addresses: Vec<_> = result
                .iter()
                .map(|ip| SocketAddr::new(IpAddr::V4(ip.0), 0))
                .collect();
            Ok(Box::new(addresses.into_iter()) as dns::Addrs)
        })
    }
}
pub(super) fn client_builder(config: &Config) -> ClientBuilder {
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .user_agent(concat!("Matcha/", env!("CARGO_PKG_VERSION")));
    if config.enabled {
        builder = builder.no_proxy();
        if let Some(ip) = config.dns_server() {
            builder = builder.dns_resolver(Arc::new(Resolver::new(SocketAddr::new(ip, 53))));
        }
    }
    builder
}
pub(super) async fn response_json(
    response: reqwest::Response,
    config: &Config,
    limit: usize,
) -> Result<Value> {
    let mut response = response;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let retry = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|v| v.clamp(1, 3600));
        let message = if status == 429 {
            retry
                .map(|v| format!("{}请求过于频繁，请等待 {v} 秒后重试。", config.label()))
                .unwrap_or_else(|| format!("{}请求过于频繁，请稍后重试。", config.label()))
        } else {
            format!(
                "{}请求失败（HTTP {status}），请重试或切换线路。",
                config.label()
            )
        };
        return Err(Error::new("workshop_http", message));
    }
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(Error::new("response_too_large", "工坊数据超过限制。"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| config.error())? {
        if bytes.len() + chunk.len() > limit {
            return Err(Error::new("response_too_large", "工坊数据超过限制。"));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| Error::new("workshop_response", "工坊线路返回的数据无效。"))
}
pub(super) async fn metadata(
    config: &Config,
    route: &str,
    query: &[(&str, String)],
) -> Result<Value> {
    let client = client_builder(config)
        .timeout(config.timeout())
        .build()
        .map_err(|_| config.error())?;
    let response = client
        .get(format!("{}/{route}", config.base()))
        .query(query)
        .send()
        .await
        .map_err(|_| config.error())?;
    response_json(response, config, 8 * 1024 * 1024).await
}
pub(super) async fn details(config: &Config, ids: &[String], collection: bool) -> Result<Value> {
    let client = client_builder(config)
        .timeout(config.timeout())
        .build()
        .map_err(|_| config.error())?;
    let mut rows = Vec::new();
    for batch in ids.chunks(6) {
        let mut pending = tokio::task::JoinSet::new();
        for id in batch {
            let (client, config, id) = (client.clone(), config.clone(), id.clone());
            pending.spawn(async move {
                let response = client
                    .get(format!("{}/detail", config.base()))
                    .query(&[("id", &id)])
                    .send()
                    .await
                    .map_err(|_| config.error())?;
                if response.status() == reqwest::StatusCode::NOT_FOUND {
                    return Ok(json!({"publishedfileid":id,"result":9}));
                }
                let data = response_json(response, &config, 8 * 1024 * 1024).await?;
                let mut raw = data["response"]["publishedfiledetails"]
                    .as_array()
                    .and_then(|rows| {
                        rows.iter()
                            .find(|r| r["publishedfileid"].as_str() == Some(&id))
                    })
                    .cloned()
                    .ok_or_else(|| Error::new("workshop_response", "工坊详情返回的条目不匹配。"))?;
                if collection {
                    let children = raw["child_items"].as_array().cloned();
                    raw = match children {
                        Some(children) if raw["result"] == 1 && raw["file_type"] == 2 => {
                            json!({"publishedfileid":id,"result":1,"children":children})
                        }
                        _ => json!({"publishedfileid":id,"result":9}),
                    };
                }
                Ok::<_, Error>(raw)
            });
        }
        while let Some(row) = pending.join_next().await {
            rows.push(row.map_err(|_| config.error())??);
        }
    }
    Ok(json!(rows))
}

/// Single-ID parsing requests explicitly include dependencies, including an empty list.
/// The detail endpoint only emits required_items when nonempty, which cannot prove absence.
pub(super) async fn relation_metadata(config: &Config, ids: &[String]) -> Result<Value> {
    let client = client_builder(config)
        .timeout(config.timeout())
        .build()
        .map_err(|_| config.error())?;
    let mut pending = tokio::task::JoinSet::new();
    for id in ids {
        let (client, config, id) = (client.clone(), config.clone(), id.clone());
        pending.spawn(async move {
            let result = async {
                let response = client
                    .post(format!("{}/parse", config.base()))
                    .json(&[&id])
                    .send()
                    .await
                    .map_err(|_| config.error())?;
                let data = response_json(response, &config, 8 * 1024 * 1024).await?;
                let row = data
                    .as_array()
                    .and_then(|rows| {
                        rows.iter()
                            .find(|r| r["publishedfileid"].as_str() == Some(&id))
                    })
                    .cloned()
                    .ok_or_else(|| Error::new("workshop_response", "关联接口返回的条目不匹配。"))?;
                if row["result"] != 1 && !(row["result"] == 0 && row["file_type"] == 2) {
                    return Err(Error::new(
                        "workshop_response",
                        "关联条目已移除、私密或读取失败。",
                    ));
                }
                Ok::<_, Error>(row)
            }
            .await;
            match result {
                Ok(row) => row,
                Err(e) => json!({"publishedfileid":id,"relationError":e.message}),
            }
        });
    }
    let mut rows = Vec::new();
    while let Some(row) = pending.join_next().await {
        rows.push(row.map_err(|_| config.error())?);
    }
    Ok(json!(rows))
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Candidate {
    pub ip: String,
    pub category: String,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Selection {
    ip: String,
    category: String,
    bytes_per_second: u64,
    warning: String,
}
#[derive(Default)]
struct State {
    cached: Option<(Config, Instant, Selection)>,
    selecting: Option<Config>,
    failed: HashMap<String, Instant>,
}
#[derive(Default)]
pub(super) struct Network {
    gate: tokio::sync::Mutex<()>,
    state: Mutex<State>,
}
struct Selecting<'a>(&'a Mutex<State>);
impl Drop for Selecting<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            state.selecting = None;
        }
    }
}
impl Network {
    pub fn reject(&self, config: &Config, peer: Option<&str>) {
        if !config.enabled || config.ip_mode != "auto" {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            let ip = peer.map(str::to_owned).or_else(|| {
                state
                    .cached
                    .as_ref()
                    .filter(|(c, _, _)| c == config)
                    .map(|(_, _, selection)| selection.ip.clone())
            });
            if let Some(ip) = ip {
                state.failed.insert(ip.clone(), Instant::now());
                if state
                    .cached
                    .as_ref()
                    .is_some_and(|(c, _, selection)| c == config && selection.ip == ip)
                {
                    state.cached = None;
                }
            }
        }
    }
    fn cached(&self, config: &Config) -> Option<Selection> {
        self.state
            .lock()
            .ok()?
            .cached
            .as_ref()
            .filter(|(c, at, _)| c == config && at.elapsed() < Duration::from_secs(600))
            .map(|(_, _, selection)| selection.clone())
    }
    pub fn status(&self, config: &Config) -> Value {
        let selection = if config.enabled && config.ip_mode == "manual" {
            Some(Selection {
                ip: config.fixed_ip.clone(),
                category: "自定义".into(),
                bytes_per_second: 0,
                warning: String::new(),
            })
        } else {
            self.cached(config).filter(|_| config.enabled)
        };
        let selecting = self
            .state
            .lock()
            .is_ok_and(|s| s.selecting.as_ref() == Some(config));
        json!({"config":config,"selection":selection,"selecting":selecting})
    }
    pub async fn candidates(&self, config: &Config) -> (Vec<Candidate>, String) {
        let url = if config.api_line == "backup" {
            format!("{BACKUP}/ips")
        } else {
            "https://lytvpk-get-ips.laoyutang.cn/".into()
        };
        let result = async {
            let client = client_builder(config)
                .timeout(Duration::from_secs(6))
                .build()
                .map_err(|_| config.error())?;
            let response = client
                .get(url)
                .query(&[("domain", CDN), ("format", "entries")])
                .send()
                .await
                .map_err(|_| config.error())?;
            let value = response_json(response, config, 256 * 1024).await?;
            normalize_candidates(&value)
        }
        .await;
        match result {
            Ok(items) => (items, String::new()),
            Err(e) => (
                BUILTIN
                    .iter()
                    .map(|ip| Candidate {
                        ip: (*ip).into(),
                        category: "内置".into(),
                    })
                    .collect(),
                format!("{} 使用内置 IP。", e.message),
            ),
        }
    }
    pub async fn select(&self, config: &Config, refresh: bool) -> Result<Value> {
        if !config.enabled || config.ip_mode == "manual" {
            return Ok(self.status(config));
        }
        let _gate = self.gate.lock().await;
        if !refresh && self.cached(config).is_some() {
            return Ok(self.status(config));
        }
        self.state
            .lock()
            .map_err(|_| invalid("加速状态需要重启。"))?
            .selecting = Some(config.clone());
        let _selecting = Selecting(&self.state);
        let (candidates, warning) = self.candidates(config).await;
        let failed = {
            let mut state = self
                .state
                .lock()
                .map_err(|_| invalid("加速状态需要重启。"))?;
            state
                .failed
                .retain(|_, at| !refresh && at.elapsed() < Duration::from_secs(60));
            state.failed.keys().cloned().collect::<HashSet<_>>()
        };
        let mut pending = tokio::task::JoinSet::new();
        for candidate in candidates.into_iter().filter(|c| !failed.contains(&c.ip)) {
            pending.spawn(async move {
                let ip = candidate.ip.parse::<IpAddr>().ok()?;
                let start = Instant::now();
                let socket = tokio::time::timeout(
                    Duration::from_secs(2),
                    tokio::net::TcpStream::connect(SocketAddr::new(ip, 443)),
                )
                .await
                .ok()?
                .ok()?;
                drop(socket);
                Some((start.elapsed(), candidate))
            });
        }
        let mut reachable = Vec::new();
        while let Some(result) = pending.join_next().await {
            if let Ok(Some(row)) = result {
                reachable.push(row);
            }
        }
        reachable.sort_by_key(|(latency, _)| *latency);
        let mut probes = tokio::task::JoinSet::new();
        for (_, candidate) in reachable.into_iter().take(4) {
            probes.spawn(async move {
                let speed = probe(&candidate.ip).await.ok()?;
                Some((candidate, speed))
            });
        }
        let mut best: Option<Selection> = None;
        while let Some(result) = probes.join_next().await {
            if let Ok(Some((candidate, speed))) = result {
                best = Some(Selection {
                    ip: candidate.ip,
                    category: candidate.category,
                    bytes_per_second: speed,
                    warning: warning.clone(),
                });
                break;
            }
        }
        let selected = best.ok_or_else(|| {
            Error::new(
                "acceleration_unavailable",
                "未找到可用的 CDN IP，请指定 IP 或关闭加速后重试。",
            )
        })?;
        self.state
            .lock()
            .map_err(|_| invalid("加速状态需要重启。"))?
            .cached = Some((config.clone(), Instant::now(), selected));
        drop(_selecting);
        Ok(self.status(config))
    }
    pub async fn asset_builder(&self, config: &Config, host: &str) -> Result<ClientBuilder> {
        let mut builder = client_builder(&Config {
            enabled: false,
            ..config.clone()
        });
        if config.enabled {
            let ip = if config.ip_mode == "manual" {
                config.fixed_ip.clone()
            } else {
                self.select(config, false).await?;
                self.cached(config)
                    .ok_or_else(|| invalid("加速 IP 选择已失效，请重试。"))?
                    .ip
            };
            let address = SocketAddr::new(ip.parse().map_err(|_| invalid("加速 IP 无效。"))?, 0);
            builder = builder.no_proxy();
            for host in ASSET_HOSTS {
                builder = builder.resolve(host, address);
            }
            builder = builder.resolve(host, address);
        }
        Ok(builder)
    }
}
fn normalize_candidates(value: &Value) -> Result<Vec<Candidate>> {
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for row in value
        .as_array()
        .ok_or_else(|| invalid("IP 列表格式无效。"))?
        .iter()
        .take(256)
    {
        let Ok(ip) = normalize_ip(row["ip"].as_str().unwrap_or_default()) else {
            continue;
        };
        let Ok(address) = ip.parse::<IpAddr>() else {
            continue;
        };
        // Remote recommendations must not send requests into a user's LAN.
        let public = match address {
            IpAddr::V4(ip) => {
                !ip.is_private() && !ip.is_loopback() && !ip.is_link_local() && !ip.is_broadcast()
            }
            IpAddr::V6(ip) => {
                !ip.is_loopback() && !ip.is_unique_local() && !ip.is_unicast_link_local()
            }
        };
        if !public || !seen.insert(ip.clone()) {
            continue;
        }
        let category = row["category"]
            .as_str()
            .unwrap_or("未分类")
            .chars()
            .filter(|c| !c.is_control())
            .take(32)
            .collect();
        items.push(Candidate { ip, category });
        if items.len() == 64 {
            break;
        }
    }
    if items.is_empty() {
        return Err(invalid("未返回有效的 CDN IP。"));
    }
    Ok(items)
}
async fn probe(ip: &str) -> Result<u64> {
    let client = client_builder(&Config::default())
        .no_proxy()
        .resolve(
            CDN,
            SocketAddr::new(ip.parse().map_err(|_| invalid("IP 无效。"))?, 0),
        )
        .timeout(Duration::from_secs(6))
        .build()
        .map_err(|_| invalid("测速客户端无法启动。"))?;
    let start = Instant::now();
    let mut response = client
        .get(SAMPLE)
        .header("range", "bytes=0-524287")
        .header("accept-encoding", "identity")
        .send()
        .await
        .map_err(|_| invalid("CDN 测速失败。"))?;
    if !response.status().is_success() {
        return Err(invalid("CDN 测速响应无效。"));
    }
    let mut bytes = 0usize;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| invalid("CDN 测速中断。"))?
    {
        bytes += chunk.len().min(524288 - bytes);
        if bytes == 524288 {
            break;
        }
    }
    if bytes == 0 {
        return Err(invalid("CDN 测速数据为空。"));
    }
    Ok((bytes as f64 / start.elapsed().as_secs_f64().max(0.001)) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_old_connection_does_not_evict_the_new_route() {
        let config = Config {
            enabled: true,
            ..Default::default()
        };
        let network = Network::default();
        network.state.lock().unwrap().cached = Some((
            config.clone(),
            Instant::now(),
            Selection {
                ip: BUILTIN[1].into(),
                category: "fixture".into(),
                bytes_per_second: 1,
                warning: String::new(),
            },
        ));
        network.reject(&config, Some(BUILTIN[0]));
        assert_eq!(network.cached(&config).unwrap().ip, BUILTIN[1]);
        assert!(network
            .state
            .lock()
            .unwrap()
            .failed
            .contains_key(BUILTIN[0]));
        network.reject(&config, Some(BUILTIN[1]));
        assert!(network.cached(&config).is_none());
    }
    use std::io::{Read, Write};

    fn http_fixture() -> (std::net::TcpListener, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = listener.try_clone().unwrap();
        let task = std::thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buffer = [0; 4096];
            let n = socket.read(&mut buffer).unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                )
                .unwrap();
            String::from_utf8_lossy(&buffer[..n]).into_owned()
        });
        (listener, task)
    }
    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn configured_dns_resolves_without_system_dns_and_preserves_host() {
        use hickory_resolver::proto::{
            op::{Message, MessageType},
            rr::{rdata::A, RData, Record},
        };
        let dns = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        dns.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let address = dns.local_addr().unwrap();
        let dns_task = std::thread::spawn(move || {
            let mut packet = [0; 4096];
            let (n, peer) = dns.recv_from(&mut packet).unwrap();
            let request = Message::from_vec(&packet[..n]).unwrap();
            let mut response = Message::new();
            response
                .set_id(request.id())
                .set_message_type(MessageType::Response)
                .set_recursion_available(true);
            response.add_queries(request.queries().iter().cloned());
            response.add_answer(Record::from_rdata(
                request.queries()[0].name().clone(),
                60,
                RData::A(A("127.0.0.1".parse().unwrap())),
            ));
            dns.send_to(&response.to_vec().unwrap(), peer).unwrap();
            request.queries()[0].name().to_ascii()
        });
        let (http, task) = http_fixture();
        let port = http.local_addr().unwrap().port();
        runtime().block_on(async {
            let client = Client::builder()
                .no_proxy()
                .dns_resolver(Arc::new(Resolver::new(address)))
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap();
            assert_eq!(
                client
                    .get(format!("http://workshop.fixture.example.com:{port}/"))
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap(),
                "hello"
            );
        });
        assert_eq!(dns_task.join().unwrap(), "workshop.fixture.example.com.");
        assert!(task
            .join()
            .unwrap()
            .to_lowercase()
            .contains(&format!("host: workshop.fixture.example.com:{port}")));
    }

    #[test]
    fn manual_ip_replaces_cached_auto_route_without_rewriting_host() {
        let network = Network::default();
        let automatic = Config {
            enabled: true,
            ..Config::default()
        };
        network.state.lock().unwrap().cached = Some((
            automatic.clone(),
            Instant::now(),
            Selection {
                ip: "192.0.2.1".into(),
                category: "old".into(),
                bytes_per_second: 1,
                warning: String::new(),
            },
        ));
        let backup = Config {
            api_line: "backup".into(),
            ..automatic.clone()
        };
        assert!(network.status(&backup)["selection"].is_null());
        let manual = Config {
            ip_mode: "manual".into(),
            fixed_ip: "127.0.0.1".into(),
            ..automatic
        };
        let (http, task) = http_fixture();
        let port = http.local_addr().unwrap().port();
        runtime().block_on(async {
            let client = network
                .asset_builder(&manual, CDN)
                .await
                .unwrap()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap();
            assert_eq!(
                client
                    .get(format!("http://{CDN}:{port}/"))
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap(),
                "hello"
            );
        });
        assert!(task
            .join()
            .unwrap()
            .to_lowercase()
            .contains(&format!("host: {CDN}:{port}")));
    }

    #[test]
    fn remote_candidates_cannot_route_into_local_networks() {
        let rows = normalize_candidates(&json!([
            {"ip":"127.0.0.1"}, {"ip":"192.168.1.1"}, {"ip":"::1"}, {"ip":"::ffff:10.0.0.1"},
            {"ip":"23.59.72.42","category":"推荐"}, {"ip":"::ffff:23.59.72.42"}, {"ip":"https://bad.invalid"}
        ])).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].ip, "23.59.72.42");
    }
}
