use crate::{mod_files, processes, Context, Endpoint, Error, Result};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

const START: &str = "// >>> Matcha（启动器管理这一段，其他内容保持原样）";
const END: &str = "// <<< Matcha";
const ADDED_EOL: &str = " [separator-added]";
const MODES: [&str; 2] = ["modded", "clean"];

fn invalid(field: &str, message: &str) -> Error {
    Error::new("game_settings_invalid", format!("{field}：{message}"))
        .with_details(json!({"field":field}))
}

pub fn defaults() -> Value {
    json!({"display":{"mode":"default","width":null,"height":null,"refreshHz":null},"fpsMax":null,
        "novid":true,"console":false,"lowViolence":false,"consoleLog":false,"highPriority":false,
        "extraArgs":"","autoexec":{"enabled":false,"values":{},"extra":""}})
}

pub(super) fn argument_start(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() >= 2
        && matches!(bytes[0], b'+' | b'-')
        && (bytes[1].is_ascii_alphabetic() || bytes[1] == b'_')
}

pub(super) fn extra_tokens(value: &Value) -> Result<Vec<String>> {
    let text = value
        .as_str()
        .ok_or_else(|| invalid("extraArgs", "请使用空白分隔的参数。"))?;
    if text
        .chars()
        .any(|c| matches!(c, '"' | '\'' | '\r' | '\n' | ';') || c.is_ascii_control() && c != '\t')
    {
        return Err(invalid(
            "extraArgs",
            "请使用空白分隔的参数，去掉引号、控制字符和分号。",
        ));
    }
    let tokens: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    for token in &tokens {
        let name = token
            .split('=')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if [
            "+connect",
            "-secure",
            "-game",
            "-defaultgamedir",
            "-applaunch",
        ]
        .contains(&name.as_str())
        {
            return Err(invalid("extraArgs", &format!("自定义启动项里不能写 {token}：连接目标、游戏路径和安全模式由启动流程管理，请删掉它。")));
        }
    }
    if tokens.first().is_some_and(|token| !argument_start(token)) {
        return Err(invalid("extraArgs", "每组参数需要以 - 或 + 参数名开头。"));
    }
    Ok(tokens)
}

fn integer(value: &Value, min: u64, max: u64, field: &str, message: &str) -> Result<()> {
    if !value.is_null() && !value.as_u64().is_some_and(|n| n >= min && n <= max) {
        return Err(invalid(field, message));
    }
    Ok(())
}

pub(super) fn marker(line: &[u8]) -> Option<bool> {
    fn space(line: &[u8]) -> &[u8] {
        let mut i = 0;
        while i < line.len() && line[i].is_ascii_whitespace() {
            i += 1;
        }
        &line[i..]
    }
    let line = space(line).strip_prefix(b"//")?;
    let line = space(line);
    let (open, name) = if let Some(name) = line.strip_prefix(b">>>") {
        (true, space(name))
    } else {
        (false, space(line.strip_prefix(b"<<<")?))
    };
    name.starts_with(b"Matcha").then_some(open)
}

pub(super) fn lines(bytes: &[u8]) -> impl Iterator<Item = (usize, usize, &[u8])> {
    let mut pos = 0;
    std::iter::from_fn(move || {
        if pos == bytes.len() {
            return None;
        }
        let start = pos;
        while pos < bytes.len() && !matches!(bytes[pos], b'\r' | b'\n') {
            pos += 1;
        }
        let text_end = pos;
        if pos < bytes.len() {
            let cr = bytes[pos] == b'\r';
            pos += 1;
            if cr && bytes.get(pos) == Some(&b'\n') {
                pos += 1;
            }
        }
        Some((start, pos, &bytes[start..text_end]))
    })
}

