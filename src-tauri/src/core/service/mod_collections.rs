use super::*;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    sync::OnceLock,
};

fn workshop_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
}

fn map_mod(m: &Value) -> bool {
    array(&m["dirs"]).iter().any(|dir| {
        dir.as_str()
            .is_some_and(|dir| dir == "maps" || dir.starts_with("maps/"))
    })
}
fn title_family(title: &str) -> (String, bool) {
    static PART: OnceLock<regex::Regex> = OnceLock::new();
    static AUDIO: OnceLock<regex::Regex> = OnceLock::new();
    let part = PART.get_or_init(||regex::Regex::new(r"(?i)\s*[\[（(]?\s*(?:part|pt\.?)\s*[-_:：]?\s*\d+(?:\s*(?:of|/)\s*\d+)?\s*[\]）)]?\s*$").unwrap());
    let audio = AUDIO.get_or_init(||regex::Regex::new(r"(?i)\s*[-_:：\[（(]?\s*(?:(?:sounds?|audio|music)(?:\s*(?:pack|files?))?|音频包?|音乐包?|声音包?)\s*[\]）)]?\s*$").unwrap());
    let part_name = part.replace(title.trim(), "");
    let name = audio
        .replace(&part_name, "")
        .trim()
        .trim_end_matches(['-', '_', ':', '：'])
        .trim()
        .to_owned();
    let marked = name != title.trim();
    (
        if name.is_empty() {
            title.trim().to_owned()
        } else {
            name
        },
        marked,
    )
}
fn family(m: &Value, sources: &Value) -> (String, String, bool) {
    let title = text(m, "sourceTitle");
    let (name, marked) = title_family(title);
    let author = sources[text(m, "id")]["author"]
        .as_str()
        .unwrap_or(text(m, "author"));
    (format!("{}|{}", name.to_lowercase(), author), name, marked)
}

fn extend_members(group: &mut Value, members: Vec<Value>) {
    let mut ids = array(&group["modIds"]);
    for member in members {
        if !ids.contains(&member) {
            ids.push(member);
        }
    }
    group["modIds"] = json!(ids);
}

