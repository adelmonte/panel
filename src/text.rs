use std::collections::HashMap;

use cosmic_text::{
    fontdb, Attrs, Buffer, Color, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, LetterSpacing,
    Metrics, Shaping, Style as FStyle, SwashCache, SwashContent, Weight, Wrap,
};
use tiny_skia::Pixmap;

use crate::css::style::Style;
use crate::css::value::Rgba;
use crate::markup::Span;

pub struct TextEngine {
    pub fs: FontSystem,
    cache: SwashCache,
    aliases: Option<HashMap<String, Vec<(String, u16, bool)>>>,
    generics: HashMap<&'static str, String>,
    families: HashMap<String, Option<(String, Option<u16>)>>,
    metrics: HashMap<(String, u16, bool), (f32, f32)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Overflow {
    /// Measure and draw the whole text.
    None,
    /// Ellipsize at the end when wider than the limit.
    EllipsizeEnd,
    EllipsizeStart,
    /// Keep the whole text; the caller clips and fades.
    Clip,
}

pub struct TextLayout {
    buffer: Buffer,
    pub width: f32,
    pub height: f32,
    pub full_width: f32,
    pub scale: f32,
    spans_bg: Vec<(f32, f32, f32, f32, Rgba)>,
    decorations: Vec<(f32, f32, f32, f32, Rgba)>,
}

fn fc_match(pattern: &str) -> Option<String> {
    let out = std::process::Command::new("fc-match").arg("-f").arg("%{family[0]}").arg(pattern).output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?;
    (!s.trim().is_empty()).then(|| s.trim().to_string())
}

impl TextEngine {
    pub fn new() -> Self {
        let mut fs = FontSystem::new();
        let mut generics = HashMap::new();
        for (key, pat) in [("monospace", "monospace"), ("sans-serif", "sans-serif"), ("serif", "serif")] {
            if let Some(f) = fc_match(pat) {
                generics.insert(key, f);
            }
        }
        if let Some(f) = generics.get("monospace") {
            fs.db_mut().set_monospace_family(f.clone());
        }
        if let Some(f) = generics.get("sans-serif") {
            fs.db_mut().set_sans_serif_family(f.clone());
        }
        if let Some(f) = generics.get("serif") {
            fs.db_mut().set_serif_family(f.clone());
        }
        TextEngine {
            fs,
            cache: SwashCache::new(),
            aliases: None,
            generics,
            families: HashMap::new(),
            metrics: HashMap::new(),
        }
    }

    fn build_aliases(&mut self) -> &HashMap<String, Vec<(String, u16, bool)>> {
        if self.aliases.is_none() {
            let mut map: HashMap<String, Vec<(String, u16, bool)>> = HashMap::new();
            let faces: Vec<(fontdb::ID, String, u16, bool)> = self
                .fs
                .db()
                .faces()
                .filter_map(|f| {
                    let fam = f.families.first()?.0.clone();
                    Some((f.id, fam, f.weight.0, f.style != fontdb::Style::Normal))
                })
                .collect();
            for (id, fam, weight, italic) in faces {
                let names = self
                    .fs
                    .db()
                    .with_face_data(id, |data, idx| {
                        let face = ttf_parser::Face::parse(data, idx).ok()?;
                        let mut v = Vec::new();
                        for n in face.names() {
                            if matches!(n.name_id, 1 | 16 | 4) {
                                if let Some(s) = n.to_string() {
                                    v.push(s);
                                }
                            }
                        }
                        Some(v)
                    })
                    .flatten()
                    .unwrap_or_default();
                for n in names {
                    let key = n.to_lowercase();
                    let e = map.entry(key).or_default();
                    if !e.iter().any(|x| x.0 == fam && x.1 == weight && x.2 == italic) {
                        e.push((fam.clone(), weight, italic));
                    }
                }
            }
            self.aliases = Some(map);
        }
        self.aliases.as_ref().unwrap()
    }