pub fn validate(value: &Value) -> Result<Value> {
    if !value.is_object() {
        return Err(invalid("settings", "需要完整的游戏设置对象。"));
    }
    let display = &value["display"];
    if !display.is_object()
        || !display["mode"]
            .as_str()
            .is_some_and(|mode| ["default", "fullscreen", "windowed", "noborder"].contains(&mode))
    {
        return Err(invalid("display.mode", "请选择有效窗口模式。"));
    }
    for key in ["width", "height"] {
        if display.get(key).is_none() {
            return Err(invalid(
                &format!("display.{key}"),
                "请输入 320–7680 的整数或留空。",
            ));
        }
        integer(
            &display[key],
            320,
            7680,
            &format!("display.{key}"),
            "请输入 320–7680 的整数或留空。",
        )?;
    }
    integer(
        &display["refreshHz"],
        24,
        1000,
        "display.refreshHz",
        "刷新率请输入 24–1000 Hz 的整数或留空。",
    )?;
    if value.get("fpsMax").is_none() {
        return Err(invalid("fpsMax", "请输入 0–1000 的整数或留空。"));
    }
    integer(
        &value["fpsMax"],
        0,
        1000,
        "fpsMax",
        "请输入 0–1000 的整数或留空。",
    )?;
    for key in ["novid", "console", "highPriority"] {
        if !value[key].is_boolean() {
            return Err(invalid(key, "需要布尔值。"));
        }
    }
    for key in ["consoleLog", "lowViolence"] {
        if value.get(key).is_some_and(|v| !v.is_boolean()) {
            return Err(invalid(key, "需要布尔值。"));
        }
    }
    extra_tokens(&value["extraArgs"])?;
    let config = &value["autoexec"];
    if !config.is_object() || !config["enabled"].is_boolean() {
        return Err(invalid("autoexec.enabled", "需要布尔值。"));
    }
    let values = config["values"]
        .as_object()
        .ok_or_else(|| invalid("autoexec.values", "需要变量名称与值的对象。"))?;
    for (key, val) in values {
        if key.is_empty()
            || !key
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        {
            return Err(invalid(
                "autoexec.values",
                "变量名仅支持小写字母、数字和下划线。",
            ));
        }
        if !val
            .as_str()
            .is_some_and(|v| !v.chars().any(|c| c == '"' || c.is_ascii_control()))
        {
            return Err(invalid(
                &format!("autoexec.values.{key}"),
                "值需要文本，请去掉引号和控制字符。",
            ));
        }
    }
    let extra = config["extra"]
        .as_str()
        .ok_or_else(|| invalid("autoexec.extra", "请输入逐行命令。"))?;
    if extra
        .chars()
        .any(|c| c.is_ascii_control() && !matches!(c, '\t' | '\r' | '\n'))
    {
        return Err(invalid("autoexec.extra", "请输入逐行命令。"));
    }
    for (_, _, line) in lines(extra.as_bytes()) {
        if marker(line).is_some() {
            return Err(invalid("autoexec.extra", "Matcha 分段标记由启动器生成。"));
        }
        let mut quoted = false;
        for (i, c) in line.iter().enumerate() {
            if !quoted && *c == b'/' && line.get(i + 1) == Some(&b'/') {
                break;
            }
            if *c == b'"' {
                quoted = !quoted;
            }
        }
        if quoted {
            return Err(invalid("autoexec.extra", "每行的双引号需要成对。"));
        }
    }
    Ok(
        json!({"display":{"mode":display["mode"],"width":display["width"],"height":display["height"],"refreshHz":display["refreshHz"]},
        "fpsMax":value["fpsMax"],"novid":value["novid"],"console":value["console"],
        "lowViolence":value.get("lowViolence").unwrap_or(&Value::Bool(false)),
        "consoleLog":value.get("consoleLog").unwrap_or(&Value::Bool(false)),
        "highPriority":value["highPriority"],"extraArgs":value["extraArgs"],
        "autoexec":{"enabled":config["enabled"],"values":config["values"],"extra":extra}}),
    )
}

