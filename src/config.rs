use std::path::{Path, PathBuf};

use serde_json::Value;

pub const DEFAULT_CONFIG: &str = include_str!("../examples/default.jsonc");
pub const DEFAULT_STYLE: &str = include_str!("../examples/style.css");

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home().join(".config"))
}

/// Expands a leading `~` and `$VAR` / `${VAR}` references.
pub fn expand_path(p: &str) -> PathBuf {
    let mut s = String::new();
    let rest = if p == "~" || p.starts_with("~/") {
        s.push_str(&home().to_string_lossy());
        &p[1..]
    } else {
        p
    };
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'$' && i + 1 < b.len() {
            let (name, end) = if b[i + 1] == b'{' {
                match rest[i + 2..].find('}') {
                    Some(e) => (&rest[i + 2..i + 2 + e], i + 3 + e),
                    None => ("", i),
                }
            } else {
                let e = rest[i + 1..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).map(|e| i + 1 + e).unwrap_or(rest.len());
                (&rest[i + 1..e], e)
            };
            if !name.is_empty() {
                s.push_str(&std::env::var(name).unwrap_or_default());
                i = end;
                continue;
            }
        }
        let ch = rest[i..].chars().next().unwrap();
        s.push(ch);
        i += ch.len_utf8();
    }
    PathBuf::from(s)
}

/// Strips // and /* */ comments and trailing commas so serde_json can read JSONC. Newlines
/// are kept so error positions still match the file.
pub fn strip_jsonc(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    // A comma waiting to see whether the next token closes a list, and the whitespace after it.
    let mut pending: Option<String> = None;
    let mut chars = src.chars().peekable();
    let emit = |out: &mut String, pending: &mut Option<String>, keep_comma: bool, c: char| {
        if let Some(ws) = pending.take() {
            if keep_comma {
                out.push(',');
            }
            out.push_str(&ws);
        }
        out.push(c);
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                emit(&mut out, &mut pending, true, c);
                while let Some(n) = chars.next() {
                    out.push(n);
                    match n {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        match &mut pending {
                            Some(ws) => ws.push(n),
                            None => out.push(n),
                        }
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = ' ';
                for n in chars.by_ref() {
                    if prev == '*' && n == '/' {
                        break;
                    }
                    if n == '\n' {
                        match &mut pending {
                            Some(ws) => ws.push(n),
                            None => out.push(n),
                        }
                    }
                    prev = n;
                }
            }
            ',' => {
                if let Some(ws) = pending.take() {
                    out.push(',');
                    out.push_str(&ws);
                }
                pending = Some(String::new());
            }
            c if c.is_whitespace() => match &mut pending {
                Some(ws) => ws.push(c),
                None => out.push(c),
            },
            '}' | ']' => emit(&mut out, &mut pending, false, c),
            _ => emit(&mut out, &mut pending, true, c),
        }
    }
    if let Some(ws) = pending {
        out.push(',');
        out.push_str(&ws);
    }
    out
}

pub fn parse_jsonc(src: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(&strip_jsonc(src))
}

pub fn load_json(path: &Path) -> Result<Value, String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_jsonc(&src).map_err(|e| format!("{}: {e}", path.display()))
}

/// The config at `path` (the built-in default when the file doesn't exist) and the problems
/// found in it, or why it couldn't be read or parsed.
pub fn load(path: &Path) -> Result<(Value, Vec<String>), String> {
    let config = if path.exists() { load_json(path)? } else { parse_jsonc(DEFAULT_CONFIG).expect("built-in config") };
    let problems = crate::validate::check(&config);
    Ok((config, problems))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonc() {
        let v: Value = serde_json::from_str(&strip_jsonc("{\n // c\n \"a\": \"x//y\\\"\", /* b */ \"b\": [1,2, // d\n],\n \"c\": {\"d\": 1,/* e */},\n}")).unwrap();
        assert_eq!(v["a"], "x//y\"");
        assert_eq!(v["b"][1], 2);
        assert_eq!(v["c"]["d"], 1);
        let err = serde_json::from_str::<Value>(&strip_jsonc("{\n/* a\nb */\n\"x\": ,\n}")).unwrap_err();
        assert_eq!(err.line(), 5);
    }
}
