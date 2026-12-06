use crate::{storage, Error, Result};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    io::{self, Read},
    net::{Ipv4Addr, ToSocketAddrs, UdpSocket},
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
}
impl Endpoint {
    pub fn parse(input: &str) -> Result<Self> {
        let mut text = input.trim();
        if text.len() > 300 {
            return Err(address_error());
        }
        if text
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("connect "))
        {
            text = text[8..].trim();
        }
        if text
            .get(..16)
            .is_some_and(|s| s.eq_ignore_ascii_case("steam://connect/"))
        {
            text = &text[16..];
        }
        text = text.trim_end_matches('/');
        let (host, port) = text.split_once(':').unwrap_or((text, "27015"));
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty()
            || host.len() > 253
            || !host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label.as_bytes()[0].is_ascii_alphanumeric()
                    && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
            || (host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && host.parse::<Ipv4Addr>().is_err())
        {
            return Err(address_error());
        }
        if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(address_error());
        }
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(address_error)?;
        Ok(Self { host, port })
    }
    fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}
fn address_error() -> Error {
    Error::new(
        "server_address_invalid",
        "请输入有效 IPv4 或域名:端口，端口范围为 1–65535。",
    )
}
fn label(p: &Value) -> Result<String> {
    let label = p["label"].as_str().unwrap_or_default().trim();
    if label.chars().count() > 80 {
        return Err(Error::new("server_label_invalid", "备注最多 80 个字符。"));
    }
    Ok(label.into())
}
fn game_port(p: &Value) -> Result<Value> {
    let port = &p["gamePort"];
    if port.is_null() || port == "" {
        return Ok(Value::Null);
    }
    let text = port
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| port.to_string());
    Ok(json!(Endpoint::parse(&format!("localhost:{text}"))?.port))
}

