use crate::css::value::Rgba;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Size {
    /// Absolute size in CSS px.
    Px(f32),
    /// Multiplier on the inherited size.
    Scale(f32),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpanAttrs {
    pub fg: Option<Rgba>,
    pub bg: Option<Rgba>,
    pub fg_alpha: Option<f32>,
    pub weight: Option<u16>,
    pub italic: Option<bool>,
    pub family: Option<String>,
    pub size: Vec<Size>,
    pub underline: bool,
    pub strikethrough: bool,
    pub letter_spacing: Option<f32>,
    pub rise: f32,
}

impl SpanAttrs {
    pub fn resolve_size(&self, base: f32) -> f32 {
        let mut s = base;
        for sz in &self.size {
            s = match sz {
                Size::Px(p) => *p,
                Size::Scale(k) => s * k,
            };
        }
        s
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub text: String,
    pub attrs: SpanAttrs,
}

pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

fn decode_entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        n if n.starts_with("#x") || n.starts_with("#X") => char::from_u32(u32::from_str_radix(&n[2..], 16).ok()?)?,
        n if n.starts_with('#') => char::from_u32(n[1..].parse().ok()?)?,
        _ => return None,
    })
}

fn parse_pango_color(v: &str) -> Option<Rgba> {
    let v = v.trim();
    if v.starts_with('#') {
        return Rgba::parse_hex(v);
    }
    Rgba::named(v)
}

const PT: f32 = 96.0 / 72.0;

fn size_keyword(v: &str) -> Option<Size> {
    Some(match v {
        "xx-small" => Size::Scale(0.5787),
        "x-small" => Size::Scale(0.6944),
        "small" => Size::Scale(0.8333),
        "medium" => Size::Scale(1.0),
        "large" => Size::Scale(1.2),
        "x-large" => Size::Scale(1.44),
        "xx-large" => Size::Scale(1.728),
        "smaller" => Size::Scale(1.0 / 1.2),
        "larger" => Size::Scale(1.2),
        _ => return None,
    })
}

fn parse_size(v: &str) -> Option<Size> {
    let v = v.trim();
    if let Some(k) = size_keyword(v) {
        return Some(k);
    }
    if let Some(p) = v.strip_suffix('%') {
        return Some(Size::Scale(p.trim().parse::<f32>().ok()? / 100.0));
    }
    if let Some(p) = v.strip_suffix("pt") {
        return Some(Size::Px(p.trim().parse::<f32>().ok()? * PT));
    }
    if let Some(p) = v.strip_suffix("px") {
        return Some(Size::Px(p.trim().parse::<f32>().ok()?));
    }
    // Plain integers are in 1024ths of a point.
    Some(Size::Px(v.parse::<f32>().ok()? / 1024.0 * PT))
}

fn parse_weight(v: &str) -> Option<u16> {
    Some(match v.trim().to_ascii_lowercase().as_str() {
        "thin" => 100,
        "ultralight" | "extralight" => 200,
        "light" => 300,
        "semilight" => 350,
        "book" => 380,
        "normal" | "regular" => 400,
        "medium" => 500,
        "semibold" | "demibold" => 600,
        "bold" => 700,
        "ultrabold" | "extrabold" => 800,
        "heavy" | "black" => 900,
        "ultraheavy" => 1000,
        n => n.parse().ok()?,
    })
}

/// Parses a Pango font description such as "Sans Bold 10" or just "10".
pub fn apply_font_desc(a: &mut SpanAttrs, desc: &str) {
    let mut words: Vec<&str> = desc.split_whitespace().collect();
    if let Some(last) = words.last() {
        let (num, px) = match last.strip_suffix("px") {
            Some(n) => (n, true),
            None => (*last, false),
        };
        if let Ok(n) = num.trim_end_matches(',').parse::<f32>() {
            a.size.push(Size::Px(if px { n } else { n * PT }));
            words.pop();
        }
    }
    loop {
        let Some(last) = words.last() else { break };
        let l = last.to_ascii_lowercase();
        if let Some(w) = parse_weight(&l).filter(|_| l.parse::<f32>().is_err()) {
            a.weight = Some(w);
        } else if l == "italic" || l == "oblique" {
            a.italic = Some(true);
        } else if matches!(l.as_str(), "normal" | "roman" | "condensed" | "expanded" | "small-caps") {
        } else {
            break;
        }
        words.pop();
    }
    if !words.is_empty() {
        a.family = Some(words.join(" ").trim_end_matches(',').to_string());
    }
}

fn apply_attr(a: &mut SpanAttrs, key: &str, val: &str) {
    match key {
        "foreground" | "fgcolor" | "color" => a.fg = parse_pango_color(val),
        "background" | "bgcolor" => a.bg = parse_pango_color(val),
        "alpha" | "fgalpha" => {
            let v = val.trim();
            a.fg_alpha = if let Some(p) = v.strip_suffix('%') {
                p.parse::<f32>().ok().map(|p| p / 100.0)
            } else {
                v.parse::<f32>().ok().map(|n| n / 65535.0)
            };
        }
        "weight" | "font_weight" => a.weight = parse_weight(val),
        "style" | "font_style" => a.italic = Some(val == "italic" || val == "oblique"),
        "font_family" | "face" => a.family = Some(val.to_string()),
        "size" | "font_size" => {
            if let Some(s) = parse_size(val) {
                a.size.push(s);
            }
        }
        "font" | "font_desc" => apply_font_desc(a, val),
        "underline" => a.underline = val != "none" && val != "false",
        "strikethrough" => a.strikethrough = val == "true",
        "letter_spacing" => a.letter_spacing = val.parse::<f32>().ok().map(|v| v / 1024.0 * PT),
        "rise" => {
            a.rise = if let Some(p) = val.strip_suffix("pt") {
                p.parse::<f32>().unwrap_or(0.0) * PT
            } else if let Some(p) = val.strip_suffix("px") {
                p.parse::<f32>().unwrap_or(0.0)
            } else {
                val.parse::<f32>().unwrap_or(0.0) / 1024.0 * PT
            }
        }
        _ => {}
    }
}