pub(super) fn auto_group(settings: &mut Value, root: &str, mods: &[Value]) {
    let key = super::mod_rename::root_key(root);
    let sources = settings["modSources"][&key].clone();
    let mut groups = array(&settings["modCollections"][&key]);
    for group in &mut groups {
        let mut ids = Vec::new();
        for old in array(&group["modIds"]) {
            let replacement = if mods.iter().any(|m| m["id"] == old) {
                old.clone()
            } else {
                let source = &sources[old.as_str().unwrap_or_default()]["workshopId"];
                mods.iter()
                    .find(|m| source.is_string() && m["workshopId"] == *source)
                    .map(|m| m["id"].clone())
                    .unwrap_or(old)
            };
            if !ids.contains(&replacement) {
                ids.push(replacement);
            }
        }
        group["modIds"] = json!(ids);
    }
    let ignored = array(&settings["modCollectionIgnored"][&key]);
    let manual: HashSet<_> = groups
        .iter()
        .filter(|g| g["automatic"] != true)
        .flat_map(|g| array(&g["modIds"]))
        .collect();
    let contexts = array(&settings["mapDownloadGroups"][&key]);
    for context in contexts {
        let collection_name = if context["kind"] == "collection" {
            let mut names = BTreeMap::new();
            let mut marked = false;
            let titles = &context["memberTitles"];
            let mut complete = true;
            for id in array(&context["memberIds"]) {
                let title = text(titles, id.as_str().unwrap_or_default());
                if title.is_empty() {
                    complete = false;
                    break;
                }
                let lower = title.trim().to_lowercase();
                if [
                    "audio",
                    "sound",
                    "sounds",
                    "music",
                    "audio files",
                    "sound files",
                    "sounds files",
                    "sound pack",
                    "sounds pack",
                    "music pack",
                    "音频",
                    "声音",
                    "音乐",
                    "音频包",
                    "声音包",
                    "音乐包",
                ]
                .contains(&lower.as_str())
                {
                    continue;
                }
                let (name, part) = title_family(title);
                names.insert(name.to_lowercase(), name);
                marked |= part;
            }
            if !complete || !marked || names.len() != 1 {
                continue;
            }
            names.into_values().next()
        } else {
            None
        };
        if context["kind"] != "item" && context["kind"] != "collection" {
            continue;
        }
        let id = format!("map-workshop:{}", text(&context, "rootId"));
        if ignored.contains(&json!(id))
            || groups
                .iter()
                .any(|g| g["id"] == id && g["automatic"] != true)
        {
            continue;
        }
        let members: Vec<_> = array(&context["memberIds"])
            .iter()
            .filter_map(Value::as_str)
            .map(|wid| {
                mods.iter()
                    .find(|m| m["workshopId"] == wid)
                    .map(|m| m["id"].clone())
                    .unwrap_or_else(|| json!(format!("{wid}.vpk")))
            })
            .collect();
        let present: Vec<_> = mods.iter().filter(|m| members.contains(&m["id"])).collect();
        if members.contains(&json!("3787239937.vpk"))
            || present.iter().any(|m| m["kind"] == "platform-package")
        {
            continue;
        }
        if members.len() < 2
            || !present.iter().any(|m| map_mod(m))
            || members.iter().any(|id| manual.contains(id))
        {
            continue;
        }
        let root_mod = present
            .iter()
            .find(|m| m["workshopId"] == context["rootId"])
            .copied()
            .unwrap_or(present[0]);
        let (family, _, _) = family(root_mod, &sources);
        if ignored.contains(&json!(family)) {
            continue;
        }
        let name = collection_name.unwrap_or_else(|| title_family(text(&context, "title")).0);
        if let Some(group) = groups.iter_mut().find(|g| {
            g["automatic"] == true
                && (g["id"] == id
                    || g["family"] == family
                        && array(&g["modIds"]).iter().any(|id| members.contains(id)))
        }) {
            extend_members(group, members);
        } else {
            groups.push(
                json!({"id":id,"name":name,"modIds":members,"automatic":true,"family":family}),
            );
        }
    }
    let origins = &settings["modOrigins"];
    let mut origin_groups = BTreeMap::<String, Vec<&Value>>::new();
    for m in mods {
        if m["kind"] != "platform-package" && origins[text(m, "id")]["mapTitle"].is_string() {
            origin_groups
                .entry(text(&origins[text(m, "id")], "pageUrl").to_owned())
                .or_default()
                .push(m);
        }
    }
    for (origin, members) in origin_groups {
        let id = format!("map-origin:{:x}", Sha256::digest(origin.as_bytes()));
        if members.len() < 2
            || !members.iter().any(|m| map_mod(m))
            || members.iter().any(|m| manual.contains(&m["id"]))
            || ignored.contains(&json!(id))
        {
            continue;
        }
        let ids: Vec<_> = members.iter().map(|m| m["id"].clone()).collect();
        if let Some(group) = groups
            .iter_mut()
            .find(|g| g["id"] == id && g["automatic"] == true)
        {
            extend_members(group, ids);
        } else if !groups
            .iter()
            .any(|g| g["id"] == id || array(&g["modIds"]).iter().any(|id| ids.contains(id)))
        {
            groups.push(json!({"id":id,"name":origins[text(members[0],"id")]["mapTitle"],"modIds":ids,"automatic":true}));
        }
    }
    let mut families = BTreeMap::<String, Vec<&Value>>::new();
    for m in mods {
        if (sources[text(m, "id")]["workshopId"].is_string()
            || origins[text(m, "id")]["downloadId"].is_string())
            && !manual.contains(&m["id"])
            && m["kind"] != "platform-package"
        {
            families.entry(family(m, &sources).0).or_default().push(m);
        }
    }
    for (key_name, members) in families {
        if ignored.contains(&json!(key_name))
            || !members.iter().any(|m| map_mod(m))
            || !members.iter().any(|m| family(m, &sources).2)
        {
            continue;
        }
        let ids: Vec<_> = members.iter().map(|m| m["id"].clone()).collect();
        if let Some(group) = groups
            .iter_mut()
            .find(|g| g["automatic"] == true && g["family"] == key_name)
        {
            extend_members(group, ids);
        } else if ids.len() > 1
            && !groups
                .iter()
                .any(|g| array(&g["modIds"]).iter().any(|id| ids.contains(id)))
        {
            let id = format!("map-family:{:x}", Sha256::digest(key_name.as_bytes()));
            groups.push(json!({"id":id,"name":family(members[0],&sources).1,"modIds":ids,"automatic":true,"family":key_name}));
        }
    }
    settings["modCollections"][key] = json!(groups);
}