pub struct Servers {
    file: PathBuf,
    observations: HashMap<String, Value>,
}
impl Servers {
    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            observations: HashMap::new(),
        }
    }
    fn load(&self) -> Result<Value> {
        let data = storage::read_json(
            &self.file,
            json!({"version":1,"servers":[],"serverLayout":{"groups":[],"loose":[]}}),
        )?;
        if data["version"] != 1 {
            return Err(Error::new(
                "servers_invalid",
                "服务器列表版本有误；原文件已保留。",
            ));
        }
        let entries = data["servers"]
            .as_array()
            .filter(|s| s.len() <= 100)
            .ok_or_else(|| Error::new("servers_invalid", "服务器列表格式有误；原文件已保留。"))?;
        let mut ids = HashSet::new();
        let mut addresses = HashSet::new();
        for entry in entries {
            let id = entry["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::new("servers_invalid", "服务器 ID 缺失。"))?;
            let addr = Endpoint::parse(entry["addr"].as_str().unwrap_or_default())?.address();
            if !ids.insert(id) || !addresses.insert(addr) || !entry["favorite"].is_boolean() {
                return Err(Error::new(
                    "servers_invalid",
                    "服务器列表包含重复或无效记录；原文件已保留。",
                ));
            }
        }
        Ok(data)
    }
    fn snapshot(&self, data: &Value) -> Value {
        let rows: Vec<_> = data["servers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| {
                let mut view = empty_observation();
                if let Some(observation) =
                    row["id"].as_str().and_then(|id| self.observations.get(id))
                {
                    view = observation.clone();
                }
                view.as_object_mut()
                    .expect("observation is an object")
                    .extend(row.as_object().expect("validated entry").clone());
                if let Some(port) = row["gamePort"].as_u64() {
                    if view["status"] == "online" {
                        if let Ok(endpoint) =
                            Endpoint::parse(row["addr"].as_str().unwrap_or_default())
                        {
                            view["connectAddr"] = json!(format!("{}:{port}", endpoint.host));
                        }
                    }
                }
                let name = row["label"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| view["name"].as_str().filter(|s| !s.is_empty()))
                    .unwrap_or_else(|| row["addr"].as_str().unwrap_or_default())
                    .to_owned();
                view["name"] = json!(name);
                view
            })
            .collect();
        json!({"servers":rows,"serverLayout":data.get("serverLayout").cloned().unwrap_or_else(|| json!({"groups":[],"loose":[]}))})
    }
    pub fn call(&mut self, command: &str, p: &Value) -> Result<Value> {
        // The lock protects read-modify-write across multiple launcher instances.
        let _lock = storage::lock(&self.file)?;
        let mut data = self.load()?;
        let id = p["id"].as_str().unwrap_or_default();
        match command {
            "server-state" => return Ok(self.snapshot(&data)),
            "list-servers" => return Ok(self.snapshot(&data)["servers"].clone()),
            "query-servers" => {
                let requested = p["ids"].as_array();
                let entries: Vec<_> = data["servers"]
                    .as_array()
                    .expect("validated list")
                    .iter()
                    .filter(|e| requested.is_none_or(|ids| ids.contains(&e["id"])))
                    .cloned()
                    .collect();
                // A bounded group of workers prevents one slow endpoint blocking every query.
                for group in entries.chunks(6) {
                    let outcomes = std::thread::scope(|scope| {
                        let jobs: Vec<_> = group
                            .iter()
                            .map(|entry| scope.spawn(move || probe(entry)))
                            .collect();
                        jobs.into_iter()
                            .map(|job| {
                                job.join().unwrap_or_else(|_| {
                                    let mut v = empty_observation();
                                    v["status"] = json!("error");
                                    v
                                })
                            })
                            .collect::<Vec<_>>()
                    });
                    for (entry, observation) in group.iter().zip(outcomes) {
                        self.observations
                            .insert(entry["id"].as_str().unwrap_or_default().into(), observation);
                    }
                }
                return Ok(self.snapshot(&data)["servers"].clone());
            }
            "favorite-presence" => {
                let address = Endpoint::parse(p["addr"].as_str().unwrap_or_default())?.address();
                let entries = data["servers"].as_array_mut().expect("validated list");
                if let Some(existing) = entries.iter_mut().find(|e| e["addr"] == address) {
                    existing["favorite"] = json!(true);
                } else {
                    if entries.len() >= 100 {
                        return Err(Error::new("server_limit", "最多保存 100 个服务器。"));
                    }
                    entries.push(
                        json!({"id":uuid::Uuid::new_v4().to_string(),"addr":address,"label":"",
                        "gamePort":game_port(p)?,"favorite":true}),
                    );
                }
            }
            "add-server" => {
                let address = Endpoint::parse(p["address"].as_str().unwrap_or_default())?.address();
                let entries = data["servers"].as_array_mut().expect("validated list");
                if entries.iter().any(|e| e["addr"] == address) {
                    return Err(Error::new("server_exists", "这个地址已在列表中。"));
                }
                if entries.len() >= 100 {
                    return Err(Error::new("server_limit", "最多保存 100 个服务器。"));
                }
                entries.push(
                    json!({"id":uuid::Uuid::new_v4().to_string(),"addr":address,"label":label(p)?,
                    "gamePort":game_port(p)?,"favorite":false}),
                );
            }
            "favorite-server" | "update-server" => {
                let row = data["servers"]
                    .as_array_mut()
                    .expect("validated list")
                    .iter_mut()
                    .find(|e| e["id"] == id)
                    .ok_or_else(|| Error::new("server_missing", "服务器已从列表移除。"))?;
                if command == "favorite-server" {
                    row["favorite"] = json!(p["favorite"]
                        .as_bool()
                        .ok_or_else(|| Error::new("invalid_argument", "收藏需要布尔值。"))?);
                } else {
                    row["label"] = json!(label(p)?);
                    row["gamePort"] = game_port(p)?;
                }
            }
            "remove-server" => {
                data["servers"]
                    .as_array_mut()
                    .expect("validated list")
                    .retain(|e| e["id"] != id);
                self.observations.remove(id);
                if let Some(groups) = data["serverLayout"]["groups"].as_array_mut() {
                    for group in groups {
                        if let Some(ids) = group["serverIds"].as_array_mut() {
                            ids.retain(|e| e != id);
                        }
                    }
                }
                if let Some(ids) = data["serverLayout"]["loose"].as_array_mut() {
                    ids.retain(|e| e != id);
                }
            }
            "save-server-layout" => {
                validate_layout(&p["layout"])?;
                let current = data
                    .get("serverLayout")
                    .cloned()
                    .unwrap_or_else(|| json!({"groups":[],"loose":[]}));
                if let Some(expected) = p.get("expected") {
                    validate_layout(expected)?;
                    if *expected != current {
                        return Err(Error::new(
                            "server_layout_stale",
                            "服务器分类有新变化，请核对后重新保存。",
                        ));
                    }
                }
                let ids: HashSet<_> = data["servers"]
                    .as_array()
                    .expect("validated list")
                    .iter()
                    .map(|e| e["id"].clone())
                    .collect();
                let layout_ids = p["layout"]["groups"]
                    .as_array()
                    .expect("validated layout")
                    .iter()
                    .flat_map(|g| g["serverIds"].as_array().expect("validated ids").iter())
                    .chain(
                        p["layout"]["loose"]
                            .as_array()
                            .expect("validated loose")
                            .iter(),
                    );
                if layout_ids.into_iter().any(|id| !ids.contains(id)) {
                    return Err(Error::new(
                        "server_layout_stale",
                        "分类含有已移除的服务器。",
                    ));
                }
                data["serverLayout"] = p["layout"].clone();
            }
            _ => return Err(Error::new("unknown_command", command)),
        }
        storage::write_json(&self.file, &data)?;
        if command == "save-server-layout" {
            Ok(json!({"status":"saved"}))
        } else {
            Ok(self.snapshot(&data)["servers"].clone())
        }
    }
}

