use super::*;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

const IMG: &str = "7cd084941338484aae1ad9425b84077c";
const SUB: &str = "4932caff0ff746eab6f01bf08b70ac45";
const BV: &str = "BV17x411w7KC";
fn ok(data: Value) -> String {
    json!({"code":0,"data":data}).to_string()
}
fn search_data() -> Value {
    json!({"numResults":31,"numPages":2,"result":[{
        "bvid":BV,"title":"<em>武器</em> &amp; &#x4e2d; &copy;","author":"作者","mid":42,
        "duration":"4:32","play":100,"favorites":3,"video_review":4,"pubdate":1700000000,
        "pic":"//i0.hdslb.com/test.jpg","description":"下载：https://example.com/?x=1&amp;y=2<br>提取码 abcd",
        "tag":"MOD,求生之路2"
    }]})
}
fn default_response(path: &str) -> String {
    match path.split('?').next().unwrap() {
        "/x/frontend/finger/spi" => ok(json!({"b_3":"anon-device-3","b_4":"anon-device-4=="})),
        "/x/web-interface/nav" => json!({"code":-101,"data":{"wbi_img":{
            "img_url":format!("https://i0.hdslb.com/bfs/wbi/{IMG}.png"),
            "sub_url":format!("https://i0.hdslb.com/bfs/wbi/{SUB}.png")
        }}})
        .to_string(),
        "/x/web-interface/wbi/search/type" => ok(search_data()),
        "/x/web-interface/view" => ok(
            json!({"bvid":BV,"aid":170001,"title":"视频","pic":"//i0.hdslb.com/test.jpg",
            "owner":{"name":"作者","mid":42},"duration":272,"pubdate":1700000000,
            "stat":{"view":100,"favorite":3,"danmaku":4},"desc":"简介",
            "desc_v2":[{"raw_text":"来源 "},{"type":2,"raw_text":"作者"},{"raw_text":"\nhttps://example.com/?x=1&y=2"}]}),
        ),
        "/x/v2/reply/main" => ok(
            json!({"top":{"upper":{"content":{"message":"下载 https://example.com/file?pwd=abcd"}}}}),
        ),
        _ => panic!("unexpected path {path}"),
    }
}
struct Fixture {
    service: Arc<Bilibili>,
    directory: tempfile::TempDir,
    calls: Arc<Mutex<Vec<(String, Instant)>>>,
    stopped: Arc<AtomicBool>,
    server: Option<thread::JoinHandle<()>>,
}
impl Fixture {
    fn new(
        mut handler: impl FnMut(&str, usize) -> Option<(u16, String, String)> + Send + 'static,
    ) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let stopped = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let stop = stopped.clone();
        let records = calls.clone();
        let server = thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let (mut socket, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(e) => panic!("{e}"),
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0; 2048];
                while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = match socket.read(&mut buffer) {
                        Ok(n) => n,
                        Err(_) => break,
                    };
                    if n == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&buffer[..n]);
                    assert!(bytes.len() < 16_384);
                }
                if !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                    continue;
                }
                let request = String::from_utf8(bytes).unwrap();
                let path = request.split_whitespace().nth(1).unwrap();
                let number = {
                    let mut calls = records.lock().unwrap();
                    calls.push((request.clone(), Instant::now()));
                    calls.len()
                };
                let (status, headers, body) = handler(path, number)
                    .unwrap_or_else(|| (200, String::new(), default_response(path)));
                let response = format!("HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}", body.len());
                let _ = socket.write_all(response.as_bytes());
            }
        });
        let mut service = Bilibili::new(directory.path().join("bilibili-anonymous.json"));
        service.api_origin = address.clone();
        service.short_origin = Some(address);
        service.gate = Arc::new(Gate {
            last: AsyncMutex::new(None),
            interval: Duration::from_millis(5),
        });
        Self {
            service: Arc::new(service),
            directory,
            calls,
            stopped,
            server: Some(server),
        }
    }
    fn search(&self) -> Result<Value> {
        self.service.call(
            "bilibili-search",
            &json!({"keyword":"mod"}),
            &Context::default(),
        )
    }
    fn detail(&self, id: &str) -> Result<Value> {
        self.service
            .call("bilibili-detail", &json!({"id":id}), &Context::default())
    }
    fn requests(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(request, _)| request.clone())
            .collect()
    }
    fn occurrences(&self, path: &str) -> usize {
        self.requests().iter().filter(|s| s.contains(path)).count()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        let result = self.server.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}

