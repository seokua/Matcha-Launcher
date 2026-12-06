use crate::{storage, Context, Error, Result};
use regex::Regex;
use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::{watch, Mutex as AsyncMutex, MutexGuard};

const API: &str = "https://api.bilibili.com";
const SEARCH_TTL: Duration = Duration::from_secs(300);
const DETAIL_TTL: Duration = Duration::from_secs(600);
const KEY_TTL: Duration = Duration::from_secs(6 * 3600);
const BODY_LIMIT: usize = 4 * 1024 * 1024;
const SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const MIXIN: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

fn malformed() -> Error {
    Error::new("bilibili_response", "B站返回的数据格式已变化，请稍后重试。")
}
fn invalid_id() -> Error {
    Error::new(
        "bilibili_not_found",
        "请填写有效的 BV 号、av 号或 B站视频链接。",
    )
}
fn blocked(code: Value) -> Error {
    Error::new(
        "bilibili_blocked",
        "B站暂时拦截了请求，请稍后再试，或在浏览器里查看。",
    )
    .with_details(json!({"upstreamCode": code}))
}
fn network_error(_: reqwest::Error) -> Error {
    Error::new(
        "bilibili_network",
        "连接B站超时或中断，请检查网络和系统代理后重试。",
    )
}
fn bvid(value: &str) -> bool {
    value.len() == 12
        && value.starts_with("BV")
        && value[2..].bytes().all(|c| c.is_ascii_alphanumeric())
}
fn count(value: &Value) -> f64 {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|v| v.is_finite())
        .unwrap_or_default()
        .max(0.0)
}
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64().is_some_and(|n| n != 0.0),
        Value::String(v) => !v.is_empty(),
        _ => true,
    }
}
fn string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(v) => v.clone(),
        _ => value.to_string(),
    }
}
fn plain_text(value: &Value) -> String {
    static TAGS: OnceLock<Regex> = OnceLock::new();
    static BREAKS: OnceLock<Regex> = OnceLock::new();
    let text: String = string(value).chars().take(60_000).collect();
    let breaks = BREAKS.get_or_init(|| Regex::new(r"(?i)<br\s*/?\s*>|</(?:p|div)>").unwrap());
    let tags = TAGS.get_or_init(|| Regex::new(r"(?is)<!--[\s\S]*?-->|</?[a-z][^>]*>").unwrap());
    let text = breaks.replace_all(&text, "\n");
    html_escape::decode_html_entities(&tags.replace_all(&text, ""))
        .trim()
        .to_owned()
}
fn encode(value: &str) -> String {
    let mut result = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            result.push(byte as char);
        } else {
            use std::fmt::Write;
            write!(result, "%{byte:02X}").expect("String write");
        }
    }
    result
}
fn sign_wbi(
    params: &BTreeMap<String, String>,
    img: &str,
    sub: &str,
    timestamp: i64,
) -> Result<String> {
    if [img, sub]
        .iter()
        .any(|s| s.len() != 32 || !s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(malformed());
    }
    let raw = format!("{img}{sub}");
    let key: String = MIXIN[..32]
        .iter()
        .map(|&i| raw.as_bytes()[i] as char)
        .collect();
    let mut params = params.clone();
    params.insert("wts".into(), timestamp.to_string());
    let query = params
        .iter()
        .map(|(k, v)| {
            let v: String = v.chars().filter(|c| !"!'()*".contains(*c)).collect();
            format!("{}={}", encode(k), encode(&v))
        })
        .collect::<Vec<_>>()
        .join("&");
    let digest = md5::compute(format!("{query}{key}"));
    Ok(format!("{query}&w_rid={digest:x}"))
}

