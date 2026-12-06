use super::*;
pub(super) struct Updates {
    file: PathBuf,
    rows: Mutex<Value>,
    gate: Mutex<()>,
    cancel: Context,
}
fn semver(v: &str) -> Option<[u64; 3]> {
    let values = v
        .trim_start_matches('v')
        .split('.')
        .map(str::parse::<u64>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .ok()?;
    values.try_into().ok()
}
fn target(root: &str, p: &Value, overlay: &Value) -> Option<Value> {
    let m = &p["manifest"];
    if m["loadKind"] == "library" {
        return None;
    }
    let declaration = &m["developer"]["updates"];
    let mut source = if matches!(text(&overlay["source"], "type"), "github" | "workshop") {
        overlay["source"].clone()
    } else if declaration["type"] == "github-release" {
        json!({"type":"github","url":format!("https://github.com/{}", text(declaration, "repo"))})
    } else if m["developer"]["source"]["visibility"] == "public" {
        json!({"type":"github","url":m["developer"]["source"]["url"]})
    } else {
        return None;
    };
    let url = reqwest::Url::parse(text(&source, "url")).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    if source["type"] == "github" {
        if url.host_str() != Some("github.com") {
            return None;
        }
        let parts = url
            .path_segments()?
            .filter(|s| !s.is_empty())
            .take(2)
            .collect::<Vec<_>>();
        if parts.len() != 2
            || parts.iter().any(|p| {
                *p == "."
                    || *p == ".."
                    || !p
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
        {
            return None;
        }
        source["url"] = json!(format!("https://github.com/{}/{}", parts[0], parts[1]));
    }
    let mask = declaration["asset"].as_str().unwrap_or("*.zip");
    if mask.len() > 120
        || !mask.to_ascii_lowercase().ends_with(".zip")
        || mask
            .bytes()
            .any(|b| !b.is_ascii_alphanumeric() && !b"._-*+ ".contains(&b))
    {
        return None;
    }
    let key = transactions::digest(
        &serde_json::to_vec(&json!([
            root.to_lowercase(),
            m["id"],
            m["version"],
            p["verification"]["certificateSha256"],
            source,
            mask,
            overlay["publisher"]
        ]))
        .ok()?,
    );
    Some(
        json!({"key":key,"id":m["id"],"version":m["version"],"source":source,"mask":mask,"verification":p["verification"],"publisher":overlay["publisher"]}),
    )
}
fn matching(name: &str, mask: &str) -> bool {
    let pattern = mask
        .split('*')
        .map(regex::escape)
        .collect::<Vec<_>>()
        .join(".*");
    regex::Regex::new(&format!("(?i)^{pattern}$")).is_ok_and(|r| r.is_match(name))
}
impl Updates {
    pub fn new(data: &Path) -> Result<Self> {
        let file = data.join("sdk-updates.json");
        let rows = storage::read_json(&file, json!({"schema":1,"rows":{}}))?;
        if rows["schema"] != 1 || !rows["rows"].is_object() {
            return Err(Error::new("updates_invalid", "DLL 更新缓存需要检查。"));
        }
        Ok(Self {
            file,
            rows: Mutex::new(rows),
            gate: Mutex::new(()),
            cancel: Context::default(),
        })
    }
    fn targets(s: &Service, ctx: &Context) -> Result<Vec<Value>> {
        let settings = s.settings()?;
        let root = s.root(&settings)?;
        let inventory = plugins::Plugins::inventory(s, &root, ctx)?;
        let overlays = storage::read_json(&s.data_dir.join("plugin-overlays.json"), json!({}))?;
        Ok(inventory
            .iter()
            .filter_map(|p| target(&root, p, &overlays[text(&p["manifest"], "id")]))
            .collect())
    }
    pub fn check(&self, s: &Service, force: bool, ctx: &Context) -> Result<Value> {
        let _gate = self
            .gate
            .lock()
            .map_err(|_| Error::new("service_poisoned", "更新检查需要重启。"))?;
        let targets = {
            let _guard = s
                .mutation
                .lock()
                .map_err(|_| Error::new("service_poisoned", "服务需要重启。"))?;
            Self::targets(s, ctx)?
        };
        let checked = now();
        let mut error = None;
        let clock = chrono::Utc::now().timestamp_millis();
        let strip_html = regex::Regex::new(r"<[^>]{1,300}>").unwrap();
        for t in &targets {
            ctx.check()?;
            self.cancel.check()?;
            let key = text(t, "key");
            let prior = self.rows.lock().unwrap()["rows"][key].clone();
            if !force && prior["next"].as_i64().is_some_and(|n| n > clock) {
                continue;
            }
            let result: Result<Value> = (|| {
                let source = s.sources.inspect(s, &t["source"], ctx)?;
                let remote = &source["source"];
                if t["publisher"].is_object() && remote["publisher"] != t["publisher"] {
                    return Err(Error::new(
                        "source_changed",
                        "发布者信息已变化，请重新核对来源。",
                    ));
                }
                let mut offer = Value::Null;
                let newer = if remote["type"] == "github" {
                    semver(text(remote, "version"))
                        .zip(semver(text(t, "version")))
                        .is_some_and(|(a, b)| a > b)
                } else {
                    chrono::DateTime::parse_from_rfc3339(text(remote, "version"))
                        .ok()
                        .zip(
                            chrono::DateTime::parse_from_rfc3339(text(&t["source"], "version"))
                                .ok(),
                        )
                        .is_some_and(|(a, b)| a > b)
                };
                if newer && remote["draft"] != true && remote["prerelease"] != true {
                    let assets = array(&source["assets"])
                        .into_iter()
                        .filter(|a| {
                            a["kind"] == "binary" && matching(text(a, "name"), text(t, "mask"))
                        })
                        .collect::<Vec<_>>();
                    let asset = if assets.len() == 1 {
                        assets[0].clone()
                    } else {
                        Value::Null
                    };
                    let hint = text(&asset, "label")
                        .strip_prefix("matcha-signer:")
                        .unwrap_or("");
                    let signer = if hint == "unsigned" {
                        "unsigned"
                    } else if hint.len() == 64
                        && !text(&t["verification"], "certificateSha256").is_empty()
                        && hint != text(&t["verification"], "certificateSha256")
                    {
                        "changed"
                    } else {
                        "unknown"
                    };
                    let notes = strip_html
                        .replace_all(text(remote, "body"), "")
                        .chars()
                        .take(1200)
                        .collect::<String>();
                    offer = json!({"sourceId":source["sourceId"],"asset":asset,"update":{"version":text(remote, "version").trim_start_matches('v'),"url":remote["url"],"publishedAt":remote["publishedAt"],"notes":notes,"sizeBytes":asset["size"],"signer":signer,"checkedAt":checked}});
                }
                Ok(json!({"checkedAt":checked,"next":clock+86_400_000,"offer":offer}))
            })();
            let row = match result {
                Ok(v) => v,
                Err(e) => {
                    error = Some(e.clone());
                    json!({"next":clock+3_600_000,"error":e.message})
                }
            };
            let mut rows = self.rows.lock().unwrap();
            rows["rows"][key] = row;
            storage::write_json(&self.file, &rows)?;
        }
        s.emit(json!({"type":"objects_changed"}));
        if force {
            if let Some(e) = error {
                return Err(e);
            }
        }
        let rows = self.rows.lock().unwrap();
        Ok(
            json!({"checkedAt":checked,"updates":targets.iter().filter(|t| rows["rows"][text(t,"key")]["offer"].is_object()).count()}),
        )
    }
    pub fn offer(&self, root: &str, p: &Value, overlay: &Value) -> Value {
        target(root, p, overlay)
            .and_then(|t| {
                self.rows
                    .lock()
                    .ok()
                    .map(|r| r["rows"][text(&t, "key")]["offer"]["update"].clone())
            })
            .unwrap_or(Value::Null)
    }
    pub fn call(
        &self,
        s: &Arc<Service>,
        command: &str,
        p: &Value,
        confirmation: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        if command == "dll-updates-check" {
            return self.check(s, true, ctx);
        }
        approved(confirmation)?;
        let settings = s.settings()?;
        let root = s.require_root(&settings, p)?;
        let t = {
            let _guard = s.mutation.lock().unwrap();
            Self::targets(s, ctx)?
                .into_iter()
                .find(|t| t["id"] == p["id"])
                .ok_or_else(|| Error::new("update_missing", "模组没有登记更新来源。"))?
        };
        let offer = self.rows.lock().unwrap()["rows"][text(&t, "key")]["offer"].clone();
        if !offer["asset"].is_object() {
            return Err(Error::new("update_missing", "请先检查更新并核对唯一附件。"));
        }
        let preview = s
            .sources
            .call(
                s,
                "dll-source-download-preview",
                &json!({"sourceId":offer["sourceId"],"assetId":offer["asset"]["id"]}),
                &Value::Null,
                &settings,
                ctx,
            )
            .unwrap()?;
        let task = s.tasks.create("plugin-update", json!({"downloadSourceId":preview["sourceId"],"asset":preview["asset"],"pluginId":p["id"],"gameRoot":root,"sourceId":format!("plugin:{}",text(p,"id")),"version":offer["update"]["version"],"previousVersion":t["version"],"verification":t["verification"]}), &format!("{} {}",text(p,"id"),text(&offer["update"],"version")))?;
        let row = s.tasks.completed(text(&task, "taskId"), ctx)?;
        Ok(row["intake"].clone())
    }
    pub fn download(&self, s: &Service, p: &Value, ctx: &Context) -> Result<Value> {
        let settings = s.settings()?;
        s.require_root(&settings, p)?;
        let result = s.sources.task(s, p, ctx)?;
        s.require_root(&s.settings()?, p)?;
        if result["intake"]["manifest"]["id"] != p["pluginId"]
            || result["intake"]["manifest"]["version"] != p["version"]
        {
            return Err(Error::new(
                "update_package_changed",
                "附件中的模组或版本与更新记录不符。",
            ));
        }
        Ok(result)
    }
    pub fn close(&self) {
        self.cancel.cancelled.store(true, Ordering::Release);
    }
    pub fn context(&self) -> Context {
        self.cancel.clone()
    }
}
