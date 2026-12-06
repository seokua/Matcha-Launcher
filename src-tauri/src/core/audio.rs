use crate::{Context, Error, Result, Vpk};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Audio {
    cache: Mutex<VecDeque<(String, Value, usize)>>,
}
struct Wav {
    tag: u16,
    channels: u16,
    rate: u32,
    bits: u16,
    duration: u64,
}
fn sound(path: &str, loose: bool) -> bool {
    let path = path.to_ascii_lowercase();
    (path.ends_with(".wav") || path.ends_with(".mp3"))
        && (loose || path.starts_with("sound/") && path.len() > 6)
}
fn invalid(message: &str) -> Error {
    Error::new("invalid_audio", message)
}
fn wav(bytes: &[u8]) -> Result<Option<Wav>> {
    if !bytes.starts_with(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Ok(None);
    }
    let mut fmt = None;
    let mut data = None;
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let key = &bytes[pos..pos + 4];
        let size =
            u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().expect("chunk size")) as usize;
        let at = pos + 8;
        let end = at
            .checked_add(size)
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| invalid("WAV 数据被截断。"))?;
        if key == b"fmt " && size >= 16 {
            let u16at =
                |n| u16::from_le_bytes(bytes[at + n..at + n + 2].try_into().expect("format u16"));
            let u32at =
                |n| u32::from_le_bytes(bytes[at + n..at + n + 4].try_into().expect("format u32"));
            fmt = Some((u16at(0), u16at(2), u32at(4), u32at(8), u16at(14)));
        }
        if key == b"data" {
            data = Some(size as u64);
        }
        pos = end + size % 2;
    }
    Ok(fmt
        .zip(data)
        .map(|((tag, channels, rate, avg, bits), data)| Wav {
            tag,
            channels,
            rate,
            bits,
            duration: if avg > 0 {
                (data * 1000 + u64::from(avg) / 2) / u64::from(avg)
            } else {
                u64::MAX
            },
        }))
}
fn decode(executable: &Path, input: Vec<u8>, ctx: &Context) -> Result<Vec<u8>> {
    let mut command = Command::new(executable);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error::new(
                "audio_decoder_missing",
                "声音解码器尚未构建，请运行 bun run audio:build。",
            )
        } else {
            invalid(&e.to_string())
        }
    })?;
    let mut stdin = child.stdin.take().expect("decoder stdin");
    let stdout = child.stdout.take().expect("decoder stdout");
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(64 * 1024 * 1024 + 45)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let start = Instant::now();
    let status = loop {
        if let Err(e) = ctx.check() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = writer.join();
            let _ = reader.join();
            return Err(e);
        }
        if start.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = writer.join();
            let _ = reader.join();
            return Err(invalid("声音解码超时。"));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer.join();
                let _ = reader.join();
                return Err(invalid(&e.to_string()));
            }
        }
    };
    let sent = writer.join().map_err(|_| invalid("声音解码输入失败。"))?;
    let bytes = reader
        .join()
        .map_err(|_| invalid("声音解码输出失败。"))?
        .map_err(|e| invalid(&e.to_string()))?;
    if !status.success() || sent.is_err() || bytes.len() > 64 * 1024 * 1024 + 44 {
        return Err(invalid("声音格式损坏，或超过双声道、5 分钟预览限制。"));
    }
    Ok(bytes)
}
impl Audio {
    pub fn call(&self, command: &str, p: &Value, ctx: &Context) -> Result<Value> {
        ctx.check()?;
        let file = Path::new(p["file"].as_str().unwrap_or_default());
        let vpk = Vpk::open(file)?;
        let loose = p["loose"] == true;
        if command == "mod-audio-list" {
            return Ok(json!(vpk
                .entries()
                .filter(|(path, _)| sound(path, loose))
                .map(|(path, e)| json!({"path":path,"bytes":e.size}))
                .collect::<Vec<_>>()));
        }
        let path = p["path"]
            .as_str()
            .filter(|s| sound(s, loose))
            .ok_or_else(|| Error::new("invalid_argument", "请选择包内 WAV / MP3 声音。"))?
            .to_ascii_lowercase();
        let entry = vpk
            .entry(&path)
            .ok_or_else(|| Error::new("sound_missing", "包内声音已不存在。"))?;
        let key = format!("{}|{}|{path}", file.display(), vpk.versions().join("|"));
        {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| invalid("声音缓存需要重新启动。"))?;
            if let Some(index) = cache.iter().position(|(k, _, _)| k == &key) {
                let item = cache.remove(index).expect("cache entry");
                let value = item.1.clone();
                cache.push_back(item);
                vpk.validate_unchanged()?;
                return Ok(value);
            }
        }
        let mut bytes = entry.read(32 * 1024 * 1024)?;
        let mut duration = None;
        let mime = if path.ends_with(".wav") {
            let info = wav(&bytes)?;
            if info.is_none_or(|info| {
                info.tag != 1
                    || ![8, 16].contains(&info.bits)
                    || info.channels == 0
                    || info.channels > 2
            }) {
                bytes = decode(
                    Path::new(p["decoder"].as_str().unwrap_or_default()),
                    bytes,
                    ctx,
                )?;
            }
            let info = wav(&bytes)?
                .filter(|info| info.rate > 0 && info.duration <= 300000)
                .ok_or_else(|| invalid("声音超过 5 分钟预览限制，或 WAV 格式需要检查。"))?;
            duration = Some(info.duration);
            "audio/wav"
        } else {
            "audio/mpeg"
        };
        ctx.check()?;
        vpk.validate_unchanged()?;
        let base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        let size = base64.len();
        let mut value = json!({"mime":mime,"base64":base64});
        if let Some(duration) = duration {
            value["durationMs"] = json!(duration);
        }
        if size <= 64 * 1024 * 1024 {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| invalid("声音缓存需要重新启动。"))?;
            while cache.iter().map(|(_, _, size)| size).sum::<usize>() + size > 64 * 1024 * 1024 {
                cache.pop_front();
            }
            cache.push_back((key, value.clone(), size));
        }
        Ok(value)
    }
}