#[derive(Default)]
struct Arguments {
    groups: Vec<(String, Vec<String>)>,
    screen_rate: bool,
}
impl Arguments {
    fn remove(&mut self, key: &str) {
        self.groups.retain(|(name, _)| name != key);
    }
    fn add(&mut self, args: Vec<String>) {
        let raw = args[0].to_ascii_lowercase();
        let key = match raw.as_str() {
            "-freq" => "-refresh",
            "-width" => "-w",
            "-height" => "-h",
            "-full" => "-fullscreen",
            "-sw" | "-window" | "-win" | "-startwindowed" => "-windowed",
            _ => &raw,
        };
        if key == "-fullscreen" {
            self.remove("-windowed");
            self.remove("-noborder");
        }
        if key == "-windowed" || key == "-noborder" {
            self.remove("-fullscreen");
            if self.screen_rate {
                self.remove("-refresh");
                self.screen_rate = false;
            }
        }
        if key == "-refresh" {
            self.screen_rate = false;
        }
        self.remove(key);
        self.groups.push((key.into(), args));
    }
    fn flag(&mut self, flag: &str) {
        self.add(vec![flag.into()]);
    }
    fn value(&mut self, flag: &str, value: &Value) {
        self.add(vec![flag.into(), value.to_string()]);
    }
}

pub fn launch_spec(mode: &str, connect: Option<&str>, settings: Option<&Value>) -> Result<Value> {
    if !MODES.contains(&mode) {
        return Err(Error::new(
            "launch_mode_invalid",
            "请选择有效的游戏启动方式。",
        ));
    }
    let target = connect
        .map(Endpoint::parse)
        .transpose()?
        .map(|e| format!("{}:{}", e.host, e.port));
    let mut args = vec!["-steam".to_owned(), "-novid".to_owned()];
    if mode == "clean" {
        args.push("-hide_neko".into());
        if settings.is_some_and(|v| {
            v["extraArgs"].as_str().is_some_and(|extra| {
                extra
                    .split_whitespace()
                    .any(|arg| arg.eq_ignore_ascii_case("-vulkan"))
            })
        }) {
            args.push("-vulkan".into());
        }
    }
    if let Some(value) = settings.filter(|_| mode != "clean") {
        let v = validate(value)?;
        let mut groups = Arguments::default();
        for token in args {
            if token != "-novid" || v["novid"] == true {
                groups.flag(&token);
            }
        }
        let d = &v["display"];
        if d["mode"] == "fullscreen" {
            groups.flag("-fullscreen");
            if !d["refreshHz"].is_null() {
                groups.value("-refresh", &d["refreshHz"]);
                groups.screen_rate = true;
            }
        }
        if d["mode"] == "windowed" || d["mode"] == "noborder" {
            groups.flag("-windowed");
        }
        if d["mode"] == "noborder" {
            groups.flag("-noborder");
        }
        if !d["width"].is_null() && !d["height"].is_null() {
            groups.value("-w", &d["width"]);
            groups.value("-h", &d["height"]);
        }
        for (key, flag) in [
            ("novid", "-novid"),
            ("console", "-console"),
            ("lowViolence", "-lv"),
            ("consoleLog", "-condebug"),
            ("highPriority", "-high"),
        ] {
            if v[key] == true && !groups.groups.iter().any(|(k, _)| k == flag) {
                groups.flag(flag);
            }
        }
        if !v["fpsMax"].is_null() {
            groups.value("+fps_max", &v["fpsMax"]);
        }
        let mut group = Vec::new();
        for token in extra_tokens(&v["extraArgs"])? {
            if argument_start(&token) && !group.is_empty() {
                groups.add(std::mem::take(&mut group));
            }
            group.push(token);
        }
        if !group.is_empty() {
            groups.add(group);
        }
        args = groups.groups.into_iter().flat_map(|(_, g)| g).collect();
    }
    let insecure = args.iter().any(|arg| arg.eq_ignore_ascii_case("-insecure"));
    if let Some(target) = &target {
        args.push("+connect".into());
        args.push(target.clone());
    }
    let mut reply = json!({"mode":mode,"label":if mode == "modded" {"L4N 平台启动"} else {"Steam 平台"},
        "route":"game-exe",
        "vacMode":if insecure {"insecure"} else {"game-default"},"launchOptions":args});
    if let Some(target) = target {
        reply["connect"] = json!(target);
    }
    Ok(reply)
}

