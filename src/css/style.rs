use std::collections::HashMap;
use std::sync::Arc;

use super::parse::{split_commas, trim_ws, Comb, Compound, Decl, Keyframes, Pseudo, Sheet, Tok};
use super::value::*;

pub const ST_HOVER: u32 = 1;
pub const ST_ACTIVE: u32 = 2;
pub const ST_DISABLED: u32 = 4;
pub const ST_DROP: u32 = 8;
pub const ST_CHECKED: u32 = 16;
pub const ST_SELECTED: u32 = 32;
pub const ST_FOCUS: u32 = 64;
pub const ST_BACKDROP: u32 = 128;

pub trait Dom {
    fn tag(&self, n: usize) -> &str;
    fn id(&self, n: usize) -> Option<&str>;
    fn has_class(&self, n: usize, c: &str) -> bool;
    fn parent(&self, n: usize) -> Option<usize>;
    fn prev_sibling(&self, n: usize) -> Option<usize>;
    fn next_sibling(&self, n: usize) -> Option<usize>;
    fn state(&self, n: usize) -> u32;
    fn scopes(&self, n: usize) -> &[u32];
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BorderStyle {
    None,
    Solid,
    Dashed,
    Dotted,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    pub color: Rgba,
    pub font_family: Vec<String>,
    pub font_size: f32,
    pub font_weight: u16,
    pub font_italic: bool,
    pub letter_spacing: f32,
    pub text_shadow: Vec<Shadow>,
    pub icon_dim: bool,

    pub background_color: Rgba,
    pub background_image: Vec<BgImage>,
    pub background_size: Vec<BgSize>,
    pub background_position: Vec<BgPos>,
    pub background_repeat: Vec<BgRepeat>,
    pub border_width: [f32; 4],
    pub border_style: [BorderStyle; 4],
    pub border_color: [Rgba; 4],
    pub border_radius: [f32; 4],
    pub margin: [f32; 4],
    pub padding: [f32; 4],
    pub min_width: f32,
    pub min_height: f32,
    pub box_shadow: Vec<Shadow>,
    pub opacity: f32,
    pub transition: Vec<Transition>,
    pub animation: Vec<Animation>,
}

#[derive(Debug, Clone)]
pub struct FontDefaults {
    pub family: Vec<String>,
    pub size: f32,
    pub weight: u16,
}

impl Style {
    pub fn initial(f: &FontDefaults) -> Style {
        Style {
            color: Rgba::WHITE,
            font_family: f.family.clone(),
            font_size: f.size,
            font_weight: f.weight,
            font_italic: false,
            letter_spacing: 0.0,
            text_shadow: Vec::new(),
            icon_dim: false,
            background_color: Rgba::TRANSPARENT,
            background_image: vec![BgImage::None],
            background_size: vec![BgSize::Auto],
            background_position: vec![BgPos { fx: 0.0, px: 0.0, fy: 0.0, py: 0.0 }],
            background_repeat: vec![BgRepeat { x: true, y: true }],
            border_width: [0.0; 4],
            border_style: [BorderStyle::None; 4],
            border_color: [Rgba::WHITE; 4],
            border_radius: [0.0; 4],
            margin: [0.0; 4],
            padding: [0.0; 4],
            min_width: 0.0,
            min_height: 0.0,
            box_shadow: Vec::new(),
            opacity: 1.0,
            transition: Vec::new(),
            animation: Vec::new(),
        }
    }