impl Service {
    pub(super) fn remember_map_downloads(
        &self,
        p: &Value,
        root: &str,
        settings: &Value,
        ctx: &Context,
    ) -> Result<()> {
        let incoming = array(&p["groups"]);
        if incoming.is_empty() {
            return Ok(());
        }
        if incoming.len() > 100 {
            return Err(Error::new(
                "invalid_argument",
                "一次最多解析 100 个地图合集。",
            ));
        }
        let key = super::mod_rename::root_key(root);
        let mut contexts = array(&settings["mapDownloadGroups"][&key]);
        for group in incoming {
            if !workshop_id(text(&group, "rootId"))
                || !["item", "collection"].contains(&text(&group, "kind"))
            {
                return Err(Error::new("invalid_argument", "地图来源标识无效。"));
            }
            let mut members = array(&group["memberIds"]);
            if members.len() > 1000
                || members
                    .iter()
                    .any(|id| !id.as_str().is_some_and(workshop_id))
            {
                return Err(Error::new("invalid_argument", "地图成员标识无效。"));
            }
            let mut seen = HashSet::new();
            members.retain(|id| seen.insert(id.clone()));
            if members.len() < 2 {
                continue;
            }
            let titles: serde_json::Map<String, Value> = members
                .iter()
                .filter_map(Value::as_str)
                .map(|id| {
                    (
                        id.to_owned(),
                        json!(text(&group["memberTitles"], id)
                            .chars()
                            .take(200)
                            .collect::<String>()),
                    )
                })
                .collect();
            let entry = json!({"rootId":group["rootId"],"title":text(&group,"title").chars().take(200).collect::<String>(),"kind":group["kind"],"memberIds":members,"memberTitles":titles});
            if let Some(old) = contexts
                .iter_mut()
                .find(|old| old["rootId"] == group["rootId"])
            {
                let mut members = array(&old["memberIds"]);
                for id in array(&entry["memberIds"]) {
                    if !members.contains(&id) {
                        members.push(id);
                    }
                }
                old["memberIds"] = json!(members);
                let mut titles = object(&old["memberTitles"]);
                titles.extend(object(&entry["memberTitles"]));
                old["memberTitles"] = json!(titles);
            } else {
                contexts.push(entry);
            }
        }
        let mut next = settings.clone();
        next["mapDownloadGroups"][&key] = json!(contexts);
        let mods = array(&self.scan(&next, root, false, ctx)?["mods"]);
        auto_group(&mut next, root, &mods);
        if next != *settings {
            self.save(settings, next, ctx)?;
        }
        Ok(())
    }

