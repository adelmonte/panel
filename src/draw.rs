use tiny_skia::{
    FillRule, GradientStop, LinearGradient, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Point, Rect, Shader,
    SpreadMode, Transform,
};

use crate::css::style::{BorderStyle, Style};
use crate::css::value::{BgImage, BgSize, BgSizeLen, Gradient, Rgba, Shadow};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl R {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> R {
        R { x, y, w, h }
    }
    pub fn inset(&self, t: f32, r: f32, b: f32, l: f32) -> R {
        R { x: self.x + l, y: self.y + t, w: (self.w - l - r).max(0.0), h: (self.h - t - b).max(0.0) }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
    pub fn scale(&self, s: f32) -> R {
        R { x: self.x * s, y: self.y * s, w: self.w * s, h: self.h * s }
    }
    pub fn translate(&self, dx: f32, dy: f32) -> R {
        R { x: self.x + dx, y: self.y + dy, ..*self }
    }
    fn sk(&self) -> Option<Rect> {
        Rect::from_xywh(self.x, self.y, self.w.max(0.01), self.h.max(0.01))
    }
}

/// A rectangle of whole device pixels, `x1` and `y1` exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PxRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl PxRect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> PxRect {
        PxRect { x0: x, y0: y, x1: x + w, y1: y + h }
    }
    /// The smallest pixel rectangle holding `r` grown by `by` on every side.
    pub fn around(r: R, by: f32) -> PxRect {
        PxRect {
            x0: (r.x - by).floor() as i32,
            y0: (r.y - by).floor() as i32,
            x1: (r.x + r.w + by).ceil() as i32,
            y1: (r.y + r.h + by).ceil() as i32,
        }
    }
    pub fn w(&self) -> i32 {
        self.x1 - self.x0
    }
    pub fn h(&self) -> i32 {
        self.y1 - self.y0
    }
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    pub fn intersect(&self, o: &PxRect) -> PxRect {
        PxRect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }
    pub fn intersects(&self, o: &PxRect) -> bool {
        !self.intersect(o).is_empty()
    }
    /// The smallest rectangle holding both; an empty one adds nothing.
    pub fn union(&self, o: &PxRect) -> PxRect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        PxRect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }
}

/// Radii order: top-left, top-right, bottom-right, bottom-left.
pub fn rounded_rect(r: R, radii: [f32; 4]) -> Option<Path> {
    let max = (r.w.min(r.h) / 2.0).max(0.0);
    let [tl, tr, br, bl] = radii.map(|v| v.clamp(0.0, max));
    if tl + tr + br + bl <= 0.0 {
        return PathBuilder::from_rect(r.sk()?).into();
    }
    let k = 0.447_715_2; // 1 - 0.5522847
    let mut pb = PathBuilder::new();
    let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.w, r.y + r.h);
    pb.move_to(x0 + tl, y0);
    pb.line_to(x1 - tr, y0);
    if tr > 0.0 {
        pb.cubic_to(x1 - tr * k, y0, x1, y0 + tr * k, x1, y0 + tr);
    }
    pb.line_to(x1, y1 - br);
    if br > 0.0 {
        pb.cubic_to(x1, y1 - br * k, x1 - br * k, y1, x1 - br, y1);
    }
    pb.line_to(x0 + bl, y1);
    if bl > 0.0 {
        pb.cubic_to(x0 + bl * k, y1, x0, y1 - bl * k, x0, y1 - bl);
    }
    pb.line_to(x0, y0 + tl);
    if tl > 0.0 {
        pb.cubic_to(x0, y0 + tl * k, x0 + tl * k, y0, x0 + tl, y0);
    }
    pb.close();
    pb.finish()
}

fn resolve_radii(style: &Style, r: R, s: f32) -> [f32; 4] {
    style.border_radius.map(|v| if v < 0.0 { -v * r.w.min(r.h) } else { v * s })
}

fn shrink_radii(radii: [f32; 4], t: f32, rt: f32, b: f32, l: f32) -> [f32; 4] {
    [
        (radii[0] - t.max(l)).max(0.0),
        (radii[1] - t.max(rt)).max(0.0),
        (radii[2] - b.max(rt)).max(0.0),
        (radii[3] - b.max(l)).max(0.0),
    ]
}

fn paint_color(c: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c.to_skia());
    p.anti_alias = true;
    p
}