fn validate_layout(layout: &Value) -> Result<()> {
    let fail = || {
        Error::new(
            "server_layout_invalid",
            "分类需要唯一 ID、名称和有序服务器列表。",
        )
    };
    let groups = layout["groups"].as_array().ok_or_else(fail)?;
    let loose = layout["loose"].as_array().ok_or_else(fail)?;
    let mut group_ids = HashSet::new();
    let mut server_ids = HashSet::new();
    for group in groups {
        let id = group["id"]
            .as_str()
            .filter(|s| !s.is_empty() && *s != "loose")
            .ok_or_else(fail)?;
        if !group_ids.insert(id) || group["name"].as_str().is_none_or(|s| s.trim().is_empty()) {
            return Err(fail());
        }
        for id in group["serverIds"].as_array().ok_or_else(fail)? {
            let id = id.as_str().filter(|s| !s.is_empty()).ok_or_else(fail)?;
            if !server_ids.insert(id) {
                return Err(fail());
            }
        }
    }
    for id in loose {
        let id = id.as_str().filter(|s| !s.is_empty()).ok_or_else(fail)?;
        if !server_ids.insert(id) {
            return Err(fail());
        }
    }
    Ok(())
}

fn empty_observation() -> Value {
    json!({"name":"","map":"","mode":"未知","modeId":"","players":null,"maxPlayers":null,"bots":null,
        "ping":null,"playerList":null,"tags":[],"vac":null,"password":null,"status":"unqueried",
        "checkedAt":null,"lastSeen":null,"error":"","connectAddr":null})
}

struct Packet<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Packet<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self.at.checked_add(n).ok_or_else(packet_error)?;
        let bytes = self.bytes.get(self.at..end).ok_or_else(packet_error)?;
        self.at = end;
        Ok(bytes)
    }
    fn byte(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn word(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().map_err(|_| packet_error())?,
        ))
    }
    fn text(&mut self) -> io::Result<String> {
        let n = self
            .bytes
            .get(self.at..)
            .ok_or_else(packet_error)?
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(packet_error)?;
        let s = String::from_utf8_lossy(self.take(n)?)
            .chars()
            .filter(|c| !c.is_control())
            .take(256)
            .collect();
        self.take(1)?;
        Ok(s)
    }
}
fn packet_error() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "A2S 响应格式有误")
}

