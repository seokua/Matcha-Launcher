use super::*;
use crate::{archives, mod_files::Identity};
use scraper::{ElementRef, Html, Selector};
use std::{
    collections::VecDeque,
    fs,
    time::{Duration, Instant},
};
const HOME: &str = "https://www.gamemaps.com";
const MAX_BODY: usize = 4 * 1024 * 1024;
#[derive(Default)]
pub(super) struct GameMaps {
    cache: Mutex<VecDeque<(String, Instant, Value)>>,
    gate: Mutex<Option<Instant>>,
}
pub(super) fn valid_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 12
        || id.starts_with('0')
        || !id.bytes().all(|b| b.is_ascii_digit())
    {
        Err(Error::new("invalid_argument", "GameMaps 条目标识无效。"))
    } else {
        Ok(())
    }
}
fn response() -> Error {
    Error::new(
        "gamemaps_response",
        "GameMaps 页面结构已变化，请在原页面查看。",
    )
}
fn blocked() -> Error {
    Error::new(
        "gamemaps_blocked",
        "GameMaps 暂时拦截了请求，请在内置浏览器查看页面提示，稍后再试。",
    )
}
fn select<'a>(root: ElementRef<'a>, selector: &str) -> Vec<ElementRef<'a>> {
    root.select(&Selector::parse(selector).expect("static selector"))
        .collect()
}
fn first<'a>(root: ElementRef<'a>, selector: &str) -> Option<ElementRef<'a>> {
    select(root, selector).into_iter().next()
}
fn raw(root: ElementRef<'_>, selector: &str) -> String {
    select(root, selector)
        .iter()
        .map(|e| e.text().collect::<String>())
        .collect::<String>()
        .trim()
        .into()
}
fn attr(root: ElementRef<'_>, selector: &str, key: &str) -> Option<String> {
    first(root, selector)?.value().attr(key).map(str::to_owned)
}
fn plain(root: ElementRef<'_>, skip_head: bool) -> String {
    fn collect(root: ElementRef<'_>, out: &mut String, skip_head: bool) {
        for child in root.children() {
            match child.value() {
                scraper::node::Node::Text(t) => out.push_str(t),
                scraper::node::Node::Element(e) => {
                    let name = e.name();
                    if ["script", "style", "noscript"].contains(&name)
                        || skip_head && ["h2", "h3"].contains(&name)
                    {
                        continue;
                    }
                    if name == "br" {
                        out.push('\n');
                        continue;
                    }
                    if let Some(el) = ElementRef::wrap(child) {
                        collect(el, out, skip_head);
                    }
                    if ["p", "div", "li", "pre", "h1", "h2", "h3", "h4"].contains(&name) {
                        out.push('\n');
                    }
                }
                _ => {}
            }
        }
    }
    let mut s = String::new();
    collect(root, &mut s, skip_head);
    let lines = s
        .replace('\r', "")
        .lines()
        .map(|line| line.trim_end_matches([' ', '\t']).to_owned())
        .collect::<Vec<_>>()
        .join("\n");
    regex::Regex::new(r"\n{3,}")
        .unwrap()
        .replace_all(&lines, "\n\n")
        .trim()
        .into()
}
fn number(s: &str) -> Option<u64> {
    let s = s.trim().replace(',', "");
    let pattern = regex::Regex::new(r"(?i)^(\d+(?:\.\d+)?)\s*([KMB])?$").unwrap();
    let caps = pattern.captures(&s)?;
    let value = caps[1].parse::<f64>().ok()?;
    let scale = match caps
        .get(2)
        .map(|s| s.as_str().to_ascii_uppercase())
        .as_deref()
    {
        Some("K") => 1e3,
        Some("M") => 1e6,
        Some("B") => 1e9,
        _ => 1.0,
    };
    Some((value * scale).round() as u64)
}
fn image(root: ElementRef<'_>) -> String {
    for value in [root.value().attr("data-src"), root.value().attr("src")]
        .into_iter()
        .flatten()
    {
        if value.trim().is_empty() {
            continue;
        }
        if let Ok(u) = reqwest::Url::parse(HOME).unwrap().join(value) {
            if u.scheme() == "https"
                && u.host_str() == Some("www.gamemaps.com")
                && u.username().is_empty()
                && u.password().is_none()
                && u.port().is_none()
            {
                return u.to_string();
            }
        }
    }
    String::new()
}
fn item(root: ElementRef<'_>) -> Result<Value> {
    let id = root
        .value()
        .attr("data-id")
        .or_else(|| root.value().attr("data-item-id"))
        .ok_or_else(response)?;
    valid_id(id)?;
    let title = first(root, "header .title,header h3")
        .map(|e| e.text().collect::<String>().trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(response)?;
    let mut flags = Vec::new();
    for name in ["new", "updated", "archived"] {
        if first(root, &format!(".states li.{name}")).is_some() {
            flags.push(name);
        }
    }
    if first(root, "header .status.beta").is_some() {
        flags.push("beta");
    }
    let author = raw(root, ".byline").trim_start_matches("By ").to_owned();
    let mut value = json!({"id":id,"title":title,"image":first(root,".thumbnail img,.thumb img").map(image).unwrap_or_default(),"typeLabel":raw(root,".type"),"summary":select(root,".content > p").iter().map(|e|plain(*e,false)).collect::<Vec<_>>().join("\n"),"flags":flags,"url":format!("{HOME}/details/{id}")});
    if !author.is_empty() {
        value["author"] = json!(author);
    }
    if let Some(n) = number(&raw(root, ".views .value")) {
        value["views"] = json!(n);
    }
    if let Some(date) = attr(root, "time", "datetime") {
        value["updatedAt"] = json!(date);
    }
    Ok(value)
}
fn document(html: &str) -> Result<Html> {
    if html.len() > MAX_BODY {
        return Err(response());
    }
    let pattern = regex::Regex::new(
        r"(?i)sorry, you have been blocked|<title>\s*(?:just a moment|attention required)|cf-chl-",
    )
    .unwrap();
    if pattern.is_match(html) {
        return Err(blocked());
    }
    Ok(Html::parse_document(html))
}
fn browse(html: &str, page: u64) -> Result<Value> {
    let doc = document(html)?;
    let root = doc.root_element();
    let rows = select(root, ".paged-list .item-list article.list-item-file");
    if rows.len() > 1000 {
        return Err(response());
    }
    let items = rows.into_iter().map(item).collect::<Result<Vec<_>>>()?;
    if items.is_empty()
        && !regex::Regex::new(
            r"(?i)no (?:results|files|items|matches|content)|0 results|nothing (?:found|to show)",
        )
        .unwrap()
        .is_match(&raw(root, "body"))
    {
        return Err(response());
    }
    let mut last = page;
    for e in select(root, ".paged-list a[href*=\"page=\"]") {
        if let Some(href) = e.value().attr("href") {
            if let Ok(u) = reqwest::Url::parse(HOME).unwrap().join(href) {
                for (k, v) in u.query_pairs() {
                    if k == "page" {
                        if let Ok(p) = v.parse::<u64>() {
                            if (1..=1000).contains(&p) {
                                last = last.max(p);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(json!({"items":items,"page":page,"totalPages":last}))
}
fn detail(html: &str, id: &str) -> Result<Value> {
    valid_id(id)?;
    let doc = document(html)?;
    let root = doc.root_element();
    let title = raw(root, ".title-row h1");
    if title.is_empty()
        || !regex::Regex::new(r"(?i)for Left 4 Dead 2\s*-\s*GameMaps")
            .unwrap()
            .is_match(&raw(root, "title"))
        || attr(root, ".developers ul[data-file-id]", "data-file-id").is_some_and(|v| v != id)
    {
        return Err(Error::new(
            "gamemaps_not_found",
            "请选择仍可访问的 Left 4 Dead 2 条目。",
        ));
    }
    let authors = select(root, ".developers .username")
        .into_iter()
        .map(|e| json!({"name":raw(e,".username-val"),"role":raw(e,"p")}))
        .filter(|a| !text(a, "name").is_empty())
        .collect::<Vec<_>>();
    let mut screenshots = Vec::new();
    for e in select(root, "section.media-carousel img") {
        let url = image(e);
        if reqwest::Url::parse(&url).is_ok_and(|u| u.path().contains("/ss/"))
            && !screenshots.contains(&url)
        {
            screenshots.push(url);
        }
    }
    let linked = select(root, "section.linked article.shortrow-item")
        .into_iter()
        .filter(|e| first(*e, ".game a[href=\"/l4d2/\"]").is_some())
        .map(item)
        .collect::<Result<Vec<_>>>()?;
    let tags = select(root, "section.tags .bubble-button")
        .into_iter()
        .map(|e| e.text().collect::<String>().trim().to_owned())
        .collect::<Vec<_>>();
    let mut value = json!({"id":id,"title":title,"image":first(root,".title-block > img.thumbnail").map(image).unwrap_or_default(),"typeLabel":raw(root,".title-row .item-typelabel"),"authors":authors,"description":select(root,"section.desc > pre").iter().map(|e|plain(*e,false)).collect::<Vec<_>>().join("\n"),"tags":tags,"screenshots":screenshots,"linked":linked,"url":format!("{HOME}/details/{id}")});
    if let Some(author) = authors.first() {
        value["author"] = author["name"].clone();
    }
    for h in select(root, "h2,h3") {
        if h.text()
            .collect::<String>()
            .trim()
            .eq_ignore_ascii_case("instructions")
        {
            if let Some(section) = h
                .ancestors()
                .filter_map(ElementRef::wrap)
                .find(|e| e.value().name() == "section")
            {
                let instructions = plain(section, true);
                if !instructions.is_empty() {
                    value["instructions"] = json!(instructions);
                }
                break;
            }
        }
    }
    let card = first(root, "section.details .info-card:not(.changelog)");
    if let Some(card) = card {
        let name = attr(card, "p[title]", "title");
        let date = attr(card, "time", "datetime");
        let s = card.text().collect::<String>();
        let caps = regex::Regex::new(r"(?i)\(([\d,.]+)\s*(B|KB|MB|GB)\)").unwrap();
        let size = caps.captures(&s).and_then(|c| {
            let v = c[1].replace(',', "").parse::<f64>().ok()?;
            let scale = match c[2].to_ascii_uppercase().as_str() {
                "KB" => 1e3,
                "MB" => 1e6,
                "GB" => 1e9,
                _ => 1.0,
            };
            Some((v * scale).round() as u64)
        });
        if let Some(date) = &date {
            value["updatedAt"] = json!(date);
        }
        if let Some(size) = size {
            value["sizeBytes"] = json!(size);
        }
        if let (Some(name), Some(date), Some(size)) = (name, date, size) {
            value["file"] = json!({"name":name,"date":date,"sizeBytes":size});
            let version = select(root, "section.details .changelog p")
                .last()
                .map(|e| {
                    e.text()
                        .collect::<String>()
                        .trim()
                        .trim_start_matches("Version ")
                        .to_owned()
                })
                .unwrap_or_default();
            if !version.is_empty() {
                value["file"]["version"] = json!(version);
            }
        }
    }
    for (field, selector) in [
        ("views", ".statsrow > .views"),
        ("likes", ".statsrow .rating .value"),
    ] {
        if let Some(n) = number(&raw(root, selector)) {
            value[field] = json!(n);
        }
    }
    for a in select(root, "a[href*=\"steamcommunity.com/\"]") {
        if let Some(href) = a.value().attr("href") {
            if let Some(id) = steam_id(href) {
                value["workshopId"] = json!(id);
            }
        }
    }
    Ok(value)
}
fn steam_id(href: &str) -> Option<String> {
    let u = reqwest::Url::parse(href).ok()?;
    if u.scheme() != "https"
        || u.host_str() != Some("steamcommunity.com")
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some()
        || !["/sharedfiles/filedetails", "/workshop/filedetails"]
            .contains(&u.path().trim_end_matches('/'))
    {
        return None;
    }
    u.query_pairs()
        .find(|(k, v)| {
            k == "id"
                && !v.is_empty()
                && v.len() <= 20
                && !v.starts_with('0')
                && v.bytes().all(|b| b.is_ascii_digit())
        })
        .map(|(_, v)| v.into_owned())
}
fn query(p: &Value) -> Result<(String, String, u64)> {
    let section = p
        .get("section")
        .map_or(Some("maps"), Value::as_str)
        .ok_or_else(response)?;
    let category = p
        .get("category")
        .map_or(Some(""), Value::as_str)
        .ok_or_else(response)?;
    let sort = p
        .get("sort")
        .map_or(Some("recent"), Value::as_str)
        .ok_or_else(response)?;
    let page = p
        .get("page")
        .map_or(Some(1), Value::as_u64)
        .ok_or_else(response)?;
    let q = p
        .get("q")
        .map_or(Some(""), Value::as_str)
        .ok_or_else(response)?;
    let categories = match section {
        "maps" => &[
            "", "campaign", "co-op", "survival", "versus", "scavenge", "mutation", "mission",
            "other",
        ][..],
        "mods" => &[
            "",
            "weapons",
            "survivors",
            "infected",
            "sounds",
            "textures",
            "gui-ui",
            "scripts",
            "items",
            "effects",
            "skins",
            "packs",
        ][..],
        _ => &[],
    };
    if !categories.contains(&category)
        || !["recent", "popular", "rviews"].contains(&sort)
        || !(1..=1000).contains(&page)
        || q.encode_utf16().count() > 200
    {
        return Err(Error::new(
            "invalid_argument",
            "请检查 GameMaps 分类、排序、页码或搜索词。",
        ));
    }
    let path = if !q.trim().is_empty() {
        "/search/l4d2".into()
    } else if category.is_empty() {
        format!("/l4d2/{section}")
    } else {
        format!(
            "/l4d2/{}{category}/",
            if section == "mods" { "mods/" } else { "" }
        )
    };
    let mut url = reqwest::Url::parse(HOME).unwrap().join(&path).unwrap();
    url.query_pairs_mut().append_pair("page", &page.to_string());
    if !q.trim().is_empty() {
        url.query_pairs_mut()
            .append_pair("provider", "gamemaps")
            .append_pair("q", q.trim());
    }
    Ok((url.to_string(), sort.into(), page))
}
impl GameMaps {
    pub(super) fn cache(&self, clear: bool) -> Result<u64> {
        let mut cache = self.cache.lock().map_err(|_| response())?;
        let bytes = cache
            .iter()
            .map(|(key, _, v)| key.len() + v.to_string().len())
            .sum::<usize>() as u64;
        if clear {
            cache.clear();
        }
        Ok(bytes)
    }
    pub(super) fn metadata(
        &self,
        s: &Service,
        command: &str,
        p: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        let (url, sort, page) = if command == "gamemaps-browse" {
            query(p)?
        } else {
            valid_id(text(p, "id"))?;
            (
                format!("{HOME}/details/{}", text(p, "id")),
                String::new(),
                1,
            )
        };
        let key = format!("{url}#{sort}");
        let cached = || {
            self.cache.lock().ok().and_then(|c| {
                c.iter()
                    .find(|(k, at, _)| k == &key && at.elapsed() < Duration::from_secs(300))
                    .map(|(_, _, v)| v.clone())
            })
        };
        if let Some(v) = cached() {
            return Ok(v);
        }
        let mut gate = self.gate.lock().map_err(|_| response())?;
        if let Some(v) = cached() {
            return Ok(v);
        }
        if let Some(at) = *gate {
            while at.elapsed() < Duration::from_secs(1) {
                ctx.check()?;
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        let doc = s.native("gamemaps",json!({"kind":"page","url":url,"sort":if sort.is_empty(){Value::Null}else{json!(sort)}}),ctx);
        *gate = Some(Instant::now());
        let doc = doc?;
        ctx.check()?;
        let html = doc["html"].as_str().ok_or_else(response)?;
        let mut value = if command == "gamemaps-browse" {
            browse(html, page)?
        } else {
            detail(html, text(p, "id"))?
        };
        if let Some(id) = doc["workshopId"].as_str().filter(|id| {
            !id.is_empty()
                && id.len() <= 20
                && !id.starts_with('0')
                && id.bytes().all(|b| b.is_ascii_digit())
        }) {
            value["workshopId"] = json!(id);
        }
        let mut cache = self.cache.lock().map_err(|_| response())?;
        cache.retain(|(k, at, _)| k != &key && at.elapsed() < Duration::from_secs(300));
        cache.push_back((key, Instant::now(), value.clone()));
        while cache.len() > 40 {
            cache.pop_front();
        }
        Ok(value)
    }
    pub(super) fn download(&self, s: &Service, task: &Value, ctx: &Context) -> Result<Value> {
        let request = &task["request"];
        let id = text(request, "id");
        valid_id(id)?;
        let task_id = text(task, "taskId");
        uuid::Uuid::parse_str(task_id)
            .map_err(|_| Error::new("invalid_argument", "下载任务标识无效。"))?;
        let folder = s.downloads("gamemaps")?.join(task_id);
        super::transactions::ensure_folder(&folder)?;
        let receipt_file = folder.join("receipt.json");
        let mut receipt = storage::read_json(&receipt_file, Value::Null)?;
        if !receipt.is_null()
            && (receipt["owner"] != "matcha-gamemaps"
                || receipt["version"] != 1
                || receipt["id"] != id
                || !receipt["imported"].is_object())
        {
            return Err(Error::new(
                "gamemaps_receipt",
                "下载记录需要检查，原文件已保留。",
            ));
        }
        if receipt.is_null() {
            let item = self.metadata(s, "gamemaps-detail", &json!({"id":id}), ctx)?;
            ctx.check()?;
            ctx.report(json!({"title":item["title"]}));
            let download=s.native("gamemaps",json!({"kind":"download","itemId":id,"taskId":task_id,"downloadRoot":s.downloads("gamemaps")?,"fileName":item["file"]["name"]}),ctx)?;
            let file = Path::new(text(&download, "path"));
            owned(&folder, file)?;
            receipt = json!({"owner":"matcha-gamemaps","version":1,"id":id,"item":item,"download":download,"downloadStamp":Identity::read(file)?.stamp(),"files":[],"imported":{}});
            storage::write_json(&receipt_file, &receipt)?;
        }
        if receipt["result"].is_object() {
            let mut result = receipt["result"].clone();
            result["archiveCleaned"] = json!(receipt["cleaned"] == true);
            return Ok(result);
        }
        let file = PathBuf::from(text(&receipt["download"], "path"));
        owned(&folder, &file)?;
        if Identity::read(&file)?.stamp() != text(&receipt, "downloadStamp") {
            return Err(Error::new("file_changed", "下载文件已变化。"));
        }
        let size = mod_files::regular(&file)?.len();
        ctx.report(json!({"title":receipt["item"]["title"],"done":size,"total":size,"phase":"verifying","dir":folder,"bytesPerSecond":0}));
        if array(&receipt["files"]).is_empty() {
            let selected = if file
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
            {
                let list = archives::call("archive-list", &json!({"file":file}), ctx)?;
                let rows = array(&list["items"]);
                if rows.is_empty() {
                    return Err(Error::new(
                        "archive_empty",
                        format!("压缩包中没有 VPK，文件保留在：{}", file.display()),
                    ));
                }
                json!(rows.iter().map(|r| r["name"].clone()).collect::<Vec<_>>())
            } else if file
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("vpk"))
            {
                Value::Null
            } else {
                return Err(Error::new(
                    "archive_format",
                    format!("文件已下载，需要手动解压后导入：{}", file.display()),
                ));
            };
            receipt["files"] = archives::call(
                "archive-extract",
                &json!({"file":file,"selected":selected}),
                ctx,
            )?["files"]
                .clone();
            storage::write_json(&receipt_file, &receipt)?;
        }
        let _guard = s
            .mutation
            .lock()
            .map_err(|_| Error::new("service_poisoned", "服务需要重启。"))?;
        let mut imported = Vec::new();
        let mut names = std::collections::HashSet::new();
        let kind = text(&receipt["item"], "typeLabel").to_lowercase();
        let map_title = if ["campaign", "map", "地图", "战役"]
            .iter()
            .any(|label| kind.contains(label))
        {
            receipt["item"]["title"].clone()
        } else {
            Value::Null
        };
        for source in array(&receipt["files"]) {
            let source_path = Path::new(source.as_str().ok_or_else(response)?);
            owned(&folder, source_path)?;
            if !names.insert(
                source_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase(),
            ) {
                return Err(Error::new("archive_duplicate", "下载包包含同名 VPK。"));
            }
            let mut result = receipt["imported"][source.as_str().unwrap()].clone();
            if result.is_null() {
                result = s.import_file(
                    &s.settings()?,
                    text(request, "gameRoot"),
                    &json!({"file":source}),
                    &json!({"approved":true,"source":"user"}),
                    ctx,
                )?;
                let target = Path::new(text(&result, "file"));
                result["stamp"] = json!(Identity::read(target)?.stamp());
                receipt["imported"][source.as_str().unwrap()] = result.clone();
                storage::write_json(&receipt_file, &receipt)?;
            } else if Identity::read(Path::new(text(&result, "file")))?.stamp()
                != text(&result, "stamp")
            {
                return Err(Error::new(
                    "file_changed",
                    "已导入的文件已变化，原文件保留。",
                ));
            }
            let settings = s.settings()?;
            let mut next = settings.clone();
            let mod_id = text(&result, "id");
            next["modMeta"][mod_id]["inbox"] = json!(true);
            next["modOrigins"][mod_id] = json!({"pageUrl":receipt["item"]["url"],"title":receipt["item"]["title"],"downloadId":task_id,"mapTitle":map_title});
            s.save(&settings, next, ctx)?;
            imported.push(mod_id.to_owned());
        }
        if map_title.is_string() {
            let settings = s.settings()?;
            let mut next = settings.clone();
            let mods = array(&s.scan(&settings, text(request, "gameRoot"), false, ctx)?["mods"]);
            super::mod_collections::auto_group(&mut next, text(request, "gameRoot"), &mods);
            if next != settings {
                s.save(&settings, next, ctx)?;
            }
        }
        receipt["result"] = json!({"modId":imported.first(),"imported":imported,"archiveName":receipt["download"]["name"],"dir":folder,"done":size,"total":size,"bytesPerSecond":0});
        storage::write_json(&receipt_file, &receipt)?;
        if file
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
        {
            if let Err(e) = archives::call(
                "archive-release",
                &json!({"archive":file,"files":receipt["files"]}),
                &Context::default(),
            ) {
                receipt["result"]["warning"] = json!(e.message);
            } else {
                let config = storage::read_json(
                    &s.data_dir.join("storage.json"),
                    json!({"deleteArchivesAfterImport":true}),
                )?;
                if config["deleteArchivesAfterImport"] == true
                    && Identity::read(&file)?.stamp() == text(&receipt, "downloadStamp")
                {
                    receipt["cleanupPending"] = json!(true);
                    storage::write_json(&receipt_file, &receipt)?;
                    owned(&folder, &file)?;
                    fs::remove_file(&file)?;
                    receipt["cleaned"] = json!(true);
                    receipt.as_object_mut().unwrap().remove("cleanupPending");
                }
            }
            storage::write_json(&receipt_file, &receipt)?;
        }
        let mut result = receipt["result"].clone();
        result["archiveCleaned"] = json!(receipt["cleaned"] == true);
        Ok(result)
    }
}
fn owned(folder: &Path, file: &Path) -> Result<()> {
    if !file.is_absolute() || !file.starts_with(folder) || file == folder {
        return Err(Error::new("unsafe_path", "GameMaps 下载路径与任务不符。"));
    }
    let mut parent = file.parent();
    while let Some(p) = parent {
        mod_files::directory(p, false, false)?;
        if p == folder {
            break;
        }
        parent = p.parent();
    }
    if mod_files::regular(file)?.len() > 8 * 1024 * 1024 * 1024 {
        return Err(Error::new("archive_limit", "下载文件超过 8 GiB。"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_listing_detail_and_rejects_other_games_or_block_pages() {
        let html = r#"<div class="paged-list"><ul class="item-list"><article class="list-item-file" data-id="36646"><div class="thumbnail"><img data-src="/img/card.jpg"></div><div class="content"><header><div class="title">Fixture &amp; map</div></header><p>Description<script>ignored()</script></p><div class="byline">By Author</div><span class="views"><span class="value">11,529</span></span></div></article></ul><a href="?page=77">77</a></div>"#;
        let page = browse(html, 2).unwrap();
        assert_eq!(page["totalPages"], 77);
        assert_eq!(page["items"][0]["title"], "Fixture & map");
        assert_eq!(page["items"][0]["views"], 11529);
        assert_eq!(page["items"][0]["summary"], "Description");
        assert_eq!(
            page["items"][0]["image"],
            "https://www.gamemaps.com/img/card.jpg"
        );
        let html = r#"<title>Fixture for Left 4 Dead 2 - GameMaps.com</title><div class="title-row"><h1>Fixture</h1></div><div class="developers"><ul data-file-id="36646"><li class="username"><span class="username-val">Author</span><p>Creator</p></li></ul></div><section class="desc"><pre>Line one<br>Line two<script>ignored()</script></pre></section><section><h2>Instructions</h2><p>Install the map</p></section><a href="https://steamcommunity.com/sharedfiles/filedetails/?id=123456">Workshop</a>"#;
        let value = detail(html, "36646").unwrap();
        assert_eq!(value["author"], "Author");
        assert_eq!(value["description"], "Line one\nLine two");
        assert_eq!(value["instructions"], "Install the map");
        assert_eq!(value["workshopId"], "123456");
        assert_eq!(
            detail(html, "36647").unwrap_err().code,
            "gamemaps_not_found"
        );
        assert_eq!(
            detail(&html.replace("Left 4 Dead 2", "Counter-Strike"), "36646")
                .unwrap_err()
                .code,
            "gamemaps_not_found"
        );
        assert_eq!(
            browse("<title>Just a moment</title>", 1).unwrap_err().code,
            "gamemaps_blocked"
        );
        assert_eq!(
            browse("<html>changed layout</html>", 1).unwrap_err().code,
            "gamemaps_response"
        );
    }
}