#[derive(Debug)]
struct VideoRef {
    key: String,
    query: String,
    short: bool,
}
fn video_ref(value: &str) -> Result<VideoRef> {
    if value.encode_utf16().count() > 2048 {
        return Err(invalid_id());
    }
    let id = value.trim();
    if bvid(id) {
        return Ok(VideoRef {
            key: id.into(),
            query: format!("bvid={id}"),
            short: false,
        });
    }
    if id.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("av")) {
        let aid = &id[2..];
        if !aid.is_empty()
            && aid.len() <= 16
            && !aid.starts_with('0')
            && aid.bytes().all(|c| c.is_ascii_digit())
            && aid.parse::<u64>().is_ok_and(|v| v <= SAFE_INTEGER)
        {
            return Ok(VideoRef {
                key: format!("av{aid}"),
                query: format!("aid={aid}"),
                short: false,
            });
        }
    }
    let lower = id.to_ascii_lowercase();
    let address = if [
        "bilibili.com/",
        "www.bilibili.com/",
        "m.bilibili.com/",
        "b23.tv/",
    ]
    .iter()
    .any(|p| lower.starts_with(p))
    {
        format!("https://{id}")
    } else {
        id.into()
    };
    let url = Url::parse(&address).map_err(|_| invalid_id())?;
    if !["https", "http"].contains(&url.scheme())
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err(invalid_id());
    }
    let host = url.host_str().unwrap_or_default();
    if host == "b23.tv" {
        let path = url
            .path()
            .strip_prefix('/')
            .unwrap_or_default()
            .strip_suffix('/')
            .unwrap_or_else(|| url.path().strip_prefix('/').unwrap_or_default());
        if !path.is_empty() && path.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Ok(VideoRef {
                key: format!("https://b23.tv/{path}"),
                query: String::new(),
                short: true,
            });
        }
    } else if bili_host(host) {
        if let Some(part) = url.path().strip_prefix("/video/") {
            let part = part.strip_suffix('/').unwrap_or(part);
            // Re-enter only for a bare ID; never recursively parse an arbitrary path.
            if bvid(part) || part.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("av")) {
                return video_ref(part);
            }
        }
    }
    Err(invalid_id())
}
fn bili_host(host: &str) -> bool {
    host == "bilibili.com" || host.ends_with(".bilibili.com")
}
fn search_query(p: &Value) -> Result<BTreeMap<String, String>> {
    let keyword = p["keyword"].as_str().unwrap_or_default().trim();
    let order = p.get("order").map_or(Some("totalrank"), Value::as_str);
    let page = p.get("page").map_or(Some(1), Value::as_u64);
    if keyword.is_empty()
        || keyword.chars().count() > 100
        || !order.is_some_and(|s| ["totalrank", "pubdate", "click", "stow"].contains(&s))
        || !page.is_some_and(|p| (1..=50).contains(&p))
    {
        return Err(Error::new(
            "invalid_argument",
            "请检查B站搜索条件：关键词 1–100 字，页码 1–50。",
        ));
    }
    Ok(BTreeMap::from([
        ("search_type".into(), "video".into()),
        ("keyword".into(), keyword.into()),
        ("order".into(), order.unwrap().into()),
        ("page".into(), page.unwrap().to_string()),
        ("page_size".into(), "20".into()),
    ]))
}
fn video(raw: &Value, detail: bool) -> Result<Value> {
    let id = raw["bvid"]
        .as_str()
        .filter(|s| bvid(s))
        .ok_or_else(malformed)?;
    let rich = raw["desc_v2"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .map(|p| {
                    let text = string(&p["raw_text"]);
                    if p["type"] == 2 {
                        format!("@{text} ")
                    } else {
                        text
                    }
                })
                .collect::<String>()
        })
        .unwrap_or_default();
    let seconds = count(&raw["duration"]).floor() as u64;
    let date = chrono::DateTime::from_timestamp_millis((count(&raw["pubdate"]) * 1000.0) as i64)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default();
    let description = if detail && !rich.is_empty() {
        json!(rich)
    } else {
        raw[if detail { "desc" } else { "description" }].clone()
    };
    let mut result = json!({
        "bvid": id, "title": plain_text(&raw["title"]), "cover": string(&raw["pic"]),
        "author": plain_text(if detail { &raw["owner"]["name"] } else { &raw["author"] }),
        "mid": count(if detail { &raw["owner"]["mid"] } else { &raw["mid"] }),
        "duration": if detail { format!("{}:{:02}", seconds / 60, seconds % 60) } else { plain_text(&raw["duration"]) },
        "play": count(if detail { &raw["stat"]["view"] } else { &raw["play"] }),
        "favorites": count(if detail { &raw["stat"]["favorite"] } else { &raw["favorites"] }),
        "danmaku": count(if detail { &raw["stat"]["danmaku"] } else { &raw["video_review"] }),
        "pubdate": date, "description": plain_text(&description),
        "url": format!("https://www.bilibili.com/video/{id}"),
    });
    if !detail {
        if let Some(tags) = raw["tag"].as_str() {
            result["tags"] = json!(tags
                .split(',')
                .map(|s| plain_text(&json!(s)))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>());
        }
    }
    Ok(result)
}