/// Three box blur passes approximating a gaussian with the given sigma (in pixels).
pub fn blur_alpha(buf: &mut [u8], w: usize, h: usize, sigma: f32) {
    if sigma < 0.3 || w == 0 || h == 0 {
        return;
    }
    let d = ((sigma * 3.0 * (2.0 * std::f32::consts::PI).sqrt() / 4.0) + 0.5).floor() as usize;
    if d == 0 {
        return;
    }
    let mut tmp = vec![0u8; buf.len()];
    let passes: [(usize, usize); 3] = if d % 2 == 1 {
        [(d / 2, d / 2), (d / 2, d / 2), (d / 2, d / 2)]
    } else {
        [(d / 2, d / 2 - 1), (d / 2 - 1, d / 2), (d / 2, d / 2)]
    };
    for (lo, hi) in passes {
        box_h(buf, &mut tmp, w, h, lo, hi);
        box_v(&tmp, buf, w, h, lo, hi);
    }
}

fn box_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, lo: usize, hi: usize) {
    let size = (lo + hi + 1) as u32;
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        let mut sum: u32 = row[..=hi.min(w - 1)].iter().map(|v| *v as u32).sum();
        for x in 0..w {
            dst[y * w + x] = (sum / size) as u8;
            let add = x + hi + 1;
            if add < w {
                sum += row[add] as u32;
            }
            if x >= lo {
                sum -= row[x - lo] as u32;
            }
        }
    }
}

fn box_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, lo: usize, hi: usize) {
    let size = (lo + hi + 1) as u32;
    for x in 0..w {
        let mut sum: u32 = 0;
        for y in 0..=hi.min(h - 1) {
            sum += src[y * w + x] as u32;
        }
        for y in 0..h {
            dst[y * w + x] = (sum / size) as u8;
            let add = y + hi + 1;
            if add < h {
                sum += src[add * w + x] as u32;
            }
            if y >= lo {
                sum -= src[(y - lo) * w + x] as u32;
            }
        }
    }
}

fn colorize(alpha: &[u8], w: u32, h: u32, c: Rgba) -> Option<Pixmap> {
    let mut pm = Pixmap::new(w, h)?;
    let sc = c.to_skia().premultiply();
    let (r, g, b, a) = (sc.red(), sc.green(), sc.blue(), sc.alpha());
    for (i, px) in pm.data_mut().chunks_exact_mut(4).enumerate() {
        let m = alpha[i] as f32 / 255.0;
        px[0] = (r * m * 255.0) as u8;
        px[1] = (g * m * 255.0) as u8;
        px[2] = (b * m * 255.0) as u8;
        px[3] = (a * m * 255.0) as u8;
    }
    Some(pm)
}

fn mask_for(pm: &Pixmap, path: &Path, invert: bool) -> Option<Mask> {
    let mut m = Mask::new(pm.width(), pm.height())?;
    m.fill_path(path, FillRule::Winding, true, Transform::identity());
    if invert {
        m.invert();
    }
    Some(m)
}

/// Renders a (possibly blurred) filled shape into an offscreen alpha buffer and composites it.
fn draw_blurred_shape(
    target: &mut Pixmap,
    shape: R,
    radii: [f32; 4],
    hole: Option<(R, [f32; 4])>,
    sigma: f32,
    color: Rgba,
    clip: Option<&Mask>,
) {
    let pad = (sigma * 3.0).ceil() + 2.0;
    let ox = (shape.x - pad).floor();
    let oy = (shape.y - pad).floor();
    let w = (shape.w + pad * 2.0).ceil() as u32 + 1;
    let h = (shape.h + pad * 2.0).ceil() as u32 + 1;
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return;
    }
    let Some(mut tmp) = Pixmap::new(w, h) else { return };
    let Some(path) = rounded_rect(shape.translate(-ox, -oy), radii) else { return };
    if let Some((hr, hradii)) = hole {
        let mut pb = PathBuilder::new();
        let outer = path.clone();
        pb.push_path(&outer);
        if let Some(inner) = rounded_rect(hr.translate(-ox, -oy), hradii) {
            pb.push_path(&inner);
        }
        if let Some(p) = pb.finish() {
            tmp.fill_path(&p, &paint_color(Rgba::BLACK), FillRule::EvenOdd, Transform::identity(), None);
        }
    } else {
        tmp.fill_path(&path, &paint_color(Rgba::BLACK), FillRule::Winding, Transform::identity(), None);
    }
    let mut alpha: Vec<u8> = tmp.data().chunks_exact(4).map(|p| p[3]).collect();
    blur_alpha(&mut alpha, w as usize, h as usize, sigma);
    if let Some(col) = colorize(&alpha, w, h, color) {
        target.draw_pixmap(ox as i32, oy as i32, col.as_ref(), &PixmapPaint::default(), Transform::identity(), clip);
    }
}