    /// Resolves a CSS/Pango family name to a fontdb family plus an implied weight
    /// (for legacy names like "JetBrainsMono NF Light").
    pub fn resolve_family(&mut self, name: &str) -> Option<(String, Option<u16>)> {
        let key = name.to_lowercase();
        if let Some(r) = self.families.get(&key) {
            return r.clone();
        }
        let generic = match key.as_str() {
            "monospace" | "mono" => Some("monospace"),
            "sans-serif" | "sans" => Some("sans-serif"),
            "serif" => Some("serif"),
            _ => None,
        };
        let res = if let Some(g) = generic {
            self.generics.get(g).cloned().map(|f| (f, None))
        } else if self.fs.db().faces().any(|f| f.families.iter().any(|(n, _)| n.to_lowercase() == key)) {
            let real = self
                .fs
                .db()
                .faces()
                .find_map(|f| f.families.iter().find(|(n, _)| n.to_lowercase() == key).map(|(n, _)| n.clone()))
                .unwrap();
            Some((real, None))
        } else {
            let aliases = self.build_aliases();
            match aliases.get(&key) {
                Some(list) if !list.is_empty() => {
                    let fam = list[0].0.clone();
                    let weights: Vec<u16> = list.iter().filter(|x| !x.2).map(|x| x.1).collect();
                    let implied = if weights.len() == 1 { Some(weights[0]) } else { None };
                    Some((fam, implied))
                }
                _ => fc_match(name).filter(|f| f.to_lowercase() != key || true).and_then(|f| {
                    let lf = f.to_lowercase();
                    self.fs
                        .db()
                        .faces()
                        .find_map(|face| face.families.iter().find(|(n, _)| n.to_lowercase() == lf).map(|(n, _)| (n.clone(), None)))
                }),
            }
        };
        self.families.insert(key, res.clone());
        res
    }

    fn pick_family(&mut self, list: &[String]) -> (String, Option<u16>) {
        for f in list {
            if let Some(r) = self.resolve_family(f) {
                return r;
            }
        }
        self.resolve_family("sans-serif").unwrap_or(("sans-serif".into(), None))
    }

    /// (ascent, descent) as fractions of the font size, like Pango's logical extents.
    fn font_metrics(&mut self, family: &str, weight: u16, italic: bool) -> (f32, f32) {
        let key = (family.to_string(), weight, italic);
        if let Some(m) = self.metrics.get(&key) {
            return *m;
        }
        let q = fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            weight: fontdb::Weight(weight),
            stretch: fontdb::Stretch::Normal,
            style: if italic { fontdb::Style::Italic } else { fontdb::Style::Normal },
        };
        let m = self
            .fs
            .db()
            .query(&q)
            .and_then(|id| {
                self.fs.db().with_face_data(id, |data, idx| {
                    let f = ttf_parser::Face::parse(data, idx).ok()?;
                    let upem = f.units_per_em() as f32;
                    Some((f.ascender() as f32 / upem, -(f.descender() as f32) / upem))
                })
            })
            .flatten()
            .unwrap_or((0.95, 0.25));
        self.metrics.insert(key, m);
        m
    }