#[derive(Default)]
struct State {
    cookies: BTreeMap<String, String>,
    anonymous_ready: bool,
    keys: Option<(String, String, Instant)>,
    cache: VecDeque<(String, Instant, Duration, Value)>,
}
impl State {
    fn cached(&self, key: &str) -> Option<Value> {
        self.cache
            .iter()
            .find(|(k, at, ttl, _)| k == key && at.elapsed() < *ttl)
            .map(|(_, _, _, value)| value.clone())
    }
    fn remember(&mut self, key: String, value: Value, ttl: Duration) {
        self.cache
            .retain(|(k, at, ttl, _)| k != &key && at.elapsed() < *ttl);
        self.cache.push_back((key, Instant::now(), ttl, value));
        while self.cache.len() > 100 {
            self.cache.pop_front();
        }
    }
}
struct Gate {
    last: AsyncMutex<Option<Instant>>,
    interval: Duration,
}
struct GateLease<'a>(MutexGuard<'a, Option<Instant>>);
impl Drop for GateLease<'_> {
    fn drop(&mut self) {
        *self.0 = Some(Instant::now());
    }
}
impl Gate {
    async fn acquire(&self) -> GateLease<'_> {
        let last = self.last.lock().await;
        if let Some(at) = *last {
            if let Some(delay) = self.interval.checked_sub(at.elapsed()) {
                tokio::time::sleep(delay).await;
            }
        }
        GateLease(last)
    }
}
type Flight = watch::Sender<Option<Result<Value>>>;
struct Pending<'a> {
    service: &'a Bilibili,
    key: String,
    sender: Flight,
    finished: bool,
}
impl Pending<'_> {
    fn finish(&mut self, result: Result<Value>) -> Result<Value> {
        self.finished = true;
        self.sender.send_replace(Some(result.clone()));
        result
    }
}
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.sender
                .send_replace(Some(Err(Error::new("operation_canceled", "操作已取消。"))));
        }
        if let Ok(mut pending) = self.service.pending.lock() {
            pending.remove(&self.key);
        }
    }
}

