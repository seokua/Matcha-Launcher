use crate::{
    mod_files,
    vpk_tasks::Stage,
    workshop_network::{self, Config, Network},
    Context, Error, Result, Vpk,
};
use base64::Engine;
use regex::Regex;
use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{Cursor, Write},
    path::Path,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const MAX_DOWNLOAD: f64 = 8.0 * 1024.0 * 1024.0 * 1024.0;
fn id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 20
        && value.as_bytes()[0] != b'0'
        && value.bytes().all(|c| c.is_ascii_digit())
}
fn ids(value: &Value) -> Result<Vec<String>> {
    let values = value
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= 100)
        .ok_or_else(|| Error::new("invalid_argument", "每次请选择 1–100 个有效工坊 ID。"))?;
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for value in values {
        let value = value
            .as_str()
            .filter(|s| id(s))
            .ok_or_else(|| Error::new("invalid_argument", "每次请选择 1–100 个有效工坊 ID。"))?;
        if seen.insert(value.to_owned()) {
            result.push(value.into());
        }
    }
    Ok(result)
}
fn string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}
fn number(value: &Value) -> f64 {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or_default()
}

pub(super) fn browse_url(p: &Value) -> Result<Url> {
    let search = p.get("search").unwrap_or(&Value::Null);
    let tag = p.get("tag").unwrap_or(&Value::Null);
    let search = if p.get("search").is_none() {
        ""
    } else {
        search.as_str().ok_or_else(browse_error)?
    };
    let tag = if p.get("tag").is_none() {
        ""
    } else {
        tag.as_str().ok_or_else(browse_error)?
    };
    let sort = p
        .get("sort")
        .map_or(Some("trend"), Value::as_str)
        .ok_or_else(browse_error)?;
    let page = p
        .get("page")
        .map_or(Some(1), Value::as_u64)
        .ok_or_else(browse_error)?;
    let kind = p
        .get("kind")
        .map_or(Some("item"), Value::as_str)
        .ok_or_else(browse_error)?;
    if search.encode_utf16().count() > 200
        || tag.encode_utf16().count() > 80
        || !(1..=1000).contains(&page)
        || ![
            "trend",
            "mostrecent",
            "lastupdated",
            "totaluniquesubscribers",
            "textsearch",
        ]
        .contains(&sort)
        || !["item", "collection"].contains(&kind)
    {
        return Err(browse_error());
    }
    let keyword = search.trim();
    let mut url =
        Url::parse("https://steamcommunity.com/workshop/browse/").expect("Steam browse URL");
    url.query_pairs_mut().extend_pairs([
        ("appid", "550"),
        (
            "browsesort",
            if sort == "textsearch" && keyword.is_empty() {
                "trend"
            } else {
                sort
            },
        ),
        (
            "section",
            if kind == "collection" {
                "collections"
            } else {
                "readytouseitems"
            },
        ),
        ("days", "7"),
        ("p", &page.to_string()),
        ("numperpage", "30"),
        ("searchtext", keyword),
        ("l", "schinese"),
    ]);
    if !tag.is_empty() {
        url.query_pairs_mut().append_pair("requiredtags[]", tag);
    }
    Ok(url)
}
fn browse_error() -> Error {
    Error::new(
        "invalid_argument",
        "请检查工坊搜索条件（关键词最多 200 字，第 1–1000 页）。",
    )
}
fn page_error() -> Error {
    Error::new(
        "workshop_page_changed",
        "Steam 列表暂时读取失败，请重试，或在 Steam 查看。",
    )
}

