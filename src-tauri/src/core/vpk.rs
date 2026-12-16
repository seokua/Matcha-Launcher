use crate::{keyvalues, Context, Error, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const TREE_LIMIT: u64 = 64 * 1024 * 1024;
fn invalid(message: impl Into<String>) -> Error {
    Error::new("invalid_vpk", message)
}
fn regular(path: &Path) -> Result<Metadata> {
    let stat = fs::symlink_metadata(path)?;
    if !stat.is_file() || stat.file_type().is_symlink() {
        return Err(Error::new(
            "unsafe_path",
            format!("请选择普通文件：{}", path.display()),
        ));
    }
    Ok(stat)
}
fn read_at(file: &Path, offset: u64, length: usize) -> Result<Vec<u8>> {
    let mut handle = File::open(file)?;
    handle.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; length];
    handle.read_exact(&mut bytes).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            invalid("VPK 数据被截断。")
        } else {
            error.into()
        }
    })?;
    Ok(bytes)
}
fn word(bytes: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        bytes
            .get(at..at + 2)
            .ok_or_else(|| invalid("VPK 条目被截断。"))?
            .try_into()
            .map_err(|_| invalid("VPK 条目被截断。"))?,
    ))
}
fn int(bytes: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        bytes
            .get(at..at + 4)
            .ok_or_else(|| invalid("VPK 条目被截断。"))?
            .try_into()
            .map_err(|_| invalid("VPK 条目被截断。"))?,
    ))
}
fn text(
    bytes: &[u8],
    at: &mut usize,
    legacy_encodings: &mut BTreeSet<&'static str>,
) -> Result<String> {
    let remaining = bytes
        .get(*at..)
        .ok_or_else(|| invalid("VPK 目录被截断。"))?;
    let len = remaining
        .iter()
        .position(|b| *b == 0)
        .filter(|n| *n <= 4096)
        .ok_or_else(|| invalid("VPK 目录字符串有误。"))?;
    let value = match std::str::from_utf8(&remaining[..len]) {
        Ok(value) => value.to_owned(),
        Err(_) => {
            // Keep Chinese legacy paths ahead of the Russian fallback.
            [
                (encoding_rs::GB18030, "GB18030"),
                (encoding_rs::WINDOWS_1251, "Windows-1251"),
            ]
            .into_iter()
            .find_map(|(encoding, label)| {
                let (value, errors) = encoding.decode_without_bom_handling(&remaining[..len]);
                if !errors && !value.chars().any(char::is_control) {
                    legacy_encodings.insert(label);
                    Some(value.into_owned())
                } else {
                    None
                }
            })
            .ok_or_else(|| invalid("VPK 资源路径编码有误。"))?
        }
    };
    *at += len + 1;
    Ok(value)
}
fn decode(bytes: &[u8]) -> String {
    if bytes.starts_with(&[255, 254]) {
        encoding_rs::UTF_16LE.decode(&bytes[2..]).0.into_owned()
    } else {
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .unwrap_or_else(|_| encoding_rs::GB18030.decode(bytes).0.into_owned())
    }
}

#[derive(PartialEq, Eq)]
pub struct Entry {
    raw_names: [Vec<u8>; 3],
    pub path: String,
    pub crc: u32,
    pub size: u64,
    archive: PathBuf,
    offset: u64,
    length: u64,
    preload: Vec<u8>,
}
impl Entry {
    #[cfg(test)]
    fn raw_names(&self) -> (&[u8], &[u8], &[u8]) {
        (&self.raw_names[0], &self.raw_names[1], &self.raw_names[2])
    }

