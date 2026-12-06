use serde_json::{json, Value};

pub fn clean(list: &Value) -> Vec<Value> {
    let mut out = Vec::<Value>::new();
    for c in list.as_array().into_iter().flatten() {
        let Some(source) = c["source"].as_str() else {
            continue;
        };
        let sites: &[&str] = match source {
            "steam" => &["steamcommunity.com"],
            "bilibili" => &["bilibili.com"],
            "gamemaps" => &["gamemaps.com"],
            "afdian" => &["afdian.com", "afdian.net", "ifdian.net"],
            _ => continue,
        };
        if out.iter().any(|v| v["source"] == source) {
            continue;
        }
        let Some(url) = c["url"].as_str().and_then(|s| reqwest::Url::parse(s).ok()) else {
            continue;
        };
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            continue;
        }
        if !url.host_str().is_some_and(|h| {
            sites
                .iter()
                .any(|s| h == *s || h.strip_suffix(s).is_some_and(|p| p.ends_with('.')))
        }) {
            continue;
        }
        let Some(title) = c["title"].as_str() else {
            continue;
        };
        let label = |s: &str| s.trim().chars().take(200).collect::<String>();
        let mut item = json!({"source":source, "url":url.as_str(), "title":label(title)});
        if let Some(author) = c["author"].as_str().map(label).filter(|s| !s.is_empty()) {
            item["author"] = json!(author);
        }
        out.push(item);
        if out.len() == 2 {
            break;
        }
    }
    out
}