pub fn draw_box_shadows(target: &mut Pixmap, style: &Style, shadows: &[Shadow], r: R, s: f32, inset: bool) {
    let radii = resolve_radii(style, r, s);
    // Painted in reverse so the first shadow ends up on top.
    for sh in shadows.iter().rev().filter(|x| x.inset == inset) {
        if sh.color.a <= 0.0 {
            continue;
        }
        let sigma = sh.blur * s / 2.0;
        if !inset {
            let spread = sh.spread * s;
            let shape = R::new(r.x + sh.x * s - spread, r.y + sh.y * s - spread, r.w + spread * 2.0, r.h + spread * 2.0);
            let sradii = radii.map(|v| if v > 0.0 { (v + spread).max(0.0) } else { 0.0 });
            let clip = rounded_rect(r, radii).and_then(|p| mask_for(target, &p, true));
            draw_blurred_shape(target, shape, sradii, None, sigma, sh.color, clip.as_ref());
        } else {
            let b = style.border().map(|v| v * s);
            let pad_box = r.inset(b[0], b[1], b[2], b[3]);
            let pad_radii = shrink_radii(radii, b[0], b[1], b[2], b[3]);
            let spread = sh.spread * s;
            let hole = R::new(
                pad_box.x + sh.x * s + spread,
                pad_box.y + sh.y * s + spread,
                (pad_box.w - spread * 2.0).max(0.0),
                (pad_box.h - spread * 2.0).max(0.0),
            );
            let hole_radii = pad_radii.map(|v| (v - spread).max(0.0));
            let extra = (sigma * 3.0).ceil() + sh.x.abs().max(sh.y.abs()) * s + spread.abs() + 2.0;
            let outer = R::new(pad_box.x - extra, pad_box.y - extra, pad_box.w + extra * 2.0, pad_box.h + extra * 2.0);
            let clip = rounded_rect(pad_box, pad_radii).and_then(|p| mask_for(target, &p, false));
            draw_blurred_shape(target, outer, [0.0; 4], Some((hole, hole_radii)), sigma, sh.color, clip.as_ref());
        }
    }
}

fn gradient_shader(g: &Gradient, area: R) -> Option<Shader<'static>> {
    let rad = g.angle.to_radians();
    let (dx, dy) = (rad.sin(), -rad.cos());
    let half_len = (area.w * dx.abs() + area.h * dy.abs()) / 2.0;
    let cx = area.x + area.w / 2.0;
    let cy = area.y + area.h / 2.0;
    let start = Point::from_xy(cx - dx * half_len, cy - dy * half_len);
    let end = Point::from_xy(cx + dx * half_len, cy + dy * half_len);
    let total = (half_len * 2.0).max(0.001);
    let n = g.stops.len();
    let mut positions: Vec<Option<f32>> =
        g.stops.iter().map(|(p, _)| p.map(|v| if v < 0.0 { -v / total } else { v })).collect();
    if positions[0].is_none() {
        positions[0] = Some(0.0);
    }
    if positions[n - 1].is_none() {
        positions[n - 1] = Some(1.0);
    }
    let mut i = 0;
    while i < n {
        if positions[i].is_none() {
            let s = i - 1;
            let mut e = i;
            while positions[e].is_none() {
                e += 1;
            }
            let (a, b) = (positions[s].unwrap(), positions[e].unwrap());
            for (k, p) in positions.iter_mut().enumerate().take(e).skip(s + 1) {
                *p = Some(a + (b - a) * (k - s) as f32 / (e - s) as f32);
            }
            i = e;
        }
        i += 1;
    }
    let mut last = 0.0f32;
    let stops: Vec<GradientStop> = g
        .stops
        .iter()
        .zip(positions)
        .map(|((_, c), p)| {
            let p = p.unwrap().max(last).clamp(0.0, 1.0);
            last = p;
            GradientStop::new(p, c.to_skia())
        })
        .collect();
    if stops.len() == 1 {
        return Some(Shader::SolidColor(g.stops[0].1.to_skia()));
    }
    LinearGradient::new(
        start,
        end,
        stops,
        if g.repeating { SpreadMode::Repeat } else { SpreadMode::Pad },
        Transform::identity(),
    )
}

/// A tile edge on whole pixels, as `fill_rect` drops columns of fractional ones. Edges at or past the
/// ends of the filled range `lo..hi` cover its last pixels, which the clip then shapes.
fn snap(v: f32, lo: f32, hi: f32) -> f32 {
    if v <= lo + 0.01 {
        lo.floor()
    } else if v >= hi - 0.01 {
        hi.ceil()
    } else {
        (v + 0.5).floor()
    }
}

