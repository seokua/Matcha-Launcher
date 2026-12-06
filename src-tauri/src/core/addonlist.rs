use crate::{mod_files, Context, Error, Result};
use std::{
    collections::BTreeMap,
    fs,
    ops::Range,
    path::{Path, PathBuf},
};

fn invalid() -> Error {
    Error::new(
        "invalid_addonlist",
        "addonlist.txt 格式需要检查；原文件保持原样。",
    )
}
#[derive(Debug)]
struct Token {
    text: String,
    span: Range<usize>,
    brace: bool,
}
#[derive(Clone)]
pub struct ValueSpan {
    pub enabled: bool,
    key: Range<usize>,
    value: Range<usize>,
}
enum Encoding {
    Utf8,
    Utf16,
    Gb18030,
}
pub struct Document {
    text: String,
    encoding: Encoding,
    pub original: Option<Vec<u8>>,
    pub values: BTreeMap<String, ValueSpan>,
    closing: usize,
}
pub fn key(raw: &str) -> String {
    raw.replace('\\', "/").to_lowercase()
}

impl Document {
    pub fn read(path: &Path) -> Result<Self> {
        let original = if mod_files::present(path)? {
            let stat = mod_files::regular(path)?;
            if stat.len() > 1024 * 1024 {
                return Err(invalid());
            }
            Some(fs::read(path)?)
        } else {
            None
        };
        let (text, encoding) = match original.as_deref() {
            None => ("\"AddonList\"\r\n{\r\n}\r\n".into(), Encoding::Utf8),
            Some(bytes) if bytes.starts_with(&[255, 254]) => {
                if bytes.len() % 2 != 0 {
                    return Err(invalid());
                }
                let units: Vec<_> = bytes[2..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                    .collect();
                (
                    String::from_utf16(&units).map_err(|_| invalid())?,
                    Encoding::Utf16,
                )
            }
            Some(bytes) => match std::str::from_utf8(bytes) {
                Ok(text) => (text.into(), Encoding::Utf8),
                Err(_) => {
                    let (text, errors) = encoding_rs::GB18030.decode_without_bom_handling(bytes);
                    let (encoded, _, encode_errors) = encoding_rs::GB18030.encode(&text);
                    if errors || encode_errors || encoded.as_ref() != bytes {
                        return Err(invalid());
                    }
                    (text.into_owned(), Encoding::Gb18030)
                }
            },
        };
        let mut tokens = Vec::new();
        let mut at = 0;
        while at < text.len() {
            let c = text[at..].chars().next().ok_or_else(invalid)?;
            if c.is_whitespace() || c == '\u{feff}' {
                at += c.len_utf8();
                continue;
            }
            if text[at..].starts_with("//") {
                at += text[at..].find('\n').unwrap_or(text.len() - at);
                continue;
            }
            let start = at;
            let mut value = String::new();
            let mut brace = false;
            if c == '{' || c == '}' {
                at += 1;
                value.push(c);
                brace = true;
            } else if c == '"' {
                at += 1;
                let mut closed = false;
                while at < text.len() {
                    let c = text[at..].chars().next().ok_or_else(invalid)?;
                    at += c.len_utf8();
                    if c == '"' {
                        closed = true;
                        break;
                    }
                    if c == '\\' && (text[at..].starts_with('\\') || text[at..].starts_with('"')) {
                        value.push(text.as_bytes()[at] as char);
                        at += 1;
                    } else {
                        value.push(c);
                    }
                }
                if !closed {
                    return Err(invalid());
                }
            } else {
                while at < text.len() {
                    let c = text[at..].chars().next().ok_or_else(invalid)?;
                    if c.is_whitespace() || c == '{' || c == '}' {
                        break;
                    }
                    value.push(c);
                    at += c.len_utf8();
                }
            }
            tokens.push(Token {
                text: value,
                span: start..at,
                brace,
            });
        }
        if tokens.len() < 3
            || tokens[0].text.to_lowercase() != "addonlist"
            || tokens[0].brace
            || tokens[1].text != "{"
            || tokens.last().is_none_or(|t| t.text != "}")
            || (tokens.len() - 3) % 2 != 0
        {
            return Err(invalid());
        }
        let mut values = BTreeMap::new();
        for pair in tokens[2..tokens.len() - 1].as_chunks::<2>().0 {
            if pair[0].brace || pair[1].brace || !["0", "1"].contains(&pair[1].text.as_str()) {
                return Err(invalid());
            }
            let k = key(&pair[0].text);
            if values
                .insert(
                    k,
                    ValueSpan {
                        enabled: pair[1].text == "1",
                        key: pair[0].span.clone(),
                        value: pair[1].span.clone(),
                    },
                )
                .is_some()
            {
                return Err(invalid());
            }
        }
        Ok(Self {
            text,
            encoding,
            original,
            values,
            closing: tokens.last().ok_or_else(invalid)?.span.start,
        })
    }
    pub fn update(&self, changes: &[(String, bool)], remove: &[String]) -> Result<Vec<u8>> {
        let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
        let mut added = Vec::new();
        for k in remove {
            if let Some(v) = self.values.get(&key(k)) {
                replacements.push((v.key.clone(), String::new()));
                replacements.push((v.value.clone(), String::new()));
            }
        }
        for (file, enabled) in changes {
            if file.chars().any(|c| c == '"' || c.is_control()) {
                return Err(invalid());
            }
            let digit = if *enabled { "1" } else { "0" };
            if let Some(value) = self.values.get(&key(file)) {
                if value.enabled != *enabled {
                    replacements.push((value.value.clone(), format!("\"{digit}\"")));
                }
            } else {
                added.push(format!("\t\"{}\"\t\t\"{digit}\"", file.replace('/', "\\")));
            }
        }
        let nl = if self.text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        if !added.is_empty() {
            replacements.push((self.closing..self.closing, added.join(nl) + nl));
        }
        replacements.sort_by_key(|r| std::cmp::Reverse(r.0.start));
        let mut text = self.text.clone();
        for (span, new) in replacements {
            text.replace_range(span, &new);
        }
        match self.encoding {
            Encoding::Utf8 => Ok(text.into_bytes()),
            Encoding::Utf16 => Ok([
                vec![255, 254],
                text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            ]
            .concat()),
            Encoding::Gb18030 => {
                let (bytes, _, errors) = encoding_rs::GB18030.encode(&text);
                if errors {
                    return Err(invalid());
                }
                Ok(bytes.into_owned())
            }
        }
    }
}
pub fn write(
    content: &Path,
    changes: &[(String, bool)],
    remove: &[String],
    ctx: &Context,
) -> Result<(bool, Option<PathBuf>)> {
    let path = content.join("addonlist.txt");
    let doc = Document::read(&path)?;
    let next = doc.update(changes, remove)?;
    if doc.original.as_ref() == Some(&next) {
        return Ok((false, None));
    }
    let backups = mod_files::directory(&mod_files::game_folder(content, "backups"), true, false)?;
    let tag = format!(
        "{}-{}",
        chrono::Utc::now().format("%Y-%m-%dT%H-%M-%S%.3fZ"),
        uuid::Uuid::new_v4()
    );
    let backup = if let Some(original) = &doc.original {
        let backup = backups.join(format!("addonlist-{tag}.txt"));
        mod_files::create_bytes(&backup, original)?;
        Some(backup)
    } else {
        None
    };
    mod_files::idle(ctx)?;
    let current = if mod_files::present(&path)? {
        mod_files::regular(&path)?;
        Some(fs::read(&path)?)
    } else {
        None
    };
    if current != doc.original {
        return Err(Error::new(
            "external_change",
            "addonlist.txt 已被其他程序修改，请重新应用。",
        ));
    }
    mod_files::write_bytes(&path, &next)?;
    Ok((true, backup))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_comments_unknown_entries_and_encodings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("addonlist.txt");
        let source="\"AddonList\"\r\n{\r\n // 留下注释\r\n \"unknown.vpk\" \"1\"\r\n \"mod.vpk\" \"0\" // 开关\r\n}\r\n";
        for encoding in [Encoding::Utf8, Encoding::Utf16, Encoding::Gb18030] {
            let expected = source.replace("\"mod.vpk\" \"0\"", "\"mod.vpk\" \"1\"");
            let encode = |s: &str| match encoding {
                Encoding::Utf8 => s.as_bytes().to_vec(),
                Encoding::Utf16 => [
                    vec![255, 254],
                    s.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                ]
                .concat(),
                Encoding::Gb18030 => encoding_rs::GB18030.encode(s).0.into_owned(),
            };
            fs::write(&file, encode(source)).unwrap();
            let doc = Document::read(&file).unwrap();
            assert_eq!(
                doc.update(&[("MOD.vpk".into(), true)], &[]).unwrap(),
                encode(&expected)
            );
        }
        fs::write(
            &file,
            b"\"AddonList\" {\"mod.vpk\" \"0\" \"MOD.vpk\" \"1\"}",
        )
        .unwrap();
        assert!(Document::read(&file).is_err());
    }
}
