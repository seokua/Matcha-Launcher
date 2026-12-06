use crate::{Context, Error, Result};
use reqwest::{Client, Url};
use std::{
    fs::File,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
pub(super) fn body(url: &str, hosts: &[&str], limit: usize, ctx: &Context) -> Result<Vec<u8>> {
    runtime(ctx, async {
        let mut response = response(url, hosts, ctx).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(error)? {
            if bytes.len() + chunk.len() > limit {
                return Err(Error::new("response_too_large", "远端数据超过限制。"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    })
}
pub(super) fn download(
    url: &str,
    hosts: &[&str],
    target: &Path,
    limit: u64,
    ctx: &Context,
) -> Result<u64> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    let result = runtime(ctx, async {
        let mut response = response(url, hosts, ctx).await?;
        let total = response.content_length();
        if total.is_some_and(|n| n > limit) {
            return Err(Error::new("download_limit", "下载文件超过大小限制。"));
        }
        let mut done = 0u64;
        while let Some(chunk) = response.chunk().await.map_err(error)? {
            if done + chunk.len() as u64 > limit {
                return Err(Error::new("download_limit", "下载文件超过大小限制。"));
            }
            let mut at = 0;
            while at < chunk.len() {
                let n = ctx.take_bytes(chunk.len() - at).await?;
                file.write_all(&chunk[at..at + n])?;
                done += n as u64;
                at += n;
                ctx.report(serde_json::json!({"done":done,"total":total,"unit":"bytes"}));
            }
        }
        file.sync_all()?;
        Ok(done)
    });
    drop(file);
    if result.is_err() {
        std::fs::remove_file(target)?;
    }
    result
}
fn error(e: reqwest::Error) -> Error {
    Error::new("network_error", e.to_string())
}
async fn response(url: &str, hosts: &[&str], ctx: &Context) -> Result<reqwest::Response> {
    let client = Client::builder()
        .timeout(Duration::from_secs(180))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Matcha/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(error)?;
    let mut url = Url::parse(url).map_err(|e| Error::new("invalid_url", e.to_string()))?;
    for _ in 0..6 {
        ctx.check()?;
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || !url.host_str().is_some_and(|h| hosts.contains(&h))
        {
            return Err(Error::new("download_origin", "下载跳转到了未登记的来源。"));
        }
        let response = client.get(url.clone()).send().await.map_err(error)?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| Error::new("download_origin", "缺少跳转目标。"))?;
            url = url
                .join(location)
                .map_err(|e| Error::new("download_origin", e.to_string()))?;
            continue;
        }
        if !response.status().is_success() {
            return Err(Error::new(
                "http_error",
                format!("请求失败（HTTP {}）。", response.status().as_u16()),
            ));
        }
        return Ok(response);
    }
    Err(Error::new("download_origin", "下载跳转次数过多。"))
}
pub(super) fn runtime<T>(
    ctx: &Context,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async{tokio::pin!(work);loop{tokio::select!{result=&mut work=>return result,_=tokio::time::sleep(Duration::from_millis(25))=>ctx.check()?,}}})
}
pub(super) fn tool(program: &Path, args: &[&std::ffi::OsStr], ctx: &Context) -> Result<String> {
    let stdout = tempfile::tempfile()?;
    let stderr = tempfile::tempfile()?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd.spawn()?;
    let start = Instant::now();
    let code = loop {
        if ctx.check().is_err() || start.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            ctx.check()?;
            return Err(Error::new("tool_timeout", "原生工具执行超时。"));
        }
        if let Some(code) = child.try_wait()? {
            break code;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    fn read(mut f: File) -> Result<String> {
        use std::io::{Read, Seek};
        f.rewind()?;
        let mut bytes = Vec::new();
        f.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(Error::new("tool_output_limit", "原生工具输出超过限制。"));
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
    if !code.success() {
        return Err(Error::new("tool_failed", read(stderr)?));
    }
    read(stdout)
}