fn receive(socket: &UdpSocket) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut packets = HashMap::<u8, Vec<u8>>::new();
    let mut identity = None;
    let mut expected = 0;
    let mut compression = None;
    loop {
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "A2S split timeout"));
        }
        let mut bytes = vec![0; 65536];
        let size = socket.recv(&mut bytes)?;
        bytes.truncate(size);
        if bytes.get(..4) == Some(&[255; 4]) {
            return Ok(bytes);
        }
        if bytes.get(..4) != Some(&[254, 255, 255, 255]) {
            return Err(packet_error());
        }
        let mut p = Packet::new(&bytes[4..]);
        let id = u32::from_le_bytes(p.take(4)?.try_into().map_err(|_| packet_error())?);
        if identity.is_some_and(|old| old != id) {
            return Err(packet_error());
        }
        identity = Some(id);
        let total = p.byte()?;
        let index = p.byte()?;
        if total == 0 || total > 64 || index >= total || expected != 0 && expected != total {
            return Err(packet_error());
        }
        expected = total;
        p.word()?;
        if id & 0x80000000 != 0 && index == 0 {
            let length = u32::from_le_bytes(p.take(4)?.try_into().map_err(|_| packet_error())?);
            let crc = u32::from_le_bytes(p.take(4)?.try_into().map_err(|_| packet_error())?);
            if length > 1024 * 1024 {
                return Err(packet_error());
            }
            compression = Some((length, crc));
        }
        packets.insert(index, bytes[4 + p.at..].to_vec());
        if packets.len() == usize::from(total) {
            let joined: Vec<u8> = (0..total)
                .flat_map(|i| packets.remove(&i).unwrap_or_default())
                .collect();
            if id & 0x80000000 == 0 {
                return Ok(joined);
            }
            let (length, crc) = compression.ok_or_else(packet_error)?;
            let decoder = bzip2::read::BzDecoder::new(joined.as_slice());
            let mut output = Vec::new();
            decoder.take(1024 * 1024 + 1).read_to_end(&mut output)?;
            if output.len() != length as usize || crc32fast::hash(&output) != crc {
                return Err(packet_error());
            }
            return Ok(output);
        }
    }
}

fn exchange(socket: &UdpSocket, payload: &[u8], response: u8) -> io::Result<Vec<u8>> {
    let mut request = vec![255; 4];
    request.extend_from_slice(payload);
    for _ in 0..2 {
        socket.send(&request)?;
        let bytes = receive(socket)?;
        if bytes.get(..4) != Some(&[255; 4]) {
            return Err(packet_error());
        }
        if bytes.get(4) == Some(&b'A') {
            let challenge = bytes.get(5..9).ok_or_else(packet_error)?;
            request.truncate(4 + payload.len());
            // Player/rules requests already end with the placeholder challenge.
            if payload.first().is_some_and(|c| *c == b'U' || *c == b'V') {
                request.truncate(5);
            }
            request.extend_from_slice(challenge);
        } else if bytes.get(4) == Some(&response) {
            return Ok(bytes[5..].to_vec());
        } else {
            return Err(packet_error());
        }
    }
    Err(packet_error())
}

