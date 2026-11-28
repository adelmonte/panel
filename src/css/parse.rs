use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(String),
    AtKw(String),
    Hash(String),
    Str(String),
    Num(f32, String),
    Pct(f32),
    Func(String),
    Delim(char),
    Colon,
    Semi,
    Comma,
    LBrace,
    RBrace,
    RParen,
    LBracket,
    RBracket,
    Ws,
}

pub fn tokenize(src: &str) -> Vec<Tok> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let n = chars.len();
    let is_ident_start = |c: char| c.is_alphabetic() || c == '_' || c == '-' || !c.is_ascii();
    let is_ident = |c: char| c.is_alphanumeric() || c == '_' || c == '-' || !c.is_ascii();
    while i < n {
        let c = chars[i];
        if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < n && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if c.is_whitespace() {
            while i < n && chars[i].is_whitespace() {
                i += 1;
            }
            if !matches!(out.last(), Some(Tok::Ws)) {
                out.push(Tok::Ws);
            }
            continue;
        }
        if c == '"' || c == '\'' {
            let q = c;
            i += 1;
            let mut s = String::new();
            while i < n && chars[i] != q && chars[i] != '\n' {
                if chars[i] == '\\' && i + 1 < n {
                    i += 1;
                    if chars[i] == '\n' {
                        i += 1;
                        continue;
                    }
                    let mut hex = String::new();
                    while i < n && hex.len() < 6 && chars[i].is_ascii_hexdigit() {
                        hex.push(chars[i]);
                        i += 1;
                    }
                    if !hex.is_empty() {
                        if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                            s.push(ch);
                        }
                        if i < n && chars[i] == ' ' {
                            i += 1;
                        }
                        continue;
                    }
                }
                s.push(chars[i]);
                i += 1;
            }
            i += 1;
            out.push(Tok::Str(s));
            continue;
        }
        let starts_number = c.is_ascii_digit()
            || (c == '.' && i + 1 < n && chars[i + 1].is_ascii_digit())
            || ((c == '-' || c == '+')
                && i + 1 < n
                && (chars[i + 1].is_ascii_digit()
                    || (chars[i + 1] == '.' && i + 2 < n && chars[i + 2].is_ascii_digit())));
        if starts_number {
            let start = i;
            i += 1;
            while i < n && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            if i < n && (chars[i] == 'e' || chars[i] == 'E') && i + 1 < n && chars[i + 1].is_ascii_digit() {
                i += 1;
                while i < n && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let num: f32 = chars[start..i].iter().collect::<String>().parse().unwrap_or(0.0);
            if i < n && chars[i] == '%' {
                i += 1;
                out.push(Tok::Pct(num));
            } else {
                let us = i;
                while i < n && chars[i].is_ascii_alphabetic() {
                    i += 1;
                }
                out.push(Tok::Num(num, chars[us..i].iter().collect::<String>().to_ascii_lowercase()));
            }
            continue;
        }
        if c == '@' && i + 1 < n && is_ident_start(chars[i + 1]) {
            i += 1;
            let s = i;
            while i < n && is_ident(chars[i]) {
                i += 1;
            }
            out.push(Tok::AtKw(chars[s..i].iter().collect()));
            continue;
        }
        if c == '#' && i + 1 < n && is_ident(chars[i + 1]) {
            i += 1;
            let s = i;
            while i < n && is_ident(chars[i]) {
                i += 1;
            }
            out.push(Tok::Hash(chars[s..i].iter().collect()));
            continue;
        }
        if is_ident_start(c) && !(c == '-' && i + 1 < n && !is_ident(chars[i + 1])) {
            let s = i;
            while i < n && (is_ident(chars[i]) || (chars[i] == '\\' && i + 1 < n)) {
                if chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            let name: String = chars[s..i].iter().filter(|c| **c != '\\').collect();
            if i < n && chars[i] == '(' {
                i += 1;
                if name.eq_ignore_ascii_case("url") {
                    let mut j = i;
                    while j < n && chars[j].is_whitespace() {
                        j += 1;
                    }
                    if j < n && chars[j] != '"' && chars[j] != '\'' {
                        let s2 = j;
                        while j < n && chars[j] != ')' {
                            j += 1;
                        }
                        out.push(Tok::Func("url".into()));
                        out.push(Tok::Str(chars[s2..j].iter().collect::<String>().trim().to_string()));
                        out.push(Tok::RParen);
                        i = j + 1;
                        continue;
                    }
                }
                out.push(Tok::Func(name.to_ascii_lowercase()));
            } else {
                out.push(Tok::Ident(name));
            }
            continue;
        }
        i += 1;
        out.push(match c {
            ':' => Tok::Colon,
            ';' => Tok::Semi,
            ',' => Tok::Comma,
            '{' => Tok::LBrace,
            '}' => Tok::RBrace,
            '(' => Tok::Func(String::new()),
            ')' => Tok::RParen,
            '[' => Tok::LBracket,
            ']' => Tok::RBracket,
            other => Tok::Delim(other),
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pseudo {
    Hover,
    Active,
    Disabled,
    Backdrop,
    Checked,
    Focus,
    Selected,
    Drop,
    FirstChild,
    LastChild,
    OnlyChild,
    NthChild(i32, i32),
    NthLastChild(i32, i32),
    Not(Vec<Compound>),
    Always,
    Never,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Compound {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub pseudos: Vec<Pseudo>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Comb {
    Descendant,
    Child,
    Adjacent,
    Sibling,
}

/// Parts stored right-to-left: parts[0] is the subject; each later part is related to the
/// previous one by the combinator stored alongside it.
#[derive(Debug, Clone)]
pub struct Selector {
    pub parts: Vec<(Compound, Comb)>,
    pub specificity: (u16, u16, u16),
}

#[derive(Debug, Clone)]
pub struct Decl {
    pub prop: String,
    pub value: Vec<Tok>,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub decls: Vec<Decl>,
}

#[derive(Debug, Clone, Default)]
pub struct Keyframes {
    pub frames: Vec<(f32, Vec<Decl>)>,
}

#[derive(Debug, Clone, Default)]
pub struct Sheet {
    pub rules: Vec<Rule>,
    pub colors: HashMap<String, Vec<Tok>>,
    pub keyframes: HashMap<String, Keyframes>,
    pub imported_files: Vec<PathBuf>,
    pub errors: Vec<String>,
}

struct P<'a> {
    t: &'a [Tok],
    i: usize,
}

impl<'a> P<'a> {
    fn peek(&self) -> Option<&'a Tok> {
        self.t.get(self.i)
    }
    fn next(&mut self) -> Option<&'a Tok> {
        let t = self.t.get(self.i);
        self.i += 1;
        t
    }
    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(Tok::Ws)) {
            self.i += 1;
        }
    }
    fn skip_block(&mut self) {
        let mut depth = 0;
        while let Some(t) = self.next() {
            match t {
                Tok::LBrace => depth += 1,
                Tok::RBrace => {
                    depth -= 1;
                    if depth <= 0 {
                        return;
                    }
                }
                Tok::Semi if depth == 0 => return,
                _ => {}
            }
        }
    }
    fn until(&mut self, stop: impl Fn(&Tok) -> bool) -> Vec<Tok> {
        let mut out = Vec::new();
        let mut depth = 0i32;
        while let Some(t) = self.peek() {
            if depth == 0 && stop(t) {
                break;
            }
            match t {
                Tok::Func(_) | Tok::LBracket => depth += 1,
                Tok::RParen | Tok::RBracket => depth -= 1,
                _ => {}
            }
            out.push(t.clone());
            self.i += 1;
        }
        out
    }
}

pub fn trim_ws(v: &[Tok]) -> &[Tok] {
    let mut s = 0;
    let mut e = v.len();
    while s < e && v[s] == Tok::Ws {
        s += 1;
    }
    while e > s && v[e - 1] == Tok::Ws {
        e -= 1;
    }
    &v[s..e]
}

fn parse_decls(p: &mut P) -> Vec<Decl> {
    let mut decls = Vec::new();
    loop {
        p.skip_ws();
        match p.peek() {
            None => break,
            Some(Tok::RBrace) => {
                p.i += 1;
                break;
            }
            Some(Tok::Semi) => {
                p.i += 1;
            }
            Some(Tok::Ident(name)) => {
                let name = name.to_ascii_lowercase();
                p.i += 1;
                p.skip_ws();
                if !matches!(p.peek(), Some(Tok::Colon)) {
                    p.until(|t| matches!(t, Tok::Semi | Tok::RBrace));
                    continue;
                }
                p.i += 1;
                let mut value = p.until(|t| matches!(t, Tok::Semi | Tok::RBrace));
                if let Some(pos) = value.iter().position(|t| *t == Tok::Delim('!')) {
                    value.truncate(pos);
                }
                decls.push(Decl { prop: name, value: trim_ws(&value).to_vec() });
            }
            Some(_) => {
                p.until(|t| matches!(t, Tok::Semi | Tok::RBrace));
            }
        }
    }
    decls
}

fn parse_nth(args: &[Tok]) -> Option<(i32, i32)> {
    let s: String = args
        .iter()
        .map(|t| match t {
            Tok::Ident(s) => s.clone(),
            Tok::Num(n, u) => format!("{}{}", n, u),
            Tok::Delim(c) => c.to_string(),
            _ => String::new(),
        })
        .collect::<String>()
        .to_ascii_lowercase();
    match s.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        "first" => return Some((0, 1)),
        _ => {}
    }
    if let Some(npos) = s.find('n') {
        let a = match &s[..npos] {
            "" | "+" => 1,
            "-" => -1,
            x => x.parse().ok()?,
        };
        let rest = s[npos + 1..].replace('+', "");
        let b = if rest.is_empty() { 0 } else { rest.parse().ok()? };
        Some((a, b))
    } else {
        Some((0, s.parse().ok()?))
    }
}