pub fn draw_background(target: &mut Pixmap, style: &Style, bg_color: Rgba, r: R, s: f32) {
    let radii = resolve_radii(style, r, s);
    let Some(clip_path) = rounded_rect(r, radii) else { return };
    if bg_color.a > 0.0 {
        target.fill_path(&clip_path, &paint_color(bg_color), FillRule::Winding, Transform::identity(), None);
    }
    let has_images = style.background_image.iter().any(|b| *b != BgImage::None);
    if !has_images {
        return;
    }
    let clip = mask_for(target, &clip_path, false);
    // Layers listed first paint on top.
    for (i, img) in style.background_image.iter().enumerate().rev() {
        let BgImage::Linear(g) = img else { continue };
        let size = style.background_size.get(i % style.background_size.len().max(1)).copied().unwrap_or(BgSize::Auto);
        let pos = style.background_position.get(i % style.background_position.len().max(1)).copied();
        let rep = style.background_repeat.get(i % style.background_repeat.len().max(1)).copied();
        let (tw, th) = match size {
            BgSize::Auto | BgSize::Cover | BgSize::Contain => (r.w, r.h),
            BgSize::Explicit(a, b) => {
                let f = |l: BgSizeLen, full: f32| match l {
                    BgSizeLen::Auto => full,
                    BgSizeLen::Px(p) => p * s,
                    BgSizeLen::Pct(p) => p * full,
                };
                (f(a, r.w), f(b, r.h))
            }
        };
        if tw <= 0.0 || th <= 0.0 {
            continue;
        }
        let pos = pos.unwrap_or(crate::css::value::BgPos { fx: 0.0, px: 0.0, fy: 0.0, py: 0.0 });
        let tx = r.x + (r.w - tw) * pos.fx + pos.px * s;
        let ty = r.y + (r.h - th) * pos.fy + pos.py * s;
        let rep = rep.unwrap_or(crate::css::value::BgRepeat { x: true, y: true });
        let mut paint = Paint { anti_alias: false, ..Default::default() };
        let xs: Vec<f32> = if rep.x {
            let mut v = Vec::new();
            let mut x = tx - ((tx - r.x) / tw).ceil() * tw;
            while x < r.x + r.w {
                v.push(x);
                x += tw;
            }
            v
        } else {
            vec![tx]
        };
        let ys: Vec<f32> = if rep.y {
            let mut v = Vec::new();
            let mut y = ty - ((ty - r.y) / th).ceil() * th;
            while y < r.y + r.h {
                v.push(y);
                y += th;
            }
            v
        } else {
            vec![ty]
        };
        for &x in &xs {
            for &y in &ys {
                let tile = R::new(x, y, tw, th);
                let area = R::new(snap(x, r.x, r.x + r.w), snap(y, r.y, r.y + r.h), 0.0, 0.0);
                let area = R { w: snap(x + tw, r.x, r.x + r.w) - area.x, h: snap(y + th, r.y, r.y + r.h) - area.y, ..area };
                if area.w <= 0.0 || area.h <= 0.0 {
                    continue;
                }
                if let (Some(rect), Some(shader)) = (area.sk(), gradient_shader(g, tile)) {
                    paint.shader = shader;
                    target.fill_rect(rect, &paint, Transform::identity(), clip.as_ref());
                }
            }
        }
    }
}

