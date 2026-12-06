use super::transactions as tx;
use super::*;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
const HOSTS: [&str; 7] = [
    "api.github.com",
    "github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "user-images.githubusercontent.com",
    "github-production-release-asset-2e65be.s3.amazonaws.com",
];
#[derive(Default)]
pub(super) struct Sources {
    plans: Mutex<HashMap<String, (Instant, Value)>>,
}
fn source_url(raw: &str) -> Result<reqwest::Url> {
    let u = reqwest::Url::parse(raw)
        .map_err(|_| Error::new("source_invalid", "需要公开 HTTPS 来源链接。"))?;
    if u.scheme() != "https"
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some()
    {
        return Err(Error::new("source_invalid", "需要公开 HTTPS 来源链接。"));
    }
    Ok(u)
}
impl Sources {
    pub(super) fn inspect(&self, s: &Service, p: &Value, ctx: &Context) -> Result<Value> {
        let u = source_url(text(p, "url"))?;
        let kind = p.get("type").and_then(Value::as_str).unwrap_or("github");
        let source_id = uuid::Uuid::new_v4().to_string();
        let mut assets = Vec::new();
        let source = if kind == "github" {
            let parts = u
                .path_segments()
                .ok_or_else(|| Error::new("source_invalid", "GitHub 来源无效。"))?
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            if u.host_str() != Some("github.com")
                || parts.len() < 2
                || parts.iter().take(2).any(|p| {
                    p.is_empty()
                        || p.len() > 100
                        || !p
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                })
                || parts.len() > 2 && parts[2] != "releases"
            {
                return Err(Error::new(
                    "source_invalid",
                    "需要 GitHub 仓库或 Release 链接。",
                ));
            }
            let owner = parts[0];
            let repo = parts[1].trim_end_matches(".git");
            let api = format!("https://api.github.com/repos/{owner}/{repo}");
            let repository: Value =
                serde_json::from_slice(&network::body(&api, &HOSTS, 4 * 1024 * 1024, ctx)?)?;
            let mut endpoint = reqwest::Url::parse(&format!("{api}/releases")).unwrap();
            if parts
                .get(3)
                .is_some_and(|p| ["tag", "download"].contains(p))
            {
                let tag = parts
                    .get(4)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::new("source_invalid", "Release 缺少版本标签。"))?;
                endpoint.path_segments_mut().unwrap().push("tags").push(tag);
            } else {
                endpoint.path_segments_mut().unwrap().push("latest");
            }
            let result: Value = serde_json::from_slice(&network::body(
                endpoint.as_str(),
                &HOSTS,
                4 * 1024 * 1024,
                ctx,
            )?)?;
            let release = result.as_array().and_then(|r| r.first()).unwrap_or(&result);
            let title = repository["full_name"].as_str().unwrap_or_default();
            for a in array(&release["assets"]) {
                let name = text(&a, "name");
                mod_files::safe_relative(name)?;
                if name.contains(['/', '\\']) {
                    continue;
                }
                let url = source_url(text(&a, "browser_download_url"))?;
                if !HOSTS.contains(&url.host_str().unwrap_or_default()) {
                    return Err(Error::new("download_origin", "附件下载域名未登记。"));
                }
                let lower = name.to_lowercase();
                let kind = if ["png", "jpg", "jpeg", "webp", "gif"]
                    .iter()
                    .any(|e| lower.ends_with(&format!(".{e}")))
                {
                    "image"
                } else {
                    "binary"
                };
                assets.push(json!({"id":a["id"].to_string(),"name":name,"size":a["size"],"url":url,"kind":kind,"digest":a["digest"],"label":a["label"]}));
            }
            json!({"type":"github","url":format!("https://github.com/{owner}/{repo}"),"label":title,"title":title,"description":repository["description"],"version":release["tag_name"],"checkedAt":now(),"publisher":{"repositoryId":repository["id"],"ownerId":repository["owner"]["id"],"login":repository["owner"]["login"]},"body":release["body"],"publishedAt":release["published_at"],"prerelease":release["prerelease"],"draft":release["draft"]})
        } else if kind == "workshop" {
            if u.host_str() != Some("steamcommunity.com")
                || !["/sharedfiles/filedetails", "/workshop/filedetails"]
                    .contains(&u.path().trim_end_matches('/'))
            {
                return Err(Error::new("source_invalid", "请选择工坊条目链接。"));
            }
            let id = u
                .query_pairs()
                .find(|(k, v)| k == "id" && !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                .map(|(_, v)| v.into_owned())
                .ok_or_else(|| Error::new("source_invalid", "工坊 ID 无效。"))?;
            let raw = s.core.call_native(
                "workshop-api",
                json!({"method":"GetPublishedFileDetails","ids":[id],"network":s.settings()?["workshopNetwork"]}),
                Value::Null,
                ctx,
            )?;
            let item = array(&raw)
                .into_iter()
                .next()
                .ok_or_else(|| Error::new("source_invalid", "工坊条目不存在。"))?;
            if item["consumer_app_id"] != 550 || item["result"] != 1 {
                return Err(Error::new(
                    "source_invalid",
                    "请选择可访问的 L4D2 工坊条目。",
                ));
            }
            let name = text(&item, "filename")
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("download.vpk");
            mod_files::safe_relative(name)?;
            assets.push(json!({"id":id,"name":name,"size":item["file_size"],"url":item["file_url"],"kind":"binary"}));
            json!({"type":"workshop","url":u,"title":item["title"],"label":item["title"],"description":item["description"],"checkedAt":now(),"publisher":{"steamId":item["creator"]},"version":item["time_updated"].as_i64().and_then(|n|chrono::DateTime::from_timestamp(n,0)).map(|d|d.to_rfc3339())})
        } else {
            return Err(Error::new("source_invalid", "请选择 GitHub 或工坊来源。"));
        };
        let value = json!({"owner":"matcha-dll-source","sourceId":source_id,"title":source["title"],"source":source,"assets":assets});
        let folder = s.cache("dll-sources")?.join(&source_id);
        tx::ensure_folder(&folder)?;
        storage::write_json(&folder.join("state.json"), &value)?;
        Ok(value)
    }
    pub(super) fn call(
        &self,
        s: &Service,
        command: &str,
        p: &Value,
        confirmation: &Value,
        settings: &Value,
        ctx: &Context,
    ) -> Option<Result<Value>> {
        if ![
            "dll-source-fetch",
            "dll-source-download-preview",
            "dll-source-download",
        ]
        .contains(&command)
        {
            return None;
        }
        Some((|| match command {
            "dll-source-fetch" => self.inspect(s, p, ctx),
            "dll-source-download-preview" => {
                let id = text(p, "sourceId");
                uuid::Uuid::parse_str(id)
                    .map_err(|_| Error::new("source_invalid", "来源记录标识无效。"))?;
                let folder = s.cache("dll-sources")?.join(id);
                let source = storage::read_json(&folder.join("state.json"), Value::Null)?;
                if source["owner"] != "matcha-dll-source" || source["sourceId"] != id {
                    return Err(Error::new("source_invalid", "来源记录需要检查。"));
                }
                let asset = array(&source["assets"])
                    .into_iter()
                    .find(|a| a["id"] == p["assetId"])
                    .ok_or_else(|| Error::new("asset_missing", "附件不存在。"))?;
                let plan_id = uuid::Uuid::new_v4().to_string();
                let value = json!({"planId":plan_id,"sourceId":id,"asset":asset,"target":folder,"source":source["source"]});
                let mut plans = self
                    .plans
                    .lock()
                    .map_err(|_| Error::new("service_poisoned", "下载计划需要重启。"))?;
                plans.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(900));
                if plans.len() >= 30 {
                    return Err(Error::new("plans_busy", "下载计划过多。"));
                }
                plans.insert(plan_id, (Instant::now(), value.clone()));
                Ok(value)
            }
            "dll-source-download" => {
                approved(confirmation)?;
                let (at, plan) = self
                    .plans
                    .lock()
                    .map_err(|_| Error::new("service_poisoned", "下载计划需要重启。"))?
                    .get(text(p, "planId"))
                    .cloned()
                    .ok_or_else(|| Error::new("source_plan_stale", "请重新预览附件。"))?;
                if at.elapsed() > Duration::from_secs(900) {
                    return Err(Error::new("source_plan_stale", "附件计划已过期。"));
                }
                let asset = &plan["asset"];
                let name = text(asset, "name");
                mod_files::safe_relative(name)?;
                if name.contains(['/', '\\']) {
                    return Err(Error::new("download_origin", "附件文件名无效。"));
                }
                let folder =
                    PathBuf::from(text(&plan, "target")).join(uuid::Uuid::new_v4().to_string());
                if !folder.starts_with(s.cache("dll-sources")?) {
                    return Err(Error::new("unsafe_path", "附件目标路径无效。"));
                }
                mod_files::directory(&folder, true, false)?;
                let file = folder.join(name);
                let size = asset["size"].as_u64().unwrap_or(512 * 1024 * 1024);
                let is_image = asset["kind"] == "image";
                let limit = if is_image {
                    4 * 1024 * 1024
                } else {
                    512 * 1024 * 1024
                };
                if size > limit {
                    return Err(Error::new("source_limit", "附件超过下载限制。"));
                }
                let done = if plan["source"]["type"] == "workshop" {
                    s.core.workshop.download_asset(
                        text(asset, "url"),
                        &file,
                        limit,
                        &s.settings()?["workshopNetwork"],
                        ctx,
                    )?
                } else {
                    network::download(text(asset, "url"), &HOSTS, &file, limit, ctx)?
                };
                if asset["size"].is_number() && done != size {
                    return Err(Error::new("source_digest", "附件大小与预览不符。"));
                }
                if let Some(expected) = asset["digest"]
                    .as_str()
                    .and_then(|d| d.strip_prefix("sha256:"))
                {
                    if tx::digest(&crate::game_config::read_bounded(&file, 512 * 1024 * 1024)?)
                        != expected
                    {
                        return Err(Error::new("source_digest", "附件 SHA-256 与来源记录不符。"));
                    }
                }
                self.plans.lock().unwrap().remove(text(p, "planId"));
                if is_image {
                    return Ok(json!({"file":file,"image":true,"source":plan["source"]}));
                }
                let intake = s.plugins.inspect(s, &file, settings, ctx)?;
                s.plugins
                    .origin(s, text(&intake, "intakeId"), plan["source"].clone(), &file)?;
                Ok(json!({"file":file,"intake":intake}))
            }
            _ => unreachable!(),
        })())
    }
    pub fn begin(
        &self,
        s: &Arc<Service>,
        p: &Value,
        confirmation: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        approved(confirmation)?;
        let (at, plan) = self
            .plans
            .lock()
            .map_err(|_| Error::new("service_poisoned", "来源计划需要重启。"))?
            .get(text(p, "planId"))
            .cloned()
            .ok_or_else(|| Error::new("source_plan_stale", "请重新预览附件。"))?;
        if at.elapsed() > Duration::from_secs(900) {
            return Err(Error::new("source_plan_stale", "附件计划已过期。"));
        }
        let task=s.tasks.create("dll-source-download",json!({"downloadSourceId":plan["sourceId"],"asset":plan["asset"],"sourceId":format!("dll:{}",text(&plan,"sourceId")),"gameRoot":s.root(&s.settings()?)?}),text(&plan["asset"],"name"))?;
        s.tasks.completed(text(&task, "taskId"), ctx)
    }
    pub fn task(&self, s: &Service, p: &Value, ctx: &Context) -> Result<Value> {
        let settings = s.settings()?;
        let preview = self
            .call(
                s,
                "dll-source-download-preview",
                &json!({"sourceId":p["downloadSourceId"],"assetId":p["asset"]["id"]}),
                &Value::Null,
                &settings,
                ctx,
            )
            .unwrap()?;
        if preview["asset"] != p["asset"] {
            return Err(Error::new("source_plan_stale", "缓存附件记录已变化。"));
        }
        self.call(
            s,
            "dll-source-download",
            &json!({"planId":preview["planId"]}),
            &json!({"approved":true,"source":"user"}),
            &settings,
            ctx,
        )
        .unwrap()
    }
}