fn parse_compound(p: &mut P) -> Option<Compound> {
    let mut c = Compound::default();
    let mut any = false;
    loop {
        match p.peek() {
            Some(Tok::Ident(name)) => {
                c.tag = Some(name.to_ascii_lowercase());
                p.i += 1;
            }
            Some(Tok::Delim('*')) => {
                p.i += 1;
            }
            Some(Tok::Hash(id)) => {
                c.id = Some(id.clone());
                p.i += 1;
            }
            Some(Tok::Delim('.')) => {
                p.i += 1;
                if let Some(Tok::Ident(cls)) = p.next() {
                    c.classes.push(cls.clone());
                } else {
                    return None;
                }
            }
            Some(Tok::Colon) => {
                p.i += 1;
                if matches!(p.peek(), Some(Tok::Colon)) {
                    p.i += 1;
                }
                match p.next() {
                    Some(Tok::Ident(name)) => c.pseudos.push(match name.to_ascii_lowercase().as_str() {
                        "hover" | "prelight" => Pseudo::Hover,
                        "active" => Pseudo::Active,
                        "disabled" | "insensitive" => Pseudo::Disabled,
                        "backdrop" => Pseudo::Backdrop,
                        "checked" => Pseudo::Checked,
                        "focus" | "focus-visible" | "focus-within" => Pseudo::Focus,
                        "selected" => Pseudo::Selected,
                        "first-child" => Pseudo::FirstChild,
                        "last-child" => Pseudo::LastChild,
                        "only-child" => Pseudo::OnlyChild,
                        _ => Pseudo::Never,
                    }),
                    Some(Tok::Func(name)) => {
                        let name = name.clone();
                        let args = p.until(|t| matches!(t, Tok::RParen));
                        p.i += 1;
                        let args = trim_ws(&args).to_vec();
                        c.pseudos.push(match name.as_str() {
                            "not" => {
                                let mut sub = P { t: &args, i: 0 };
                                let mut list = Vec::new();
                                loop {
                                    sub.skip_ws();
                                    match parse_compound(&mut sub) {
                                        Some(cc) => list.push(cc),
                                        None => break,
                                    }
                                    sub.skip_ws();
                                    if matches!(sub.peek(), Some(Tok::Comma)) {
                                        sub.i += 1;
                                    } else {
                                        break;
                                    }
                                }
                                Pseudo::Not(list)
                            }
                            "nth-child" if matches!(args.as_slice(), [Tok::Ident(s)] if s.eq_ignore_ascii_case("last")) => {
                                Pseudo::NthLastChild(0, 1)
                            }
                            "nth-child" => parse_nth(&args).map(|(a, b)| Pseudo::NthChild(a, b)).unwrap_or(Pseudo::Never),
                            "nth-last-child" => {
                                parse_nth(&args).map(|(a, b)| Pseudo::NthLastChild(a, b)).unwrap_or(Pseudo::Never)
                            }
                            "dir" => {
                                if matches!(args.first(), Some(Tok::Ident(d)) if d == "ltr") {
                                    Pseudo::Always
                                } else {
                                    Pseudo::Never
                                }
                            }
                            "drop" => Pseudo::Drop,
                            _ => Pseudo::Never,
                        });
                    }
                    _ => return None,
                }
            }
            Some(Tok::LBracket) => {
                p.until(|t| matches!(t, Tok::RBracket));
                p.i += 1;
                c.pseudos.push(Pseudo::Never);
            }
            _ => break,
        }
        any = true;
    }
    any.then_some(c)
}