#[derive(Clone)]
struct Page {
    raws: Vec<Value>,
    authors: HashMap<String, String>,
    page: Value,
    total_pages: Value,
    total: Value,
}
fn accelerated_query(params: &Value) -> Vec<(&'static str, String)> {
    let sort = match params["sort"].as_str().unwrap_or("trend") {
        "mostrecent" => "recent",
        "totaluniquesubscribers" => "subs",
        "textsearch" => "relevance",
        _ => "trend",
    };
    vec![
        ("page", params["page"].as_u64().unwrap_or(1).to_string()),
        ("q", string(&params["search"]).trim().into()),
        ("sort", sort.into()),
        ("tags", string(&params["tag"])),
        (
            "filetype",
            if params["kind"] == "collection" {
                "1"
            } else {
                "0"
            }
            .into(),
        ),
    ]
}
fn accelerated_page(data: &Value, params: &Value) -> Result<Page> {
    let response = &data["response"];
    let total = response["total"].as_u64().ok_or_else(page_error)?;
    let mut raws = match response.get("publishedfiledetails") {
        None => Vec::new(),
        Some(rows) => rows
            .as_array()
            .filter(|rows| rows.len() <= 50)
            .cloned()
            .ok_or_else(page_error)?,
    };
    for raw in &mut raws {
        if !id(&string(&raw["publishedfileid"])) {
            return Err(page_error());
        }
        if raw.get("consumer_appid").is_none() {
            raw["consumer_appid"] = raw["consumer_app_id"].clone();
        }
        raw["short_description"] = raw["file_description"].clone();
    }
    Ok(Page {
        raws,
        authors: HashMap::new(),
        page: json!(params["page"].as_u64().unwrap_or(1)),
        total_pages: json!(total.div_ceil(50).clamp(1, 1000)),
        total: json!(total),
    })
}
fn parse_browse(html: &str) -> Result<Page> {
    static SCRIPT: OnceLock<Regex> = OnceLock::new();
    let script = SCRIPT.get_or_init(|| {
        Regex::new(r#"(?is)<script\b[^>]*\bid="valve-ssr-data"[^>]*>(.*?)</script>"#)
            .expect("SSR expression")
    });
    let data = script
        .captures(html)
        .and_then(|c| c.get(1))
        .ok_or_else(page_error)?;
    let ssr: Value = serde_json::from_str(data.as_str()).map_err(|_| page_error())?;
    let queries: Value = serde_json::from_str(
        ssr["renderContext"]["queryData"]
            .as_str()
            .ok_or_else(page_error)?,
    )
    .map_err(|_| page_error())?;
    let queries = queries["queries"].as_array().ok_or_else(page_error)?;
    let data = queries
        .iter()
        .find(|q| q["queryKey"][0] == "workshop_browse" && q["queryKey"][1]["appid"] == 550)
        .map(|q| &q["state"]["data"])
        .ok_or_else(page_error)?;
    let raws = data["results"]
        .as_array()
        .filter(|r| r.len() <= 100)
        .ok_or_else(page_error)?;
    if data["eresult"] != 1
        || ["current_page", "total_pages", "total_count"]
            .iter()
            .any(|key| data[key].as_i64().is_none())
        || raws
            .iter()
            .any(|r| !r["publishedfileid"].as_str().is_some_and(id) || r["consumer_appid"] != 550)
    {
        return Err(page_error());
    }
    let authors = queries
        .iter()
        .filter(|q| q["queryKey"][0] == "PlayerLinkDetails")
        .filter_map(|q| {
            let p = &q["state"]["data"]["public_data"];
            Some((
                p["steamid"].as_str()?.into(),
                p["persona_name"].as_str()?.into(),
            ))
        })
        .collect();
    Ok(Page {
        raws: raws.clone(),
        authors,
        page: data["current_page"].clone(),
        total_pages: json!(data["total_pages"].as_i64().unwrap_or(1).clamp(1, 1000)),
        total: data["total_count"].clone(),
    })
}

pub(super) fn asset_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw)
        .map_err(|_| Error::new("download_unavailable", "该条目尚未提供可用的官方下载地址。"))?;
    let host = url.host_str().unwrap_or_default();
    let cloud = host
        .strip_prefix("cloud-")
        .and_then(|h| h.strip_suffix(".steamusercontent.com"))
        .is_some_and(|h| !h.is_empty() && h.bytes().all(|c| c.is_ascii_digit()));
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !cloud && !workshop_network::ASSET_HOSTS.contains(&host)
    {
        return Err(Error::new(
            "download_origin",
            "下载地址来源需要核实，请通过 Steam 打开该条目。",
        ));
    }
    Ok(url)
}
fn description(text: &Value) -> String {
    static URL: OnceLock<Regex> = OnceLock::new();
    static TAG: OnceLock<Regex> = OnceLock::new();
    static GAP: OnceLock<Regex> = OnceLock::new();
    // JavaScript's limit is measured in UTF-16 code units.
    let text =
        String::from_utf16_lossy(&string(text).encode_utf16().take(60000).collect::<Vec<_>>());
    let urls =
        URL.get_or_init(|| Regex::new(r"(?is)\[url=([^\]]+)\](.*?)\[/url\]").expect("URL markup"));
    let tags = TAG.get_or_init(|| Regex::new(r"(?i)\[(?:/?(?:h[1-6]|b|i|u|strike|spoiler|quote|code|list|olist|table|tr|td|th|previewyoutube|img)(?:=[^\]]*)?|\*)\]").expect("BBCode tags"));
    let gaps = GAP.get_or_init(|| Regex::new(r"\n{3,}").expect("line gap"));
    gaps.replace_all(
        &tags.replace_all(&urls.replace_all(&text, "$2 ($1)"), "\n"),
        "\n\n",
    )
    .trim()
    .into()
}
fn describe(raw: &Value, known: &HashSet<String>) -> Value {
    let item_id = string(&raw["publishedfileid"]);
    let size = number(&raw["file_size"]);
    let app = number(&raw["consumer_app_id"]);
    let kind = if number(&raw["file_type"]) == 2.0 {
        "collection"
    } else {
        "item"
    };
    let updated = number(&raw["time_updated"]);
    let timestamp = if updated != 0.0 {
        chrono::DateTime::from_timestamp_millis((updated * 1000.0) as i64)
            .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let mut item = json!({"id":item_id,"kind":kind,"appId":app,"title":raw.get("title").filter(|v| !v.is_null()).map(string).unwrap_or_else(|| item_id.clone()),
        "author":string(&raw["creator"]),"sizeBytes":if size.is_finite() && size.fract() == 0.0 && size.abs() <= 9007199254740991.0 {size} else {0.0},
        "preview":null,"updatedAt":timestamp,"inLibrary":known.contains(&item_id),"downloadable":false,"workshopUrl":format!("https://steamcommunity.com/sharedfiles/filedetails/?id={item_id}")});
    let reason = if raw["result"] != 1 {
        Some((
            "条目已移除、私密或当前访问受限，请在 Steam 查看。".into(),
            true,
        ))
    } else if app != 550.0 {
        Some(("请选择 Left 4 Dead 2（550）的工坊条目。".into(), true))
    } else if kind == "collection" {
        Some(("请选择合集里的具体条目。".into(), false))
    } else if known.contains(&item_id) {
        Some(("此条目已在库中。".into(), false))
    } else if size > MAX_DOWNLOAD {
        Some(("单项下载超过 8 GiB 限制。".into(), false))
    } else {
        match asset_url(raw["file_url"].as_str().unwrap_or_default()) {
            Ok(_) => {
                item["downloadable"] = json!(true);
                None
            }
            Err(e) => Some((e.message, false)),
        }
    };
    if let Some((reason, error)) = reason {
        item["reason"] = json!(reason);
        if error {
            item["error"] = item["reason"].clone();
        }
    }
    item
}
fn tags(raw: &Value) -> Value {
    json!(raw["tags"]
        .as_array()
        .map(|tags| tags
            .iter()
            .take(30)
            .map(|t| string(&t["tag"]))
            .collect::<Vec<_>>())
        .unwrap_or_default())
}

#[derive(Default)]
struct Cache {
    pages: VecDeque<(String, Instant, Page)>,
    metadata: VecDeque<(String, Instant, Value)>,
    previews: VecDeque<(String, Value)>,
}
#[derive(Default)]
pub struct Workshop {
    cache: Mutex<Cache>,
    network: Network,
}

impl Workshop {
    pub(super) fn download_asset(
        &self,
        url: &str,
        target: &Path,
        limit: u64,
        network: &Value,
        ctx: &Context,
    ) -> Result<u64> {
        let url = asset_url(url)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(cancellable(
            download_file(
                target,
                &Value::Null,
                None,
                limit,
                ctx,
                |offset, validator, retry, peer| {
                    let url = url.clone();
                    async move {
                        let config = Config::parse(network)?;
                        if retry {
                            self.network.reject(&config, peer.as_deref());
                        }
                        asset_response(
                            &self.network,
                            url,
                            network,
                            Duration::from_secs(15),
                            true,
                            offset,
                            validator.as_deref(),
                        )
                        .await
                    }
                },
            ),
            ctx,
        ))
    }
    fn remember(&self, raw: &Value) -> Result<()> {
        let id = string(&raw["publishedfileid"]);
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| Error::new("service_poisoned", "工坊服务需要重新启动。"))?;
        cache.metadata.retain(|(key, _, _)| *key != id);
        cache.metadata.push_back((id, Instant::now(), raw.clone()));
        while cache.metadata.len() > 300 {
            cache.metadata.pop_front();
        }
        Ok(())
    }
    fn cached_metadata(&self, item_id: &str) -> Option<Value> {
        self.cache
            .lock()
            .ok()?
            .metadata
            .iter()
            .find(|(id, at, _)| id == item_id && at.elapsed() < Duration::from_secs(120))
            .map(|(_, _, raw)| raw.clone())
    }
    fn browse_data(&self, page: &Page, known: &HashSet<String>, url: &str) -> Result<Value> {
        let mut items = Vec::new();
        for raw in &page.raws {
            let mut normalized = raw.clone();
            normalized["result"] = json!(1);
            normalized["consumer_app_id"] = raw["consumer_appid"].clone();
            self.remember(&normalized)?;
            let mut item = describe(&normalized, known);
            item["authorName"] = json!(page
                .authors
                .get(&string(&raw["creator"]))
                .cloned()
                .unwrap_or_default());
            item["description"] = json!(description(&raw["short_description"]));
            item["tags"] = tags(raw);
            item["subscriptions"] = json!(number(&raw["subscriptions"]));
            item["childCount"] = json!(number(&raw["num_children"]));
            item["hasPreview"] = json!(!string(&raw["preview_url"]).is_empty());
            items.push(item);
        }
        Ok(
            json!({"items":items,"page":page.page,"totalPages":page.total_pages,"total":page.total,"workshopUrl":url}),
        )
    }
    pub fn call(&self, command: &str, p: &Value, ctx: &Context) -> Result<Value> {
        ctx.check()?;
        let known: HashSet<_> = p["known"]
            .as_array()
            .map(|v| {
                v.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        match command {
            "workshop-network-status" => {
                return Ok(self.network.status(&Config::parse(&p["network"])?))
            }
            "workshop-browse-url" => return Ok(json!({"url":browse_url(&p["params"])?.as_str()})),
            "workshop-browse-data" => {
                return self.browse_data(
                    &parse_browse(p["html"].as_str().unwrap_or_default())?,
                    &known,
                    browse_url(&p["params"])?.as_str(),
                )
            }
            "workshop-describe" => return Ok(describe(&p["raw"], &known)),
            "workshop-description" => return Ok(json!({"text":description(&p["value"])})),
            "workshop-cache" => {
                let mut cache = self
                    .cache
                    .lock()
                    .map_err(|_| Error::new("service_poisoned", "工坊服务需要重新启动。"))?;
                let bytes = cache
                    .previews
                    .iter()
                    .map(|(key, v)| key.len() + v.to_string().len())
                    .sum::<usize>();
                if p["clear"] == true {
                    cache.previews.clear();
                }
                return Ok(json!({"bytes":bytes}));
            }
            "workshop-download-verify" => {
                let stage = Stage::open(
                    Path::new(p["stage"].as_str().unwrap_or_default()),
                    p["taskId"].as_str().unwrap_or_default(),
                )?;
                let file = stage.path.join("mod.vpk");
                verify_download(&file, ctx)?;
                return Ok(
                    json!({"stamp":mod_files::full_stamp(&file)?,"done":fs::metadata(&file)?.len()}),
                );
            }
            _ => {}
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| Error::new("workshop_network", e.to_string()))?;
        runtime.block_on(cancellable(self.run(command, p, &known, ctx), ctx))
    }
    async fn run(
        &self,
        command: &str,
        p: &Value,
        known: &HashSet<String>,
        ctx: &Context,
    ) -> Result<Value> {
        match command {
            "workshop-network-select" => {
                self.network
                    .select(&Config::parse(&p["network"])?, p["refresh"] == true)
                    .await
            }
            "workshop-network-candidates" => {
                let (items, warning) = self
                    .network
                    .candidates(&Config::parse(&p["network"])?)
                    .await;
                Ok(json!({"items":items,"warning":warning}))
            }
            "workshop-network-check" => {
                let config = Config::parse(&p["network"])?;
                let started = Instant::now();
                let raw = if config.enabled {
                    let data = workshop_network::metadata(
                        &config,
                        "list",
                        &[
                            ("page", "1".into()),
                            ("sort", "trend".into()),
                            ("filetype", "0".into()),
                        ],
                    )
                    .await?;
                    accelerated_page(&data, &json!({}))?;
                    true
                } else {
                    let bytes = http_body(
                        browse_url(&json!({}))?,
                        None,
                        4 * 1024 * 1024,
                        &p["network"],
                        Duration::from_secs(20),
                    )
                    .await?;
                    parse_browse(&String::from_utf8_lossy(&bytes)).is_ok()
                };
                if !raw {
                    return Err(Error::new("workshop_response", "工坊线路返回的数据无效。"));
                }
                Ok(
                    json!({"ok":true,"elapsedMs":started.elapsed().as_millis(),"route":if config.enabled {config.api_line.as_str()} else {"system"}}),
                )
            }
            "workshop-browse" => {
                let url = browse_url(&p["params"])?;
                let config = Config::parse(&p["network"])?;
                let key = format!("{}:{}", serde_json::to_string(&config)?, url);
                let cached = self
                    .cache
                    .lock()
                    .map_err(|_| Error::new("service_poisoned", "工坊服务需要重新启动。"))?
                    .pages
                    .iter()
                    .find(|(cached, at, _)| {
                        cached == &key && at.elapsed() < Duration::from_secs(120)
                    })
                    .map(|(_, _, page)| page.clone());
                let page = if let Some(page) = cached {
                    page
                } else {
                    let page = if config.enabled && p["params"]["sort"] != "lastupdated" {
                        let data = workshop_network::metadata(
                            &config,
                            "list",
                            &accelerated_query(&p["params"]),
                        )
                        .await?;
                        accelerated_page(&data, &p["params"])?
                    } else {
                        let html = http_body(
                            url.clone(),
                            None,
                            4 * 1024 * 1024,
                            &p["network"],
                            Duration::from_secs(20),
                        )
                        .await?;
                        parse_browse(&String::from_utf8_lossy(&html))?
                    };
                    let mut cache = self
                        .cache
                        .lock()
                        .map_err(|_| Error::new("service_poisoned", "工坊服务需要重新启动。"))?;
                    cache.pages.retain(|(cached, _, _)| cached != &key);
                    cache.pages.push_back((key, Instant::now(), page.clone()));
                    while cache.pages.len() > 10 {
                        cache.pages.pop_front();
                    }
                    page
                };
                self.browse_data(&page, known, url.as_str())
            }
            "workshop-api" => {
                let ids = ids(&p["ids"])?;
                self.api(
                    p["method"].as_str().unwrap_or_default(),
                    &ids,
                    &p["network"],
                )
                .await
            }
            "workshop-detail" => {
                let item_id = p["id"]
                    .as_str()
                    .filter(|s| id(s))
                    .ok_or_else(|| Error::new("invalid_argument", "工坊 ID 无效。"))?;
                let raws = self
                    .api("GetPublishedFileDetails", &[item_id.into()], &p["network"])
                    .await?;
                let raw = raws
                    .as_array()
                    .expect("API results")
                    .iter()
                    .find(|raw| string(&raw["publishedfileid"]) == item_id)
                    .cloned()
                    .unwrap_or_else(|| json!({"publishedfileid":item_id,"result":9}));
                let mut item = describe(&raw, known);
                self.remember(&raw)?;
                if item["kind"] == "collection" && item.get("error").is_none() {
                    let results = self
                        .api("GetCollectionDetails", &[item_id.into()], &p["network"])
                        .await?;
                    let collection = &results[0];
                    if collection["result"] != 1 {
                        return Err(Error::new(
                            "workshop_collection",
                            "合集内容读取失败，请重试。",
                        ));
                    }
                    item["children"] = json!(children(collection, false));
                }
                item["description"] = json!(description(&raw["description"]));
                item["tags"] = tags(&raw);
                item["hasPreview"] = json!(!string(&raw["preview_url"]).is_empty());
                Ok(item)
            }
            "workshop-preview" => {
                let item_id = p["id"]
                    .as_str()
                    .filter(|s| id(s))
                    .ok_or_else(|| Error::new("invalid_argument", "工坊 ID 无效。"))?;
                let size = p
                    .get("size")
                    .map_or(Some("detail"), Value::as_str)
                    .filter(|s| ["card", "detail"].contains(s))
                    .ok_or_else(|| Error::new("invalid_argument", "工坊预览尺寸无效。"))?;
                self.thumbnail(item_id, size, &p["network"]).await
            }
            "workshop-download-stage" => self.download(p, known, ctx).await,
            "workshop-resolve" => tokio::time::timeout(
                Duration::from_secs(150),
                self.resolve(&ids(&p["ids"])?, known, &p["network"], ctx),
            )
            .await
            .map_err(|_| Error::new("workshop_network", "合集读取超时，请重试。"))?,
            _ => Err(Error::new(
                "unknown_command",
                format!("未知工坊命令：{command}"),
            )),
        }
    }
    async fn api(&self, method: &str, ids: &[String], network: &Value) -> Result<Value> {
        let collection = match method {
            "GetCollectionDetails" => true,
            "GetPublishedFileDetails" => false,
            _ => return Err(Error::new("invalid_argument", "未知工坊 API。")),
        };
        let config = Config::parse(network)?;
        if config.enabled {
            let rows = workshop_network::details(&config, ids, collection).await?;
            if !collection {
                for raw in rows.as_array().expect("API rows") {
                    self.remember(raw)?;
                }
            }
            return Ok(rows);
        }
        let mut pairs = vec![(
            if collection {
                "collectioncount"
            } else {
                "itemcount"
            }
            .to_owned(),
            ids.len().to_string(),
        )];
        pairs.extend(
            ids.iter()
                .enumerate()
                .map(|(i, id)| (format!("publishedfileids[{i}]"), id.clone())),
        );
        let url = Url::parse(&format!(
            "https://api.steampowered.com/ISteamRemoteStorage/{method}/v1/"
        ))
        .expect("Steam API");
        let bytes = http_body(
            url,
            Some(pairs),
            8 * 1024 * 1024,
            network,
            Duration::from_secs(15),
        )
        .await?;
        let data: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::new("workshop_response", "Steam 返回的条目数据需要检查。"))?;
        let results = data["response"][if collection {
            "collectiondetails"
        } else {
            "publishedfiledetails"
        }]
        .as_array()
        .ok_or_else(|| Error::new("workshop_response", "Steam 返回的条目数据需要检查。"))?;
        if !collection {
            for raw in results {
                self.remember(raw)?;
            }
        }
        Ok(json!(results))
    }
    async fn thumbnail(&self, item_id: &str, size: &str, network: &Value) -> Result<Value> {
        let raw = self.cached_metadata(item_id);
        let raw = match raw {
            Some(raw) => raw,
            None => self
                .api("GetPublishedFileDetails", &[item_id.into()], network)
                .await?[0]
                .clone(),
        };
        if raw["result"] != 1
            || number(&raw["consumer_app_id"]) != 550.0
            || string(&raw["preview_url"]).is_empty()
        {
            return Ok(json!({"dataUrl":null}));
        }
        self.remember(&raw)?;
        let mut url = asset_url(&string(&raw["preview_url"]))?;
        let (width, height) = if size == "card" {
            (320, 200)
        } else {
            (640, 480)
        };
        for (key, value) in [
            ("ima", "fit".into()),
            ("impolicy", "Letterbox".into()),
            ("imcolor", "#000000".into()),
            ("imw", width.to_string()),
            ("imh", height.to_string()),
            ("letterbox", "false".into()),
        ] {
            let pairs: Vec<_> = url
                .query_pairs()
                .filter(|(k, _)| k != key)
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            url.set_query(None);
            url.query_pairs_mut()
                .extend_pairs(pairs)
                .append_pair(key, &value);
        }
        let key = url.to_string();
        if let Some(cached) = self
            .cache
            .lock()
            .map_err(|_| Error::new("service_poisoned", "工坊服务需要重新启动。"))?
            .previews
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
        {
            return Ok(cached);
        }
        let bytes = asset_body(
            &self.network,
            url,
            if size == "card" {
                1024 * 1024
            } else {
                12 * 1024 * 1024
            },
            network,
            Duration::from_secs(15),
        )
        .await;
        let value = match bytes {
            Err(e) if size == "card" && e.code == "response_too_large" => {
                json!({"dataUrl":null,"detailOnly":true})
            }
            Err(e) => return Err(e),
            Ok(bytes) => json!({"dataUrl":jpeg_thumbnail(&bytes,width,height)}),
        };
        if !value["dataUrl"].is_null() || value["detailOnly"] == true {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| Error::new("service_poisoned", "工坊服务需要重新启动。"))?;
            cache.previews.retain(|(k, _)| *k != key);
            cache.previews.push_back((key, value.clone()));
            while cache.previews.len() > 32
                || cache
                    .previews
                    .iter()
                    .map(|(_, v)| v["dataUrl"].as_str().map_or(0, str::len))
                    .sum::<usize>()
                    > 24 * 1024 * 1024
            {
                cache.previews.pop_front();
            }
        }
        Ok(value)
    }
    async fn download(&self, p: &Value, known: &HashSet<String>, ctx: &Context) -> Result<Value> {
        let item_id = p["id"]
            .as_str()
            .filter(|s| id(s))
            .ok_or_else(|| Error::new("invalid_argument", "工坊 ID 无效。"))?;
        let raw = match self
            .cached_metadata(item_id)
            .filter(|raw| !string(&raw["file_url"]).is_empty())
        {
            Some(raw) => raw,
            None => self
                .api("GetPublishedFileDetails", &[item_id.into()], &p["network"])
                .await?
                .as_array()
                .expect("API results")
                .iter()
                .find(|raw| string(&raw["publishedfileid"]) == item_id)
                .cloned()
                .ok_or_else(|| Error::new("workshop_missing", "工坊条目已不存在。"))?,
        };
        let item = describe(&raw, known);
        ctx.report(
            json!({"title":item["title"],"done":0,"total":item["sizeBytes"],"unit":"bytes"}),
        );
        if item["downloadable"] != true {
            return Err(Error::new(
                if item["inLibrary"] == true {
                    "already_in_library"
                } else {
                    "download_unavailable"
                },
                string(&item["reason"]),
            ));
        }
        let root = Path::new(
            p["gameRoot"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::new("game_root_required", "请先选择游戏目录。"))?,
        );
        let root = dunce::canonicalize(mod_files::directory(root, false, false)?)?;
        let content = mod_files::directory(&root.join("left4dead2"), false, false)?;
        let base = mod_files::directory(&mod_files::game_folder(&content, "library"), true, false)?;
        let task_id = p["taskId"].as_str().unwrap_or_default();
        let mut stage = DownloadStage {
            stage: Stage::create(&base, task_id, "download")?,
            keep: false,
        };
        let recorded = number(&item["sizeBytes"]) as u64;
        let file = stage.stage.path.join("mod.vpk");
        let url = asset_url(&string(&raw["file_url"]))?;
        let config = Config::parse(&p["network"])?;
        let done = download_file(
            &file,
            &item["title"],
            (recorded > 0).then_some(recorded),
            MAX_DOWNLOAD as u64,
            ctx,
            |offset, validator, retry, peer| {
                let url = url.clone();
                let config = &config;
                async move {
                    if retry {
                        self.network.reject(config, peer.as_deref());
                    }
                    asset_response(
                        &self.network,
                        url,
                        &p["network"],
                        Duration::from_secs(15),
                        true,
                        offset,
                        validator.as_deref(),
                    )
                    .await
                }
            },
        )
        .await?;
        ctx.report(json!({"state":"verifying","done":0}));
        verify_download(&file, ctx)?;
        if !string(&raw["preview_url"]).is_empty() {
            if let Ok(Ok(preview)) = tokio::time::timeout(
                Duration::from_secs(2),
                self.thumbnail(item_id, "detail", &p["network"]),
            )
            .await
            {
                if let Some(value) = preview["dataUrl"]
                    .as_str()
                    .and_then(|s| s.split_once(',').map(|(_, b)| b))
                {
                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(value) {
                        mod_files::create_bytes(&stage.stage.path.join("mod.jpg"), &bytes)?;
                    }
                }
            }
            ctx.check()?;
        }
        let stamp = mod_files::full_stamp(&file)?;
        ctx.check()?;
        stage.keep = true;
        Ok(
            json!({"stage":stage.stage.path,"item":item,"done":done,"total":done,"unit":"bytes","stamp":stamp}),
        )
    }
    async fn resolve(
        &self,
        requested: &[String],
        known: &HashSet<String>,
        network: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut pending: VecDeque<_> = requested.iter().cloned().collect();
        let mut visited = HashSet::new();
        let mut items = Vec::new();
        let config = Config::parse(network)?;
        while !pending.is_empty() {
            ctx.check()?;
            if Instant::now() >= deadline {
                break;
            }
            let mut batch = Vec::new();
            for _ in 0..6 {
                if let Some(id) = pending.pop_front() {
                    if visited.insert(id.clone()) {
                        batch.push(id);
                    }
                } else {
                    break;
                }
            }
            if batch.is_empty() {
                continue;
            }
            let raws = match self.api("GetPublishedFileDetails", &batch, network).await {
                Ok(raws) => raws,
                Err(e) => {
                    ctx.check()?;
                    for item_id in batch {
                        items.push(json!({"id":item_id,"kind":"item","title":item_id,"appId":550,"author":"","sizeBytes":0,"downloadable":false,"inLibrary":false,"preview":null,"updatedAt":"","error":e.message,"relationStatus":"unverified","workshopUrl":format!("https://steamcommunity.com/sharedfiles/filedetails/?id={item_id}")}));
                    }
                    continue;
                }
            };
            // The basic official endpoint lacks dependencies. Only supplemental metadata
            // uses the selected community detail route; transfer settings remain unchanged.
            let supplement = workshop_network::relation_metadata(&config, &batch)
                .await
                .ok();
            for item_id in batch {
                ctx.check()?;
                let mut raw = raws
                    .as_array()
                    .expect("API results")
                    .iter()
                    .find(|raw| string(&raw["publishedfileid"]) == item_id)
                    .cloned()
                    .unwrap_or_else(|| json!({"publishedfileid":item_id,"result":9}));
                let supplemental = supplement
                    .as_ref()
                    .and_then(Value::as_array)
                    .and_then(|rows| {
                        rows.iter()
                            .find(|r| string(&r["publishedfileid"]) == item_id)
                    });
                if supplemental.is_some_and(|r| r["file_type"] == 2) {
                    raw["file_type"] = json!(2);
                }
                let mut item = describe(&raw, known);
                item["relationStatus"] = json!("complete");
                let verified = supplemental
                    .is_some_and(|r| r["relationError"].is_null() && relations(r).is_some());
                let mut related = supplemental.and_then(relations).or_else(|| relations(&raw));
                if !verified {
                    item["relationStatus"] = json!("unverified");
                }
                if related.is_none() && item["kind"] == "collection" && item.get("error").is_none()
                {
                    let results = self
                        .api(
                            "GetCollectionDetails",
                            std::slice::from_ref(&item_id),
                            network,
                        )
                        .await;
                    related = match results {
                        Ok(results) if results[0]["result"] == 1 => {
                            Some(children(&results[0], true))
                        }
                        _ => None,
                    };
                }
                if item.get("error").is_some() {
                    item["relationStatus"] = json!("unverified");
                }
                if let Some(children) = related.filter(|_| item.get("error").is_none()) {
                    let unseen: Vec<_> = children
                        .iter()
                        .filter(|id| !visited.contains(*id) && !pending.contains(*id))
                        .cloned()
                        .collect();
                    if visited.len() + pending.len() + unseen.len() > 1000 {
                        item["relationStatus"] = json!("unverified");
                        item["relationWarning"] =
                            json!("关联条目超过 1000 个，请拆分链接后补充解析。");
                    } else {
                        pending.extend(unseen);
                    }
                    item["children"] = json!(children);
                }
                if item["relationStatus"] == "unverified"
                    && item.get("error").is_none()
                    && item.get("relationWarning").is_none()
                {
                    item["relationWarning"]=json!("关联详情未能读取，请重试或切换社区 API 线路；当前结果可能缺少 Part 或音频。");
                }
                item["candidates"] = json!(candidate_links(text_description(&raw), &item_id));
                item["hasPreview"] = json!(!string(&raw["preview_url"]).is_empty());
                items.push(item);
            }
        }
        Ok(json!({"groups":resolved_groups(requested,&items),"items":items}))
    }
}