pub(super) struct Bilibili {
    cookie_file: PathBuf,
    state: AsyncMutex<State>,
    pending: Mutex<HashMap<String, Flight>>,
    gate: Arc<Gate>,
    // Fixed in production. Local fixtures replace these privately, without an IPC override.
    api_origin: String,
    short_origin: Option<String>,
}
impl Bilibili {
    pub(super) fn cache(&self, clear: bool) -> Result<u64> {
        let mut state = self.state.blocking_lock();
        let bytes = state
            .cache
            .iter()
            .map(|(key, _, _, v)| key.len() + v.to_string().len())
            .sum::<usize>() as u64;
        if clear {
            state.cache.clear();
        }
        Ok(bytes)
    }
    pub fn new(cookie_file: PathBuf) -> Self {
        static GATE: OnceLock<Arc<Gate>> = OnceLock::new();
        Self {
            cookie_file,
            state: AsyncMutex::new(State::default()),
            pending: Mutex::new(HashMap::new()),
            gate: GATE
                .get_or_init(|| {
                    Arc::new(Gate {
                        last: AsyncMutex::new(None),
                        interval: Duration::from_secs(1),
                    })
                })
                .clone(),
            api_origin: API.into(),
            short_origin: None,
        }
    }
    pub fn call(&self, command: &str, p: &Value, ctx: &Context) -> Result<Value> {
        let query = if command == "bilibili-search" {
            Some(search_query(p)?)
        } else {
            None
        };
        let reference = if command == "bilibili-detail" {
            Some(video_ref(p["id"].as_str().ok_or_else(invalid_id)?)?)
        } else {
            None
        };
        let key = match (&query, &reference) {
            (Some(q), _) => format!("search:{}", serde_json::to_string(q)?),
            (_, Some(r)) => format!("detail:{}", r.key),
            _ => return Err(Error::new("unsupported_capability", "B站命令不存在。")),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| Error::new("bilibili_network", e.to_string()))?;
        runtime.block_on(cancellable(self.run(key, query, reference), ctx))
    }
    async fn run(
        &self,
        key: String,
        query: Option<BTreeMap<String, String>>,
        reference: Option<VideoRef>,
    ) -> Result<Value> {
        let (sender, leader) = {
            let mut pending = self
                .pending
                .lock()
                .map_err(|_| Error::new("service_poisoned", "B站服务需要重新启动。"))?;
            if let Some(sender) = pending.get(&key) {
                (sender.clone(), false)
            } else {
                let (sender, _) = watch::channel(None);
                pending.insert(key.clone(), sender.clone());
                (sender, true)
            }
        };
        if !leader {
            let mut receiver = sender.subscribe();
            loop {
                if let Some(result) = receiver.borrow().clone() {
                    return result;
                }
                receiver
                    .changed()
                    .await
                    .map_err(|_| Error::new("operation_canceled", "操作已取消。"))?;
            }
        }
        let mut pending = Pending {
            service: self,
            key: key.clone(),
            sender,
            finished: false,
        };
        let result = self.execute(&key, query.as_ref(), reference).await;
        pending.finish(result)
    }
    async fn execute(
        &self,
        key: &str,
        query: Option<&BTreeMap<String, String>>,
        reference: Option<VideoRef>,
    ) -> Result<Value> {
        let mut state = self.state.lock().await;
        if let Some(value) = state.cached(key) {
            return Ok(value);
        }
        let client = Client::builder().redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build().map_err(network_error)?;
        if let Some(query) = query {
            self.anonymous(&client, &mut state).await?;
            let mut data = None;
            for attempt in 0..2 {
                let (img, sub) = self.keys(&client, &mut state, attempt > 0).await?;
                let signed = sign_wbi(query, &img, &sub, chrono::Utc::now().timestamp())?;
                match self
                    .api(
                        &client,
                        &state,
                        "/x/web-interface/wbi/search/type",
                        &signed,
                        false,
                    )
                    .await
                {
                    Ok(value) => {
                        data = Some(value);
                        break;
                    }
                    Err(error) => {
                        let upstream = error.details.as_ref().map(|d| &d["upstreamCode"]);
                        if attempt > 0
                            || error.code != "bilibili_blocked"
                            || !upstream.is_some_and(|v| v == -352 || v == -403 || v == "v_voucher")
                        {
                            return Err(error);
                        }
                    }
                }
            }
            let data = data.ok_or_else(malformed)?;
            let total = data["numResults"]
                .as_f64()
                .or_else(|| data["numResults"].as_str()?.parse().ok())
                .filter(|v| v.is_finite())
                .ok_or_else(malformed)?
                .max(0.0);
            let items = match data.get("result") {
                Some(Value::Array(raws)) if raws.len() <= 100 => raws
                    .iter()
                    .map(|r| video(r, false))
                    .collect::<Result<Vec<_>>>()?,
                None if total == 0.0 => Vec::new(),
                _ => return Err(malformed()),
            };
            let pages = count(&data["numPages"]);
            let result = json!({"items": items, "page": query["page"].parse::<u64>().unwrap(), "total": total,
                "totalPages": (if pages > 0.0 { pages } else { (total / 20.0).ceil() }).clamp(1.0, 50.0)});
            state.remember(key.into(), result.clone(), SEARCH_TTL);
            return Ok(result);
        }
        let mut reference = reference.ok_or_else(invalid_id)?;
        if reference.short {
            let address = self
                .short_origin
                .as_ref()
                .map(|o| format!("{o}{}", Url::parse(&reference.key).unwrap().path()))
                .unwrap_or_else(|| reference.key.clone());
            let location = self.request(&client, &state, &address, true, false).await?;
            let target = Url::parse(&reference.key)
                .unwrap()
                .join(location.as_str().ok_or_else(invalid_id)?)
                .map_err(|_| invalid_id())?;
            if !bili_host(target.host_str().unwrap_or_default()) {
                return Err(invalid_id());
            }
            reference = video_ref(target.as_str())?;
            if reference.short {
                return Err(invalid_id());
            }
            if let Some(value) = state.cached(&format!("detail:{}", reference.key)) {
                state.remember(key.into(), value.clone(), DETAIL_TTL);
                return Ok(value);
            }
        }
        self.anonymous(&client, &mut state).await?;
        let data = self
            .api(
                &client,
                &state,
                "/x/web-interface/view",
                &reference.query,
                false,
            )
            .await?;
        let mut result = video(&data, true)?;
        if let Some(aid) = data["aid"]
            .as_u64()
            .filter(|v| *v > 0 && *v <= SAFE_INTEGER)
        {
            if let Ok(comments) = self
                .api(
                    &client,
                    &state,
                    "/x/v2/reply/main",
                    &format!("type=1&oid={aid}&mode=3"),
                    false,
                )
                .await
            {
                let pinned = plain_text(&comments["top"]["upper"]["content"]["message"]);
                if !pinned.is_empty() {
                    result["pinnedComment"] = json!(pinned);
                }
            }
            state.remember(format!("detail:av{aid}"), result.clone(), DETAIL_TTL);
        }
        state.remember(
            format!("detail:{}", result["bvid"].as_str().unwrap()),
            result.clone(),
            DETAIL_TTL,
        );
        state.remember(key.into(), result.clone(), DETAIL_TTL);
        Ok(result)
    }
    async fn request(
        &self,
        client: &Client,
        state: &State,
        url: &str,
        redirect: bool,
        anonymous: bool,
    ) -> Result<Value> {
        let _lease = self.gate.acquire().await;
        let mut request = client
            .get(url)
            .header("Referer", "https://search.bilibili.com/")
            .header("Accept", "application/json");
        if anonymous && !state.cookies.is_empty() {
            request = request.header(
                "Cookie",
                state
                    .cookies
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("; "),
            );
        }
        let mut response = request.send().await.map_err(network_error)?;
        let status = response.status().as_u16();
        if [403, 412, 429].contains(&status) {
            return Err(blocked(json!(status)));
        }
        if redirect {
            if ![301, 302, 303, 307, 308].contains(&status) {
                return Err(invalid_id());
            }
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(invalid_id)?;
            return Ok(json!(location));
        }
        if !response.status().is_success() {
            return Err(if status == 404 {
                Error::new("bilibili_not_found", "视频已删除或暂时不可见。")
            } else {
                Error::new(
                    "bilibili_http",
                    format!("B站请求失败（HTTP {status}），请稍后重试。"),
                )
            });
        }
        if response
            .content_length()
            .is_some_and(|n| n > BODY_LIMIT as u64)
        {
            return Err(Error::new(
                "bilibili_response",
                "B站返回的数据超过大小限制。",
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network_error)? {
            if bytes.len() + chunk.len() > BODY_LIMIT {
                return Err(Error::new(
                    "bilibili_response",
                    "B站返回的数据超过大小限制。",
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        let result: Value = serde_json::from_slice(&bytes).map_err(|_| malformed())?;
        if !result["code"].is_number() {
            return Err(malformed());
        }
        Ok(result)
    }
    async fn api(
        &self,
        client: &Client,
        state: &State,
        endpoint: &str,
        query: &str,
        nav: bool,
    ) -> Result<Value> {
        let address = format!(
            "{}{endpoint}{}",
            self.api_origin,
            if query.is_empty() {
                String::new()
            } else {
                format!("?{query}")
            }
        );
        let result = self.request(client, state, &address, false, true).await?;
        let code = result["code"].as_i64().ok_or_else(malformed)?;
        let voucher = truthy(&result["data"]["v_voucher"]);
        if [-352, -412, -403].contains(&code) || voucher {
            return Err(blocked(if voucher {
                json!("v_voucher")
            } else {
                json!(code)
            }));
        }
        if [-404, 62002, 62004, 62012].contains(&code) {
            return Err(Error::new("bilibili_not_found", "视频已删除或暂时不可见。"));
        }
        if code != 0 && !(nav && code == -101) {
            return Err(Error::new(
                "bilibili_api",
                format!("B站请求失败（{code}），请稍后重试。"),
            )
            .with_details(json!({"upstreamCode":code})));
        }
        Ok(result["data"].clone())
    }
    async fn anonymous(&self, client: &Client, state: &mut State) -> Result<()> {
        if state.anonymous_ready {
            return Ok(());
        }
        let saved: Value = match std::fs::File::open(&self.cookie_file) {
            Ok(file) => {
                use std::io::Read;
                let mut bytes = Vec::new();
                file.take(4097).read_to_end(&mut bytes)?;
                if bytes.len() <= 4096 {
                    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
                } else {
                    Value::Null
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
            Err(e) => return Err(e.into()),
        };
        for name in ["buvid3", "buvid4"] {
            if let Some(value) = saved[name].as_str().filter(|v| cookie_value(v)) {
                state.cookies.insert(name.into(), value.into());
            }
        }
        if state.cookies.len() != 2 {
            let data = self
                .api(client, state, "/x/frontend/finger/spi", "", false)
                .await?;
            let a = data["b_3"]
                .as_str()
                .filter(|v| cookie_value(v))
                .ok_or_else(malformed)?;
            let b = data["b_4"]
                .as_str()
                .filter(|v| cookie_value(v))
                .ok_or_else(malformed)?;
            state.cookies =
                BTreeMap::from([("buvid3".into(), a.into()), ("buvid4".into(), b.into())]);
        }
        // Rewrite the whitelist even if a local file contained browser/login fields.
        storage::write_json(&self.cookie_file, &json!(state.cookies))?;
        state.anonymous_ready = true;
        Ok(())
    }
    async fn keys(
        &self,
        client: &Client,
        state: &mut State,
        refresh: bool,
    ) -> Result<(String, String)> {
        if !refresh {
            if let Some((img, sub, at)) = &state.keys {
                if at.elapsed() < KEY_TTL {
                    return Ok((img.clone(), sub.clone()));
                }
            }
        }
        let data = self
            .api(client, state, "/x/web-interface/nav", "", true)
            .await?;
        let extract = |value: &Value| -> Result<String> {
            let url = Url::parse(value.as_str().ok_or_else(malformed)?).map_err(|_| malformed())?;
            let file = url.path().rsplit('/').next().unwrap_or_default();
            let key = file
                .strip_suffix(".png")
                .filter(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                .ok_or_else(malformed)?;
            Ok(key.into())
        };
        let img = extract(&data["wbi_img"]["img_url"])?;
        let sub = extract(&data["wbi_img"]["sub_url"])?;
        state.keys = Some((img.clone(), sub.clone(), Instant::now()));
        Ok((img, sub))
    }
}
fn cookie_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._%+/=-".contains(&c))
}
async fn cancellable<T>(
    work: impl std::future::Future<Output = Result<T>>,
    ctx: &Context,
) -> Result<T> {
    ctx.check()?;
    tokio::pin!(work);
    loop {
        tokio::select! {
            result = &mut work => return result,
            _ = tokio::time::sleep(Duration::from_millis(25)) => ctx.check()?,
        }
    }
}

#[cfg(test)]
mod tests;