    pub fn layout(&mut self, spans: &[Span], style: &Style, scale: f32, max_width: Option<f32>, overflow: Overflow) -> TextLayout {
        struct Resolved {
            family: String,
            weight: u16,
            italic: bool,
            size: f32,
            color: Rgba,
            line_height: f32,
            ascent: f32,
            letter_spacing: f32,
            bg: Option<Rgba>,
            underline: bool,
            strike: bool,
        }
        let (base_family, implied) = self.pick_family(&style.font_family);
        let base_weight = implied.filter(|_| style.font_weight == 400).unwrap_or(style.font_weight);
        let mut resolved = Vec::with_capacity(spans.len().max(1));
        let mut add = |te: &mut TextEngine, a: Option<&crate::markup::SpanAttrs>| {
            let (family, implied_w) = match a.and_then(|a| a.family.clone()) {
                Some(f) => {
                    let list: Vec<String> = f.split(',').map(|s| s.trim().to_string()).collect();
                    te.pick_family(&list)
                }
                None => (base_family.clone(), None),
            };
            let weight = a.and_then(|a| a.weight).or(implied_w).unwrap_or(base_weight);
            let italic = a.and_then(|a| a.italic).unwrap_or(style.font_italic);
            let size = a.map(|a| a.resolve_size(style.font_size)).unwrap_or(style.font_size);
            let mut color = a.and_then(|a| a.fg).unwrap_or(style.color);
            if let Some(al) = a.and_then(|a| a.fg_alpha) {
                color.a *= al;
            }
            let (asc, desc) = te.font_metrics(&family, weight, italic);
            resolved.push(Resolved {
                family,
                weight,
                italic,
                size,
                color,
                line_height: (asc + desc) * size,
                ascent: asc * size,
                letter_spacing: a.and_then(|a| a.letter_spacing).unwrap_or(style.letter_spacing),
                bg: a.and_then(|a| a.bg),
                underline: a.map(|a| a.underline).unwrap_or(false),
                strike: a.map(|a| a.strikethrough).unwrap_or(false),
            });
        };
        for s in spans {
            add(self, Some(&s.attrs));
        }
        add(self, None);
        let base = resolved.last().unwrap();
        let mut buffer = Buffer::new(&mut self.fs, Metrics::new(base.size * scale, base.line_height * scale));
        buffer.set_wrap(Wrap::None);
        fn attrs_for<'a>(r: &'a Resolved, idx: usize, scale: f32) -> Attrs<'a> {
            let mut a = Attrs::new()
                .family(Family::Name(&r.family))
                .weight(Weight(r.weight))
                .style(if r.italic { FStyle::Italic } else { FStyle::Normal })
                .color(Color::rgba(
                    (r.color.r * 255.0) as u8,
                    (r.color.g * 255.0) as u8,
                    (r.color.b * 255.0) as u8,
                    (r.color.a * 255.0) as u8,
                ))
                .metadata(idx);
            a = a.metrics(Metrics::new(r.size * scale, r.line_height * scale));
            if r.letter_spacing != 0.0 && r.size > 0.0 {
                a.letter_spacing_opt = Some(LetterSpacing(r.letter_spacing / r.size));
            }
            a
        }
        let default_attrs = attrs_for(base, usize::MAX, scale);
        let rich: Vec<(&str, Attrs)> = spans.iter().enumerate().map(|(i, s)| (s.text.as_str(), attrs_for(&resolved[i], i, scale))).collect();
        buffer.set_rich_text(rich, &default_attrs, Shaping::Advanced, None);
        buffer.set_size(None, None);
        buffer.shape_until_scroll(&mut self.fs, false);
        let measure = |b: &Buffer| -> (f32, f32) {
            let mut w: f32 = 0.0;
            let mut h: f32 = 0.0;
            for run in b.layout_runs() {
                w = w.max(run.line_w);
                h = h.max(run.line_top + run.line_height);
            }
            (w, h)
        };
        let (full_w, mut full_h) = measure(&buffer);
        if full_h <= 0.0 {
            full_h = base.line_height * scale;
        }
        let mut width = full_w;
        if let Some(mw) = max_width {
            let mw_dev = mw * scale;
            if full_w > mw_dev + 0.5 {
                match overflow {
                    Overflow::EllipsizeEnd | Overflow::EllipsizeStart => {
                        let e = if overflow == Overflow::EllipsizeEnd {
                            Ellipsize::End(EllipsizeHeightLimit::Lines(1))
                        } else {
                            Ellipsize::Start(EllipsizeHeightLimit::Lines(1))
                        };
                        buffer.set_ellipsize(e);
                        buffer.set_size(Some(mw_dev.max(1.0)), None);
                        buffer.shape_until_scroll(&mut self.fs, false);
                        width = measure(&buffer).0.min(mw_dev);
                    }
                    Overflow::Clip => width = mw_dev,
                    Overflow::None => {}
                }
            }
        }
        let mut spans_bg = Vec::new();
        let mut decorations = Vec::new();
        for run in buffer.layout_runs() {
            for g in run.glyphs.iter() {
                if let Some(r) = resolved.get(g.metadata) {
                    if let Some(bg) = r.bg {
                        spans_bg.push((g.x / scale, run.line_top / scale, g.w / scale, run.line_height / scale, bg));
                    }
                    let thick = (r.size / 14.0).max(1.0);
                    if r.underline {
                        decorations.push((g.x / scale, run.line_y / scale + r.size * 0.12, g.w / scale, thick, r.color));
                    }
                    if r.strike {
                        decorations.push((g.x / scale, run.line_y / scale - r.ascent * 0.3, g.w / scale, thick, r.color));
                    }
                }
            }
        }
        TextLayout {
            buffer,
            width: width / scale,
            height: full_h / scale,
            full_width: full_w / scale,
            scale,
            spans_bg,
            decorations,
        }
    }

    /// Rasterizes a layout into a premultiplied RGBA pixmap at the layout's scale.
    /// `alpha_only` renders every glyph opaque black (used for shadow masks).
    pub fn rasterize(&mut self, layout: &TextLayout, pad: u32) -> Option<Pixmap> {
        let s = layout.scale;
        let w = (layout.full_width.max(layout.width) * s).ceil() as u32 + pad * 2 + 2;
        let h = (layout.height * s).ceil() as u32 + pad * 2 + 2;
        let mut pm = Pixmap::new(w.max(1), h.max(1))?;
        let stride = pm.width() as i32;
        let ph = pm.height() as i32;
        for (x, y, gw, gh, c) in &layout.spans_bg {
            if let Some(r) = tiny_skia::Rect::from_xywh(x * s + pad as f32, y * s + pad as f32, gw * s, gh * s) {
                let mut p = tiny_skia::Paint::default();
                p.set_color(c.to_skia());
                pm.fill_rect(r, &p, tiny_skia::Transform::identity(), None);
            }
        }
        let data = pm.data_mut();
        for run in layout.buffer.layout_runs() {
            for g in run.glyphs.iter() {
                let phys = g.physical((pad as f32, run.line_y + pad as f32), 1.0);
                let color = g.color_opt.unwrap_or(Color::rgba(255, 255, 255, 255));
                let Some(img) = self.cache.get_image(&mut self.fs, phys.cache_key).as_ref() else { continue };
                let x0 = phys.x + img.placement.left;
                let y0 = phys.y - img.placement.top;
                let iw = img.placement.width as i32;
                let ih = img.placement.height as i32;
                for yy in 0..ih {
                    let py = y0 + yy;
                    if py < 0 || py >= ph {
                        continue;
                    }
                    for xx in 0..iw {
                        let px = x0 + xx;
                        if px < 0 || px >= stride {
                            continue;
                        }
                        let o = ((py * stride + px) * 4) as usize;
                        let (sr, sg, sb, sa) = match img.content {
                            SwashContent::Mask => {
                                let m = img.data[(yy * iw + xx) as usize] as u32;
                                let a = m * color.a() as u32 / 255;
                                (color.r() as u32 * a / 255, color.g() as u32 * a / 255, color.b() as u32 * a / 255, a)
                            }
                            SwashContent::SubpixelMask => {
                                let i = ((yy * iw + xx) * 4) as usize;
                                let m = img.data[i..i + 3].iter().map(|v| *v as u32).sum::<u32>() / 3;
                                let a = m * color.a() as u32 / 255;
                                (color.r() as u32 * a / 255, color.g() as u32 * a / 255, color.b() as u32 * a / 255, a)
                            }
                            SwashContent::Color => {
                                let i = ((yy * iw + xx) * 4) as usize;
                                let a = img.data[i + 3] as u32;
                                (
                                    img.data[i] as u32 * a / 255,
                                    img.data[i + 1] as u32 * a / 255,
                                    img.data[i + 2] as u32 * a / 255,
                                    a,
                                )
                            }
                        };
                        if sa == 0 {
                            continue;
                        }
                        let inv = 255 - sa;
                        data[o] = (sr + data[o] as u32 * inv / 255).min(255) as u8;
                        data[o + 1] = (sg + data[o + 1] as u32 * inv / 255).min(255) as u8;
                        data[o + 2] = (sb + data[o + 2] as u32 * inv / 255).min(255) as u8;
                        data[o + 3] = (sa + data[o + 3] as u32 * inv / 255).min(255) as u8;
                    }
                }
            }
        }
        for (x, y, gw, gh, c) in &layout.decorations {
            if let Some(r) = tiny_skia::Rect::from_xywh(x * s + pad as f32, y * s + pad as f32, gw * s, (gh * s).max(1.0)) {
                let mut p = tiny_skia::Paint::default();
                p.set_color(c.to_skia());
                pm.fill_rect(r, &p, tiny_skia::Transform::identity(), None);
            }
        }
        Some(pm)
    }

    /// Average character width for `max-width-chars` style limits.
    pub fn char_width(&mut self, style: &Style) -> f32 {
        let l = self.layout(&crate::markup::plain("0000000000"), style, 1.0, None, Overflow::None);
        l.full_width / 10.0
    }
}