    pub(super) fn mod_collection_command(
        &self,
        command: &str,
        p: &Value,
        settings: &Value,
        confirmation: &Value,
        ctx: &Context,
    ) -> Result<Value> {
        approved(confirmation)?;
        let root = self.require_root(settings, p)?;
        let key = super::mod_rename::root_key(&root);
        let mut next = settings.clone();
        let mods = array(&self.scan(settings, &root, false, ctx)?["mods"]);
        auto_group(&mut next, &root, &mods);
        let mut groups = array(&next["modCollections"][&key]);
        if command == "dissolve-mod-collection" {
            let old = groups
                .iter()
                .find(|g| g["id"] == p["id"])
                .ok_or_else(|| Error::new("collection_missing", "地图合集已不存在。"))?;
            let mut ignored = array(&settings["modCollectionIgnored"][&key]);
            for value in [&old["id"], &old["family"]] {
                if value.is_string() && !ignored.contains(value) {
                    ignored.push(value.clone());
                }
            }
            let families: HashSet<_> = mods
                .iter()
                .filter(|m| array(&old["modIds"]).contains(&m["id"]))
                .map(|m| family(m, &settings["modSources"][&key]).0)
                .collect();
            if families.len() == 1 {
                let family = json!(families.into_iter().next().unwrap());
                if !ignored.contains(&family) {
                    ignored.push(family);
                }
            }
            next["modCollectionIgnored"][&key] = json!(ignored);
            groups.retain(|g| g["id"] != p["id"]);
        } else {
            let collection = &p["collection"];
            let name = text(collection, "name").trim();
            if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
                return Err(Error::new(
                    "invalid_argument",
                    "合集名称需要 1–200 个单行字符。",
                ));
            }
            let old = groups.iter().find(|g| g["id"] == collection["id"]);
            if collection["id"].is_string() && old.is_none() {
                return Err(Error::new("collection_missing", "地图合集已不存在。"));
            }
            let members = array(&collection["modIds"]);
            let mut seen = HashSet::new();
            if members.len() < 2
                || members.len() > 1000
                || members
                    .iter()
                    .any(|id| !id.as_str().is_some_and(|id| seen.insert(id.to_owned())))
            {
                return Err(Error::new(
                    "invalid_argument",
                    "地图合集需要 2–1000 个不同的 VPK。",
                ));
            }
            if members.iter().any(|id| {
                !mods
                    .iter()
                    .any(|m| m["id"] == *id && m["kind"] != "platform-package")
                    && !old.is_some_and(|old| array(&old["modIds"]).contains(id))
            }) {
                return Err(Error::new("mod_missing", "所选文件已移除，请重新选择。"));
            }
            let id = old
                .map(|old| text(old, "id").to_owned())
                .unwrap_or_else(|| format!("map:{}", uuid::Uuid::new_v4()));
            let family = old
                .and_then(|old| old.get("family"))
                .cloned()
                .unwrap_or(Value::Null);
            groups.retain(|g| {
                g["id"] != id
                    && !(g["automatic"] == true
                        && array(&g["modIds"])
                            .iter()
                            .all(|member| members.contains(member)))
            });
            groups.push(
                json!({"id":id,"name":name,"modIds":members,"automatic":false,"family":family}),
            );
            next["modCollections"][&key] = json!(groups);
            self.save(settings, next, ctx)?;
            return Ok(json!({"id":id}));
        }
        next["modCollections"][&key] = json!(groups);
        self.save(settings, next, ctx)?;
        Ok(json!({"status":"dissolved"}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(id: &str, title: &str, map: bool) -> Value {
        json!({"id":format!("{id}.vpk"),"workshopId":id,"sourceTitle":title,"dirs":if map {vec!["maps"]} else {vec!["sound"]}})
    }
    #[test]
    fn groups_map_parts_and_audio_but_keeps_unrelated_maps_separate() {
        let root = "C:/game";
        let key = super::super::mod_rename::root_key(root);
        let mut settings = json!({"modSources":{key.clone():{"1.vpk":{"workshopId":"1","author":"a"},"2.vpk":{"workshopId":"2","author":"a"},"3.vpk":{"workshopId":"3","author":"a"},"4.vpk":{"workshopId":"4","author":"a"}}}});
        let mods = [
            sample("1", "Campaign Part 1 of 2", true),
            sample("2", "Campaign Part 2 of 2", true),
            sample("3", "Campaign Audio", false),
            sample("4", "Different map", true),
        ];
        auto_group(&mut settings, root, &mods);
        let groups = array(&settings["modCollections"][&key]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["name"], "Campaign");
        assert_eq!(groups[0]["modIds"], json!(["1.vpk", "2.vpk", "3.vpk"]));
    }
    #[test]
    fn declared_map_group_keeps_pending_members_and_manual_adjustments() {
        let root = "C:/game";
        let key = super::super::mod_rename::root_key(root);
        let mut settings = json!({"mapDownloadGroups":{key.clone():[{"rootId":"1","kind":"item","title":"Campaign","memberIds":["1","2","3"]}]}});
        let mods = [
            sample("1", "Campaign", true),
            sample("3", "Audio resources", false),
        ];
        auto_group(&mut settings, root, &mods);
        assert_eq!(
            settings["modCollections"][&key][0]["modIds"],
            json!(["1.vpk", "2.vpk", "3.vpk"])
        );
        settings["modCollections"][&key][0]["automatic"] = json!(false);
        settings["modCollections"][&key][0]["modIds"] = json!(["1.vpk", "3.vpk"]);
        auto_group(&mut settings, root, &mods);
        assert_eq!(
            settings["modCollections"][&key][0]["modIds"],
            json!(["1.vpk", "3.vpk"])
        );
    }
    #[test]
    fn redownload_replaces_missing_file_identity_without_adding_removed_members() {
        let root = "C:/game";
        let key = super::super::mod_rename::root_key(root);
        let mut settings = json!({"modSources":{key.clone():{"renamed.vpk":{"workshopId":"1"},"1.vpk":{"workshopId":"1"},"3.vpk":{"workshopId":"3"}}},"modCollections":{key.clone():[{"id":"manual","name":"Campaign","modIds":["renamed.vpk","3.vpk"],"automatic":false}]}});
        let mods = [
            sample("1", "Campaign Part 1 of 2", true),
            sample("2", "Campaign Part 2 of 2", true),
            sample("3", "Campaign Audio", false),
        ];
        auto_group(&mut settings, root, &mods);
        assert_eq!(
            settings["modCollections"][&key][0]["modIds"],
            json!(["1.vpk", "3.vpk"])
        );
        assert_eq!(array(&settings["modCollections"][&key]).len(), 1);
    }
    #[test]
    fn a_gamemaps_campaign_groups_its_own_files() {
        let root = "C:/game";
        let key = super::super::mod_rename::root_key(root);
        let mut settings = json!({"modOrigins":{"1.vpk":{"pageUrl":"https://www.gamemaps.com/details/100","downloadId":"task","mapTitle":"Campaign"},"2.vpk":{"pageUrl":"https://www.gamemaps.com/details/100","downloadId":"task","mapTitle":"Campaign"},"3.vpk":{"pageUrl":"https://www.gamemaps.com/details/200","downloadId":"another","mapTitle":"Other"}}});
        let mods = [
            sample("1", "Main file", true),
            sample("2", "Audio resources", false),
            sample("3", "Different campaign", true),
        ];
        auto_group(&mut settings, root, &mods);
        let groups = array(&settings["modCollections"][&key]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["modIds"], json!(["1.vpk", "2.vpk"]));
        settings["modOrigins"]["4.vpk"] = settings["modOrigins"]["2.vpk"].clone();
        let with_audio = [
            mods[0].clone(),
            mods[1].clone(),
            sample("4", "Music resources", false),
        ];
        auto_group(&mut settings, root, &with_audio);
        auto_group(&mut settings, root, &mods);
        assert_eq!(
            settings["modCollections"][&key][0]["modIds"],
            json!(["1.vpk", "2.vpk", "4.vpk"])
        );
    }
    #[test]
    fn a_single_campaign_workshop_collection_includes_generic_audio() {
        let root = "C:/game";
        let key = super::super::mod_rename::root_key(root);
        let mut settings = json!({"mapDownloadGroups":{key.clone():[{"rootId":"10","kind":"collection","title":"Campaign collection","memberIds":["1","2","3"],"memberTitles":{"1":"Campaign Part 1 of 2","2":"Campaign Part 2 of 2","3":"Sound files"}}]}});
        let mods = [
            sample("1", "Campaign Part 1 of 2", true),
            sample("2", "Campaign Part 2 of 2", true),
            sample("3", "Sound files", false),
        ];
        auto_group(&mut settings, root, &mods);
        assert_eq!(
            settings["modCollections"][&key][0]["modIds"],
            json!(["1.vpk", "2.vpk", "3.vpk"])
        );
        settings["modCollections"][&key] = json!([]);
        settings["mapDownloadGroups"][&key][0]["memberTitles"]["2"] =
            json!("Different campaign Part 1 of 2");
        auto_group(&mut settings, root, &mods);
        assert_eq!(settings["modCollections"][&key], json!([]));
    }
}