pub(crate) fn probe(entry: &Value) -> Value {
    let mut view = empty_observation();
    let now = chrono::Utc::now().to_rfc3339();
    view["checkedAt"] = json!(now);
    let result = (|| -> io::Result<Value> {
        let endpoint = Endpoint::parse(entry["addr"].as_str().unwrap_or_default())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let peer = (endpoint.host.as_str(), endpoint.port)
            .to_socket_addrs()?
            .find(|s| s.is_ipv4())
            .ok_or_else(packet_error)?;
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        socket.set_read_timeout(Some(Duration::from_millis(1500)))?;
        socket.connect(peer)?;
        let started = Instant::now();
        let bytes = exchange(&socket, b"TSource Engine Query\0", b'I')?;
        let ping = started.elapsed().as_millis() as u64;
        let mut info = parse_info(&bytes, entry, &now, ping)?;
        if info["status"] != "online" {
            return Ok(info);
        }
        // Player and rules packets are optional; info stays usable if either is disabled.
        if let Ok(bytes) = exchange(&socket, &[b'U', 255, 255, 255, 255], b'D') {
            if let Ok(players) = parse_players(&bytes) {
                info["playerList"] = players;
            }
        }
        if let Ok(bytes) = exchange(&socket, &[b'V', 255, 255, 255, 255], b'E') {
            if let Ok(rules) = parse_rules(&bytes) {
                if let Some(mode) = rules.get("mp_gamemode") {
                    info["modeId"] = json!(mode);
                    info["mode"] = json!(match mode.as_str() {
                        "coop" => "战役",
                        "realism" => "写实",
                        "versus" => "对抗",
                        "survival" => "生存",
                        "scavenge" => "清道夫",
                        _ => "自定义",
                    });
                }
            }
        }
        Ok(info)
    })();
    match result {
        Ok(result) => result,
        Err(error) => {
            let timeout = matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            );
            view["status"] = json!(if timeout { "timeout" } else { "error" });
            view["error"] = json!(if timeout {
                "A2S 查询超时，请检查查询端口或稍后重试。".into()
            } else {
                error.to_string()
            });
            view
        }
    }
}

fn parse_players(bytes: &[u8]) -> io::Result<Value> {
    let mut p = Packet::new(bytes);
    let count = p.byte()?;
    let mut players = Vec::new();
    for _ in 0..count {
        p.byte()?;
        let name = p.text()?;
        let score = i32::from_le_bytes(p.take(4)?.try_into().map_err(|_| packet_error())?);
        let seconds = f32::from_le_bytes(p.take(4)?.try_into().map_err(|_| packet_error())?);
        players.push(json!({"name":name,"score":score,"seconds":if seconds.is_finite(){seconds.max(0.0)}else{0.0}}));
    }
    Ok(json!(players))
}
fn parse_rules(bytes: &[u8]) -> io::Result<HashMap<String, String>> {
    let mut p = Packet::new(bytes);
    let count = p.word()?;
    if count > 4096 {
        return Err(packet_error());
    }
    let mut rules = HashMap::new();
    for _ in 0..count {
        rules.insert(p.text()?, p.text()?);
    }
    Ok(rules)
}