fn text_description(raw: &Value) -> &str {
    raw["description"].as_str().unwrap_or_default()
}

fn relations(raw: &Value) -> Option<Vec<String>> {
    let mut found = false;
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for key in ["children", "child_items", "required_items"] {
        if let Some(rows) = raw[key].as_array() {
            found = true;
            for row in rows {
                let value = if row.is_string() {
                    string(row)
                } else {
                    string(
                        row.get("publishedfileid")
                            .or_else(|| row.get("id"))
                            .unwrap_or(&Value::Null),
                    )
                };
                if id(&value) && seen.insert(value.clone()) {
                    result.push(value);
                }
            }
        }
    }
    found.then_some(result)
}

fn candidate_links(description: &str, own: &str) -> Vec<String> {
    static LINKS: OnceLock<Regex> = OnceLock::new();
    let re = LINKS.get_or_init(||Regex::new(r#"(?i)steamcommunity\.com/(?:sharedfiles|workshop)/filedetails/?[^\s\]\)\"<>]*?[?&]id=(\d+)"#).expect("Workshop links"));
    let mut seen = HashSet::new();
    re.captures_iter(description)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_owned()))
        .filter(|s| id(s) && s != own && seen.insert(s.clone()))
        .take(100)
        .collect()
}

fn resolved_groups(requested: &[String], items: &[Value]) -> Vec<Value> {
    let by_id: HashMap<_, _> = items
        .iter()
        .map(|item| (string(&item["id"]), item))
        .collect();
    requested.iter().map(|root| {
        let mut pending=VecDeque::from([root.clone()]); let mut seen=HashSet::new(); let mut members=Vec::new(); let mut warnings=Vec::new();
        while let Some(id)=pending.pop_front() {
            if !seen.insert(id.clone()) { continue; }
            if let Some(item)=by_id.get(&id) {
                if item["relationStatus"]!="complete" { warnings.push(item["relationWarning"].as_str().or_else(||item["error"].as_str()).unwrap_or("关联信息未核实").to_owned()); }
                if item["kind"]!="collection" { members.push(id.clone()); }
                if let Some(children)=item["children"].as_array() { pending.extend(children.iter().filter_map(Value::as_str).map(str::to_owned)); }
            } else {
                members.push(id.clone()); warnings.push(format!("条目 {id} 未完成读取，请补充解析。"));
            }
        }
        warnings.extend(part_gaps(&json!({"members":members.iter().filter_map(|id|by_id.get(id)).map(|item|json!({"title":item["title"],"selected":true})).collect::<Vec<_>>()})));
        warnings.sort(); warnings.dedup();
        let main=by_id.get(root);
        json!({"rootId":root,"title":main.map(|m|string(&m["title"])).unwrap_or(root.clone()),"kind":main.map(|m|string(&m["kind"])).unwrap_or("item".into()),"memberIds":members,"relationStatus":if warnings.is_empty(){"complete"}else{"unverified"},"warnings":warnings})
    }).collect()
}

