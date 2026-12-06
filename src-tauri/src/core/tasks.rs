use crate::{service::Service, storage, Context, Error, Result};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, Weak},
    time::{Duration, Instant},
};

pub struct Bandwidth(Mutex<Credit>);
struct Credit {
    rate: u64,
    credit: f64,
    at: Instant,
    queue: VecDeque<String>,
}
impl Default for Bandwidth {
    fn default() -> Self {
        Self(Mutex::new(Credit {
            rate: 0,
            credit: 0.0,
            at: Instant::now(),
            queue: VecDeque::new(),
        }))
    }
}
impl Bandwidth {
    fn accrue(c: &mut Credit) {
        c.credit = (c.credit + c.at.elapsed().as_secs_f64() * c.rate as f64)
            .min((c.rate / 10).max(1) as f64);
        c.at = Instant::now();
    }
    pub(crate) fn set(&self, rate: u64) -> Result<()> {
        let mut c = self
            .0
            .lock()
            .map_err(|_| Error::new("service_poisoned", "下载限速需要重启。"))?;
        Self::accrue(&mut c);
        c.rate = rate;
        c.credit = c.credit.min((rate / 10).max(1) as f64);
        Ok(())
    }
    pub async fn take(&self, max: usize, ctx: &Context) -> Result<usize> {
        let id = uuid::Uuid::new_v4().to_string();
        self.0
            .lock()
            .map_err(|_| Error::new("service_poisoned", "下载限速需要重启。"))?
            .queue
            .push_back(id.clone());
        struct Waiting<'a>(&'a Bandwidth, String);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                if let Ok(mut c) = self.0 .0.lock() {
                    c.queue.retain(|s| s != &self.1);
                }
            }
        }
        let _waiting = Waiting(self, id.clone());
        loop {
            ctx.check()?;
            {
                let mut c = self
                    .0
                    .lock()
                    .map_err(|_| Error::new("service_poisoned", "下载限速需要重启。"))?;
                Self::accrue(&mut c);
                let bytes = max.min(256 * 1024).min(if c.rate == 0 {
                    usize::MAX
                } else {
                    (c.rate / 10).max(1) as usize
                });
                if c.queue.front() == Some(&id) && (c.rate == 0 || c.credit >= bytes as f64) {
                    if c.rate != 0 {
                        c.credit -= bytes as f64;
                    }
                    c.queue.pop_front();
                    return Ok(bytes);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
struct Records {
    tasks: Vec<Value>,
    live: HashMap<String, Context>,
    settings: Value,
    stopping: bool,
}
pub(super) struct Tasks {
    file: PathBuf,
    settings_file: PathBuf,
    state: Mutex<Records>,
    ended: Condvar,
    pub rate: Arc<Bandwidth>,
    service: Mutex<Weak<Service>>,
}
fn terminal(s: &str) -> bool {
    ["done", "failed", "canceled"].contains(&s)
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
fn view(r: &Value) -> Value {
    let mut v = r.clone();
    v.as_object_mut().expect("task").remove("request");
    v["pausable"] = json!(
        ["download", "extract"].contains(&r["kind"].as_str().unwrap_or_default())
            && r["cancelable"] == true
            && ["queued", "running"].contains(&r["state"].as_str().unwrap_or_default())
    );
    v["resumable"] = json!(false);
    if r["request"]["favoriteId"].is_string() {
        v["favoriteImport"] = json!(true);
    }
    if r["kind"] == "download" {
        let gm = r["request"]["source"] == "gamemaps";
        v["source"] = json!(if gm { "gamemaps" } else { "workshop" });
        v[if gm { "sourceId" } else { "workshopId" }] = r["request"]["id"].clone();
    }
    v
}
fn settings(p: &Value, base: &Value) -> Result<Value> {
    let object = p
        .as_object()
        .filter(|o| {
            o.keys()
                .all(|k| ["maxConcurrent", "speedLimit"].contains(&k.as_str()))
        })
        .ok_or_else(|| Error::new("invalid_argument", "请检查下载设置字段。"))?;
    let mut v = base.clone();
    for (k, x) in object {
        v[k] = x.clone();
    }
    if !v["maxConcurrent"]
        .as_u64()
        .is_some_and(|n| (1..=4).contains(&n))
        || !v["speedLimit"]
            .as_u64()
            .is_some_and(|n| n <= 9_007_199_254_740_991)
    {
        return Err(Error::new(
            "invalid_argument",
            "同时任务数为 1–4，限速为非负整数。",
        ));
    }
    Ok(v)
}
impl Tasks {
    pub fn new(directory: PathBuf) -> Result<Self> {
        let file = directory.join("tasks.json");
        let data = storage::read_json(&file, json!({"version":1,"tasks":[]}))?;
        if data["version"] != 1 {
            return Err(Error::new("tasks_invalid", "任务记录格式需要检查。"));
        }
        let mut tasks = data["tasks"]
            .as_array()
            .cloned()
            .ok_or_else(|| Error::new("tasks_invalid", "任务记录格式需要检查。"))?;
        for task in &mut tasks {
            if uuid::Uuid::parse_str(task["taskId"].as_str().unwrap_or_default()).is_err()
                || !task["request"].is_object()
            {
                return Err(Error::new("tasks_invalid", "任务记录需要检查。"));
            }
            if !terminal(task["state"].as_str().unwrap_or_default()) && task["state"] != "paused" {
                task["state"] = json!("failed");
                task["error"] =
                    json!({"code":"task_interrupted","message":"上次退出时任务中断，可重试。"});
                task["finishedAt"] = json!(now());
                task["cancelable"] = json!(false);
            }
        }
        let settings_file = directory.join("download-settings.json");
        let defaults = json!({"maxConcurrent":2,"speedLimit":0});
        let settings = settings(
            &storage::read_json(&settings_file, defaults.clone())?,
            &defaults,
        )?;
        let rate = Arc::new(Bandwidth::default());
        rate.set(settings["speedLimit"].as_u64().unwrap())?;
        let result = Self {
            file,
            settings_file,
            state: Mutex::new(Records {
                tasks,
                settings,
                live: HashMap::new(),
                stopping: false,
            }),
            ended: Condvar::new(),
            rate,
            service: Mutex::new(Weak::new()),
        };
        let state = result
            .state
            .lock()
            .map_err(|_| Error::new("service_poisoned", "任务服务需要重启。"))?;
        result.save(&state)?;
        drop(state);
        Ok(result)
    }
    pub fn attach(&self, service: Weak<Service>) {
        *self.service.lock().expect("service") = service;
    }
    fn service(&self) -> Option<Arc<Service>> {
        self.service.lock().ok()?.upgrade()
    }
    fn weak(&self) -> Weak<Service> {
        self.service.lock().expect("service").clone()
    }
    fn save(&self, state: &Records) -> Result<()> {
        storage::write_json(&self.file, &json!({"version":1,"tasks":state.tasks}))
    }
    fn emit(&self, task: &Value) {
        if let Some(s) = self.service() {
            let mut event = view(task);
            event["type"] = json!("task_progress");
            s.emit(event);
        }
    }
    pub fn list(&self) -> Result<Value> {
        Ok(json!(self
            .state
            .lock()
            .map_err(|_| Error::new("service_poisoned", "任务服务需要重启。"))?
            .tasks
            .iter()
            .map(view)
            .collect::<Vec<_>>()))
    }
    pub fn busy(&self) -> bool {
        self.state.lock().is_ok_and(|s| {
            !s.live.is_empty()
                || s.tasks
                    .iter()
                    .any(|t| t["state"] == "queued" || t["state"] == "running")
        })
    }
    pub fn create(&self, kind: &str, request: Value, title: &str) -> Result<Value> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::new("service_poisoned", "任务服务需要重启。"))?;
        if state.stopping {
            return Err(Error::new("service_closing", "服务正在关闭。"));
        }
        if let Some(task) = state.tasks.iter().find(|r| {
            r["kind"] == kind
                && r["request"] == request
                && !terminal(r["state"].as_str().unwrap_or_default())
        }) {
            return Ok(json!({"taskId":task["taskId"]}));
        }
        let mut task = json!({"taskId":id,"kind":kind,"title":title,"request":request,"state":"queued","cancelable":true,"done":0,"total":null,"unit":"bytes","createdAt":now(),"updatedAt":now()});
        for k in ["sourceId", "source"] {
            if let Some(v) = task["request"].get(k).cloned() {
                task[k] = v;
            }
        }
        state.tasks.push(task.clone());
        if let Err(e) = self.save(&state) {
            state.tasks.pop();
            return Err(e);
        }
        drop(state);
        self.emit(&task);
        self.pump();
        Ok(json!({"taskId":id}))
    }
    fn pump(&self) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.stopping {
            return;
        }
        while state.live.len() < state.settings["maxConcurrent"].as_u64().unwrap_or(2) as usize {
            let Some(index) = state.tasks.iter().position(|t| t["state"] == "queued") else {
                break;
            };
            let id = state.tasks[index]["taskId"].as_str().unwrap().to_owned();
            let mut ctx = Context {
                rate: Some(self.rate.clone()),
                ..Default::default()
            };
            let service = self.weak();
            let progress_id = id.clone();
            ctx.progress = Some(Arc::new(move |event| {
                if let Some(service) = service.upgrade() {
                    service.tasks.progress(&progress_id, event);
                }
            }));
            state.tasks[index]["state"] = json!("running");
            state.tasks[index]["updatedAt"] = json!(now());
            state.live.insert(id.clone(), ctx.clone());
            let task = state.tasks[index].clone();
            self.emit(&task);
            let service = self.weak();
            std::thread::spawn(move || {
                if let Some(service) = service.upgrade() {
                    let result = service.run_task(&task, &ctx);
                    service.tasks.finish(&id, result);
                }
            });
        }
        if let Err(e) = self.save(&state) {
            if let Some(s) = self.service() {
                s.emit(json!({"type":"bridge_fault","error":e}));
            }
        }
    }
    fn progress(&self, id: &str, progress: Value) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let Some(task) = state.tasks.iter_mut().find(|t| t["taskId"] == id) else {
            return;
        };
        if task["state"] != "running" && task["state"] != "verifying" {
            return;
        }
        if let Some(patch) = progress.as_object() {
            if patch.get("phase").is_some_and(|p| p == "verifying") {
                task["state"] = json!("verifying");
                task["cancelable"] = json!(false);
            }
            for (k, v) in patch {
                if [
                    "done",
                    "total",
                    "unit",
                    "title",
                    "dir",
                    "bytesPerSecond",
                    "phase",
                ]
                .contains(&k.as_str())
                {
                    task[k] = v.clone();
                }
            }
        }
        task["updatedAt"] = json!(now());
        self.emit(task);
    }
    fn finish(&self, id: &str, result: Result<Value>) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        state.live.remove(id);
        if let Some(task) = state.tasks.iter_mut().find(|t| t["taskId"] == id) {
            if !["paused", "canceled"].contains(&task["state"].as_str().unwrap_or_default()) {
                match result {
                    Ok(result) => {
                        task["state"] = json!("done");
                        if let Some(patch) = result.as_object() {
                            task.as_object_mut().unwrap().extend(patch.clone());
                        }
                    }
                    Err(e) => {
                        task["state"] = json!("failed");
                        task["error"] = json!(e);
                    }
                }
                task["finishedAt"] = json!(now());
            }
            task["updatedAt"] = json!(now());
            task["cancelable"] = json!(false);
            self.emit(task);
        }
        let _ = self.save(&state);
        self.ended.notify_all();
        drop(state);
        self.pump();
        if let Some(s) = self.service() {
            s.emit(json!({"type":"objects_changed"}));
        }
    }
    pub fn call(&self, command: &str, p: &Value) -> Result<Value> {
        if command == "task-list" {
            return self.list();
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::new("service_poisoned", "任务服务需要重启。"))?;
        if command == "download-settings-get" {
            return Ok(state.settings.clone());
        }
        if command == "download-settings-set" {
            let value = settings(p, &state.settings)?;
            storage::write_json(&self.settings_file, &value)?;
            self.rate.set(value["speedLimit"].as_u64().unwrap())?;
            state.settings = value.clone();
            drop(state);
            self.pump();
            return Ok(value);
        }
        if command == "task-remove" {
            let ids = p["taskIds"]
                .as_array()
                .ok_or_else(|| Error::new("invalid_argument", "请选择任务。"))?;
            if state.tasks.iter().any(|t| {
                ids.contains(&t["taskId"])
                    && (!terminal(t["state"].as_str().unwrap_or_default())
                        || state.live.contains_key(t["taskId"].as_str().unwrap()))
            }) {
                return Err(Error::new("task_running", "请先结束任务。"));
            }
            let removed = state
                .tasks
                .iter()
                .filter(|t| ids.contains(&t["taskId"]))
                .map(|t| t["taskId"].clone())
                .collect::<Vec<_>>();
            state.tasks.retain(|t| !ids.contains(&t["taskId"]));
            self.save(&state)?;
            return Ok(json!({"removed":removed}));
        }
        let id = p["taskId"]
            .as_str()
            .ok_or_else(|| Error::new("invalid_argument", "请选择任务。"))?;
        let index = state
            .tasks
            .iter()
            .position(|t| t["taskId"] == id)
            .ok_or_else(|| Error::new("task_missing", "任务不存在。"))?;
        match command {
            "task-pause" | "task-cancel" => {
                if terminal(state.tasks[index]["state"].as_str().unwrap_or_default()) {
                    return Ok(view(&state.tasks[index]));
                }
                if state.tasks[index]["cancelable"] != true {
                    return Err(Error::new(
                        if command == "task-pause" {
                            "task_not_pausable"
                        } else {
                            "task_not_cancelable"
                        },
                        "任务正在校验或提交，请等待结束。",
                    ));
                }
                if command == "task-pause"
                    && !["download", "extract"]
                        .contains(&state.tasks[index]["kind"].as_str().unwrap_or_default())
                {
                    return Err(Error::new("task_not_pausable", "这个任务不支持暂停。"));
                }
                state.tasks[index]["state"] = json!(if command == "task-pause" {
                    "paused"
                } else {
                    "canceled"
                });
                if let Some(ctx) = state.live.get(id) {
                    ctx.cancelled
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                while state.live.contains_key(id) {
                    state = self
                        .ended
                        .wait(state)
                        .map_err(|_| Error::new("service_poisoned", "任务服务需要重启。"))?;
                }
            }
            "task-retry" | "task-resume" => {
                if state.live.contains_key(id)
                    || !["failed", "paused", "canceled"]
                        .contains(&state.tasks[index]["state"].as_str().unwrap_or_default())
                {
                    return Err(Error::new("task_running", "请等待任务结束。"));
                }
                state.tasks[index]["state"] = json!("queued");
                state.tasks[index]["cancelable"] = json!(true);
                for key in ["error", "finishedAt", "modId", "imported", "output"] {
                    state.tasks[index].as_object_mut().unwrap().remove(key);
                }
            }
            _ => return Err(Error::new("unsupported_capability", command)),
        }
        state.tasks[index]["updatedAt"] = json!(now());
        let result = view(&state.tasks[index]);
        self.save(&state)?;
        self.emit(&state.tasks[index]);
        drop(state);
        self.pump();
        Ok(result)
    }
    pub fn completed(&self, id: &str, ctx: &Context) -> Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(45 * 60);
        loop {
            let state = self
                .state
                .lock()
                .map_err(|_| Error::new("service_poisoned", "任务服务需要重启。"))?;
            let row = state
                .tasks
                .iter()
                .find(|r| r["taskId"] == id)
                .ok_or_else(|| Error::new("task_missing", "任务已移除。"))?;
            if terminal(row["state"].as_str().unwrap_or_default()) && !state.live.contains_key(id) {
                return match row["state"].as_str() {
                    Some("done") => Ok(view(row)),
                    Some("failed") => Err(Error::new(
                        row["error"]["code"].as_str().unwrap_or("task_failed"),
                        row["error"]["message"].as_str().unwrap_or("任务失败。"),
                    )),
                    _ => Err(Error::new("operation_canceled", "任务已取消。")),
                };
            }
            if ctx.check().is_err() || Instant::now() > deadline {
                drop(state);
                let _ = self.call("task-cancel", &json!({"taskId":id}));
                ctx.check()?;
                return Err(Error::new("task_timeout", "等待下载超时。"));
            }
            let _ = self
                .ended
                .wait_timeout(state, Duration::from_millis(100))
                .map_err(|_| Error::new("service_poisoned", "任务服务需要重启。"))?;
        }
    }
    pub fn rebase_paths(&self, pairs: &[(PathBuf, PathBuf)]) -> Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::new("service_poisoned", "任务需要重启。"))?;
        if !state.live.is_empty() {
            return Err(Error::new("storage_busy", "有任务正在使用存储。"));
        }
        for task in &mut state.tasks {
            for (from, to) in pairs {
                storage::rebase_json(task, from, to);
            }
        }
        self.save(&state)
    }
    pub fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.stopping = true;
            for ctx in state.live.values() {
                ctx.cancelled
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            while !state.live.is_empty() {
                let Ok(next) = self.ended.wait(state) else {
                    return;
                };
                state = next;
            }
            let _ = self.save(&state);
        }
    }
}