fn parse_selector(toks: &[Tok]) -> Option<Selector> {
    let toks = trim_ws(toks);
    let mut p = P { t: toks, i: 0 };
    let mut left_to_right: Vec<(Compound, Option<Comb>)> = Vec::new();
    let mut pending = None;
    loop {
        let compound = parse_compound(&mut p)?;
        left_to_right.push((compound, pending.take()));
        let had_ws = matches!(p.peek(), Some(Tok::Ws));
        p.skip_ws();
        match p.peek() {
            None => break,
            Some(Tok::Delim('>')) => {
                p.i += 1;
                pending = Some(Comb::Child);
            }
            Some(Tok::Delim('+')) => {
                p.i += 1;
                pending = Some(Comb::Adjacent);
            }
            Some(Tok::Delim('~')) => {
                p.i += 1;
                pending = Some(Comb::Sibling);
            }
            _ if had_ws => pending = Some(Comb::Descendant),
            _ => return None,
        }
        p.skip_ws();
    }
    let mut spec = (0u16, 0u16, 0u16);
    for (c, _) in &left_to_right {
        if c.id.is_some() {
            spec.0 += 1;
        }
        spec.1 += c.classes.len() as u16 + c.pseudos.len() as u16;
        if c.tag.is_some() {
            spec.2 += 1;
        }
    }
    // Convert to right-to-left, attaching each combinator to the part on its left.
    let mut parts = Vec::with_capacity(left_to_right.len());
    let n = left_to_right.len();
    for i in (0..n).rev() {
        let comb = left_to_right[i].1.unwrap_or(Comb::Descendant);
        parts.push((left_to_right[i].0.clone(), comb));
    }
    Some(Selector { parts, specificity: spec })
}

