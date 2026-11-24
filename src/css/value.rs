use std::collections::HashMap;

use super::parse::{split_commas_pub, trim_ws, Tok};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const TRANSPARENT: Rgba = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    pub const BLACK: Rgba = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
    pub const WHITE: Rgba = Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };

    pub fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn lerp(self, o: Rgba, t: f32) -> Rgba {
        // Interpolate in premultiplied space like GTK does.
        let a = self.a + (o.a - self.a) * t;
        if a <= 0.0 {
            return Rgba::TRANSPARENT;
        }
        let pr = self.r * self.a + (o.r * o.a - self.r * self.a) * t;
        let pg = self.g * self.a + (o.g * o.a - self.g * self.a) * t;
        let pb = self.b * self.a + (o.b * o.a - self.b * self.a) * t;
        Rgba { r: pr / a, g: pg / a, b: pb / a, a }
    }

    pub fn with_alpha_mul(self, f: f32) -> Rgba {
        Rgba { a: (self.a * f).clamp(0.0, 1.0), ..self }
    }

    pub fn to_skia(self) -> tiny_skia::Color {
        tiny_skia::Color::from_rgba(
            self.r.clamp(0.0, 1.0),
            self.g.clamp(0.0, 1.0),
            self.b.clamp(0.0, 1.0),
            self.a.clamp(0.0, 1.0),
        )
        .unwrap_or(tiny_skia::Color::TRANSPARENT)
    }

    pub fn parse_hex(s: &str) -> Option<Rgba> {
        let s = s.trim_start_matches('#');
        let h = |i: usize, l: usize| u8::from_str_radix(&s[i..i + l], 16).ok();
        let (r, g, b, a) = match s.len() {
            3 => (h(0, 1)? * 17, h(1, 1)? * 17, h(2, 1)? * 17, 255),
            4 => (h(0, 1)? * 17, h(1, 1)? * 17, h(2, 1)? * 17, h(3, 1)? * 17),
            6 => (h(0, 2)?, h(2, 2)?, h(4, 2)?, 255),
            8 => (h(0, 2)?, h(2, 2)?, h(4, 2)?, h(6, 2)?),
            12 => (
                (u16::from_str_radix(&s[0..4], 16).ok()? >> 8) as u8,
                (u16::from_str_radix(&s[4..8], 16).ok()? >> 8) as u8,
                (u16::from_str_radix(&s[8..12], 16).ok()? >> 8) as u8,
                255,
            ),
            _ => return None,
        };
        Some(Rgba::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0))
    }

    pub fn named(name: &str) -> Option<Rgba> {
        let hex = match name.to_ascii_lowercase().as_str() {
            "transparent" => return Some(Rgba::TRANSPARENT),
            "black" => "000000",
            "white" => "ffffff",
            "red" => "ff0000",
            "green" => "008000",
            "lime" => "00ff00",
            "blue" => "0000ff",
            "yellow" => "ffff00",
            "cyan" | "aqua" => "00ffff",
            "magenta" | "fuchsia" => "ff00ff",
            "gray" | "grey" => "808080",
            "silver" => "c0c0c0",
            "maroon" => "800000",
            "olive" => "808000",
            "purple" => "800080",
            "teal" => "008080",
            "navy" => "000080",
            "orange" => "ffa500",
            "pink" => "ffc0cb",
            "brown" => "a52a2a",
            "darkgray" | "darkgrey" => "a9a9a9",
            "lightgray" | "lightgrey" => "d3d3d3",
            "dimgray" | "dimgrey" => "696969",
            "gold" => "ffd700",
            "violet" => "ee82ee",
            "indigo" => "4b0082",
            "crimson" => "dc143c",
            "coral" => "ff7f50",
            "salmon" => "fa8072",
            "tomato" => "ff6347",
            "orchid" => "da70d6",
            "khaki" => "f0e68c",
            "turquoise" => "40e0d0",
            "skyblue" => "87ceeb",
            "steelblue" => "4682b4",
            "slategray" | "slategrey" => "708090",
            "darkred" => "8b0000",
            "darkgreen" => "006400",
            "darkblue" => "00008b",
            "lightblue" => "add8e6",
            "lightgreen" => "90ee90",
            "whitesmoke" => "f5f5f5",
            "beige" => "f5f5dc",
            "ivory" => "fffff0",
            "snow" => "fffafa",
            _ => return None,
        };
        Rgba::parse_hex(hex)
    }

    fn to_hsl(self) -> (f32, f32, f32) {
        let max = self.r.max(self.g).max(self.b);
        let min = self.r.min(self.g).min(self.b);
        let l = (max + min) / 2.0;
        if (max - min).abs() < f32::EPSILON {
            return (0.0, 0.0, l);
        }
        let d = max - min;
        let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
        let h = if max == self.r {
            (self.g - self.b) / d + if self.g < self.b { 6.0 } else { 0.0 }
        } else if max == self.g {
            (self.b - self.r) / d + 2.0
        } else {
            (self.r - self.g) / d + 4.0
        };
        (h * 60.0, s, l)
    }

    fn from_hsl(h: f32, s: f32, l: f32, a: f32) -> Rgba {
        if s == 0.0 {
            return Rgba::new(l, l, l, a);
        }
        let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
        let p = 2.0 * l - q;
        let hk = h / 360.0;
        let f = |t: f32| {
            let t = t.rem_euclid(1.0);
            if t < 1.0 / 6.0 {
                p + (q - p) * 6.0 * t
            } else if t < 0.5 {
                q
            } else if t < 2.0 / 3.0 {
                p + (q - p) * (2.0 / 3.0 - t) * 6.0
            } else {
                p
            }
        };
        Rgba::new(f(hk + 1.0 / 3.0), f(hk), f(hk - 1.0 / 3.0), a)
    }

    /// GTK's shade(): scales lightness and saturation in HLS space.
    pub fn shade(self, k: f32) -> Rgba {
        let (h, s, l) = self.to_hsl();
        Rgba::from_hsl(h, (s * k).clamp(0.0, 1.0), (l * k).clamp(0.0, 1.0), self.a)
    }
}

