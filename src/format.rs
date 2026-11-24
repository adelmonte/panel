use serde_json::Value;

/// A formatting argument, mirroring the fmt::arg values waybar passes.
#[derive(Clone, Debug)]
pub enum Arg {
    Str(String),
    Int(i64),
    Float(f64),
}

impl From<&str> for Arg {
    fn from(s: &str) -> Self {
        Arg::Str(s.to_string())
    }
}
impl From<String> for Arg {
    fn from(s: String) -> Self {
        Arg::Str(s)
    }
}
impl From<i64> for Arg {
    fn from(v: i64) -> Self {
        Arg::Int(v)
    }
}
impl From<i32> for Arg {
    fn from(v: i32) -> Self {
        Arg::Int(v as i64)
    }
}
impl From<u32> for Arg {
    fn from(v: u32) -> Self {
        Arg::Int(v as i64)
    }
}
impl From<usize> for Arg {
    fn from(v: usize) -> Self {
        Arg::Int(v as i64)
    }
}
impl From<f64> for Arg {
    fn from(v: f64) -> Self {
        Arg::Float(v)
    }
}

fn apply_spec(a: &Arg, spec: &str) -> String {
    // Supports [[fill]align][width][.precision][type] for the common cases.
    let mut s = spec;
    let mut fill = ' ';
    let mut align: Option<char> = None;
    let chars: Vec<char> = s.chars().collect();
    if chars.len() >= 2 && matches!(chars[1], '<' | '>' | '^') {
        fill = chars[0];
        align = Some(chars[1]);
        s = &s[chars[0].len_utf8() + 1..];
    } else if !chars.is_empty() && matches!(chars[0], '<' | '>' | '^') {
        align = Some(chars[0]);
        s = &s[1..];
    }
    let zero = s.starts_with('0');
    if zero {
        s = &s[1..];
    }
    let wend = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let width: usize = s[..wend].parse().unwrap_or(0);
    s = &s[wend..];
    let mut precision = None;
    if let Some(r) = s.strip_prefix('.') {
        let pend = r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len());
        precision = r[..pend].parse::<usize>().ok();
        s = &r[pend..];
    }
    let ty = s.chars().next();
    let body = match (a, ty, precision) {
        (Arg::Float(f), _, Some(p)) => format!("{f:.p$}"),
        (Arg::Int(i), Some('f'), p) => format!("{:.*}", p.unwrap_or(6), *i as f64),
        (Arg::Float(f), Some('f'), None) => format!("{f:.6}"),
        (Arg::Float(f), _, None) => {
            let s = format!("{f}");
            s
        }
        (Arg::Int(i), _, _) => i.to_string(),
        (Arg::Str(st), _, Some(p)) => st.chars().take(p).collect(),
        (Arg::Str(st), _, None) => st.clone(),
    };
    let len = body.chars().count();
    if len >= width {
        return body;
    }
    let pad = width - len;
    let numeric = !matches!(a, Arg::Str(_));
    if zero && align.is_none() && numeric {
        let (sign, rest) = if body.starts_with('-') { ("-", &body[1..]) } else { ("", body.as_str()) };
        return format!("{sign}{}{rest}", "0".repeat(pad));
    }
    let align = align.unwrap_or(if numeric { '>' } else { '<' });
    let f = fill.to_string();
    match align {
        '>' => format!("{}{body}", f.repeat(pad)),
        '^' => format!("{}{body}{}", f.repeat(pad / 2), f.repeat(pad - pad / 2)),
        _ => format!("{body}{}", f.repeat(pad)),
    }
}