pub(super) fn launch_spec_with_render(
    mode: &str,
    connect: Option<&str>,
    settings: Option<&Value>,
    auto_vulkan: bool,
) -> Result<Value> {
    let mut spec = launch_spec(mode, connect, settings)?;
    let args = spec["launchOptions"]
        .as_array_mut()
        .expect("launch arguments");
    if auto_vulkan
        && !args.iter().any(|a| {
            a.as_str()
                .is_some_and(|a| a.eq_ignore_ascii_case("-vulkan"))
        })
    {
        let at = args
            .iter()
            .position(|a| a == "+connect")
            .unwrap_or(args.len());
        args.insert(at, json!("-vulkan"));
    }
    Ok(spec)
}

pub fn patch_autoexec(bytes: &[u8], config: &Value) -> Result<Vec<u8>> {
    let enabled = config["enabled"] == true;
    if !enabled
        && ![b"Matcha".as_slice()].iter().any(|name| {
            let le: Vec<u8> = name.iter().flat_map(|c| [*c, 0]).collect();
            let be: Vec<u8> = name.iter().flat_map(|c| [0, *c]).collect();
            [*name, le.as_slice(), be.as_slice()]
                .iter()
                .any(|n| bytes.windows(n.len()).any(|b| b == *n))
        })
    {
        return Ok(bytes.to_vec());
    }
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) || bytes.contains(&0) {
        return Err(invalid(
            "autoexec",
            "现有文件使用 UTF-16 或包含空字符，请先转换为游戏可用的文本编码；原文件已保留。",
        ));
    }
    let bom = if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        3
    } else {
        0
    };
    let mut markers = Vec::new();
    for (start, end, line) in lines(bytes) {
        let offset = if start == 0 { bom } else { 0 };
        if let Some(open) = marker(&line[offset..]) {
            markers.push((
                start + offset,
                end,
                open,
                line.ends_with(ADDED_EOL.as_bytes()),
            ));
        }
    }
    if !markers.is_empty() && (markers.len() != 2 || !markers[0].2 || markers[1].2) {
        return Err(invalid(
            "autoexec",
            "Matcha 标记缺失、重复或顺序异常，请核对原文件。",
        ));
    }
    let eol = if bytes.windows(2).any(|b| b == b"\r\n") {
        "\r\n"
    } else if bytes.contains(&b'\n') {
        "\n"
    } else {
        "\r\n"
    };
    let mut start = markers.first().map_or(bytes.len(), |m| m.0);
    let end = markers.get(1).map_or(bytes.len(), |m| m.1);
    let added = markers.first().map_or(
        bytes.len() > bom && !bytes.ends_with(b"\r") && !bytes.ends_with(b"\n"),
        |m| m.3,
    );
    if !enabled {
        if markers.is_empty() {
            return Ok(bytes.to_vec());
        }
        if added && start > 0 {
            start -= if bytes[..start].ends_with(b"\r\n") {
                2
            } else {
                1
            };
        }
        return Ok([&bytes[..start], &bytes[end..]].concat());
    }
    let mut content = Vec::new();
    for (key, val) in config["values"]
        .as_object()
        .ok_or_else(|| invalid("autoexec.values", "需要变量名称与值的对象。"))?
    {
        let val = val
            .as_str()
            .ok_or_else(|| invalid("autoexec.values", "需要文本值。"))?;
        if !val.is_empty() {
            content.push(format!("{key} \"{val}\""));
        }
    }
    content.extend(
        lines(config["extra"].as_str().unwrap_or_default().as_bytes()).filter_map(
            |(_, _, line)| {
                let text = std::str::from_utf8(line).expect("UTF-8 settings").trim();
                (!text.is_empty()).then(|| text.to_owned())
            },
        ),
    );
    let block = format!(
        "{}{START}{}{eol}{}{END}{eol}",
        if markers.is_empty() && added { eol } else { "" },
        if added { ADDED_EOL } else { "" },
        if content.is_empty() {
            String::new()
        } else {
            format!("{}{eol}", content.join(eol))
        }
    );
    Ok([&bytes[..start], block.as_bytes(), &bytes[end..]].concat())
}

