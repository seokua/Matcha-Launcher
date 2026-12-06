use crate::{Error, Result};
use serde_json::{Map, Value};

#[derive(Debug, PartialEq)]
enum Token {
    Text(String),
    Open,
    Close,
}

pub fn parse(source: &str) -> Result<Value> {
    let error = || Error::new("invalid_vdf", "KeyValues 文本格式有误。");
    let mut tokens = Vec::new();
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() || c == '\u{feff}' {
            continue;
        }
        match c {
            '/' if chars.peek() == Some(&'/') => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        break;
                    }
                }
            }
            '{' => tokens.push(Token::Open),
            '}' => tokens.push(Token::Close),
            '"' => {
                let mut text = String::new();
                let mut closed = false;
                while let Some(c) = chars.next() {
                    if c == '"' {
                        closed = true;
                        break;
                    }
                    if c == '\\' && chars.peek().is_some_and(|c| *c == '\\' || *c == '"') {
                        text.push(chars.next().ok_or_else(error)?);
                    } else {
                        text.push(c);
                    }
                }
                if !closed {
                    return Err(error());
                }
                tokens.push(Token::Text(text));
            }
            _ => {
                let mut text = String::from(c);
                while chars
                    .peek()
                    .is_some_and(|c| !c.is_whitespace() && *c != '{' && *c != '}')
                {
                    text.push(chars.next().ok_or_else(error)?);
                }
                tokens.push(Token::Text(text));
            }
        }
    }
    fn block(tokens: &[Token], at: &mut usize, nested: bool, depth: usize) -> Result<Value> {
        if depth > 64 {
            return Err(Error::new("invalid_vdf", "KeyValues 嵌套过深。"));
        }
        let mut out = Map::new();
        while let Some(token) = tokens.get(*at) {
            *at += 1;
            let key = match token {
                Token::Text(key) => key,
                Token::Close if nested => return Ok(Value::Object(out)),
                _ => return Err(Error::new("invalid_vdf", "KeyValues 键有误。")),
            };
            let next = tokens
                .get(*at)
                .ok_or_else(|| Error::new("invalid_vdf", "KeyValues 值缺失。"))?;
            *at += 1;
            let value = match next {
                Token::Text(value) => Value::String(value.clone()),
                Token::Open => block(tokens, at, true, depth + 1)?,
                _ => return Err(Error::new("invalid_vdf", "KeyValues 值有误。")),
            };
            out.insert(key.clone(), value);
        }
        if nested {
            return Err(Error::new("invalid_vdf", "KeyValues 块未闭合。"));
        }
        Ok(Value::Object(out))
    }
    block(&tokens, &mut 0, false, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_windows_paths_and_quoted_braces() {
        assert_eq!(
            parse(
                r#"// Steam
            "Library" { "path" "D:\Steam" "name" "{library}" }"#
            )
            .unwrap()["Library"]["path"],
            r"D:\Steam"
        );
        assert!(parse(r#""a" { "b" "c" "#).is_err());
        assert!(parse(r#""a" "unterminated"#).is_err());
    }
}