/// Splits tokens at top-level commas, trimming whitespace around each part.
pub fn split_commas(toks: &[Tok]) -> Vec<Vec<Tok>> {
    let mut out = vec![Vec::new()];
    let mut depth = 0;
    for t in toks {
        match t {
            Tok::Func(_) => depth += 1,
            Tok::RParen => depth -= 1,
            Tok::Comma if depth == 0 => {
                out.push(Vec::new());
                continue;
            }
            _ => {}
        }
        out.last_mut().unwrap().push(t.clone());
    }
    out.into_iter().map(|v| trim_ws(&v).to_vec()).collect()
}

impl Sheet {
    pub fn load_file(path: &Path) -> Result<Sheet, String> {
        let src = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut sheet = Sheet::default();
        sheet.imported_files.push(path.to_path_buf());
        sheet.parse_into(&src, path.parent(), 0);
        Ok(sheet)
    }

    pub fn parse(src: &str, base: Option<&Path>) -> Sheet {
        let mut sheet = Sheet::default();
        sheet.parse_into(src, base, 0);
        sheet
    }

    fn parse_into(&mut self, src: &str, base: Option<&Path>, depth: u32) {
        let toks = tokenize(src);
        let mut p = P { t: &toks, i: 0 };
        loop {
            p.skip_ws();
            match p.peek() {
                None => break,
                Some(Tok::AtKw(kw)) => {
                    let kw = kw.to_ascii_lowercase();
                    p.i += 1;
                    match kw.as_str() {
                        "define-color" => {
                            p.skip_ws();
                            let name = match p.next() {
                                Some(Tok::Ident(n)) => n.clone(),
                                _ => {
                                    p.skip_block();
                                    continue;
                                }
                            };
                            let v = p.until(|t| matches!(t, Tok::Semi));
                            p.i += 1;
                            self.colors.insert(name, trim_ws(&v).to_vec());
                        }
                        "import" => {
                            let v = p.until(|t| matches!(t, Tok::Semi));
                            p.i += 1;
                            let file = v.iter().find_map(|t| match t {
                                Tok::Str(s) => Some(s.clone()),
                                _ => None,
                            });
                            if let Some(file) = file {
                                let file = file.strip_prefix("file://").unwrap_or(&file).to_string();
                                let path = crate::config::expand_path(&file);
                                let path = if path.is_absolute() {
                                    path
                                } else {
                                    base.map(|b| b.join(&path)).unwrap_or(path)
                                };
                                if self.imported_files.contains(&path) {
                                    self.errors.push(format!("@import {}: imported more than once (or imports itself), skipped", path.display()));
                                } else if depth < 8 {
                                    match std::fs::read_to_string(&path) {
                                        Ok(src) => {
                                            self.imported_files.push(path.clone());
                                            self.parse_into(&src, path.parent(), depth + 1);
                                        }
                                        Err(e) => {
                                            tracing::warn!("css import {}: {e}", path.display());
                                            self.errors.push(format!("@import {}: {e}", path.display()));
                                        }
                                    }
                                }
                            }
                        }
                        "keyframes" | "-gtk-keyframes" => {
                            p.skip_ws();
                            let name = match p.next() {
                                Some(Tok::Ident(n)) => n.clone(),
                                Some(Tok::Str(n)) => n.clone(),
                                _ => {
                                    p.skip_block();
                                    continue;
                                }
                            };
                            p.skip_ws();
                            if !matches!(p.next(), Some(Tok::LBrace)) {
                                continue;
                            }
                            let mut kf = Keyframes::default();
                            loop {
                                p.skip_ws();
                                match p.peek() {
                                    None => break,
                                    Some(Tok::RBrace) => {
                                        p.i += 1;
                                        break;
                                    }
                                    _ => {}
                                }
                                let sel = p.until(|t| matches!(t, Tok::LBrace));
                                p.i += 1;
                                let decls = parse_decls(&mut p);
                                for part in split_commas(&sel) {
                                    let pos = match trim_ws(&part).first() {
                                        Some(Tok::Ident(s)) if s == "from" => 0.0,
                                        Some(Tok::Ident(s)) if s == "to" => 1.0,
                                        Some(Tok::Pct(v)) => v / 100.0,
                                        _ => continue,
                                    };
                                    kf.frames.push((pos, decls.clone()));
                                }
                            }
                            kf.frames.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
                            self.keyframes.insert(name, kf);
                        }
                        _ => p.skip_block(),
                    }
                }
                Some(_) => {
                    let sel = p.until(|t| matches!(t, Tok::LBrace | Tok::RBrace));
                    if !matches!(p.next(), Some(Tok::LBrace)) {
                        continue;
                    }
                    let decls = parse_decls(&mut p);
                    let selectors: Vec<Selector> = split_commas(&sel).iter().filter_map(|s| parse_selector(s)).collect();
                    if !selectors.is_empty() && !decls.is_empty() {
                        self.rules.push(Rule { selectors, decls });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_parse_right_to_left() {
        let s = Sheet::parse(".niri-window-buttons > box + button { color: red; }", None);
        let sel = &s.rules[0].selectors[0];
        assert_eq!(sel.parts.len(), 3);
        assert_eq!(sel.parts[0].0.tag.as_deref(), Some("button"));
        assert_eq!(sel.parts[0].1, Comb::Adjacent);
        assert_eq!(sel.parts[1].0.tag.as_deref(), Some("box"));
        assert_eq!(sel.parts[1].1, Comb::Child);
        assert_eq!(sel.parts[2].0.classes, vec!["niri-window-buttons".to_string()]);
    }

    #[test]
    fn hover_child_selector() {
        let s = Sheet::parse(":hover > #custom-clock, #a:hover {padding: 0}", None);
        assert_eq!(s.rules[0].selectors.len(), 2);
        let sel = &s.rules[0].selectors[0];
        assert_eq!(sel.parts[0].0.id.as_deref(), Some("custom-clock"));
        assert_eq!(sel.parts[1].0.pseudos, vec![Pseudo::Hover]);
    }

    #[test]
    fn unclosed_string_ends_at_newline() {
        let s = Sheet::parse("a { font-family: \"x; }\nb { }\nlabel { color: red; }", None);
        assert!(s.rules.iter().any(|r| r.selectors[0].parts[0].0.tag.as_deref() == Some("label")));
    }

    #[test]
    fn nth_child_last() {
        let s = Sheet::parse("a:nth-child(last) { color: red; }", None);
        assert_eq!(s.rules[0].selectors[0].parts[0].0.pseudos, vec![Pseudo::NthLastChild(0, 1)]);
    }

    #[test]
    fn define_color_and_keyframes() {
        let s = Sheet::parse(
            "@define-color fg #fff; @keyframes fadeIn { from { opacity: 0; } to { opacity: 1; } } a{color:@fg}",
            None,
        );
        assert!(s.colors.contains_key("fg"));
        assert_eq!(s.keyframes["fadeIn"].frames.len(), 2);
    }
}
