use std::path::{Path, PathBuf};

use serde_json::Value;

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

/// Strips // and /* */ comments and trailing commas so serde_json can read JSONC.
pub fn strip_jsonc(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut in_str = false;
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            if c == '\\' {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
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
                        out.push('\n');
                    }
                    prev = n;
                }
            }
            _ => out.push(c),
        }
    }
    let mut cleaned = String::with_capacity(out.len());
    let bytes: Vec<char> = out.chars().collect();
    let mut in_str = false;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if in_str {
            cleaned.push(c);
            if c == '\\' && i + 1 < bytes.len() {
                cleaned.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
            cleaned.push(c);
        } else if c == ',' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_whitespace() {
                j += 1;
            }
            if j >= bytes.len() || bytes[j] == '}' || bytes[j] == ']' {
                i += 1;
                continue;
            }
            cleaned.push(c);
        } else {
            cleaned.push(c);
        }
        i += 1;
    }
    cleaned
}

pub fn load_json(path: &Path) -> Result<Value, String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&strip_jsonc(&src)).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonc() {
        let v: Value = serde_json::from_str(&strip_jsonc("{\n // c\n \"a\": \"x//y\", /* b */ \"b\": [1,2,],\n}")).unwrap();
        assert_eq!(v["a"], "x//y");
        assert_eq!(v["b"][1], 2);
    }
}