fn children(raw: &Value, unique: bool) -> Vec<String> {
    let mut seen = HashSet::new();
    raw["children"]
        .as_array()
        .map(|children| {
            children
                .iter()
                .map(|c| string(&c["publishedfileid"]))
                .filter(|s| id(s) && (!unique || seen.insert(s.clone())))
                .collect()
        })
        .unwrap_or_default()
}
struct DownloadProgress {
    done: u64,
    created: bool,
    started: Instant,
    reported: Option<Instant>,
}
impl Default for DownloadProgress {
    fn default() -> Self {
        Self {
            done: 0,
            created: false,
            started: Instant::now(),
            reported: None,
        }
    }
}
impl DownloadProgress {
    fn report(&mut self, title: &Value, total: Option<u64>, ctx: &Context) {
        let mut event = json!({"phase":"downloading","done":self.done,"total":total,"unit":"bytes",
            "bytesPerSecond":(self.done as f64/self.started.elapsed().as_secs_f64().max(0.001)).round() as u64});
        if title.is_string() {
            event["title"] = title.clone();
        }
        ctx.report(event);
        self.reported = Some(Instant::now());
    }
}
fn response_validator(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.starts_with("W/"))
        .or_else(|| {
            response
                .headers()
                .get("last-modified")
                .and_then(|v| v.to_str().ok())
        })
        .map(str::to_owned)
}
fn range_total(
    response: &reqwest::Response,
    offset: u64,
    validator: Option<&str>,
) -> Result<Option<u64>> {
    if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return Ok(response.content_length());
    }
    let invalid = || Error::new("download_range", "下载续传响应不一致，请重新下载。");
    let header = response
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(invalid)?;
    let (range, total) = header
        .strip_prefix("bytes ")
        .and_then(|s| s.split_once('/'))
        .ok_or_else(invalid)?;
    let (start, end) = range.split_once('-').ok_or_else(invalid)?;
    let start = start.parse::<u64>().map_err(|_| invalid())?;
    let end = end.parse::<u64>().map_err(|_| invalid())?;
    let total = total.parse::<u64>().map_err(|_| invalid())?;
    if start != offset
        || end < start
        || end >= total
        || response
            .content_length()
            .is_some_and(|n| n != end - start + 1)
        || validator.is_some_and(|v| response_validator(response).as_deref() != Some(v))
    {
        return Err(invalid());
    }
    Ok(Some(total))
}
async fn download_file<F, Fut>(
    file: &Path,
    title: &Value,
    mut total: Option<u64>,
    limit: u64,
    ctx: &Context,
    mut connect: F,
) -> Result<u64>
where
    F: FnMut(u64, Option<String>, bool, Option<String>) -> Fut,
    Fut: std::future::Future<Output = Result<reqwest::Response>>,
{
    let mut progress = DownloadProgress::default();
    let mut validator = None;
    let mut peer = None;
    for attempt in 0..3 {
        ctx.check()?;
        let result = async {
            let response =
                connect(progress.done, validator.clone(), attempt > 0, peer.take()).await?;
            peer = response.remote_addr().map(|a| a.ip().to_string());
            if ![200, 206].contains(&response.status().as_u16()) {
                let code = if [408, 500, 502, 503, 504].contains(&response.status().as_u16()) {
                    "workshop_network"
                } else {
                    "workshop_http"
                };
                return Err(Error::new(
                    code,
                    format!("下载失败（HTTP {}）。", response.status().as_u16()),
                ));
            }
            let offset = if response.status() == reqwest::StatusCode::OK {
                0
            } else {
                progress.done
            };
            let length = range_total(&response, offset, validator.as_deref())?;
            if total.zip(length).is_some_and(|(a, b)| a != b) {
                return Err(Error::new(
                    "download_size",
                    "下载大小与工坊记录不符，请刷新后重试。",
                ));
            }
            total = total.or(length);
            if total.is_some_and(|n| n > limit) {
                return Err(Error::new("resource_too_large", "下载文件超过大小限制。"));
            }
            if progress.created && offset == 0 {
                fs::remove_file(file)?;
                progress.done = 0;
                progress.reported = None;
            }
            validator = response_validator(&response);
            transfer(response, file, title, total, limit, ctx, &mut progress).await
        }
        .await;
        match result {
            Ok(done) => return Ok(done),
            Err(e)
                if attempt < 2
                    && ["workshop_network", "download_incomplete"].contains(&e.code.as_str()) =>
            {
                ctx.check()?;
                ctx.report(json!({"phase":"reconnecting","done":progress.done,"total":total}));
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}
async fn transfer(
    mut response: reqwest::Response,
    file: &Path,
    title: &Value,
    total: Option<u64>,
    limit: u64,
    ctx: &Context,
    progress: &mut DownloadProgress,
) -> Result<u64> {
    let mut output = fs::OpenOptions::new()
        .write(true)
        .append(progress.done > 0)
        .create_new(progress.done == 0)
        .open(file)?;
    progress.created = true;
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if progress.done + chunk.len() as u64 > limit
            || total.is_some_and(|total| progress.done + chunk.len() as u64 > total)
        {
            return Err(Error::new(
                "download_size",
                "下载大小与工坊记录不符，请刷新后重试。",
            ));
        }
        let mut offset = 0;
        while offset < chunk.len() {
            let n = ctx
                .take_bytes((chunk.len() - offset).min(256 * 1024))
                .await?;
            output.write_all(&chunk[offset..offset + n])?;
            offset += n;
            progress.done += n as u64;
            if progress
                .reported
                .is_none_or(|at| at.elapsed() >= Duration::from_millis(100))
            {
                progress.report(title, total, ctx);
            }
        }
    }
    output.sync_all()?;
    if progress.done == 0 || total.is_some_and(|total| progress.done != total) {
        return Err(Error::new(
            "download_incomplete",
            "下载文件长度不完整，请重试。",
        ));
    }
    progress.report(title, total, ctx);
    Ok(progress.done)
}
struct DownloadStage {
    stage: Stage,
    keep: bool,
}
impl Drop for DownloadStage {
    fn drop(&mut self) {
        if !self.keep {
            let _ = self.stage.clean();
        }
    }
}
fn verify_download(file: &Path, ctx: &Context) -> Result<()> {
    let vpk = Vpk::open(file)?;
    let total = vpk.entries().map(|(_, entry)| entry.size).sum::<u64>();
    let mut done = 0;
    for (_, entry) in vpk.entries() {
        let base = done;
        done += entry.copy_to(&mut std::io::sink(), ctx, true, |n| {
            ctx.report(json!({"done":base+n,"total":total,"unit":"bytes"}))
        })?;
    }
    vpk.validate_unchanged()
}
fn client_builder(network: &Value) -> Result<reqwest::ClientBuilder> {
    Ok(workshop_network::client_builder(&Config::parse(network)?))
}
fn client(network: &Value, timeout: Duration) -> Result<Client> {
    client_builder(network)?
        .timeout(timeout)
        .build()
        .map_err(|e| Error::new("workshop_network", e.to_string()))
}
fn network_error(_: reqwest::Error) -> Error {
    Error::new(
        "workshop_network",
        "连接 Steam 创意工坊超时或中断，请检查网络和系统代理后重试。",
    )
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
async fn body(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    if !response.status().is_success() {
        return Err(Error::new(
            "workshop_http",
            format!(
                "Steam 请求失败（HTTP {}），请稍后重试。",
                response.status().as_u16()
            ),
        ));
    }
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(Error::new(
            "response_too_large",
            "Steam 返回的数据超过限制。",
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if bytes.len() + chunk.len() > limit {
            return Err(Error::new(
                "response_too_large",
                "Steam 返回的数据超过限制。",
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
async fn http_body(
    url: Url,
    form: Option<Vec<(String, String)>>,
    limit: usize,
    network: &Value,
    timeout: Duration,
) -> Result<Vec<u8>> {
    let client = client(network, timeout)?;
    let request = if let Some(form) = form {
        client.post(url).form(&form)
    } else {
        client.get(url)
    };
    body(request.send().await.map_err(network_error)?, limit).await
}
async fn asset_body(
    selector: &Network,
    url: Url,
    limit: usize,
    network: &Value,
    timeout: Duration,
) -> Result<Vec<u8>> {
    body(
        asset_response(selector, url, network, timeout, false, 0, None).await?,
        limit,
    )
    .await
}
async fn asset_response(
    selector: &Network,
    mut url: Url,
    network: &Value,
    timeout: Duration,
    download: bool,
    offset: u64,
    validator: Option<&str>,
) -> Result<reqwest::Response> {
    let builder = selector
        .asset_builder(&Config::parse(network)?, url.host_str().unwrap_or_default())
        .await?;
    let client = if download {
        builder
            .read_timeout(timeout)
            .build()
            .map_err(network_error)?
    } else {
        builder.timeout(timeout).build().map_err(network_error)?
    };
    for _ in 0..5 {
        let request = client.get(url.clone());
        let mut request = if download {
            request.header("accept-encoding", "identity")
        } else {
            request
        };
        if offset > 0 {
            request = request.header("range", format!("bytes={offset}-"));
            if let Some(validator) = validator {
                request = request.header("if-range", validator);
            }
        }
        let response = request.send().await.map_err(network_error)?;
        if [301, 302, 303, 307, 308].contains(&response.status().as_u16()) {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| Error::new("download_origin", "Steam 下载跳转缺少目标地址。"))?;
            url = asset_url(
                url.join(location)
                    .map_err(|_| Error::new("download_origin", "Steam 下载跳转地址无效。"))?
                    .as_str(),
            )?;
        } else {
            return Ok(response);
        }
    }
    Err(Error::new("download_origin", "Steam 下载跳转次数过多。"))
}
fn jpeg_thumbnail(bytes: &[u8], width: u32, height: u32) -> Option<String> {
    let format = image::guess_format(bytes).ok()?;
    if !matches!(
        format,
        image::ImageFormat::Jpeg
            | image::ImageFormat::Png
            | image::ImageFormat::Gif
            | image::ImageFormat::WebP
    ) {
        return None;
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    use image::ImageDecoder;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > 16777216 {
        return None;
    }
    let img = image::DynamicImage::from_decoder(decoder).ok()?;
    let img = if w > width || h > height {
        img.resize(width, height, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let mut output = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut output, 80)
        .encode_image(&img.to_rgb8())
        .ok()?;
    Some(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(output)
    ))
}

fn part_gaps(selection: &Value) -> Vec<String> {
    let re = regex::Regex::new(r"(?i)part\s*[-_:]?\s*(\d{1,3})\s*(?:of|/)\s*(\d{1,3})")
        .expect("Part count");
    let mut expected = 0;
    let mut parts = std::collections::HashSet::new();
    if let Some(members) = selection["members"].as_array() {
        for member in members {
            if let Some(c) = re.captures(member["title"].as_str().unwrap_or_default()) {
                let count = c[2].parse::<u64>().unwrap_or(0);
                if count <= 1000 {
                    expected = expected.max(count);
                }
                if member["selected"] != false {
                    parts.insert(c[1].parse::<u64>().unwrap_or(0));
                }
            } else if member["role"] == "part" && member["selected"] != false {
                if let Some(n) = member["part"].as_u64() {
                    parts.insert(n);
                }
            }
        }
    }
    let missing: Vec<_> = (1..=expected)
        .filter(|n| !parts.contains(n))
        .map(|n| n.to_string())
        .collect();
    if missing.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "标题标注共 {expected} 个 Part，目前缺少 Part {}；请补充链接或核对实际发行文件。",
            missing.join("、")
        )]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dependency_graph_preserves_shared_members_cycles_and_missing_items() {
        assert_eq!(relations(&json!({})), None);
        assert_eq!(relations(&json!({"children":[]})), Some(vec![]));
        assert_eq!(
            relations(
                &json!({"children":[{"publishedfileid":"123"}],"required_items":[{"id":"123"},{"publishedfileid":"18446744073709551615"}]})
            ),
            Some(vec!["123".into(), "18446744073709551615".into()])
        );
        let items = vec![
            json!({"id":"1","kind":"item","title":"Map Part 1","children":["2","3"],"relationStatus":"complete"}),
            json!({"id":"2","kind":"item","title":"Map Part 2","children":["1","3"],"relationStatus":"complete"}),
            json!({"id":"3","kind":"item","title":"Audio","children":[],"relationStatus":"complete"}),
        ];
        let groups = resolved_groups(&["1".into(), "2".into()], &items);
        assert_eq!(groups[0]["memberIds"], json!(["1", "2", "3"]));
        assert_eq!(groups[1]["memberIds"], json!(["2", "1", "3"]));
        assert_eq!(groups[0]["relationStatus"], "complete");
        let missing = resolved_groups(&["1".into()], &items[..1]);
        assert_eq!(missing[0]["relationStatus"], "unverified");
        assert_eq!(missing[0]["memberIds"], json!(["1", "2", "3"]));
        assert_eq!(candidate_links("[url=https://steamcommunity.com/sharedfiles/filedetails/?id=2]Part 2[/url] https://steamcommunity.com/sharedfiles/filedetails?id=3", "1"),vec!["2","3"]);
    }
    #[test]
    fn accelerated_pages_preserve_collections_and_fifty_item_pagination() {
        let params = json!({"page":2,"kind":"collection","sort":"mostrecent","tag":"Map"});
        let query = accelerated_query(&params);
        assert!(query.contains(&("filetype", "1".into())));
        assert!(query.contains(&("sort", "recent".into())));
        let raw = json!({"publishedfileid":"123","consumer_appid":550,"file_type":2,"result":1,"num_children":7,"file_description":"collection","title":"Maps"});
        let page = accelerated_page(
            &json!({"response":{"total":101,"publishedfiledetails":[raw]}}),
            &params,
        )
        .unwrap();
        let reply = Workshop::default()
            .browse_data(&page, &HashSet::new(), "https://steamcommunity.com/")
            .unwrap();
        assert_eq!(reply["totalPages"], 3);
        assert_eq!(reply["page"], 2);
        assert_eq!(reply["items"][0]["kind"], "collection");
        assert_eq!(reply["items"][0]["childCount"], 7.0);
        assert_eq!(reply["items"][0]["description"], "collection");
        assert_eq!(reply["items"][0]["downloadable"], false);
        assert!(accelerated_page(&json!({"error":"unavailable"}), &params).is_err());
    }
    #[test]
    fn streamed_download_obeys_shared_budget_and_cancellation_cleans_owned_stage() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            sync::{atomic::Ordering, Arc},
        };
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("keep.txt"), b"keep").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for cancel in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                assert!(socket.read(&mut request).unwrap() > 0);
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                    )
                    .unwrap();
            });
            let stage = DownloadStage {
                stage: Stage::create(root.path(), &uuid::Uuid::new_v4().to_string(), "download")
                    .unwrap(),
                keep: false,
            };
            let mut ctx = Context::default();
            let rate = Arc::new(crate::tasks::Bandwidth::default());
            rate.set(20).unwrap();
            ctx.rate = Some(rate);
            let grants = ctx.clone();
            ctx.progress = Some(Arc::new(move |event| {
                if cancel && event["done"].as_u64().unwrap_or_default() >= 2 {
                    grants.cancelled.store(true, Ordering::Release);
                }
            }));
            let result = runtime.block_on(async {
                let response = client(&Value::Null, Duration::from_secs(5))
                    .unwrap()
                    .get(url)
                    .send()
                    .await
                    .unwrap();
                transfer(
                    response,
                    &stage.stage.path.join("mod.vpk"),
                    &json!("test"),
                    Some(5),
                    MAX_DOWNLOAD as u64,
                    &ctx,
                    &mut DownloadProgress::default(),
                )
                .await
            });
            if cancel {
                assert_eq!(result.unwrap_err().code, "operation_canceled");
            } else {
                assert_eq!(result.unwrap(), 5);
                assert_eq!(
                    fs::read(stage.stage.path.join("mod.vpk")).unwrap(),
                    b"hello"
                );
            }
            drop(stage);
            server.join().unwrap();
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        }
        assert_eq!(fs::read(root.path().join("keep.txt")).unwrap(), b"keep");
    }
    #[test]
    fn interrupted_downloads_resume_safely_and_restart_when_ranges_are_not_supported() {
        use std::{
            io::Read,
            net::{TcpListener, TcpStream},
            sync::Arc,
        };
        fn request(socket: &mut TcpStream) -> String {
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut data = Vec::new();
            while !data.ends_with(b"\r\n\r\n") {
                let mut bytes = [0; 1024];
                let n = socket.read(&mut bytes).unwrap();
                assert!(n > 0 && data.len() + n < 8192);
                data.extend_from_slice(&bytes[..n]);
            }
            String::from_utf8(data).unwrap().to_lowercase()
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for mode in ["resume", "restart", "invalid", "empty", "stall", "changed"] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                assert!(!request(&mut socket).contains("range:"));
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nETag: \"fixture\"\r\n\r\n")
                    .unwrap();
                if mode != "empty" {
                    socket.write_all(b"abc").unwrap();
                }
                if mode == "stall" {
                    let mut bytes = [0; 1];
                    assert_eq!(socket.read(&mut bytes).unwrap(), 0);
                }
                drop(socket);
                let (mut socket, _) = listener.accept().unwrap();
                let headers = request(&mut socket);
                if mode == "empty" {
                    assert!(!headers.contains("range:"));
                } else {
                    assert!(headers.contains("range: bytes=3-"), "{headers}");
                    assert!(headers.contains("if-range: \"fixture\""));
                }
                let response: &[u8] = match mode {
                    "empty" | "restart" => b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nETag: \"fresh\"\r\n\r\nabcdefgh",
                    "invalid" => b"HTTP/1.1 206 Partial Content\r\nContent-Length: 6\r\nContent-Range: bytes 2-7/8\r\nETag: \"fixture\"\r\n\r\ncdefgh",
                    "changed" => b"HTTP/1.1 206 Partial Content\r\nContent-Length: 5\r\nContent-Range: bytes 3-7/8\r\nETag: \"changed\"\r\n\r\ndefgh",
                    _ => b"HTTP/1.1 206 Partial Content\r\nContent-Length: 5\r\nContent-Range: bytes 3-7/8\r\nETag: \"fixture\"\r\n\r\ndefgh",
                };
                socket.write_all(response).unwrap();
            });
            let directory = tempfile::tempdir().unwrap();
            let file = directory.path().join("mod.vpk");
            let events = Arc::new(Mutex::new(Vec::new()));
            let sink = events.clone();
            let ctx = Context {
                progress: Some(Arc::new(move |event| sink.lock().unwrap().push(event))),
                ..Default::default()
            };
            let client = Client::builder()
                .no_proxy()
                .read_timeout(Duration::from_millis(100))
                .build()
                .unwrap();
            let result = runtime.block_on(download_file(
                &file,
                &json!("test"),
                Some(8),
                8,
                &ctx,
                |offset, validator, _, _| {
                    let mut request = client.get(url.clone());
                    if offset > 0 {
                        request = request.header("range", format!("bytes={offset}-"));
                        if let Some(validator) = validator {
                            request = request.header("if-range", validator);
                        }
                    }
                    async move { request.send().await.map_err(network_error) }
                },
            ));
            if ["invalid", "changed"].contains(&mode) {
                assert_eq!(result.unwrap_err().code, "download_range");
                assert_eq!(fs::read(&file).unwrap(), b"abc");
            } else {
                assert_eq!(result.unwrap(), 8, "{mode}");
                assert_eq!(fs::read(&file).unwrap(), b"abcdefgh", "{mode}");
            }
            assert!(events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e["phase"] == "reconnecting"));
            server.join().unwrap();
        }
    }

    #[test]
    fn static_preview_has_bounded_dimensions_and_jpeg_output() {
        let rgb = image::RgbImage::from_pixel(800, 600, image::Rgb([170, 170, 170]));
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(rgb)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let detail = jpeg_thumbnail(png.get_ref(), 640, 480).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(detail.split_once(',').unwrap().1)
            .unwrap();
        let image = image::load_from_memory(&bytes).unwrap();
        assert_eq!((image.width(), image.height()), (640, 480));
        assert!(jpeg_thumbnail(b"<script>remote code</script>", 320, 200).is_none());
    }

    #[test]
    fn cancellation_drops_stalled_http_and_body_limits_prevent_overallocation() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            sync::atomic::Ordering,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            assert!(socket.read(&mut request).unwrap() > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 50000000\r\n\r\n")
                .unwrap();
        });
        let error = runtime
            .block_on(http_body(
                url,
                None,
                1024,
                &Value::Null,
                Duration::from_secs(5),
            ))
            .unwrap_err();
        assert_eq!(error.code, "response_too_large");
        server.join().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let ctx = Context::default();
        let cancelled = ctx.cancelled.clone();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            assert!(socket.read(&mut request).unwrap() > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n")
                .unwrap();
            cancelled.store(true, Ordering::Release);
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            assert_eq!(socket.read(&mut request).unwrap(), 0);
        });
        let started = Instant::now();
        let error = runtime
            .block_on(cancellable(
                http_body(url, None, 1024, &Value::Null, Duration::from_secs(10)),
                &ctx,
            ))
            .unwrap_err();
        assert_eq!(error.code, "operation_canceled");
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(runtime);
        server.join().unwrap();
    }

    #[test]
    fn rejects_untrusted_asset_hosts_and_keeps_remote_titles_as_data() {
        for url in [
            "http://cdn.steamusercontent.com/x",
            "https://127.0.0.1/x",
            "https://images.steamusercontent.com.evil.test/x",
            "https://user@images.steamusercontent.com/x",
            "https://images.steamusercontent.com:444/x",
        ] {
            assert!(asset_url(url).is_err());
        }
        let raw = json!({"publishedfileid":"123","result":1,"consumer_app_id":550,"title":"<script>title</script>","file_url":"https://cdn.steamusercontent.com/ugc/item","file_size":"100"});
        assert_eq!(
            describe(&raw, &HashSet::new())["title"],
            "<script>title</script>"
        );
        assert_eq!(
            describe(&raw, &HashSet::from(["123".into()]))["downloadable"],
            false
        );
        assert_eq!(
            description(&json!("[b]介绍[/b]\n[url=https://example.com]来源[/url]")),
            "介绍\n\n来源 (https://example.com)"
        );
    }
}