pub(super) fn file_path(root: &Path, create: bool) -> Result<Option<PathBuf>> {
    let mut dir = std::path::absolute(root)?;
    for part in ["", "left4dead2", "cfg"] {
        if !part.is_empty() {
            dir = dir.join(part);
        }
        if part == "cfg" && create && !mod_files::present(&dir)? {
            fs::create_dir(&dir)?;
        }
        let stat = match fs::symlink_metadata(&dir) {
            Ok(stat) => stat,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if stat.file_type().is_symlink() || !stat.is_dir() {
            return Err(invalid(
                "autoexec",
                "配置路径需要普通目录，请检查目录链接。",
            ));
        }
    }
    let file = dir.join("autoexec.cfg");
    if mod_files::present(&file)? {
        mod_files::regular(&file)
            .map_err(|_| invalid("autoexec", "autoexec.cfg 需要普通独立文件。"))?;
        if mod_files::link_count(&file)? > 1 {
            return Err(invalid("autoexec", "autoexec.cfg 需要普通独立文件。"));
        }
    }
    Ok(Some(file))
}

pub(super) struct FileLock(PathBuf);
impl FileLock {
    pub(super) fn acquire(file: &Path, ctx: &Context) -> Result<Self> {
        let path = file.with_file_name("autoexec.cfg.lock");
        for attempt in 0..5 {
            ctx.check()?;
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 4 => {
                    std::thread::sleep(Duration::from_millis(30 + attempt * 20))
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Err(Error::new(
                        "operation_in_progress",
                        "autoexec.cfg 正由另一个操作修改，请稍后重试。",
                    ))
                }
                Err(e) => return Err(e.into()),
            }
        }
        unreachable!()
    }
}
impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