pub struct Ctx<'a> {
    pub colors: &'a HashMap<String, Vec<Tok>>,
    pub current: Rgba,
    pub font_size: f32,
    pub depth: u32,
}

fn num_arg(t: &[Tok]) -> Option<f32> {
    match trim_ws(t) {
        [Tok::Num(n, u)] if u.is_empty() => Some(*n),
        [Tok::Pct(p)] => Some(p / 100.0),
        _ => None,
    }
}

/// Parses one color starting at toks[*i], advancing the index.
pub fn parse_color_at(toks: &[Tok], i: &mut usize, ctx: &Ctx) -> Option<Rgba> {
    let t = toks.get(*i)?;
    *i += 1;
    match t {
        Tok::Hash(h) => Rgba::parse_hex(h),
        Tok::Ident(name) if name.eq_ignore_ascii_case("currentcolor") => Some(ctx.current),
        Tok::Ident(name) => Rgba::named(name),
        Tok::AtKw(name) => {
            if ctx.depth > 16 {
                return None;
            }
            let v = ctx.colors.get(name)?;
            let sub = Ctx { colors: ctx.colors, current: ctx.current, font_size: ctx.font_size, depth: ctx.depth + 1 };
            parse_color(v, &sub)
        }
        Tok::Func(f) => {
            let start = *i;
            let mut depth = 1;
            while *i < toks.len() {
                match &toks[*i] {
                    Tok::Func(_) => depth += 1,
                    Tok::RParen => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                *i += 1;
            }
            let inner = &toks[start..*i];
            *i += 1;
            let args = split_commas_pub(inner);
            let col = |idx: usize| args.get(idx).and_then(|a| parse_color(a, ctx));
            match f.as_str() {
                "rgb" | "rgba" => {
                    let args = if args.len() == 1 {
                        // Space separated syntax: rgb(r g b / a)
                        let parts: Vec<Vec<Tok>> = inner
                            .iter()
                            .filter(|t| !matches!(t, Tok::Ws | Tok::Delim('/')))
                            .map(|t| vec![t.clone()])
                            .collect();
                        parts
                    } else {
                        args
                    };
                    let ch = |idx: usize| -> Option<f32> {
                        match trim_ws(args.get(idx)?) {
                            [Tok::Num(n, _)] => Some(n / 255.0),
                            [Tok::Pct(p)] => Some(p / 100.0),
                            _ => None,
                        }
                    };
                    let a = args.get(3).and_then(|a| num_arg(a)).unwrap_or(1.0);
                    Some(Rgba::new(ch(0)?, ch(1)?, ch(2)?, a.clamp(0.0, 1.0)))
                }
                "hsl" | "hsla" => {
                    let h = match trim_ws(args.first()?) {
                        [Tok::Num(n, _)] => *n,
                        _ => return None,
                    };
                    let s = num_arg(args.get(1)?)?;
                    let l = num_arg(args.get(2)?)?;
                    let a = args.get(3).and_then(|a| num_arg(a)).unwrap_or(1.0);
                    Some(Rgba::from_hsl(h, s, l, a))
                }
                "alpha" => {
                    let c = col(0)?;
                    let k = num_arg(args.get(1)?)?;
                    Some(c.with_alpha_mul(k))
                }
                "shade" => Some(col(0)?.shade(num_arg(args.get(1)?)?)),
                "lighter" => Some(col(0)?.shade(1.3)),
                "darker" => Some(col(0)?.shade(0.7)),
                "mix" => {
                    let a = col(0)?;
                    let b = col(1)?;
                    let k = num_arg(args.get(2)?)?;
                    Some(Rgba::new(
                        a.r + (b.r - a.r) * k,
                        a.g + (b.g - a.g) * k,
                        a.b + (b.b - a.b) * k,
                        a.a + (b.a - a.a) * k,
                    ))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

pub fn parse_color(toks: &[Tok], ctx: &Ctx) -> Option<Rgba> {
    let toks = trim_ws(toks);
    let mut i = 0;
    let c = parse_color_at(toks, &mut i, ctx)?;
    (i == toks.len()).then_some(c)
}

pub fn is_color_start(t: &Tok) -> bool {
    match t {
        Tok::Hash(_) | Tok::AtKw(_) => true,
        Tok::Func(f) => matches!(
            f.as_str(),
            "rgb" | "rgba" | "hsl" | "hsla" | "alpha" | "shade" | "lighter" | "darker" | "mix"
        ),
        Tok::Ident(n) => n.eq_ignore_ascii_case("currentcolor") || Rgba::named(n).is_some(),
        _ => false,
    }
}

pub fn length(t: &Tok, font_size: f32) -> Option<f32> {
    match t {
        Tok::Num(n, u) => Some(match u.as_str() {
            "" | "px" => *n,
            "pt" => n * 96.0 / 72.0,
            "pc" => n * 16.0,
            "in" => n * 96.0,
            "cm" => n * 96.0 / 2.54,
            "mm" => n * 96.0 / 25.4,
            "em" => n * font_size,
            "rem" => n * 12.0,
            "ex" => n * font_size * 0.5,
            "s" | "ms" | "deg" | "rad" | "turn" => return None,
            _ => *n,
        }),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shadow {
    pub inset: bool,
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Rgba,
}

impl Shadow {
    pub fn lerp(&self, o: &Shadow, t: f32) -> Shadow {
        let l = |a: f32, b: f32| a + (b - a) * t;
        Shadow {
            inset: o.inset,
            x: l(self.x, o.x),
            y: l(self.y, o.y),
            blur: l(self.blur, o.blur),
            spread: l(self.spread, o.spread),
            color: self.color.lerp(o.color, t),
        }
    }

    fn transition_fill(target: &Shadow) -> Shadow {
        Shadow { inset: target.inset, x: 0.0, y: 0.0, blur: 0.0, spread: 0.0, color: Rgba::TRANSPARENT }
    }
}

pub fn lerp_shadows(a: &[Shadow], b: &[Shadow], t: f32) -> Vec<Shadow> {
    let n = a.len().max(b.len());
    (0..n)
        .map(|i| match (a.get(i), b.get(i)) {
            (Some(x), Some(y)) => x.lerp(y, t),
            (Some(x), None) => x.lerp(&Shadow::transition_fill(x), t),
            (None, Some(y)) => Shadow::transition_fill(y).lerp(y, t),
            (None, None) => unreachable!(),
        })
        .collect()
}

pub fn parse_shadows(toks: &[Tok], ctx: &Ctx) -> Option<Vec<Shadow>> {
    let toks = trim_ws(toks);
    if matches!(toks, [Tok::Ident(n)] if n == "none") {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for part in split_commas_pub(toks) {
        let mut inset = false;
        let mut lens = Vec::new();
        let mut color = None;
        let mut i = 0;
        while i < part.len() {
            match &part[i] {
                Tok::Ws => i += 1,
                Tok::Ident(n) if n == "inset" => {
                    inset = true;
                    i += 1;
                }
                t if is_color_start(t) => color = Some(parse_color_at(&part, &mut i, ctx)?),
                t => {
                    lens.push(length(t, ctx.font_size)?);
                    i += 1;
                }
            }
        }
        if lens.len() < 2 {
            return None;
        }
        out.push(Shadow {
            inset,
            x: lens[0],
            y: lens[1],
            blur: lens.get(2).copied().unwrap_or(0.0),
            spread: lens.get(3).copied().unwrap_or(0.0),
            color: color.unwrap_or(ctx.current),
        });
    }
    Some(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    /// Angle in degrees, CSS convention (0 = to top, 180 = to bottom).
    pub angle: f32,
    pub stops: Vec<(Option<f32>, Rgba)>,
    pub repeating: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BgImage {
    None,
    Linear(Gradient),
}

pub fn parse_bg_images(toks: &[Tok], ctx: &Ctx) -> Option<Vec<BgImage>> {
    let mut out = Vec::new();
    for part in split_commas_pub(toks) {
        match part.first() {
            Some(Tok::Ident(n)) if n == "none" => out.push(BgImage::None),
            Some(Tok::Func(f)) if f == "linear-gradient" || f == "repeating-linear-gradient" || f == "-gtk-gradient" => {
                let inner = &part[1..part.len().saturating_sub(1)];
                out.push(BgImage::Linear(parse_linear_gradient(inner, f.starts_with("repeating"), ctx)?));
            }
            Some(Tok::Func(_)) => out.push(BgImage::None),
            _ => return None,
        }
    }
    Some(out)
}

fn parse_linear_gradient(inner: &[Tok], repeating: bool, ctx: &Ctx) -> Option<Gradient> {
    let args = split_commas_pub(inner);
    let mut angle = 180.0;
    let mut start = 0;
    if let Some(first) = args.first() {
        match first.first() {
            Some(Tok::Num(n, u)) if matches!(u.as_str(), "deg" | "rad" | "turn" | "grad") => {
                angle = match u.as_str() {
                    "rad" => n.to_degrees(),
                    "turn" => n * 360.0,
                    "grad" => n * 0.9,
                    _ => *n,
                };
                start = 1;
            }
            Some(Tok::Ident(t)) if t == "to" => {
                let dirs: Vec<&str> = first
                    .iter()
                    .filter_map(|t| match t {
                        Tok::Ident(s) if s != "to" => Some(s.as_str()),
                        _ => None,
                    })
                    .collect();
                let has = |d: &str| dirs.contains(&d);
                angle = match (has("top"), has("bottom"), has("left"), has("right")) {
                    (true, _, true, _) => 315.0,
                    (true, _, _, true) => 45.0,
                    (_, true, true, _) => 225.0,
                    (_, true, _, true) => 135.0,
                    (true, ..) => 0.0,
                    (_, true, ..) => 180.0,
                    (_, _, true, _) => 270.0,
                    _ => 90.0,
                };
                start = 1;
            }
            _ => {}
        }
    }
    let mut stops = Vec::new();
    for a in &args[start..] {
        let mut i = 0;
        let a = trim_ws(a);
        let c = parse_color_at(a, &mut i, ctx)?;
        let pos = a[i..].iter().find_map(|t| match t {
            Tok::Pct(p) => Some(p / 100.0),
            Tok::Num(n, u) if u == "px" || u.is_empty() => Some(-n),
            _ => None,
        });
        stops.push((pos, c));
    }
    if stops.is_empty() {
        return None;
    }
    Some(Gradient { angle, stops, repeating })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BgSizeLen {
    Auto,
    Px(f32),
    Pct(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BgSize {
    Auto,
    Cover,
    Contain,
    Explicit(BgSizeLen, BgSizeLen),
}

pub fn parse_bg_sizes(toks: &[Tok], ctx: &Ctx) -> Option<Vec<BgSize>> {
    let mut out = Vec::new();
    for part in split_commas_pub(toks) {
        let items: Vec<&Tok> = part.iter().filter(|t| **t != Tok::Ws).collect();
        let one = |t: &Tok| -> Option<BgSizeLen> {
            match t {
                Tok::Ident(n) if n == "auto" => Some(BgSizeLen::Auto),
                Tok::Pct(p) => Some(BgSizeLen::Pct(p / 100.0)),
                t => length(t, ctx.font_size).map(BgSizeLen::Px),
            }
        };
        out.push(match items.as_slice() {
            [Tok::Ident(n)] if n == "cover" => BgSize::Cover,
            [Tok::Ident(n)] if n == "contain" => BgSize::Contain,
            [a] => BgSize::Explicit(one(a)?, BgSizeLen::Auto),
            [a, b] => BgSize::Explicit(one(a)?, one(b)?),
            _ => return None,
        });
    }
    Some(out)
}

/// Position as a fraction (for percentages/keywords) plus a pixel offset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BgPos {
    pub fx: f32,
    pub px: f32,
    pub fy: f32,
    pub py: f32,
}

pub fn parse_bg_positions(toks: &[Tok], ctx: &Ctx) -> Option<Vec<BgPos>> {
    let mut out = Vec::new();
    for part in split_commas_pub(toks) {
        let items: Vec<&Tok> = part.iter().filter(|t| **t != Tok::Ws).collect();
        let mut x: Option<(f32, f32)> = None;
        let mut y: Option<(f32, f32)> = None;
        let mut pending: Vec<(f32, f32)> = Vec::new();
        for t in items {
            match t {
                Tok::Ident(n) => match n.as_str() {
                    "left" => x = Some((0.0, 0.0)),
                    "right" => x = Some((1.0, 0.0)),
                    "top" => y = Some((0.0, 0.0)),
                    "bottom" => y = Some((1.0, 0.0)),
                    "center" => pending.push((0.5, 0.0)),
                    _ => return None,
                },
                Tok::Pct(p) => pending.push((p / 100.0, 0.0)),
                t => pending.push((0.0, length(t, ctx.font_size)?)),
            }
        }
        for v in pending {
            if x.is_none() {
                x = Some(v);
            } else if y.is_none() {
                y = Some(v);
            }
        }
        let (fx, px) = x.unwrap_or((0.5, 0.0));
        let (fy, py) = y.unwrap_or((0.5, 0.0));
        out.push(BgPos { fx, px, fy, py });
    }
    Some(out)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BgRepeat {
    pub x: bool,
    pub y: bool,
}

pub fn parse_bg_repeats(toks: &[Tok]) -> Option<Vec<BgRepeat>> {
    let mut out = Vec::new();
    for part in split_commas_pub(toks) {
        let names: Vec<&str> = part
            .iter()
            .filter_map(|t| match t {
                Tok::Ident(n) => Some(n.as_str()),
                _ => None,
            })
            .collect();
        let rep = |n: &str| n != "no-repeat";
        out.push(match names.as_slice() {
            ["repeat-x"] => BgRepeat { x: true, y: false },
            ["repeat-y"] => BgRepeat { x: false, y: true },
            [a] => BgRepeat { x: rep(a), y: rep(a) },
            [a, b] => BgRepeat { x: rep(a), y: rep(b) },
            _ => return None,
        });
    }
    Some(out)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Timing {
    Linear,
    Bezier(f32, f32, f32, f32),
    Steps(u32, bool),
}

impl Timing {
    pub fn eval(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Timing::Linear => t,
            Timing::Steps(n, start) => {
                let n = n.max(1) as f32;
                if start {
                    ((t * n).floor() + 1.0).min(n) / n
                } else {
                    (t * n).floor() / n
                }
            }
            Timing::Bezier(x1, y1, x2, y2) => {
                let bez = |a: f32, b: f32, s: f32| {
                    let u = 1.0 - s;
                    3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
                };
                let mut lo = 0.0f32;
                let mut hi = 1.0f32;
                let mut s = t;
                for _ in 0..30 {
                    let x = bez(x1, x2, s);
                    if (x - t).abs() < 1e-5 {
                        break;
                    }
                    if x < t {
                        lo = s;
                    } else {
                        hi = s;
                    }
                    s = (lo + hi) / 2.0;
                }
                bez(y1, y2, s)
            }
        }
    }
}

pub fn parse_timing(t: &Tok, rest: &[Tok]) -> Option<Timing> {
    match t {
        Tok::Ident(n) => Some(match n.as_str() {
            "linear" => Timing::Linear,
            "ease" => Timing::Bezier(0.25, 0.1, 0.25, 1.0),
            "ease-in" => Timing::Bezier(0.42, 0.0, 1.0, 1.0),
            "ease-out" => Timing::Bezier(0.0, 0.0, 0.58, 1.0),
            "ease-in-out" => Timing::Bezier(0.42, 0.0, 0.58, 1.0),
            "step-start" => Timing::Steps(1, true),
            "step-end" => Timing::Steps(1, false),
            _ => return None,
        }),
        Tok::Func(f) if f == "cubic-bezier" => {
            let nums: Vec<f32> = rest
                .iter()
                .take_while(|t| **t != Tok::RParen)
                .filter_map(|t| match t {
                    Tok::Num(n, _) => Some(*n),
                    _ => None,
                })
                .collect();
            (nums.len() == 4).then(|| Timing::Bezier(nums[0], nums[1], nums[2], nums[3]))
        }
        Tok::Func(f) if f == "steps" => {
            let nums: Vec<&Tok> = rest.iter().take_while(|t| **t != Tok::RParen).collect();
            let n = nums.iter().find_map(|t| match t {
                Tok::Num(n, _) => Some(*n as u32),
                _ => None,
            })?;
            let start = nums.iter().any(|t| matches!(t, Tok::Ident(s) if s == "start" || s == "jump-start"));
            Some(Timing::Steps(n, start))
        }
        _ => None,
    }
}

pub fn time_secs(t: &Tok) -> Option<f32> {
    match t {
        Tok::Num(n, u) if u == "s" => Some(*n),
        Tok::Num(n, u) if u == "ms" => Some(n / 1000.0),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    pub property: String,
    pub duration: f32,
    pub delay: f32,
    pub timing: Timing,
}

/// Splits a comma list into items, each a list of top level tokens where a function call
/// is a single item holding its argument tokens.
fn items(part: &[Tok]) -> Vec<(Tok, Vec<Tok>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < part.len() {
        let t = &part[i];
        i += 1;
        if *t == Tok::Ws {
            continue;
        }
        if let Tok::Func(_) = t {
            let s = i;
            let mut depth = 1;
            while i < part.len() {
                match &part[i] {
                    Tok::Func(_) => depth += 1,
                    Tok::RParen => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            let args = part[s..i.min(part.len())].to_vec();
            i += 1;
            out.push((t.clone(), args));
        } else {
            out.push((t.clone(), Vec::new()));
        }
    }
    out
}

pub fn parse_transitions(toks: &[Tok]) -> Option<Vec<Transition>> {
    let toks = trim_ws(toks);
    if matches!(toks, [Tok::Ident(n)] if n == "none") {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for part in split_commas_pub(toks) {
        let mut tr = Transition { property: "all".into(), duration: 0.0, delay: 0.0, timing: Timing::Bezier(0.25, 0.1, 0.25, 1.0) };
        let mut got_dur = false;
        for (t, args) in items(&part) {
            if let Some(s) = time_secs(&t) {
                if got_dur {
                    tr.delay = s;
                } else {
                    tr.duration = s;
                    got_dur = true;
                }
            } else if let Some(tm) = parse_timing(&t, &args) {
                tr.timing = tm;
            } else if let Tok::Ident(n) = &t {
                tr.property = n.to_ascii_lowercase();
            }
        }
        out.push(tr);
    }
    Some(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Animation {
    pub name: String,
    pub duration: f32,
    pub delay: f32,
    pub timing: Timing,
    pub iterations: f32,
    pub fill_forwards: bool,
}

pub fn parse_animations(toks: &[Tok]) -> Option<Vec<Animation>> {
    let toks = trim_ws(toks);
    if matches!(toks, [Tok::Ident(n)] if n == "none") {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for part in split_commas_pub(toks) {
        let mut a = Animation {
            name: String::new(),
            duration: 0.0,
            delay: 0.0,
            timing: Timing::Bezier(0.25, 0.1, 0.25, 1.0),
            iterations: 1.0,
            fill_forwards: false,
        };
        let mut got_dur = false;
        for (t, args) in items(&part) {
            if let Some(s) = time_secs(&t) {
                if got_dur {
                    a.delay = s;
                } else {
                    a.duration = s;
                    got_dur = true;
                }
            } else if let Some(tm) = parse_timing(&t, &args) {
                a.timing = tm;
            } else {
                match &t {
                    Tok::Ident(n) if n == "infinite" => a.iterations = f32::INFINITY,
                    Tok::Ident(n) if n == "forwards" || n == "both" => a.fill_forwards = true,
                    Tok::Ident(n)
                        if matches!(
                            n.as_str(),
                            "normal" | "reverse" | "alternate" | "alternate-reverse" | "backwards" | "running" | "paused"
                        ) => {}
                    Tok::Ident(n) => a.name = n.clone(),
                    Tok::Num(n, u) if u.is_empty() => a.iterations = *n,
                    _ => {}
                }
            }
        }
        out.push(a);
    }
    Some(out)
}

/// Expands a 1-4 value box shorthand (top right bottom left).
pub fn box4<T: Copy>(v: &[T]) -> Option<[T; 4]> {
    Some(match v.len() {
        1 => [v[0]; 4],
        2 => [v[0], v[1], v[0], v[1]],
        3 => [v[0], v[1], v[2], v[1]],
        4 => [v[0], v[1], v[2], v[3]],
        _ => return None,
    })
}