#[test]
fn signatures_text_identifiers_and_query_validation() {
    let params = BTreeMap::from([
        ("foo".into(), "114".into()),
        ("bar".into(), "514".into()),
        ("zab".into(), "1919810".into()),
    ]);
    assert_eq!(
        sign_wbi(&params, IMG, SUB, 1702204169).unwrap(),
        "bar=514&foo=114&wts=1702204169&zab=1919810&w_rid=8f6f2b5b3d485fe1886cec6a0be8c5d4"
    );
    let signed = sign_wbi(
        &BTreeMap::from([("keyword".into(), "中文 mod!'()*".into())]),
        IMG,
        SUB,
        1702204169,
    )
    .unwrap();
    assert!(signed.starts_with("keyword=%E4%B8%AD%E6%96%87%20mod&"));
    assert_eq!(
        plain_text(&json!(
            "<em>武器</em> &amp; &#20013; &copy;<br>x<!--隐藏--></p>"
        )),
        "武器 & 中 ©\nx"
    );
    for id in [
        BV.into(),
        format!("https://www.bilibili.com/video/{BV}/?p=2"),
        format!("m.bilibili.com/video/{BV}"),
    ] {
        assert_eq!(video_ref(&id).unwrap().key, BV);
    }
    assert_eq!(video_ref("AV170001").unwrap().key, "av170001");
    for id in [
        "",
        "av0",
        "av9007199254740992",
        "BVbad",
        "https://bilibili.com.evil/video/BV17x411w7KC",
        "http://127.0.0.1/",
        "file:///etc/passwd",
        "https://user:pass@b23.tv/a",
        "https://b23.tv:8888/a",
        "https://b23.tv/a/b",
        "https://b23.tv/a//",
    ] {
        assert_eq!(video_ref(id).unwrap_err().code, "bilibili_not_found");
    }
    for p in [
        json!({"keyword":""}),
        json!({"keyword":"mod","page":51}),
        json!({"keyword":"mod","page":1.5}),
        json!({"keyword":"文".repeat(101)}),
        json!({"keyword":"mod","order":"bad"}),
    ] {
        assert_eq!(search_query(&p).unwrap_err().code, "invalid_argument");
    }
    assert!(search_query(&json!({"keyword":"😀".repeat(100)})).is_ok());
}

#[test]
fn anonymous_search_coalesces_and_expires_only_the_search_cache() {
    let f = Fixture::new(|_, _| None);
    let service = f.service.clone();
    let first = thread::spawn(move || {
        service
            .call(
                "bilibili-search",
                &json!({"keyword":"mod"}),
                &Context::default(),
            )
            .unwrap()
    });
    let same = f.search().unwrap();
    assert_eq!(first.join().unwrap(), same);
    assert_eq!(f.requests().len(), 3);
    let item = &same["items"][0];
    assert_eq!(item["title"], "武器 & 中 ©");
    assert_eq!(
        item["description"],
        "下载：https://example.com/?x=1&y=2\n提取码 abcd"
    );
    assert_eq!(item["pubdate"], "2023-11-14T22:13:20.000Z");
    assert_eq!(item["tags"], json!(["MOD", "求生之路2"]));
    for (index, request) in f.requests().iter().enumerate() {
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("referer: https://search.bilibili.com/"));
        assert!(request.contains("Chrome/"));
        assert!(!lower.contains("sessdata") && !lower.contains("bili_jct"));
        if index > 0 {
            assert!(request.contains("buvid3=anon-device-3; buvid4=anon-device-4=="));
        }
    }
    assert_eq!(f.search().unwrap(), same);
    assert_eq!(f.requests().len(), 3);
    {
        let mut state = f.service.state.blocking_lock();
        state.cache.front_mut().unwrap().1 = Instant::now() - SEARCH_TTL - Duration::from_secs(1);
    }
    assert_eq!(f.search().unwrap(), same);
    assert_eq!(f.requests().len(), 4);
    assert_eq!(f.occurrences("/nav"), 1);
    let saved: Value = serde_json::from_slice(
        &std::fs::read(f.directory.path().join("bilibili-anonymous.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved.as_object().unwrap().len(), 2);
}

#[test]
fn device_cookie_file_never_sends_or_retains_login_fields() {
    let f = Fixture::new(|_, _| None);
    storage::write_json(&f.service.cookie_file, &json!({"buvid3":"device3","buvid4":"device4","SESSDATA":"login","bili_jct":"csrf","DedeUserID":"user"})).unwrap();
    f.search().unwrap();
    assert_eq!(f.occurrences("/spi"), 0);
    for request in f.requests() {
        assert!(request.contains("buvid3=device3; buvid4=device4"));
        assert!(
            !request.contains("SESSDATA")
                && !request.contains("bili_jct")
                && !request.contains("DedeUserID")
        );
    }
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&f.service.cookie_file).unwrap()).unwrap();
    assert_eq!(saved, json!({"buvid3":"device3","buvid4":"device4"}));
}