fn read_optional(file: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn write_autoexec(root: &Path, config: &Value, ctx: &Context) -> Result<Value> {
    write_when_idle(root, config, ctx, &processes::game_running)
}

fn write_when_idle(
    root: &Path,
    config: &Value,
    ctx: &Context,
    running: &dyn Fn() -> Result<bool>,
) -> Result<Value> {
    ctx.check()?;
    if running()? {
        return Ok(json!({"pending":true}));
    }
    let Some(file) = file_path(root, config["enabled"] == true)? else {
        return Ok(json!({"pending":false}));
    };
    let _lock = FileLock::acquire(&file, ctx)?;
    let original = read_optional(&file)?;
    let next = patch_autoexec(original.as_deref().unwrap_or_default(), config)?;
    if next == original.as_deref().unwrap_or_default() {
        return Ok(json!({"pending":false}));
    }
    ctx.check()?;
    if running()? {
        return Ok(json!({"pending":true}));
    }
    if let Some(original) = &original {
        let backup = file.with_file_name("autoexec.cfg.matcha.bak");
        if !mod_files::present(&backup)? {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&backup)
            {
                Ok(mut output) => {
                    output.write_all(original)?;
                    output.sync_all()?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    let mut temp = tempfile::NamedTempFile::new_in(file.parent().expect("cfg directory"))?;
    temp.write_all(&next)?;
    temp.as_file().sync_all()?;
    ctx.check()?;
    if running()? {
        return Ok(json!({"pending":true}));
    }
    file_path(root, false)?;
    if read_optional(&file)? != original {
        return Err(invalid("autoexec", "文件已被其他程序修改，请重新保存。"));
    }
    temp.persist(&file)
        .map_err(|e| Error::new("write_failed", e.to_string()))?;
    Ok(json!({"pending":false}))
}

pub fn call(command: &str, p: &Value, ctx: &Context) -> Result<Value> {
    let auto_vulkan = if matches!(command, "game-launch-spec" | "game-settings-preview") {
        p["gameRoot"]
            .as_str()
            .filter(|root| !root.is_empty())
            .map(|root| crate::render::auto_vulkan(Path::new(root)))
            .transpose()?
            .unwrap_or(false)
    } else {
        false
    };
    match command {
        "game-settings-validate" => validate(&p["settings"]),
        "game-launch-spec" => launch_spec_with_render(
            p["mode"].as_str().unwrap_or("modded"),
            p["connect"].as_str(),
            p.get("settings"),
            auto_vulkan,
        ),
        "game-settings-preview" => {
            let mut settings = validate(p.get("settings").unwrap_or(&defaults()))?;
            let mut effective = json!({});
            for mode in MODES {
                effective[mode] =
                    launch_spec_with_render(mode, None, Some(&settings), auto_vulkan)?
                        ["launchOptions"]
                        .clone();
            }
            settings["effective"] = effective;
            settings["autoVulkan"] = json!(auto_vulkan);
            if let Some(root) = p["gameRoot"].as_str().filter(|root| !root.is_empty()) {
                settings["autoexecPath"] = json!(Path::new(root)
                    .join("left4dead2")
                    .join("cfg")
                    .join("autoexec.cfg"));
            }
            Ok(settings)
        }
        "game-settings-write" => {
            let settings = validate(&p["settings"])?;
            let root = p["gameRoot"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::new("game_root_required", "请先选择游戏目录。"))?;
            write_autoexec(Path::new(root), &settings["autoexec"], ctx)
        }
        _ => Err(Error::new("unknown_command", "未知游戏设置命令。")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_preserves_unmanaged_bytes_and_reverses_separator() {
        let config =
            json!({"enabled":true,"values":{"volume":"0.35"},"extra":"bind \"F5\" \"jpeg\""});
        for original in [
            b"last line".as_slice(),
            b"\xef\xbb\xbf// user\r\n",
            b"// \xd6\xd0\xce\xc4\r\n",
            b"\xef\xbb\xbf",
        ] {
            let patched = patch_autoexec(original, &config).unwrap();
            assert!(patched.starts_with(original));
            assert_eq!(patch_autoexec(&patched, &config).unwrap(), patched);
            let mut off = config.clone();
            off["enabled"] = json!(false);
            assert_eq!(patch_autoexec(&patched, &off).unwrap(), original);
        }
        assert!(patch_autoexec(b"// >>> Matcha\nuser", &config).is_err());
    }

    #[test]
    fn game_exit_and_external_edits_are_rechecked_before_publication() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("left4dead2/cfg");
        fs::create_dir_all(&cfg).unwrap();
        let file = cfg.join("autoexec.cfg");
        fs::write(&file, b"original").unwrap();
        let config = json!({"enabled":true,"values":{},"extra":"echo test"});
        let count = std::cell::Cell::new(0);
        let result = write_when_idle(dir.path(), &config, &Context::default(), &|| {
            count.set(count.get() + 1);
            if count.get() == 3 {
                fs::write(&file, b"player edit").unwrap();
            }
            Ok(false)
        });
        assert_eq!(result.unwrap_err().code, "game_settings_invalid");
        assert_eq!(fs::read(&file).unwrap(), b"player edit");
        assert_eq!(
            fs::read(cfg.join("autoexec.cfg.matcha.bak")).unwrap(),
            b"original"
        );
        assert!(!cfg.join("autoexec.cfg.lock").exists());
        assert_eq!(fs::read_dir(&cfg).unwrap().count(), 2);
        assert_eq!(
            write_when_idle(dir.path(), &config, &Context::default(), &|| Ok(true)).unwrap()
                ["pending"],
            true
        );
    }
}