pub fn draw_border(target: &mut Pixmap, style: &Style, r: R, s: f32) {
    let b = style.border();
    if b.iter().all(|v| *v <= 0.0) {
        return;
    }
    let radii = resolve_radii(style, r, s);
    let bs = b.map(|v| v * s);
    let inner = r.inset(bs[0], bs[1], bs[2], bs[3]);
    let inner_radii = shrink_radii(radii, bs[0], bs[1], bs[2], bs[3]);
    let same_color = style.border_color.iter().all(|c| *c == style.border_color[0]);
    let dashed = style.border_style.iter().any(|s| matches!(s, BorderStyle::Dashed | BorderStyle::Dotted));
    if dashed {
        let w = bs.iter().cloned().fold(0.0, f32::max);
        let half = w / 2.0;
        if let Some(path) = rounded_rect(r.inset(half, half, half, half), radii.map(|v| (v - half).max(0.0))) {
            let mut stroke = tiny_skia::Stroke { width: w, ..Default::default() };
            let dash = if style.border_style.contains(&BorderStyle::Dotted) { w } else { w * 3.0 };
            stroke.dash = tiny_skia::StrokeDash::new(vec![dash, dash], 0.0);
            target.stroke_path(&path, &paint_color(style.border_color[0]), &stroke, Transform::identity(), None);
        }
        return;
    }
    if same_color {
        let mut pb = PathBuilder::new();
        if let Some(o) = rounded_rect(r, radii) {
            pb.push_path(&o);
        }
        if let Some(i) = rounded_rect(inner, inner_radii) {
            pb.push_path(&i);
        }
        if let Some(p) = pb.finish() {
            target.fill_path(&p, &paint_color(style.border_color[0]), FillRule::EvenOdd, Transform::identity(), None);
        }
        return;
    }
    // Per-side colors: draw each side as a trapezoid clipped to the border ring.
    let ring_clip = {
        let mut pb = PathBuilder::new();
        if let Some(o) = rounded_rect(r, radii) {
            pb.push_path(&o);
        }
        if let Some(i) = rounded_rect(inner, inner_radii) {
            pb.push_path(&i);
        }
        pb.finish().and_then(|p| {
            let mut m = Mask::new(target.width(), target.height())?;
            m.fill_path(&p, FillRule::EvenOdd, true, Transform::identity());
            Some(m)
        })
    };
    let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.w, r.y + r.h);
    let (ix0, iy0, ix1, iy1) = (inner.x, inner.y, inner.x + inner.w, inner.y + inner.h);
    let quads = [
        [(x0, y0), (x1, y0), (ix1, iy0), (ix0, iy0)],
        [(x1, y0), (x1, y1), (ix1, iy1), (ix1, iy0)],
        [(x1, y1), (x0, y1), (ix0, iy1), (ix1, iy1)],
        [(x0, y1), (x0, y0), (ix0, iy0), (ix0, iy1)],
    ];
    for (i, q) in quads.iter().enumerate() {
        if bs[i] <= 0.0 {
            continue;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(q[0].0, q[0].1);
        for p in &q[1..] {
            pb.line_to(p.0, p.1);
        }
        pb.close();
        if let Some(p) = pb.finish() {
            target.fill_path(&p, &paint_color(style.border_color[i]), FillRule::Winding, Transform::identity(), ring_clip.as_ref());
        }
    }
}

/// Draws a text pixmap (rendered with `pad` pixels of padding) with CSS text shadows.
pub fn draw_text(target: &mut Pixmap, text: &Pixmap, pad: u32, dev_x: f32, dev_y: f32, shadows: &[Shadow], s: f32) {
    let x = (dev_x - pad as f32).round() as i32;
    let y = (dev_y - pad as f32).round() as i32;
    for sh in shadows.iter().rev() {
        if sh.color.a <= 0.0 {
            continue;
        }
        let mut alpha: Vec<u8> = text.data().chunks_exact(4).map(|p| p[3]).collect();
        blur_alpha(&mut alpha, text.width() as usize, text.height() as usize, sh.blur * s / 2.0);
        if let Some(col) = colorize(&alpha, text.width(), text.height(), sh.color) {
            target.draw_pixmap(x + (sh.x * s).round() as i32, y + (sh.y * s).round() as i32, col.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
    }
    target.draw_pixmap(x, y, text.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
}

pub fn draw_image(target: &mut Pixmap, img: &Pixmap, dest: R, dim: bool) {
    if img.width() == 0 || img.height() == 0 {
        return;
    }
    let sx = dest.w / img.width() as f32;
    let sy = dest.h / img.height() as f32;
    let paint = PixmapPaint {
        opacity: if dim { 0.5 } else { 1.0 },
        quality: if (sx - 1.0).abs() < 0.001 && (sy - 1.0).abs() < 0.001 {
            tiny_skia::FilterQuality::Nearest
        } else {
            tiny_skia::FilterQuality::Bicubic
        },
        ..Default::default()
    };
    target.draw_pixmap(0, 0, img.as_ref(), &paint, Transform::from_row(sx, 0.0, 0.0, sy, dest.x, dest.y), None);
}

/// Multiplies every pixel in columns `x0..x1` by a linear ramp, fading towards `x1` (or towards `x0`).
pub fn fade_region(pm: &mut Pixmap, x0: i32, x1: i32, y0: i32, y1: i32, fade_right: bool) {
    let w = pm.width() as i32;
    let h = pm.height() as i32;
    let span = (x1 - x0).max(1) as f32;
    let data = pm.data_mut();
    for y in y0.max(0)..y1.min(h) {
        for x in x0.max(0)..x1.min(w) {
            let t = (x - x0) as f32 / span;
            let k = if fade_right { 1.0 - t } else { t };
            let o = ((y * w + x) * 4) as usize;
            for c in 0..4 {
                data[o + c] = (data[o + c] as f32 * k) as u8;
            }
        }
    }
}