/// fmt-style formatting with `{}` (positional) and `{name}` / `{name:spec}` named args.
/// Unknown names render as-is so typos stay visible, like waybar's fmt errors.
pub fn format(fmt: &str, positional: Option<&Arg>, named: &[(&str, Arg)]) -> String {
    let mut out = String::with_capacity(fmt.len() + 16);
    let mut it = fmt.char_indices().peekable();
    let b = fmt;
    while let Some((i, c)) = it.next() {
        match c {
            '{' => {
                if let Some(&(_, '{')) = it.peek() {
                    it.next();
                    out.push('{');
                    continue;
                }
                let Some(end) = b[i + 1..].find('}') else {
                    out.push_str(&b[i..]);
                    break;
                };
                let inner = &b[i + 1..i + 1 + end];
                while let Some(&(j, _)) = it.peek() {
                    if j <= i + 1 + end {
                        it.next();
                    } else {
                        break;
                    }
                }
                let (name, spec) = inner.split_once(':').unwrap_or((inner, ""));
                let arg = if name.is_empty() || name == "0" {
                    positional.cloned()
                } else {
                    named.iter().find(|(n, _)| *n == name).map(|(_, a)| a.clone())
                };
                match arg {
                    Some(a) => out.push_str(&apply_spec(&a, spec)),
                    None => {
                        out.push('{');
                        out.push_str(inner);
                        out.push('}');
                    }
                }
            }
            '}' => {
                if let Some(&(_, '}')) = it.peek() {
                    it.next();
                }
                out.push('}');
            }
            c => out.push(c),
        }
    }
    out
}

/// waybar's ALabel::getIcon.
pub fn get_icon(icons: Option<&Value>, percentage: u16, alts: &[&str], max: u16) -> String {
    let Some(icons) = icons else { return String::new() };
    let mut node = icons;
    if let Value::Object(map) = icons {
        let mut found = None;
        for alt in alts {
            if !alt.is_empty() {
                if let Some(v) = map.get(*alt) {
                    if v.is_string() || v.is_array() {
                        found = Some(v);
                        break;
                    }
                }
            }
        }
        node = match found.or_else(|| map.get("default")) {
            Some(v) => v,
            None => return String::new(),
        };
    }
    match node {
        Value::String(s) => s.clone(),
        Value::Array(arr) if !arr.is_empty() => {
            if arr.iter().all(|v| v.is_object()) {
                for v in arr {
                    let m = v.get("max").and_then(Value::as_u64).unwrap_or(u64::MAX);
                    if (percentage as u64) <= m {
                        return v.get("icon").and_then(Value::as_str).unwrap_or("").to_string();
                    }
                }
                return arr.last().and_then(|v| v.get("icon")).and_then(Value::as_str).unwrap_or("").to_string();
            }
            let size = arr.len() as u32;
            let max = if max == 0 { 100 } else { max as u32 };
            let step = (max / size).max(1);
            let idx = ((percentage as u32) / step).min(size - 1) as usize;
            arr[idx].as_str().unwrap_or("").to_string()
        }
        _ => String::new(),
    }
}

/// waybar's pow_format with the default (unaligned, auto scale) spec.
pub fn pow_format(val: u64, unit: &str, binary: bool) -> String {
    let units = ["", "k", "M", "G", "T", "P"];
    let base: f64 = if binary { 1024.0 } else { 1000.0 };
    let mut fraction = val as f64;
    let mut pow = 0;
    while pow + 1 < units.len() && fraction / base >= 1.0 {
        fraction /= base;
        pow += 1;
    }
    let prefix = format!("{}{}", units[pow], if binary && pow > 0 { "i" } else { "" });
    format!("{fraction:.1}{prefix}{unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_and_positional() {
        let s = format("{icon} {}%  {freq:.1f}", Some(&Arg::Int(5)), &[("icon", "x".into()), ("freq", Arg::Float(5.18))]);
        assert_eq!(s, "x 5%  5.2");
    }

    #[test]
    fn icons() {
        let v: Value = serde_json::json!(["a", "b", "c", "d", "e"]);
        assert_eq!(get_icon(Some(&v), 100, &[], 100), "e");
        assert_eq!(get_icon(Some(&v), 39, &[], 100), "b");
        let o: Value = serde_json::json!({"default": ["x","y","z"]});
        assert_eq!(get_icon(Some(&o), 50, &["x"], 100), "y");
    }
}