fn parse_info(bytes: &[u8], entry: &Value, now: &str, ping: u64) -> io::Result<Value> {
    let mut p = Packet::new(bytes);
    p.byte()?;
    let name = p.text()?;
    let map = p.text()?;
    p.text()?;
    p.text()?;
    let app = p.word()?;
    let mut view = empty_observation();
    view["checkedAt"] = json!(now);
    if app != 550 {
        view["status"] = json!("wrong-game");
        view["error"] = json!(format!("响应的游戏 AppID 为 {app}，请确认 L4D2 查询端口。"));
        return Ok(view);
    }
    let players = p.byte()?;
    let max_players = p.byte()?;
    let bots = p.byte()?;
    p.byte()?;
    p.byte()?;
    let password = p.byte()? != 0;
    let vac = p.byte()? != 0;
    p.text()?;
    let edf = if p.at < bytes.len() { p.byte()? } else { 0 };
    let mut port = Endpoint::parse(entry["addr"].as_str().unwrap_or_default())
        .map_err(|_| packet_error())?
        .port;
    if edf & 0x80 != 0 {
        port = p.word()?;
    }
    if edf & 0x10 != 0 {
        p.take(8)?;
    }
    if edf & 0x40 != 0 {
        p.word()?;
        p.text()?;
    }
    let tags = if edf & 0x20 != 0 {
        p.text()?.split(',').take(64).map(str::to_owned).collect()
    } else {
        Vec::<String>::new()
    };
    let mode = tags.iter().find_map(|s| match s.as_str() {
        "coop" => Some(("coop", "战役")),
        "realism" => Some(("realism", "写实")),
        "versus" => Some(("versus", "对抗")),
        "survival" => Some(("survival", "生存")),
        "scavenge" => Some(("scavenge", "清道夫")),
        _ => None,
    });
    let endpoint =
        Endpoint::parse(entry["addr"].as_str().unwrap_or_default()).map_err(|_| packet_error())?;
    let connect_port = entry["gamePort"].as_u64().unwrap_or(u64::from(port));
    let (mode_id, mode) = mode.unwrap_or(("", "未知"));
    Ok(
        json!({"name":name,"map":map,"mode":mode,"modeId":mode_id,"players":players,"maxPlayers":max_players,
        "bots":bots,"ping":ping,"playerList":if players==0 {json!([])}else{Value::Null},"tags":tags,
        "vac":vac,"password":password,"status":"online","checkedAt":now,"lastSeen":now,"error":"",
        "connectAddr":format!("{}:{connect_port}",endpoint.host)}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_console_and_invalid_endpoints() {
        assert_eq!(
            Endpoint::parse("connect EXAMPLE.com:27016")
                .unwrap()
                .address(),
            "example.com:27016"
        );
        for value in [
            "x;quit",
            "example.com:0",
            "1.2.3.999",
            "user@host:27015",
            "host:65536",
            "host:27015/path",
            "-host",
        ] {
            assert!(Endpoint::parse(value).is_err(), "{value}");
        }
    }
    #[test]
    fn preserves_existing_data_and_rejects_stale_layout() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("servers.json");
        let mut service = Servers::new(file.clone());
        let added = service
            .call(
                "add-server",
                &json!({"address":"example.com","label":"常玩"}),
            )
            .unwrap();
        let id = added[0]["id"].clone();
        let layout =
            json!({"groups":[{"id":"campaign","name":"战役","serverIds":[id]}],"loose":[]});
        service
            .call("save-server-layout", &json!({"layout":layout}))
            .unwrap();
        assert_eq!(
            service
                .call(
                    "save-server-layout",
                    &json!({"layout":{"groups":[],"loose":[]},"expected":{"groups":[],"loose":[]}})
                )
                .unwrap_err()
                .code,
            "server_layout_stale"
        );
        service
            .call("favorite-server", &json!({"id":id,"favorite":true}))
            .unwrap();
        assert_eq!(
            service.call("list-servers", &json!({})).unwrap()[0]["favorite"],
            true
        );
        service.call("remove-server", &json!({"id":id})).unwrap();
        assert_eq!(
            service.call("server-state", &json!({})).unwrap()["serverLayout"]["groups"][0]
                ["serverIds"],
            json!([])
        );
        std::fs::write(&file, b"{broken").unwrap();
        assert!(service
            .call("add-server", &json!({"address":"other.example"}))
            .is_err());
        assert_eq!(std::fs::read(file).unwrap(), b"{broken");
    }
    #[test]
    fn rejects_truncated_packets() {
        assert!(parse_info(&[17, 1, 2], &json!({"addr":"127.0.0.1:27015"}), "now", 1).is_err());
    }
    #[test]
    fn challenge_round_trip_and_player_rows() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let peer = server.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            let mut bytes = [0; 128];
            let (_, client) = server.recv_from(&mut bytes).unwrap();
            assert_eq!(&bytes[..5], &[255, 255, 255, 255, b'U']);
            server
                .send_to(&[255, 255, 255, 255, b'A', 1, 2, 3, 4], client)
                .unwrap();
            let (n, client) = server.recv_from(&mut bytes).unwrap();
            assert_eq!(&bytes[..n], &[255, 255, 255, 255, b'U', 1, 2, 3, 4]);
            let mut packet = vec![255, 255, 255, 255, b'D', 1, 0];
            packet.extend_from_slice(b"Survivor\0");
            packet.extend_from_slice(&(-7i32).to_le_bytes());
            packet.extend_from_slice(&12.5f32.to_le_bytes());
            server.send_to(&packet, client).unwrap();
        });
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client.connect(peer).unwrap();
        let bytes = exchange(&client, &[b'U', 255, 255, 255, 255], b'D').unwrap();
        assert_eq!(
            parse_players(&bytes).unwrap(),
            json!([{"name":"Survivor","score":-7,"seconds":12.5}])
        );
        worker.join().unwrap();
    }
}