    pub fn copy_to(
        &self,
        output: &mut impl Write,
        ctx: &Context,
        verify_crc: bool,
        mut progress: impl FnMut(u64),
    ) -> Result<u64> {
        ctx.check()?;
        let mut hash = crc32fast::Hasher::new();
        hash.update(&self.preload);
        output.write_all(&self.preload)?;
        let mut total = self.preload.len() as u64;
        if self.length > 0 {
            regular(&self.archive)?;
            let mut source = File::open(&self.archive)?;
            source.seek(SeekFrom::Start(self.offset))?;
            let mut remaining = self.length;
            let mut buffer = vec![0; 512 * 1024];
            while remaining > 0 {
                ctx.check()?;
                let n = source.read(&mut buffer[..remaining.min(512 * 1024) as usize])?;
                if n == 0 {
                    return Err(invalid("VPK 资源被截断。"));
                }
                output.write_all(&buffer[..n])?;
                hash.update(&buffer[..n]);
                remaining -= n as u64;
                total += n as u64;
                progress(total);
            }
        }
        if total != self.size || verify_crc && hash.finalize() != self.crc {
            return Err(invalid(format!("VPK 资源校验失败：{}", self.path)));
        }
        Ok(total)
    }
    pub fn read(&self, limit: u64) -> Result<Vec<u8>> {
        if self.size > limit {
            return Err(Error::new("resource_too_large", "资源超过预览大小限制。"));
        }
        regular(&self.archive)?;
        let mut bytes = self.preload.clone();
        if self.length > 0 {
            bytes.extend(read_at(&self.archive, self.offset, self.length as usize)?);
        }
        Ok(bytes)
    }
}
pub struct Vpk {
    format_version: u32,
    file: PathBuf,
    size: u64,
    entries: BTreeMap<String, Entry>,
    volumes: Vec<(PathBuf, u64)>,
    metadata: Value,
    warning: String,
    identities: Vec<(PathBuf, crate::mod_files::Identity)>,
    versions: Vec<String>,
}
impl Vpk {
    pub fn open(file: &Path) -> Result<Self> {
        if !file
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("vpk"))
        {
            return Err(Error::new("invalid_argument", "请选择 .vpk 文件。"));
        }
        regular(file)?;
        let file = dunce::canonicalize(file)?;
        let before = regular(&file)?;
        let header = read_at(&file, 0, 12)?;
        if int(&header, 0)? != 0x55aa1234 {
            return Err(invalid("文件缺少 VPK 标识。"));
        }
        let version = int(&header, 4)?;
        let header_size = match version {
            1 => 12,
            2 => 28,
            _ => return Err(invalid(format!("不支持 VPK 版本 {version}。"))),
        };
        let tree_size = u64::from(int(&header, 8)?);
        if tree_size == 0 || tree_size > TREE_LIMIT || header_size + tree_size > before.len() {
            return Err(invalid("VPK 目录树大小异常。"));
        }
        let data_size = if version == 2 {
            let extra = read_at(&file, 12, 16)?;
            let total =
                (0..4).try_fold(0u64, |n, i| int(&extra, i * 4).map(|v| n + u64::from(v)))?;
            if header_size + tree_size + total > before.len() {
                return Err(invalid("VPK v2 区段被截断。"));
            }
            u64::from(int(&extra, 0)?)
        } else {
            before.len() - header_size - tree_size
        };
        let tree = read_at(&file, header_size, tree_size as usize)?;
        let mut entries = BTreeMap::new();
        let mut volumes = BTreeMap::<PathBuf, u64>::new();
        let mut at = 0;
        let mut legacy_encodings = BTreeSet::new();
        loop {
            let ext_start = at;
            let ext = text(&tree, &mut at, &mut legacy_encodings)?;
            let raw_ext = tree[ext_start..at - 1].to_vec();
            if ext.is_empty() {
                break;
            }
            loop {
                let dir_start = at;
                let dir = text(&tree, &mut at, &mut legacy_encodings)?;
                let raw_dir = tree[dir_start..at - 1].to_vec();
                if dir.is_empty() {
                    break;
                }
                loop {
                    let name_start = at;
                    let name = text(&tree, &mut at, &mut legacy_encodings)?;
                    let raw_name = tree[name_start..at - 1].to_vec();
                    if name.is_empty() {
                        break;
                    }
                    let crc = int(&tree, at)?;
                    let preload_len = usize::from(word(&tree, at + 4)?);
                    let archive_index = word(&tree, at + 6)?;
                    let offset = u64::from(int(&tree, at + 8)?);
                    let length = u64::from(int(&tree, at + 12)?);
                    if word(&tree, at + 16)? != 0xffff {
                        return Err(invalid("VPK 条目终止标记有误。"));
                    }
                    at += 18;
                    let preload = tree
                        .get(at..at + preload_len)
                        .ok_or_else(|| invalid("VPK 预载数据被截断。"))?
                        .to_vec();
                    at += preload_len;
                    let path = format!(
                        "{}{}{}",
                        if dir == " " {
                            String::new()
                        } else {
                            format!("{dir}/")
                        },
                        name,
                        if ext == " " {
                            String::new()
                        } else {
                            format!(".{ext}")
                        }
                    )
                    .replace('\\', "/");
                    if path.starts_with('/')
                        || path.contains(':')
                        || path
                            .split('/')
                            .any(|p| p.is_empty() || p == "." || p == "..")
                    {
                        return Err(invalid(format!("VPK 资源路径有误：{path}")));
                    }
                    let key = path.to_lowercase();
                    if entries.contains_key(&key) {
                        return Err(invalid(format!("VPK 重复资源：{path}")));
                    }
                    let mut archive = file.clone();
                    let mut data_offset = header_size + tree_size + offset;
                    if length > 0 && archive_index != 0x7fff {
                        let filename = file
                            .file_name()
                            .and_then(|s| s.to_str())
                            .ok_or_else(|| invalid("文件名有误。"))?;
                        if archive_index > 0x7fff || !filename.to_lowercase().ends_with("_dir.vpk")
                        {
                            return Err(invalid("分卷 VPK 请选择 _dir.vpk 文件。"));
                        }
                        archive = file.with_file_name(format!(
                            "{}_{archive_index:03}.vpk",
                            &filename[..filename.len() - 8]
                        ));
                        data_offset = offset;
                        let end = volumes.entry(archive.clone()).or_default();
                        *end = (*end).max(offset + length);
                    } else if length > 0 && offset + length > data_size {
                        return Err(invalid(format!("VPK 数据越界：{path}")));
                    }
                    entries.insert(
                        key,
                        Entry {
                            raw_names: [raw_ext.clone(), raw_dir.clone(), raw_name],
                            path,
                            crc,
                            size: length + preload_len as u64,
                            archive,
                            offset: data_offset,
                            length,
                            preload,
                        },
                    );
                    if entries.len() > 250_000 {
                        return Err(invalid("VPK 条目数超过 250,000。"));
                    }
                }
            }
        }
        let mut size = before.len();
        let mut files = vec![(file.clone(), before.len())];
        for (archive, required) in volumes {
            let stat = regular(&archive)
                .map_err(|e| invalid(format!("分卷 {}：{e}", archive.display())))?;
            if stat.len() < required {
                return Err(invalid(format!("分卷被截断：{}", archive.display())));
            }
            size += stat.len();
            files.push((archive, stat.len()));
        }
        let (metadata, mut warning) = if let Some(info) = entries.get("addoninfo.txt") {
            match info
                .read(256 * 1024)
                .and_then(|b| keyvalues::parse(&decode(&b)))
            {
                Ok(value) => {
                    let fields = value.as_object().and_then(|v| {
                        v.iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("addoninfo"))
                            .map(|(_, v)| v)
                    });
                    match fields.and_then(Value::as_object) {
                        Some(fields) => (
                            Value::Object(
                                fields
                                    .iter()
                                    .map(|(k, v)| (k.to_lowercase(), v.clone()))
                                    .collect(),
                            ),
                            String::new(),
                        ),
                        None => (json!({}), "addoninfo.txt 缺少 AddonInfo。".into()),
                    }
                }
                Err(e) => (json!({}), format!("addoninfo.txt：{e}")),
            }
        } else {
            (
                json!({}),
                "包内未提供 addoninfo.txt，名称使用文件名。".into(),
            )
        };
        if !legacy_encodings.is_empty() {
            if !warning.is_empty() {
                warning.push('\n');
            }
            warning.push_str(&format!(
                "VPK 资源路径含旧编码，已按 {} 读取。",
                legacy_encodings.into_iter().collect::<Vec<_>>().join("、")
            ));
        }
        let after = regular(&file)?;
        if before.len() != after.len() || before.modified()? != after.modified()? {
            return Err(Error::new("file_changed", "扫描期间 VPK 已变化，请刷新。"));
        }
        let identities = files
            .iter()
            .map(|(file, _)| {
                crate::mod_files::Identity::read(file).map(|stamp| (file.clone(), stamp))
            })
            .collect::<Result<Vec<_>>>()?;
        let versions = files
            .iter()
            .map(|(path, _)| crate::mod_files::full_stamp(path))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            format_version: version,
            file,
            size,
            entries,
            volumes: files,
            metadata,
            warning,
            identities,
            versions,
        })
    }
    pub fn preview(&self) -> Result<Value> {
        let filename = self
            .file
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid("文件名有误。"))?;
        let title = self.metadata["addontitle"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(filename.trim_end_matches(".vpk"));
        Ok(
            json!({"file":self.file,"name":filename,"title":title,"sizeMB":self.size as f64/1048576.0,
            "fileCount":self.entries.len(),"files":self.volumes.iter().map(|(file,size)|json!({"name":file.file_name(),"size":size})).collect::<Vec<_>>(),
            "warning":self.warning}),
        )
    }
    pub fn resources(&self) -> BTreeSet<&str> {
        self.entries.keys().map(String::as_str).collect()
    }
    pub fn entry(&self, path: &str) -> Option<&Entry> {
        self.entries.get(&path.to_lowercase())
    }
    pub fn entries(&self) -> impl Iterator<Item = (&str, &Entry)> {
        self.entries
            .iter()
            .map(|(path, entry)| (path.as_str(), entry))
    }
    pub fn files(&self) -> &[(PathBuf, u64)] {
        &self.volumes
    }
    pub fn validate_unchanged(&self) -> Result<()> {
        for ((path, expected), version) in self.identities.iter().zip(&self.versions) {
            if crate::mod_files::Identity::read(path)? != *expected
                || crate::mod_files::full_stamp(path)? != *version
            {
                return Err(Error::new(
                    "file_changed",
                    "操作期间 VPK 或分卷已变化，请刷新。",
                ));
            }
        }
        Ok(())
    }
    pub fn versions(&self) -> &[String] {
        &self.versions
    }
    pub(crate) fn validate_hard_link_creation(&self, ctx: &Context) -> Result<()> {
        let current = Self::open(&self.file)?;
        // NTFS changes ChangeTime when Matcha creates a hard link. Keep full
        // content and index validation rather than treating that change as an edit.
        if self.identities != current.identities || self.entries != current.entries {
            return Err(Error::new("file_changed", "创建测试链接期间 VPK 已变化。"));
        }
        for entry in current.entries.values() {
            entry.copy_to(&mut std::io::sink(), ctx, true, |_| {})?;
        }
        current.validate_unchanged()
    }
    pub fn inventory(&self) -> Value {
        let preview = self.preview().unwrap_or_else(|_| json!({}));
        let mut dirs = BTreeSet::new();
        let mut sounds = 0;
        for path in self.entries.keys() {
            if path == "addoninfo.txt" || path.starts_with("addonimage.") {
                continue;
            }
            let pieces: Vec<_> = path.split('/').collect();
            dirs.insert(if pieces.len() == 1 {
                "(根目录)".into()
            } else {
                pieces[..(pieces.len() - 1).min(2)].join("/")
            });
            if path.starts_with("sound/") && (path.ends_with(".wav") || path.ends_with(".mp3")) {
                sounds += 1;
            }
        }
        let modified = self
            .identities
            .iter()
            .map(|(_, s)| s.modified_ms)
            .fold(0.0, f64::max);
        json!({"title":preview["title"],"hasTitle":self.metadata["addontitle"].as_str().is_some_and(|s|!s.is_empty()),
            "author":self.metadata["addonauthor"].as_str().unwrap_or_default(),"version":self.metadata["addonversion"].as_str().unwrap_or_default(),
            "description":self.metadata["addondescription"].as_str().unwrap_or_default(),"sizeMB":preview["sizeMB"],"fileCount":self.entries.len(),
            "dirs":dirs,"soundCount":sounds,"hasThumbnail":self.entries.contains_key("addonimage.jpg"),"warning":self.warning,
            "packageVersion":self.identities.iter().map(|(_,s)|s.stamp()).collect::<Vec<_>>().join("|"),
            "updatedAt":chrono::DateTime::from_timestamp_millis(modified as i64).map(|v|v.to_rfc3339_opts(chrono::SecondsFormat::Millis,true)).unwrap_or_default()})
    }
    pub fn info(&self) -> Value {
        let mut info = self.inventory();
        info["file"] = json!(self.file);
        info["versionLabel"] = info["version"].clone();
        info["version"] = json!(self.format_version);
        info["resources"] = json!(self
            .entries
            .keys()
            .filter(|path| path.as_str() != "addoninfo.txt" && !path.starts_with("addonimage."))
            .collect::<Vec<_>>());
        info["files"] = json!(self
            .volumes
            .iter()
            .zip(&self.versions)
            .map(|((file, size), identity)| json!({"file":file,"size":size,"identity":identity}))
            .collect::<Vec<_>>());
        info["thumbnail"] = self
            .entries
            .get("addonimage.jpg")
            .map(|entry| json!({"path":entry.path,"size":entry.size}))
            .unwrap_or(Value::Null);
        info
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(resource: &[u8], data: &[u8]) -> Vec<u8> {
        fixture_path(b"txt", b" ", resource, data)
    }
    fn fixture_path(ext: &[u8], directory: &[u8], resource: &[u8], data: &[u8]) -> Vec<u8> {
        let mut tree = ext.to_vec();
        tree.push(0);
        tree.extend_from_slice(directory);
        tree.push(0);
        tree.extend_from_slice(resource);
        tree.push(0);
        tree.extend_from_slice(&crc32fast::hash(data).to_le_bytes());
        tree.extend_from_slice(&(data.len() as u16).to_le_bytes());
        tree.extend_from_slice(&0x7fffu16.to_le_bytes());
        tree.extend_from_slice(&[0; 8]);
        tree.extend_from_slice(&0xffffu16.to_le_bytes());
        tree.extend_from_slice(data);
        tree.extend_from_slice(&[0, 0, 0]);
        let mut out = 0x55aa1234u32.to_le_bytes().to_vec();
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(tree.len() as u32).to_le_bytes());
        out.extend(tree);
        out
    }
    #[test]
    fn reads_preload_metadata_and_rejects_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mod.vpk");
        fs::write(
            &file,
            fixture(b"addoninfo", br#""AddonInfo" { "addonTitle" "Campaign" }"#),
        )
        .unwrap();
        assert_eq!(
            Vpk::open(&file).unwrap().preview().unwrap()["title"],
            "Campaign"
        );
        fs::write(&file, fixture(b"../outside", b"escape")).unwrap();
        assert!(Vpk::open(&file).is_err());
        fs::write(&file, &fixture(b"addoninfo", b"data")[..15]).unwrap();
        assert!(Vpk::open(&file).is_err());
    }

    #[test]
    fn reads_legacy_paths_without_blocking_mod_selection() {
        let dir = tempfile::tempdir().unwrap();
        let content = dir.path().join("left4dead2");
        fs::create_dir_all(content.join("addons")).unwrap();
        let file = content.join("addons/mod.vpk");
        let data = b"legacy resource";
        fs::write(&file, fixture(b"summer_scent_2 - \xb8\xb1\xb1\xbe", data)).unwrap();
        fs::write(
            content.join("addonlist.txt"),
            b"\"AddonList\" { \"mod.vpk\" \"0\" }",
        )
        .unwrap();
        let ctx = Context::default();
        let vpk = Vpk::open(&file).unwrap();
        let entry = vpk.entry("summer_scent_2 - 副本.txt").unwrap();
        let mut output = Vec::new();
        assert_eq!(
            entry.copy_to(&mut output, &ctx, true, |_| {}).unwrap(),
            data.len() as u64
        );
        assert_eq!(output, data);
        assert!(vpk.preview().unwrap()["warning"]
            .as_str()
            .unwrap()
            .contains("GB18030"));

        let scan = crate::mods::Mods::default()
            .call(
                "mod-scan",
                &json!({"gameRoot":dir.path()}),
                &Value::Null,
                &ctx,
            )
            .unwrap();
        let item = &scan["mods"][0];
        assert_eq!(scan["mods"].as_array().unwrap().len(), 1);
        assert_eq!(scan["writable"], true);
        assert!(item["error"].is_null());
        assert_eq!(item["enabled"], false);
        assert_eq!(item["fileCount"], 1);

        let mut corrupt = fixture(b"summer_scent_2 - \xb8\xb1\xb1\xbe", data);
        let last_data = corrupt.len() - 4;
        corrupt[last_data] ^= 1;
        fs::write(&file, corrupt).unwrap();
        let vpk = Vpk::open(&file).unwrap();
        assert!(vpk
            .entry("summer_scent_2 - 副本.txt")
            .unwrap()
            .copy_to(&mut std::io::sink(), &ctx, true, |_| {})
            .is_err());
    }

    #[test]
    fn reads_ravine_windows1251_paths_without_blocking_mod_selection() {
        let dir = tempfile::tempdir().unwrap();
        let content = dir.path().join("left4dead2");
        fs::create_dir_all(content.join("addons")).unwrap();
        let file = content.join("addons/ravine.vpk");
        let ctx = Context::default();
        for (directory, name, path) in [
            (
                b"materials/models/survivors/teenangst/\xea\xee\xef\xe8\xe8".as_slice(),
                b"zoey_head2".as_slice(),
                "materials/models/survivors/teenangst/копии/zoey_head2.vtf",
            ),
            (
                b"materials/models/survivors/manager".as_slice(),
                b"\xca\xee\xef\xe8\xff louis_color2".as_slice(),
                "materials/models/survivors/manager/Копия louis_color2.vtf",
            ),
        ] {
            let data = b"ravine texture";
            fs::write(&file, fixture_path(b"vtf", directory, name, data)).unwrap();
            let vpk = Vpk::open(&file).unwrap();
            let entry = vpk.entry(path).unwrap();
            assert_eq!(entry.raw_names(), (b"vtf".as_slice(), directory, name));
            let mut output = Vec::new();
            entry.copy_to(&mut output, &ctx, true, |_| {}).unwrap();
            assert_eq!(output, data);
            let preview = vpk.preview().unwrap();
            let warning = preview["warning"].as_str().unwrap();
            assert!(warning.contains("Windows-1251"));
            assert!(!warning.contains("GB18030"));
        }
        let scan = crate::mods::Mods::default()
            .call(
                "mod-scan",
                &json!({"gameRoot":dir.path()}),
                &Value::Null,
                &ctx,
            )
            .unwrap();
        assert_eq!(scan["mods"].as_array().unwrap().len(), 1);
        assert_eq!(scan["writable"], true);
        assert!(scan["mods"][0]["error"].is_null());
        assert_eq!(scan["mods"][0]["fileCount"], 1);
    }

    #[test]
    fn reports_mixed_legacy_encodings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mod.vpk");
        let mut bytes = fixture(b"\xb8\xb1\xb1\xbe", b"Chinese");
        bytes.pop();
        bytes.extend_from_slice(&fixture(b"\xca\xee\xef\xe8\xff", b"Russian")[12..]);
        let tree_size = (bytes.len() - 12) as u32;
        bytes[8..12].copy_from_slice(&tree_size.to_le_bytes());
        fs::write(&file, bytes).unwrap();
        let vpk = Vpk::open(&file).unwrap();
        assert_eq!(
            vpk.entry("副本.txt").unwrap().read(1024).unwrap(),
            b"Chinese"
        );
        assert_eq!(
            vpk.entry("Копия.txt").unwrap().read(1024).unwrap(),
            b"Russian"
        );
        assert!(vpk.preview().unwrap()["warning"]
            .as_str()
            .unwrap()
            .contains("GB18030、Windows-1251"));
    }

    #[test]
    fn preserves_utf8_and_rejects_invalid_legacy_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mod.vpk");
        fs::write(&file, fixture("summer_scent_2 - 副本".as_bytes(), b"data")).unwrap();
        let vpk = Vpk::open(&file).unwrap();
        assert!(vpk.entry("summer_scent_2 - 副本.txt").is_some());
        assert!(!vpk.preview().unwrap()["warning"]
            .as_str()
            .unwrap()
            .contains("GB18030"));
        for name in [
            b"invalid\x98".as_slice(),
            b"../\xb8\xb1\xb1\xbe",
            b"/\xb8\xb1\xb1\xbe",
            b"C:\\x\xb8\xb1\xb1\xbe",
            b"../\xca\xee\xef\xe8\xff",
            b"/\xca\xee\xef\xe8\xff",
            b"C:\\\xca\xee\xef\xe8\xff",
        ] {
            fs::write(&file, fixture(name, b"data")).unwrap();
            assert_eq!(Vpk::open(&file).err().unwrap().code, "invalid_vpk");
        }
    }
}