/// Parses Pango markup. Returns None if the markup is malformed.
pub fn parse(markup: &str) -> Option<Vec<Span>> {
    let mut spans: Vec<Span> = Vec::new();
    let mut stack: Vec<(String, SpanAttrs)> = vec![(String::new(), SpanAttrs::default())];
    let mut text = String::new();
    let b = markup.as_bytes();
    let mut i = 0;
    let flush = |text: &mut String, spans: &mut Vec<Span>, attrs: &SpanAttrs| {
        if !text.is_empty() {
            if let Some(last) = spans.last_mut() {
                if last.attrs == *attrs {
                    last.text.push_str(text);
                    text.clear();
                    return;
                }
            }
            spans.push(Span { text: std::mem::take(text), attrs: attrs.clone() });
        }
    };
    while i < b.len() {
        match b[i] {
            b'<' => {
                let end = markup[i..].find('>')? + i;
                let tag = &markup[i + 1..end];
                i = end + 1;
                let cur = stack.last().unwrap().1.clone();
                flush(&mut text, &mut spans, &cur);
                if let Some(name) = tag.strip_prefix('/') {
                    let name = name.trim();
                    let (open, _) = stack.last()?;
                    if open != name || stack.len() == 1 {
                        return None;
                    }
                    stack.pop();
                    continue;
                }
                let self_closing = tag.ends_with('/');
                let tag = tag.trim_end_matches('/');
                let (name, rest) = match tag.find(char::is_whitespace) {
                    Some(p) => (&tag[..p], &tag[p..]),
                    None => (tag, ""),
                };
                let mut a = cur.clone();
                match name {
                    "b" => a.weight = Some(700),
                    "i" => a.italic = Some(true),
                    "u" => a.underline = true,
                    "s" => a.strikethrough = true,
                    "tt" => a.family = Some("monospace".into()),
                    "big" => a.size.push(Size::Scale(1.2)),
                    "small" => a.size.push(Size::Scale(1.0 / 1.2)),
                    "sub" => {
                        a.size.push(Size::Scale(1.0 / 1.2));
                        a.rise -= 3.0;
                    }
                    "sup" => {
                        a.size.push(Size::Scale(1.0 / 1.2));
                        a.rise += 3.0;
                    }
                    "span" | "markup" => {}
                    _ => return None,
                }
                if name == "span" {
                    let mut r = rest.trim();
                    while !r.is_empty() {
                        let eq = r.find('=')?;
                        let key = r[..eq].trim();
                        let after = r[eq + 1..].trim_start();
                        let q = after.chars().next()?;
                        if q != '"' && q != '\'' {
                            return None;
                        }
                        let close = after[1..].find(q)? + 1;
                        let raw = &after[1..close];
                        let val = unescape(raw)?;
                        apply_attr(&mut a, key, &val);
                        r = after[close + 1..].trim_start();
                    }
                }
                if !self_closing {
                    stack.push((name.to_string(), a));
                }
            }
            b'&' => {
                let end = markup[i..].find(';')? + i;
                let ch = decode_entity(&markup[i + 1..end])?;
                text.push(ch);
                i = end + 1;
            }
            _ => {
                let next = markup[i..].find(['<', '&']).map(|p| p + i).unwrap_or(b.len());
                text.push_str(&markup[i..next]);
                i = next;
            }
        }
    }
    if stack.len() != 1 {
        return None;
    }
    let cur = stack.last().unwrap().1.clone();
    flush(&mut text, &mut spans, &cur);
    Some(spans)
}

fn unescape(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        let end = rest[p..].find(';')? + p;
        out.push(decode_entity(&rest[p + 1..end])?);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// Markup parse with GTK-like fallback: malformed markup is shown as plain text.
pub fn parse_or_plain(markup: &str) -> Vec<Span> {
    parse(markup).unwrap_or_else(|| vec![Span { text: markup.to_string(), attrs: SpanAttrs::default() }])
}

pub fn plain(text: &str) -> Vec<Span> {
    vec![Span { text: text.to_string(), attrs: SpanAttrs::default() }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_spans() {
        let s = parse("<span weight='bold' foreground='#FF0000'>50% 󱐋</span> x").unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].attrs.weight, Some(700));
        assert!(s[0].attrs.fg.is_some());
        assert_eq!(s[1].text, " x");
    }

    #[test]
    fn sizes() {
        let s = parse("<span size='130%'>a</span><span font='10'>b</span><span size='12pt'>c</span>").unwrap();
        assert_eq!(s[0].attrs.resolve_size(12.0), 12.0 * 1.3);
        assert!((s[1].attrs.resolve_size(12.0) - 13.333).abs() < 0.01);
        assert!((s[2].attrs.resolve_size(12.0) - 16.0).abs() < 0.01);
    }

    #[test]
    fn malformed_is_none() {
        assert!(parse("<b>x").is_none());
        assert!(parse("a & b").is_none());
        assert_eq!(parse("a &amp; b").unwrap()[0].text, "a & b");
    }
}