#[test]
fn pending_failure_is_shared_and_canceling_a_waiter_keeps_the_leader_alive() {
    for cancel_waiter in [false, true] {
        let release = Arc::new(AtomicBool::new(false));
        let released = release.clone();
        let f = Fixture::new(move |path, _| {
            if path.contains("/wbi/search/") {
                while !released.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(2));
                }
                if !cancel_waiter {
                    return Some((200, String::new(), json!({"code":-412}).to_string()));
                }
            }
            None
        });
        let service = f.service.clone();
        let leader = thread::spawn(move || {
            service.call(
                "bilibili-search",
                &json!({"keyword":"mod"}),
                &Context::default(),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while f.occurrences("/wbi/search/") == 0 {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
        let ctx = Context::default();
        let cancelled = ctx.cancelled.clone();
        let service = f.service.clone();
        let waiter =
            thread::spawn(move || service.call("bilibili-search", &json!({"keyword":"mod"}), &ctx));
        while !f
            .service
            .pending
            .lock()
            .unwrap()
            .values()
            .any(|s| s.receiver_count() > 0)
        {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
        if cancel_waiter {
            cancelled.store(true, Ordering::Release);
            assert_eq!(
                waiter.join().unwrap().unwrap_err().code,
                "operation_canceled"
            );
            release.store(true, Ordering::Release);
            assert!(leader.join().unwrap().is_ok());
        } else {
            release.store(true, Ordering::Release);
            assert_eq!(leader.join().unwrap().unwrap_err().code, "bilibili_blocked");
            assert_eq!(waiter.join().unwrap().unwrap_err().code, "bilibili_blocked");
        }
        assert_eq!(f.occurrences("/wbi/search/"), 1);
        assert!(f.service.pending.lock().unwrap().is_empty());
    }
}

#[test]
fn detail_aliases_short_redirects_and_optional_comments() {
    let f = Fixture::new(|path, _| {
        (path == "/short").then(|| {
            (
                302,
                format!("Location: https://www.bilibili.com/video/{BV}?p=2\r\n"),
                String::new(),
            )
        })
    });
    let result = f.detail("b23.tv/short").unwrap();
    assert_eq!(result["duration"], "4:32");
    assert_eq!(
        result["description"],
        "来源 @作者 \nhttps://example.com/?x=1&y=2"
    );
    assert_eq!(
        result["pinnedComment"],
        "下载 https://example.com/file?pwd=abcd"
    );
    assert_eq!(f.detail(BV).unwrap(), result);
    assert_eq!(f.detail("av170001").unwrap(), result);
    assert_eq!(f.detail("b23.tv/short").unwrap(), result);
    assert_eq!(f.requests().len(), 4);
    assert!(!f.requests()[0].to_ascii_lowercase().contains("cookie:"));
    assert_eq!(f.occurrences("GET /video/"), 0);
    let no_comments = Fixture::new(|path, _| {
        path.contains("/reply/")
            .then(|| (412, String::new(), String::new()))
    });
    assert!(no_comments
        .detail(BV)
        .unwrap()
        .get("pinnedComment")
        .is_none());
    for target in [
        "http://127.0.0.1/private",
        "https://bilibili.com.evil/video/BV17x411w7KC",
        "https://b23.tv/second",
        "https://user@bilibili.com/video/BV17x411w7KC",
    ] {
        let f =
            Fixture::new(move |_, _| Some((302, format!("Location: {target}\r\n"), String::new())));
        assert_eq!(
            f.detail("b23.tv/short").unwrap_err().code,
            "bilibili_not_found"
        );
        assert_eq!(f.requests().len(), 1);
    }
}

#[test]
fn signing_blocks_refresh_once_and_failure_does_not_poison_cache() {
    for block in [
        json!({"code":-352}),
        json!({"code":-403}),
        json!({"code":0,"data":{"v_voucher":"challenge"}}),
    ] {
        let mut attempts = 0;
        let f = Fixture::new(move |path, _| {
            if path.contains("/wbi/search/") {
                attempts += 1;
                if attempts <= 2 {
                    return Some((200, String::new(), block.to_string()));
                }
            }
            None
        });
        assert_eq!(f.search().unwrap_err().code, "bilibili_blocked");
        assert_eq!(f.occurrences("/nav"), 2);
        assert_eq!(f.occurrences("/wbi/search/"), 2);
        assert_eq!(f.search().unwrap()["items"].as_array().unwrap().len(), 1);
        assert_eq!(f.occurrences("/wbi/search/"), 3);
    }
    for status in [403, 412, 429] {
        let f = Fixture::new(move |_, _| Some((status, String::new(), String::new())));
        assert_eq!(f.search().unwrap_err().code, "bilibili_blocked");
        assert_eq!(f.requests().len(), 1);
    }
    let f = Fixture::new(|_, _| Some((200, String::new(), json!({"code":-412}).to_string())));
    assert_eq!(f.search().unwrap_err().code, "bilibili_blocked");
    assert_eq!(f.requests().len(), 1);
}

#[test]
fn malformed_responses_are_bounded_and_video_absence_is_classified() {
    for body in [
        "not json".into(),
        json!({"code":"0"}).to_string(),
        " ".repeat(BODY_LIMIT + 1),
    ] {
        let f = Fixture::new(move |_, _| Some((200, String::new(), body.clone())));
        assert_eq!(f.search().unwrap_err().code, "bilibili_response");
    }
    for data in [
        json!({"numResults":1}),
        json!({"numResults":1,"result":{}}),
        json!({"numResults":"nan","result":[]}),
        json!({"numResults":1,"result":[{"bvid":"invalid"}]}),
    ] {
        let f = Fixture::new(move |path, _| {
            path.contains("/wbi/search/")
                .then(|| (200, String::new(), ok(data.clone())))
        });
        assert_eq!(f.search().unwrap_err().code, "bilibili_response");
    }
    for code in [-404, 62002, 62004, 62012] {
        let f = Fixture::new(move |path, _| {
            path.contains("/view")
                .then(|| (200, String::new(), json!({"code":code}).to_string()))
        });
        assert_eq!(f.detail(BV).unwrap_err().code, "bilibili_not_found");
    }
    let mut state = State::default();
    for index in 0..120 {
        state.remember(index.to_string(), json!(index), DETAIL_TTL);
    }
    assert_eq!(state.cache.len(), 100);
    assert!(state.cached("0").is_none());
}

#[test]
fn canceled_request_releases_pending_state_and_queued_request_can_retry() {
    let f = Fixture::new(|_, number| {
        if number == 1 {
            thread::sleep(Duration::from_millis(200));
        }
        None
    });
    let ctx = Context::default();
    let cancel = ctx.cancelled.clone();
    let service = f.service.clone();
    let worker =
        thread::spawn(move || service.call("bilibili-search", &json!({"keyword":"mod"}), &ctx));
    let deadline = Instant::now() + Duration::from_secs(2);
    while f.requests().is_empty() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    cancel.store(true, Ordering::Release);
    assert_eq!(
        worker.join().unwrap().unwrap_err().code,
        "operation_canceled"
    );
    assert!(f.service.pending.lock().unwrap().is_empty());
    assert!(f.service.state.try_lock().is_ok());
    assert_eq!(f.search().unwrap()["items"].as_array().unwrap().len(), 1);
}

#[test]
fn shared_request_gate_waits_from_completion_and_cancellation_keeps_the_gap() {
    let f = Fixture::new(|_, number| {
        if number == 1 {
            thread::sleep(Duration::from_millis(60));
        }
        None
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let gate = Arc::new(Gate {
        last: AsyncMutex::new(None),
        interval: Duration::from_millis(50),
    });
    let state = State::default();
    let mut other = Bilibili::new(f.directory.path().join("other.json"));
    other.api_origin = f.service.api_origin.clone();
    other.gate = gate.clone();
    let mut first = Bilibili::new(f.directory.path().join("first.json"));
    first.gate = gate;
    runtime.block_on(async {
        let client = Client::builder().no_proxy().build().unwrap();
        let address = format!("{}/x/frontend/finger/spi", f.service.api_origin);
        first
            .request(&client, &state, &address, false, true)
            .await
            .unwrap();
        other
            .request(&client, &state, &address, false, true)
            .await
            .unwrap();
        let cancel = Context::default();
        cancel.cancelled.store(true, Ordering::Release);
        assert_eq!(
            cancellable(
                first.request(&client, &state, &address, false, true),
                &cancel
            )
            .await
            .unwrap_err()
            .code,
            "operation_canceled"
        );
    });
    let calls = f.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls[1].1.duration_since(calls[0].1) >= Duration::from_millis(110));
}
