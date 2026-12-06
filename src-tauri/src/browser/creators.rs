use super::BrowserState;
use serde_json::{json, Value};

use matcha_core::mod_creators as clean;

pub(super) fn annotate(state: &BrowserState, id: &str, input: &Value) -> Result<Value, String> {
    if let Some(e) = &state.load_error {
        return Err(e.clone());
    }
    let mut rows = state.downloads.lock().unwrap();
    let i = rows
        .iter()
        .position(|r| r["id"].as_str() == Some(id))
        .ok_or("下载记录已移除。")?;
    let creators = clean(input);
    if !creators.is_empty() && rows[i]["creators"] != json!(creators) {
        let previous = rows[i].clone();
        rows[i]["creators"] = json!(creators);
        if let Err(e) = state.save(&rows) {
            rows[i] = previous;
            return Err(e);
        }
    }
    Ok(json!({"creators": clean(&rows[i]["creators"])}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn annotate_persists_only_existing_download_sources() {
        let folder = std::env::temp_dir().join(format!(
            "matcha-annotate-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        std::fs::create_dir(&folder).unwrap();
        let state = BrowserState {
            downloads: vec![json!({"id":"1-0","state":"done","path":"original.zip"})].into(),
            pages: Default::default(),
            fullscreen_owner: Default::default(),
            routes: Default::default(),
            folder,
            load_error: None,
        };
        let video = json!({"source":"bilibili","url":"https://www.bilibili.com/video/BV1xx411c7mD","title":"演示"});
        let fake =
            json!({"source":"bilibili","url":"https://bilibili.com.example.org/","title":"无效"});
        let result = annotate(&state, "1-0", &json!([fake, video])).unwrap();
        assert_eq!(result, json!({"creators":[video]}));
        assert_eq!(annotate(&state, "1-0", &json!([fake])).unwrap(), result);
        assert!(annotate(&state, "missing", &json!([video])).is_err());
        let file = state.folder.join("downloads.json");
        let rows: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(
            rows,
            json!([{"id":"1-0","state":"done","path":"original.zip","creators":[video]}])
        );
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(state.folder).unwrap();
    }
}