    /// Border widths that actually render (style none means zero width).
    pub fn border(&self) -> [f32; 4] {
        let mut b = self.border_width;
        for (w, style) in b.iter_mut().zip(self.border_style) {
            if style == BorderStyle::None {
                *w = 0.0;
            }
        }
        b
    }
}

#[derive(Debug, Clone)]
enum LVal {
    Toks(Vec<Tok>),
    Initial,
    Inherit,
    Unset,
}

const INHERITED: &[&str] =
    &["color", "font-family", "font-size", "font-weight", "font-style", "letter-spacing", "text-shadow", "-gtk-icon-effect"];

const ALL_LONGHANDS: &[&str] = &[
    "color",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "letter-spacing",
    "text-shadow",
    "-gtk-icon-effect",
    "background-color",
    "background-image",
    "background-size",
    "background-position",
    "background-repeat",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-top-style",
    "border-right-style",
    "border-bottom-style",
    "border-left-style",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-right-radius",
    "border-bottom-left-radius",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "min-width",
    "min-height",
    "box-shadow",
    "opacity",
    "transition",
    "animation",
];

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

const MOTION_LONGHANDS: &[&str] = &[
    "transition-property",
    "transition-duration",
    "transition-delay",
    "transition-timing-function",
    "animation-name",
    "animation-duration",
    "animation-delay",
    "animation-timing-function",
    "animation-iteration-count",
];

/// Applies one transition-* or animation-* longhand to the list built by the shorthand. Each
/// value list repeats to cover every entry; transition-property and animation-name set the count.
fn apply_motion_longhand(s: &mut Style, name: &str, toks: &[Tok]) {
    let values: Vec<(Tok, Vec<Tok>)> = split_commas(trim_ws(toks))
        .into_iter()
        .filter_map(|part| {
            let mut it = part.into_iter().filter(|t| *t != Tok::Ws);
            let first = it.next()?;
            Some((first, it.collect()))
        })
        .collect();
    if values.is_empty() {
        return;
    }
    let resize = |len: usize, list_len: usize| if name.ends_with("-property") || name.ends_with("-name") { len } else { list_len.max(1) };
    if name.starts_with("transition") {
        let n = resize(values.len(), s.transition.len());
        let default = Transition { property: "all".into(), duration: 0.0, delay: 0.0, timing: Timing::Bezier(0.25, 0.1, 0.25, 1.0) };
        let old = std::mem::take(&mut s.transition);
        s.transition = (0..n).map(|i| if old.is_empty() { default.clone() } else { old[i % old.len()].clone() }).collect();
        for (i, tr) in s.transition.iter_mut().enumerate() {
            let (t, args) = &values[i % values.len()];
            match name {
                "transition-property" => {
                    if let Tok::Ident(p) = t {
                        tr.property = p.to_ascii_lowercase();
                    }
                }
                "transition-duration" => tr.duration = time_secs(t).unwrap_or(tr.duration),
                "transition-delay" => tr.delay = time_secs(t).unwrap_or(tr.delay),
                _ => tr.timing = parse_timing(t, args).unwrap_or(tr.timing),
            }
        }
    } else {
        let n = resize(values.len(), s.animation.len());
        let default = Animation {
            name: String::new(),
            duration: 0.0,
            delay: 0.0,
            timing: Timing::Bezier(0.25, 0.1, 0.25, 1.0),
            iterations: 1.0,
            fill_forwards: false,
        };
        let old = std::mem::take(&mut s.animation);
        s.animation = (0..n).map(|i| if old.is_empty() { default.clone() } else { old[i % old.len()].clone() }).collect();
        for (i, a) in s.animation.iter_mut().enumerate() {
            let (t, args) = &values[i % values.len()];
            match (name, t) {
                ("animation-name", Tok::Ident(n)) => a.name = n.clone(),
                ("animation-duration", t) => a.duration = time_secs(t).unwrap_or(a.duration),
                ("animation-delay", t) => a.delay = time_secs(t).unwrap_or(a.delay),
                ("animation-timing-function", t) => a.timing = parse_timing(t, args).unwrap_or(a.timing),
                ("animation-iteration-count", Tok::Ident(n)) if n == "infinite" => a.iterations = f32::INFINITY,
                ("animation-iteration-count", Tok::Num(n, _)) => a.iterations = *n,
                _ => {}
            }
        }
    }
}
const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-right", "bottom-left"];

fn words(toks: &[Tok]) -> Vec<Vec<Tok>> {
    // Splits on top level whitespace, keeping function calls intact.
    let mut out: Vec<Vec<Tok>> = Vec::new();
    let mut cur = Vec::new();
    let mut depth = 0;
    for t in toks {
        match t {
            Tok::Ws if depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                continue;
            }
            Tok::Func(_) => depth += 1,
            Tok::RParen => depth -= 1,
            _ => {}
        }
        cur.push(t.clone());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn keyword(toks: &[Tok]) -> Option<LVal> {
    match trim_ws(toks) {
        [Tok::Ident(n)] => match n.as_str() {
            "initial" => Some(LVal::Initial),
            "inherit" => Some(LVal::Inherit),
            "unset" => Some(LVal::Unset),
            _ => None,
        },
        _ => None,
    }
}

fn is_border_style(t: &[Tok]) -> bool {
    matches!(t, [Tok::Ident(n)] if matches!(n.as_str(), "none" | "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" | "hidden"))
}

fn expand(decl: &Decl, out: &mut Vec<(&'static str, LVal)>) {
    let v = &decl.value;
    let kw = keyword(v);
    let push_all = |names: &[&'static str], out: &mut Vec<(&'static str, LVal)>, val: &LVal| {
        for n in names {
            out.push((n, val.clone()));
        }
    };
    let prop = decl.prop.as_str();
    if prop == "all" {
        if let Some(k) = kw {
            push_all(ALL_LONGHANDS, out, &k);
        }
        return;
    }
    let four = |prefix: &str, suffix: &str| -> [&'static str; 4] {
        let mut r = [""; 4];
        for (i, s) in SIDES.iter().enumerate() {
            let name = if suffix.is_empty() { format!("{prefix}-{s}") } else { format!("{prefix}-{s}-{suffix}") };
            r[i] = ALL_LONGHANDS.iter().find(|l| **l == name).copied().unwrap_or("");
        }
        r
    };
    match prop {
        "margin" | "padding" | "border-width" | "border-style" | "border-color" | "border-radius" => {
            let names: [&'static str; 4] = match prop {
                "margin" => four("margin", ""),
                "padding" => four("padding", ""),
                "border-width" => four("border", "width"),
                "border-style" => four("border", "style"),
                "border-color" => four("border", "color"),
                _ => [
                    "border-top-left-radius",
                    "border-top-right-radius",
                    "border-bottom-right-radius",
                    "border-bottom-left-radius",
                ],
            };
            if let Some(k) = kw {
                push_all(&names, out, &k);
                return;
            }
            let mut toks = v.clone();
            if prop == "border-radius"
                && let Some(p) = toks.iter().position(|t| *t == Tok::Delim('/')) {
                    toks.truncate(p);
                }
            let ws = words(&toks);
            if let Some(vals) = box4(&ws.iter().map(|w| w.as_slice()).collect::<Vec<_>>()) {
                for i in 0..4 {
                    out.push((names[i], LVal::Toks(vals[i].to_vec())));
                }
            }
        }
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let sides: Vec<usize> = match prop {
                "border" => vec![0, 1, 2, 3],
                "border-top" => vec![0],
                "border-right" => vec![1],
                "border-bottom" => vec![2],
                _ => vec![3],
            };
            let wn = four("border", "width");
            let sn = four("border", "style");
            let cn = four("border", "color");
            if let Some(k) = kw {
                for &i in &sides {
                    out.push((wn[i], k.clone()));
                    out.push((sn[i], k.clone()));
                    out.push((cn[i], k.clone()));
                }
                return;
            }
            let mut width = vec![Tok::Num(3.0, "px".into())];
            let mut style = vec![Tok::Ident("none".into())];
            let mut color: Option<Vec<Tok>> = None;
            let ws = words(v);
            if ws.len() == 1 && matches!(ws[0].as_slice(), [Tok::Ident(n)] if n == "none") {
                width = vec![Tok::Num(0.0, String::new())];
            } else {
                for w in ws {
                    if is_border_style(&w) {
                        style = w;
                    } else if w.first().map(is_color_start).unwrap_or(false) {
                        color = Some(w);
                    } else {
                        width = w;
                    }
                }
            }
            for &i in &sides {
                out.push((wn[i], LVal::Toks(width.clone())));
                out.push((sn[i], LVal::Toks(style.clone())));
                out.push((cn[i], color.clone().map(LVal::Toks).unwrap_or(LVal::Initial)));
            }
        }
        "background" => {
            let names = ["background-color", "background-image", "background-size", "background-position", "background-repeat"];
            if let Some(k) = kw {
                push_all(&names, out, &k);
                return;
            }
            let mut color = None;
            let mut image = None;
            let mut repeat = None;
            for w in words(v) {
                match w.first() {
                    Some(Tok::Func(f)) if f.contains("gradient") || f == "url" || f == "-gtk-icontheme" || f == "image" => {
                        image = Some(w)
                    }
                    Some(Tok::Ident(n)) if n == "none" => image = Some(w),
                    Some(Tok::Ident(n)) if n.contains("repeat") => repeat = Some(w),
                    Some(t) if is_color_start(t) => color = Some(w),
                    _ => {}
                }
            }
            out.push(("background-color", color.map(LVal::Toks).unwrap_or(LVal::Initial)));
            out.push(("background-image", image.map(LVal::Toks).unwrap_or(LVal::Initial)));
            out.push(("background-size", LVal::Initial));
            out.push(("background-position", LVal::Initial));
            out.push(("background-repeat", repeat.map(LVal::Toks).unwrap_or(LVal::Initial)));
        }
        "font" => {
            let names = ["font-family", "font-size", "font-weight", "font-style"];
            if let Some(k) = kw {
                push_all(&names, out, &k);
                return;
            }
            let mut weight = LVal::Initial;
            let mut style = LVal::Initial;
            let mut size = None;
            let mut fam_start = None;
            let mut line_height = false;
            for (i, t) in v.iter().enumerate() {
                match t {
                    Tok::Num(n, u) if u.is_empty() && size.is_none() && fam_start.is_none() && *n >= 100.0 => {
                        weight = LVal::Toks(vec![t.clone()])
                    }
                    Tok::Ident(n) if fam_start.is_none() && matches!(n.as_str(), "bold" | "bolder" | "lighter" | "normal") => {
                        weight = LVal::Toks(vec![t.clone()])
                    }
                    Tok::Ident(n) if fam_start.is_none() && (n == "italic" || n == "oblique") => style = LVal::Toks(vec![t.clone()]),
                    Tok::Num(..) | Tok::Pct(_) if size.is_none() && fam_start.is_none() => size = Some(t.clone()),
                    Tok::Ws => {}
                    Tok::Delim('/') if size.is_some() && fam_start.is_none() => line_height = true,
                    Tok::Num(..) | Tok::Pct(_) | Tok::Ident(_) if line_height => line_height = false,
                    _ if size.is_some() && fam_start.is_none() => fam_start = Some(i),
                    _ => {}
                }
            }
            out.push(("font-weight", weight));
            out.push(("font-style", style));
            out.push(("font-size", size.map(|s| LVal::Toks(vec![s])).unwrap_or(LVal::Initial)));
            out.push(("font-family", fam_start.map(|s| LVal::Toks(v[s..].to_vec())).unwrap_or(LVal::Initial)));
        }
        _ => {
            let name = if let Some(n) = ALL_LONGHANDS.iter().find(|l| **l == prop) {
                *n
            } else {
                match MOTION_LONGHANDS.iter().find(|l| **l == prop) {
                    Some(n) => *n,
                    None => return,
                }
            };
            out.push((name, kw.unwrap_or_else(|| LVal::Toks(v.clone()))));
        }
    }
}

#[derive(Default)]
pub struct Engine {
    /// (origin, sheet, scope). Scope 0 means global.
    sheets: Vec<(u8, Arc<Sheet>, u32)>,
    colors: HashMap<String, Vec<Tok>>,
    pub keyframes: HashMap<String, Keyframes>,
    /// Flattened rules: (origin, sheet index, rule index, selector index, specificity, scope)
    index: Vec<RuleRef>,
    pub font_defaults: Option<FontDefaults>,
}

#[derive(Clone, Copy)]
struct RuleRef {
    origin: u8,
    sheet: u16,
    rule: u32,
    sel: u16,
    spec: (u16, u16, u16),
    scope: u32,
    key_tag: u32,
}

pub const ORIGIN_THEME: u8 = 0;
pub const ORIGIN_APP: u8 = 1;
pub const ORIGIN_USER: u8 = 2;

impl Engine {
    pub fn add_sheet(&mut self, origin: u8, sheet: Sheet, scope: u32) {
        let si = self.sheets.len() as u16;
        for (k, v) in &sheet.colors {
            self.colors.insert(k.clone(), v.clone());
        }
        for (k, v) in &sheet.keyframes {
            self.keyframes.insert(k.clone(), v.clone());
        }
        for (ri, rule) in sheet.rules.iter().enumerate() {
            for (sel_i, sel) in rule.selectors.iter().enumerate() {
                let key_tag = sel.parts[0].0.tag.as_deref().map(tag_hash).unwrap_or(0);
                self.index.push(RuleRef {
                    origin,
                    sheet: si,
                    rule: ri as u32,
                    sel: sel_i as u16,
                    spec: sel.specificity,
                    scope,
                    key_tag,
                });
            }
        }
        self.sheets.push((origin, Arc::new(sheet), scope));
    }

    pub fn compute<D: Dom>(&self, dom: &D, n: usize, parent: Option<&Style>) -> Style {
        let fallback;
        let defaults = match &self.font_defaults {
            Some(d) => d,
            None => {
                fallback = FontDefaults { family: vec!["sans-serif".into()], size: 13.333, weight: 400 };
                &fallback
            }
        };
        let tag_h = tag_hash(dom.tag(n));
        let scopes = dom.scopes(n);
        let mut matched: Vec<(u8, (u16, u16, u16), u16, u32, usize)> = Vec::new();
        for (order, r) in self.index.iter().enumerate() {
            if r.key_tag != 0 && r.key_tag != tag_h {
                continue;
            }
            if r.scope != 0 && !scopes.contains(&r.scope) {
                continue;
            }
            let sheet = &self.sheets[r.sheet as usize].1;
            let sel = &sheet.rules[r.rule as usize].selectors[r.sel as usize];
            if matches_selector(dom, n, &sel.parts) {
                matched.push((r.origin, r.spec, r.sheet, r.rule, order));
            }
        }
        matched.sort_by_key(|a| (a.0, a.1, a.4));
        let mut winners: HashMap<&'static str, LVal> = HashMap::new();
        let mut buf = Vec::new();
        for (_, _, si, ri, _) in &matched {
            let rule = &self.sheets[*si as usize].1.rules[*ri as usize];
            for d in &rule.decls {
                buf.clear();
                expand(d, &mut buf);
                for (k, v) in buf.drain(..) {
                    if k == "transition" || k == "animation" {
                        winners.retain(|n, _| !n.starts_with(k) || *n == k);
                    }
                    winners.insert(k, v);
                }
            }
        }
        let initial = Style::initial(defaults);
        let mut s = initial.clone();
        if let Some(p) = parent {
            s.color = p.color;
            s.font_family = p.font_family.clone();
            s.font_size = p.font_size;
            s.font_weight = p.font_weight;
            s.font_italic = p.font_italic;
            s.letter_spacing = p.letter_spacing;
            s.text_shadow = p.text_shadow.clone();
            s.icon_dim = p.icon_dim;
        }
        let parent_style = parent.cloned().unwrap_or_else(|| initial.clone());
        self.apply_winners(&mut s, &winners, &parent_style, &initial);
        s
    }

    fn apply_winners(&self, s: &mut Style, w: &HashMap<&'static str, LVal>, parent: &Style, initial: &Style) {
        // Font size and color first since other values resolve against them.
        let order_first = ["font-size", "color"];
        for name in order_first {
            if let Some(v) = w.get(name) {
                self.apply_one(s, name, v, parent, initial);
            }
        }
        let mut deferred_border_colors = Vec::new();
        for (name, v) in w {
            if order_first.contains(name) || MOTION_LONGHANDS.contains(name) {
                continue;
            }
            if name.ends_with("-color") && name.starts_with("border") {
                deferred_border_colors.push((*name, v));
                continue;
            }
            self.apply_one(s, name, v, parent, initial);
        }
        // Border colors default to currentColor.
        for i in 0..4 {
            s.border_color[i] = s.color;
        }
        for (name, v) in deferred_border_colors {
            self.apply_one(s, name, v, parent, initial);
        }
        // Longhands adjust the list the shorthand produced; one declared before the shorthand was dropped.
        for name in MOTION_LONGHANDS {
            if let Some(LVal::Toks(t)) = w.get(name) {
                apply_motion_longhand(s, name, t);
            }
        }
    }

    fn apply_one(&self, s: &mut Style, name: &str, v: &LVal, parent: &Style, initial: &Style) {
        let inherited = INHERITED.contains(&name);
        let src = match v {
            LVal::Initial => Some(initial),
            LVal::Inherit => Some(parent),
            LVal::Unset => Some(if inherited { parent } else { initial }),
            LVal::Toks(_) => None,
        };
        if let Some(src) = src {
            if name.starts_with("border") && name.ends_with("-color") && !matches!(v, LVal::Inherit) {
                s.border_color[SIDES.iter().position(|x| name.contains(&format!("-{x}"))).unwrap_or(0)] = s.color;
            } else {
                copy_prop(s, src, name);
            }
            return;
        }
        let LVal::Toks(t) = v else { return };
        let ctx = Ctx { colors: &self.colors, current: s.color, font_size: s.font_size, depth: 0 };
        let side = |n: &str| SIDES.iter().position(|x| n.contains(&format!("-{x}"))).unwrap_or(0);
        let one_len = |t: &[Tok], fs: f32| -> Option<f32> {
            match trim_ws(t) {
                [x] => length(x, fs),
                _ => None,
            }
        };
        match name {
            "color" => {
                let pctx = Ctx { colors: &self.colors, current: parent.color, font_size: s.font_size, depth: 0 };
                if let Some(c) = parse_color(t, &pctx) {
                    s.color = c;
                }
            }
            "font-size" => {
                let pf = parent.font_size;
                let v = match trim_ws(t) {
                    [Tok::Pct(p)] => Some(pf * p / 100.0),
                    [Tok::Num(n, u)] if u == "em" => Some(pf * n),
                    [Tok::Ident(k)] => match k.as_str() {
                        "xx-small" => Some(pf * 0.5787),
                        "x-small" => Some(pf * 0.6944),
                        "small" => Some(pf * 0.8333),
                        "medium" => Some(initial.font_size),
                        "large" => Some(pf * 1.2),
                        "x-large" => Some(pf * 1.44),
                        "xx-large" => Some(pf * 1.728),
                        "smaller" => Some(pf / 1.2),
                        "larger" => Some(pf * 1.2),
                        _ => None,
                    },
                    [x] => length(x, pf),
                    _ => None,
                };
                if let Some(v) = v {
                    s.font_size = v;
                }
            }
            "font-family" => {
                let fams: Vec<String> = super::parse::split_commas(t)
                    .iter()
                    .filter_map(|p| {
                        let names: Vec<String> = p
                            .iter()
                            .filter_map(|t| match t {
                                Tok::Str(s) | Tok::Ident(s) => Some(s.clone()),
                                Tok::Num(n, u) => Some(format!("{n}{u}")),
                                _ => None,
                            })
                            .collect();
                        (!names.is_empty()).then(|| names.join(" "))
                    })
                    .collect();
                if !fams.is_empty() {
                    s.font_family = fams;
                }
            }
            "font-weight" => {
                let v = match trim_ws(t) {
                    [Tok::Num(n, _)] => Some(*n as u16),
                    [Tok::Ident(k)] => match k.as_str() {
                        "normal" => Some(400),
                        "bold" => Some(700),
                        "bolder" => Some((parent.font_weight + 300).min(900)),
                        "lighter" => Some(parent.font_weight.saturating_sub(300).max(100)),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(v) = v {
                    s.font_weight = v;
                }
            }
            "font-style" => s.font_italic = matches!(trim_ws(t), [Tok::Ident(k)] if k == "italic" || k == "oblique"),
            "letter-spacing" => {
                if let Some(v) = one_len(t, s.font_size) {
                    s.letter_spacing = v;
                } else if matches!(trim_ws(t), [Tok::Ident(k)] if k == "normal") {
                    s.letter_spacing = 0.0;
                }
            }
            "text-shadow" => {
                if let Some(v) = parse_shadows(t, &ctx) {
                    s.text_shadow = v;
                }
            }
            "-gtk-icon-effect" => s.icon_dim = matches!(trim_ws(t), [Tok::Ident(k)] if k == "dim"),
            "background-color" => {
                if let Some(c) = parse_color(t, &ctx) {
                    s.background_color = c;
                }
            }
            "background-image" => {
                if let Some(v) = parse_bg_images(t, &ctx) {
                    s.background_image = v;
                }
            }
            "background-size" => {
                if let Some(v) = parse_bg_sizes(t, &ctx) {
                    s.background_size = v;
                }
            }
            "background-position" => {
                if let Some(v) = parse_bg_positions(t, &ctx) {
                    s.background_position = v;
                }
            }
            "background-repeat" => {
                if let Some(v) = parse_bg_repeats(t) {
                    s.background_repeat = v;
                }
            }
            n if n.starts_with("border-") && n.ends_with("-width") => {
                let v = match trim_ws(t) {
                    [Tok::Ident(k)] => match k.as_str() {
                        "thin" => Some(1.0),
                        "medium" => Some(3.0),
                        "thick" => Some(5.0),
                        _ => None,
                    },
                    _ => one_len(t, s.font_size),
                };
                if let Some(v) = v {
                    s.border_width[side(n)] = v;
                }
            }
            n if n.starts_with("border-") && n.ends_with("-style") => {
                s.border_style[side(n)] = match trim_ws(t) {
                    [Tok::Ident(k)] => match k.as_str() {
                        "none" | "hidden" => BorderStyle::None,
                        "solid" => BorderStyle::Solid,
                        "dashed" => BorderStyle::Dashed,
                        "dotted" => BorderStyle::Dotted,
                        _ => BorderStyle::Other,
                    },
                    _ => return,
                };
            }
            n if n.starts_with("border-") && n.ends_with("-color") => {
                if let Some(c) = parse_color(t, &ctx) {
                    s.border_color[side(n)] = c;
                }
            }
            n if n.ends_with("-radius") => {
                let idx = CORNERS.iter().position(|c| n.contains(c)).unwrap_or(0);
                let first = words(t).into_iter().next().unwrap_or_default();
                let v = match first.as_slice() {
                    [Tok::Pct(p)] => Some(-p / 100.0),
                    [x] => length(x, s.font_size),
                    _ => None,
                };
                if let Some(v) = v {
                    s.border_radius[idx] = v;
                }
            }
            n if n.starts_with("margin-") => {
                if let Some(v) = one_len(t, s.font_size) {
                    s.margin[side(n)] = v;
                }
            }
            n if n.starts_with("padding-") => {
                if let Some(v) = one_len(t, s.font_size) {
                    s.padding[side(n)] = v;
                }
            }
            "min-width" => {
                if let Some(v) = one_len(t, s.font_size) {
                    s.min_width = v;
                }
            }
            "min-height" => {
                if let Some(v) = one_len(t, s.font_size) {
                    s.min_height = v;
                }
            }
            "box-shadow" => {
                if let Some(v) = parse_shadows(t, &ctx) {
                    s.box_shadow = v;
                }
            }
            "opacity" => {
                if let [Tok::Num(n, _)] | [Tok::Pct(n)] = trim_ws(t) {
                    let v = if matches!(trim_ws(t), [Tok::Pct(_)]) { n / 100.0 } else { *n };
                    s.opacity = v.clamp(0.0, 1.0);
                }
            }
            "transition" => {
                if let Some(v) = parse_transitions(t) {
                    s.transition = v;
                }
            }
            "animation" => {
                if let Some(v) = parse_animations(t) {
                    s.animation = v;
                }
            }
            _ => {}
        }
    }

    /// Opacity of a keyframe animation at `progress` (0..1), if it animates opacity.
    pub fn keyframe_opacity(&self, name: &str, progress: f32) -> Option<f32> {
        let kf = self.keyframes.get(name)?;
        let vals: Vec<(f32, f32)> = kf
            .frames
            .iter()
            .filter_map(|(p, decls)| {
                decls.iter().rev().find(|d| d.prop == "opacity").and_then(|d| match trim_ws(&d.value) {
                    [Tok::Num(n, _)] => Some((*p, *n)),
                    [Tok::Pct(n)] => Some((*p, n / 100.0)),
                    _ => None,
                })
            })
            .collect();
        if vals.is_empty() {
            return None;
        }
        let mut prev = if vals[0].0 > 0.0 { (0.0, 1.0) } else { vals[0] };
        for v in &vals {
            if progress <= v.0 {
                let span = v.0 - prev.0;
                let t = if span > 0.0 { (progress - prev.0) / span } else { 1.0 };
                return Some(prev.1 + (v.1 - prev.1) * t);
            }
            prev = *v;
        }
        Some(prev.1)
    }
}

fn copy_prop(s: &mut Style, src: &Style, name: &str) {
    let side = |n: &str| SIDES.iter().position(|x| n.contains(&format!("-{x}"))).unwrap_or(0);
    match name {
        "color" => s.color = src.color,
        "font-family" => s.font_family = src.font_family.clone(),
        "font-size" => s.font_size = src.font_size,
        "font-weight" => s.font_weight = src.font_weight,
        "font-style" => s.font_italic = src.font_italic,
        "letter-spacing" => s.letter_spacing = src.letter_spacing,
        "text-shadow" => s.text_shadow = src.text_shadow.clone(),
        "-gtk-icon-effect" => s.icon_dim = src.icon_dim,
        "background-color" => s.background_color = src.background_color,
        "background-image" => s.background_image = src.background_image.clone(),
        "background-size" => s.background_size = src.background_size.clone(),
        "background-position" => s.background_position = src.background_position.clone(),
        "background-repeat" => s.background_repeat = src.background_repeat.clone(),
        n if n.starts_with("border-") && n.ends_with("-width") => s.border_width[side(n)] = src.border_width[side(n)],
        n if n.starts_with("border-") && n.ends_with("-style") => s.border_style[side(n)] = src.border_style[side(n)],
        n if n.starts_with("border-") && n.ends_with("-color") => s.border_color[side(n)] = src.border_color[side(n)],
        n if n.ends_with("-radius") => {
            let i = CORNERS.iter().position(|c| n.contains(c)).unwrap_or(0);
            s.border_radius[i] = src.border_radius[i];
        }
        n if n.starts_with("margin-") => s.margin[side(n)] = src.margin[side(n)],
        n if n.starts_with("padding-") => s.padding[side(n)] = src.padding[side(n)],
        "min-width" => s.min_width = src.min_width,
        "min-height" => s.min_height = src.min_height,
        "box-shadow" => s.box_shadow = src.box_shadow.clone(),
        "opacity" => s.opacity = src.opacity,
        "transition" => s.transition = src.transition.clone(),
        "animation" => s.animation = src.animation.clone(),
        _ => {}
    }
}

fn tag_hash(s: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for b in s.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    h | 1
}

fn matches_compound<D: Dom>(dom: &D, n: usize, c: &Compound) -> bool {
    if let Some(t) = &c.tag
        && dom.tag(n) != t {
            return false;
        }
    if let Some(id) = &c.id
        && dom.id(n) != Some(id.as_str()) {
            return false;
        }
    for cls in &c.classes {
        if !dom.has_class(n, cls) {
            return false;
        }
    }
    let st = dom.state(n);
    for p in &c.pseudos {
        let ok = match p {
            Pseudo::Hover => st & ST_HOVER != 0,
            Pseudo::Active => st & ST_ACTIVE != 0,
            Pseudo::Disabled => st & ST_DISABLED != 0,
            Pseudo::Backdrop => st & ST_BACKDROP != 0,
            Pseudo::Checked => st & ST_CHECKED != 0,
            Pseudo::Selected => st & ST_SELECTED != 0,
            Pseudo::Focus => st & ST_FOCUS != 0,
            Pseudo::Drop => st & ST_DROP != 0,
            Pseudo::FirstChild => dom.prev_sibling(n).is_none(),
            Pseudo::LastChild => dom.next_sibling(n).is_none(),
            Pseudo::OnlyChild => dom.prev_sibling(n).is_none() && dom.next_sibling(n).is_none(),
            Pseudo::NthChild(a, b) => {
                let mut idx = 1;
                let mut cur = n;
                while let Some(p) = dom.prev_sibling(cur) {
                    idx += 1;
                    cur = p;
                }
                nth_matches(*a, *b, idx)
            }
            Pseudo::NthLastChild(a, b) => {
                let mut idx = 1;
                let mut cur = n;
                while let Some(p) = dom.next_sibling(cur) {
                    idx += 1;
                    cur = p;
                }
                nth_matches(*a, *b, idx)
            }
            Pseudo::Not(list) => !list.iter().any(|c| matches_compound(dom, n, c)),
            Pseudo::Always => true,
            Pseudo::Never => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

fn nth_matches(a: i32, b: i32, idx: i32) -> bool {
    if a == 0 {
        idx == b
    } else {
        let d = idx - b;
        d % a == 0 && d / a >= 0
    }
}

fn matches_selector<D: Dom>(dom: &D, n: usize, parts: &[(Compound, Comb)]) -> bool {
    if !matches_compound(dom, n, &parts[0].0) {
        return false;
    }
    if parts.len() == 1 {
        return true;
    }
    let comb = parts[0].1;
    let rest = &parts[1..];
    match comb {
        Comb::Child => dom.parent(n).is_some_and(|p| matches_selector(dom, p, rest)),
        Comb::Descendant => {
            let mut cur = dom.parent(n);
            while let Some(p) = cur {
                if matches_selector(dom, p, rest) {
                    return true;
                }
                cur = dom.parent(p);
            }
            false
        }
        Comb::Adjacent => dom.prev_sibling(n).is_some_and(|p| matches_selector(dom, p, rest)),
        Comb::Sibling => {
            let mut cur = dom.prev_sibling(n);
            while let Some(p) = cur {
                if matches_selector(dom, p, rest) {
                    return true;
                }
                cur = dom.prev_sibling(p);
            }
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct One;

    impl Dom for One {
        fn tag(&self, _: usize) -> &str {
            "box"
        }
        fn id(&self, _: usize) -> Option<&str> {
            None
        }
        fn has_class(&self, _: usize, _: &str) -> bool {
            false
        }
        fn parent(&self, _: usize) -> Option<usize> {
            None
        }
        fn prev_sibling(&self, _: usize) -> Option<usize> {
            None
        }
        fn next_sibling(&self, _: usize) -> Option<usize> {
            None
        }
        fn state(&self, _: usize) -> u32 {
            0
        }
        fn scopes(&self, _: usize) -> &[u32] {
            &[]
        }
    }

    fn style(css: &str) -> Style {
        let mut e = Engine::default();
        e.add_sheet(ORIGIN_USER, Sheet::parse(css, None), 0);
        e.compute(&One, 0, None)
    }

    #[test]
    fn border_without_color_uses_current_color() {
        let s = style("box { color: #f00; border: 1px solid; }");
        assert_eq!(s.border_color[0], s.color);
        let s = style("box { color: #f00; border-color: initial; }");
        assert_eq!(s.border_color[2], s.color);
    }

    #[test]
    fn transition_longhands_adjust_shorthand() {
        let s = style("box { transition: opacity 200ms; transition-timing-function: linear; }");
        assert_eq!(s.transition.len(), 1);
        assert_eq!(s.transition[0].property, "opacity");
        assert!((s.transition[0].duration - 0.2).abs() < 1e-6);
        assert_eq!(s.transition[0].timing, Timing::Linear);
        let s = style("box { transition-duration: 1s; transition: opacity 200ms; }");
        assert!((s.transition[0].duration - 0.2).abs() < 1e-6);
        let s = style("box { animation: blink 1s infinite; animation-duration: 2s; }");
        assert_eq!(s.animation[0].name, "blink");
        assert_eq!(s.animation[0].duration, 2.0);
    }

    #[test]
    fn font_shorthand_skips_line_height() {
        let s = style("box { font: bold 12px/1.2 Sans; }");
        assert_eq!(s.font_family, vec!["Sans".to_string()]);
    }

    #[test]
    fn non_ascii_hex_color_is_rejected() {
        assert_eq!(Rgba::parse_hex("#äb0"), None);
        style("box { color: #äb0; }");
    }
}
