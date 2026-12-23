use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tiny_skia::{Mask, Pixmap, PixmapPaint, Transform};

use crate::css::style::{Dom, Engine, Style, ST_ACTIVE, ST_DISABLED, ST_DROP, ST_HOVER};
use crate::css::value::{lerp_shadows, BgImage, Rgba, Shadow, Timing};
use crate::draw::{self, PxRect, R};
use crate::markup::{self, Span};
use crate::text::{Overflow, TextEngine};

pub type NodeId = usize;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Align {
    Fill,
    Center,
}

pub struct LabelData {
    pub source: String,
    pub use_markup: bool,
    pub spans: Vec<Span>,
    pub xalign: f32,
    pub overflow: Overflow,
    pub max_width_chars: Option<i32>,
    /// Fade instead of ellipsis: (fade on the right side, fade width in px).
    pub fade: Option<(bool, f32)>,
    cache: Option<LabelCache>,
    /// Unconstrained (key, height, full width) of an ellipsizing label, kept apart from the painted layout.
    natural: Option<(u64, f32, f32)>,
}

impl LabelData {
    fn ellipsizes(&self) -> bool {
        self.overflow != Overflow::None || self.fade.is_some()
    }

    fn clear_cache(&mut self) {
        self.cache = None;
        self.natural = None;
    }
}

struct LabelCache {
    key: u64,
    pixmap: Option<Rc<Pixmap>>,
    width: f32,
    height: f32,
    full_width: f32,
}

pub struct ImageData {
    pub pixmap: Option<Rc<Pixmap>>,
    pub size: f32,
}

pub enum Kind {
    Box { vertical: bool, spacing: f32 },
    /// Horizontal box that clips and scrolls its children.
    Scroll { offset: f32, max_content: f32, fill: bool },
    Label(LabelData),
    Image(ImageData),
}

pub struct Node {
    pub tag: &'static str,
    pub name: Option<String>,
    pub classes: Vec<String>,
    pub kind: Kind,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub visible: bool,
    pub expand: bool,
    pub pack_end: bool,
    pub valign: Align,
    pub size_request: (f32, f32),
    pub state: u32,
    pub scopes: Vec<u32>,
    pub opacity_override: f32,
    pub style: Rc<Style>,
    pub alloc: R,
    pub owner: u32,
    pub tooltip: Option<String>,
    pub cursor_pointer: Option<bool>,
    anim_start: Option<(String, Instant)>,
    transitions: Vec<Trans>,
    hover: bool,
}

impl Node {
    fn animating(&self, now: Instant) -> bool {
        self.transitions.iter().any(|t| now < t.start + Duration::from_secs_f32(t.dur + t.delay))
            || self.anim_start.as_ref().is_some_and(|(name, start)| {
                self.style.animation.first().is_some_and(|a| {
                    a.name == *name && now < *start + Duration::from_secs_f32((a.duration * a.iterations.min(1000.0)) + a.delay)
                })
            })
    }
}

#[derive(Clone)]
enum TVal {
    Color(Rgba),
    Shadows(Vec<Shadow>),
    Opacity(f32),
}

#[derive(Clone)]
struct Trans {
    prop: &'static str,
    from: TVal,
    start: Instant,
    dur: f32,
    delay: f32,
    timing: Timing,
}

/// What a node looked like when it was last painted.
struct Painted {
    /// The pixels it may have touched, children excluded.
    ink: PxRect,
    alloc: R,
    style: Rc<Style>,
    opacity: f32,
    active: bool,
    pixmap: Option<Rc<Pixmap>>,
    /// Label alignment and fade, or image size.
    placement: (f32, Option<(bool, f32)>),
}

impl Painted {
    fn same(&self, o: &Painted) -> bool {
        self.ink == o.ink
            && self.alloc == o.alloc
            && Rc::ptr_eq(&self.style, &o.style)
            && self.opacity == o.opacity
            && !self.active
            && !o.active
            && match (&self.pixmap, &o.pixmap) {
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.placement == o.placement
    }
}

pub struct Ui {
    nodes: Vec<Option<Node>>,
    free: Vec<NodeId>,
    pub root: NodeId,
    pub engine: Rc<Engine>,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    style_dirty: bool,
    layout_dirty: bool,
    pub needs_redraw: bool,
    pointer: Option<(f32, f32)>,
    hovered: Vec<NodeId>,
    default_style: Rc<Style>,
    measure_cache: HashMap<(NodeId, bool), (f32, f32)>,
    /// A free-floating pixmap drawn above the tree (drag ghosts): pixmap, logical x/y, logical clip.
    pub overlay: Option<(Rc<Pixmap>, f32, f32, R)>,
    /// Space around the root (popup shadow extents): top, right, bottom, left.
    pub root_inset: [f32; 4],
    /// The last picture `repaint` produced, and what every node looked like in it.
    canvas: Option<Pixmap>,
    painted: HashMap<NodeId, Painted>,
    overlay_painted: bool,
}

fn hash_str(h: &mut u64, s: &[u8]) {
    for b in s {
        *h = (*h ^ *b as u64).wrapping_mul(0x100000001b3);
    }
}

fn label_key(l: &LabelData, style: &Style, scale: f32, max_w: Option<f32>) -> u64 {
    let mut key: u64 = 0xcbf29ce484222325;
    hash_str(&mut key, l.source.as_bytes());
    hash_str(&mut key, &scale.to_bits().to_le_bytes());
    hash_str(&mut key, &max_w.map(|m| (m * 4.0).round() as i64).unwrap_or(-1).to_le_bytes());
    hash_str(
        &mut key,
        format!("{:?}{}{}{:?}{:?}{}", style.font_family, style.font_size, style.font_weight, style.font_italic, style.color, style.letter_spacing).as_bytes(),
    );
    key
}

impl Dom for Ui {
    fn tag(&self, n: usize) -> &str {
        self.node(n).tag
    }
    fn id(&self, n: usize) -> Option<&str> {
        self.node(n).name.as_deref()
    }
    fn has_class(&self, n: usize, c: &str) -> bool {
        self.node(n).classes.iter().any(|x| x == c)
    }
    fn parent(&self, n: usize) -> Option<usize> {
        self.node(n).parent
    }
    fn prev_sibling(&self, n: usize) -> Option<usize> {
        let p = self.node(n).parent?;
        let sibs = &self.node(p).children;
        let i = sibs.iter().position(|c| *c == n)?;
        sibs[..i].iter().rev().copied().find(|c| self.node(*c).visible)
    }
    fn next_sibling(&self, n: usize) -> Option<usize> {
        let p = self.node(n).parent?;
        let sibs = &self.node(p).children;
        let i = sibs.iter().position(|c| *c == n)?;
        sibs[i + 1..].iter().copied().find(|c| self.node(*c).visible)
    }
    fn state(&self, n: usize) -> u32 {
        let node = self.node(n);
        node.state | if node.hover { ST_HOVER } else { 0 }
    }
    fn scopes(&self, n: usize) -> &[u32] {
        &self.node(n).scopes
    }
}

impl Ui {
    pub fn new(engine: Rc<Engine>, root_tag: &'static str) -> Ui {
        let default_style = Rc::new(Style::initial(engine.font_defaults.as_ref().unwrap_or(&crate::css::style::FontDefaults {
            family: vec!["sans-serif".into()],
            size: 12.0,
            weight: 400,
        })));
        let mut ui = Ui {
            nodes: Vec::new(),
            free: Vec::new(),
            root: 0,
            engine,
            width: 0.0,
            height: 0.0,
            scale: 1.0,
            style_dirty: true,
            layout_dirty: true,
            needs_redraw: true,
            pointer: None,
            hovered: Vec::new(),
            default_style,
            measure_cache: HashMap::new(),
            overlay: None,
            root_inset: [0.0; 4],
            canvas: None,
            painted: HashMap::new(),
            overlay_painted: false,
        };
        ui.root = ui.alloc_node(root_tag, Kind::Box { vertical: false, spacing: 0.0 });
        ui
    }

    pub fn set_engine(&mut self, engine: Rc<Engine>) {
        self.engine = engine;
        for n in self.nodes.iter_mut().flatten() {
            if let Kind::Label(l) = &mut n.kind {
                l.clear_cache();
            }
        }
        self.invalidate();
    }

    fn alloc_node(&mut self, tag: &'static str, kind: Kind) -> NodeId {
        let node = Node {
            tag,
            name: None,
            classes: Vec::new(),
            kind,
            parent: None,
            children: Vec::new(),
            visible: true,
            expand: false,
            pack_end: false,
            valign: Align::Fill,
            size_request: (-1.0, -1.0),
            state: 0,
            scopes: Vec::new(),
            opacity_override: 1.0,
            style: self.default_style.clone(),
            alloc: R::default(),
            owner: 0,
            tooltip: None,
            cursor_pointer: None,
            anim_start: None,
            transitions: Vec::new(),
            hover: false,
        };
        if let Some(id) = self.free.pop() {
            self.nodes[id] = Some(node);
            id
        } else {
            self.nodes.push(Some(node));
            self.nodes.len() - 1
        }
    }

    pub fn node(&self, n: NodeId) -> &Node {
        self.nodes[n].as_ref().expect("stale node id")
    }

    pub fn node_mut(&mut self, n: NodeId) -> &mut Node {
        self.nodes[n].as_mut().expect("stale node id")
    }

    pub fn exists(&self, n: NodeId) -> bool {
        self.nodes.get(n).is_some_and(|x| x.is_some())
    }

    pub fn invalidate(&mut self) {
        self.style_dirty = true;
        self.layout_dirty = true;
        self.needs_redraw = true;
    }

    /// Every live node with a tooltip, in creation order.
    pub fn tooltips(&self) -> Vec<(NodeId, String)> {
        self.nodes.iter().enumerate().filter_map(|(i, n)| n.as_ref().and_then(|n| n.tooltip.clone()).map(|t| (i, t))).collect()
    }

    pub fn is_layout_dirty(&self) -> bool {
        self.layout_dirty || self.style_dirty
    }

    pub fn relayout(&mut self) {
        self.layout_dirty = true;
        self.needs_redraw = true;
    }

    pub fn add(&mut self, parent: NodeId, tag: &'static str, kind: Kind) -> NodeId {
        let id = self.alloc_node(tag, kind);
        self.node_mut(id).parent = Some(parent);
        let owner = self.node(parent).owner;
        self.node_mut(id).owner = owner;
        self.node_mut(parent).children.push(id);
        self.invalidate();
        id
    }

    pub fn add_box(&mut self, parent: NodeId, tag: &'static str, vertical: bool) -> NodeId {
        self.add(parent, tag, Kind::Box { vertical, spacing: 0.0 })
    }

    pub fn add_label(&mut self, parent: NodeId, text: &str, use_markup: bool) -> NodeId {
        let id = self.add(
            parent,
            "label",
            Kind::Label(LabelData {
                source: String::new(),
                use_markup,
                spans: Vec::new(),
                xalign: 0.5,
                overflow: Overflow::None,
                max_width_chars: None,
                fade: None,
                cache: None,
                natural: None,
            }),
        );
        self.set_text(id, text);
        id
    }

    pub fn add_image(&mut self, parent: NodeId, size: f32) -> NodeId {
        self.add(parent, "image", Kind::Image(ImageData { pixmap: None, size }))
    }

    pub fn remove(&mut self, n: NodeId) {
        if let Some(p) = self.node(n).parent {
            self.node_mut(p).children.retain(|c| *c != n);
        }
        let mut stack = vec![n];
        while let Some(x) = stack.pop() {
            if let Some(node) = self.nodes[x].take() {
                stack.extend(node.children);
                self.free.push(x);
            }
        }
        let nodes = &self.nodes;
        self.hovered.retain(|h| *h != n && nodes.get(*h).is_some_and(|x| x.is_some()));
        self.invalidate();
    }

    pub fn clear_children(&mut self, n: NodeId) {
        for c in self.node(n).children.clone() {
            self.remove(c);
        }
    }

    pub fn reorder(&mut self, parent: NodeId, child: NodeId, index: usize) {
        let ch = &mut self.node_mut(parent).children;
        if let Some(pos) = ch.iter().position(|c| *c == child) {
            ch.remove(pos);
            let idx = index.min(ch.len());
            ch.insert(idx, child);
            self.invalidate();
        }
    }

    pub fn child_index(&self, parent: NodeId, child: NodeId) -> Option<usize> {
        self.node(parent).children.iter().position(|c| *c == child)
    }

    pub fn set_text(&mut self, n: NodeId, text: &str) {
        if let Kind::Label(l) = &mut self.node_mut(n).kind {
            if l.source == text && l.cache.is_some() {
                return;
            }
            l.source = text.to_string();
            l.spans = if l.use_markup { markup::parse_or_plain(text) } else { markup::plain(text) };
            l.clear_cache();
        }
        self.relayout();
    }

    pub fn label_mut(&mut self, n: NodeId) -> Option<&mut LabelData> {
        if !matches!(self.node(n).kind, Kind::Label(_)) {
            return None;
        }
        self.relayout();
        match &mut self.node_mut(n).kind {
            Kind::Label(l) => {
                l.clear_cache();
                Some(l)
            }
            _ => None,
        }
    }

    /// Limits a label's natural width. Its text stays drawn: only the space it gets can change.
    pub fn set_max_width_chars(&mut self, n: NodeId, chars: Option<i32>) {
        if let Kind::Label(l) = &mut self.node_mut(n).kind
            && l.max_width_chars != chars
        {
            l.max_width_chars = chars;
            self.relayout();
        }
    }

    pub fn set_image(&mut self, n: NodeId, pm: Option<Rc<Pixmap>>, size: f32) {
        if let Kind::Image(i) = &mut self.node_mut(n).kind {
            i.pixmap = pm;
            i.size = size;
        }
        self.relayout();
    }

    pub fn set_name(&mut self, n: NodeId, name: &str) {
        if self.node(n).name.as_deref() != Some(name) {
            self.node_mut(n).name = Some(name.to_string());
            self.invalidate();
        }
    }

    pub fn add_class(&mut self, n: NodeId, c: &str) {
        if !self.node(n).classes.iter().any(|x| x == c) {
            self.node_mut(n).classes.push(c.to_string());
            self.invalidate();
        }
    }

    pub fn remove_class(&mut self, n: NodeId, c: &str) {
        let before = self.node(n).classes.len();
        self.node_mut(n).classes.retain(|x| x != c);
        if self.node(n).classes.len() != before {
            self.invalidate();
        }
    }

    pub fn set_class(&mut self, n: NodeId, c: &str, on: bool) {
        if on {
            self.add_class(n, c)
        } else {
            self.remove_class(n, c)
        }
    }

    pub fn has_class(&self, n: NodeId, c: &str) -> bool {
        self.node(n).classes.iter().any(|x| x == c)
    }

    pub fn set_visible(&mut self, n: NodeId, v: bool) {
        if self.node(n).visible != v {
            self.node_mut(n).visible = v;
            if v {
                self.node_mut(n).anim_start = None;
            }
            self.invalidate();
        }
    }

    pub fn set_state(&mut self, n: NodeId, flag: u32, on: bool) {
        let s = self.node(n).state;
        let ns = if on { s | flag } else { s & !flag };
        if s != ns {
            self.node_mut(n).state = ns;
            self.invalidate();
        }
    }

    pub fn set_opacity_override(&mut self, n: NodeId, o: f32) {
        self.node_mut(n).opacity_override = o;
        self.needs_redraw = true;
    }

    pub fn set_size_request(&mut self, n: NodeId, w: f32, h: f32) {
        if self.node(n).size_request != (w, h) {
            self.node_mut(n).size_request = (w, h);
            self.relayout();
        }
    }

    pub fn set_scroll(&mut self, n: NodeId, value: f32) {
        if let Kind::Scroll { offset, .. } = &mut self.node_mut(n).kind
            && (*offset - value).abs() > 0.01
        {
            *offset = value;
            self.relayout();
        }
    }

    fn content_box(&self, n: NodeId) -> R {
        let node = self.node(n);
        let (m, b, p) = (node.style.margin, node.style.border(), node.style.padding);
        node.alloc.inset(m[0] + b[0] + p[0], m[1] + b[1] + p[1], m[2] + b[2] + p[2], m[3] + b[3] + p[3])
    }

    /// (offset, viewport width, content width) for a scroll node, measured in its content box.
    pub fn scroll_metrics(&self, n: NodeId) -> (f32, f32, f32) {
        let node = self.node(n);
        let offset = match node.kind {
            Kind::Scroll { offset, .. } => offset,
            _ => 0.0,
        };
        let vp = self.content_box(n);
        let right = node
            .children
            .iter()
            .filter(|c| self.node(**c).visible)
            .map(|c| {
                let a = self.node(*c).alloc;
                a.x + a.w
            })
            .fold(vp.x - offset, f32::max);
        (offset, vp.w, (right - vp.x + offset).max(0.0))
    }

    /// Node allocation in surface coordinates.
    pub fn alloc(&self, n: NodeId) -> R {
        self.node(n).alloc
    }

    pub fn ancestors(&self, n: NodeId) -> Vec<NodeId> {
        if !self.exists(n) {
            return Vec::new();
        }
        let mut v = vec![n];
        let mut cur = self.node(n).parent;
        while let Some(p) = cur.filter(|p| self.exists(*p)) {
            v.push(p);
            cur = self.node(p).parent;
        }
        v
    }

    fn is_visible_tree(&self, n: NodeId) -> bool {
        self.ancestors(n).iter().all(|a| self.node(*a).visible)
    }

    // ---------------------------------------------------------------- style

    pub fn update_styles(&mut self, now: Instant) {
        if !self.style_dirty {
            return;
        }
        self.style_dirty = false;
        let mut changed = false;
        let mut stack: Vec<(NodeId, Option<Rc<Style>>)> = vec![(self.root, None)];
        while let Some((n, parent)) = stack.pop() {
            let computed = self.engine.compute(self, n, parent.as_deref());
            let old = self.node(n).style.clone();
            let first = Rc::ptr_eq(&old, &self.default_style);
            if *old != computed {
                changed = true;
                if !first {
                    self.start_transitions(n, &old, &computed, now);
                }
                if (computed.font_size != old.font_size
                    || computed.font_family != old.font_family
                    || computed.font_weight != old.font_weight
                    || computed.color != old.color
                    || computed.font_italic != old.font_italic
                    || computed.letter_spacing != old.letter_spacing)
                    && let Kind::Label(l) = &mut self.node_mut(n).kind
                {
                    l.clear_cache();
                }
                let anim_name = computed.animation.first().map(|a| a.name.clone());
                let node = self.node_mut(n);
                match (&anim_name, &node.anim_start) {
                    (Some(name), Some((cur, _))) if cur == name => {}
                    (Some(name), _) => node.anim_start = Some((name.clone(), now)),
                    (None, _) => node.anim_start = None,
                }
                node.style = Rc::new(computed);
            } else if self.node(n).anim_start.is_none()
                && let Some(a) = old.animation.first()
            {
                let name = a.name.clone();
                self.node_mut(n).anim_start = Some((name, now));
                self.needs_redraw = true;
            }
            let st = self.node(n).style.clone();
            for c in self.node(n).children.clone() {
                stack.push((c, Some(st.clone())));
            }
        }
        if changed {
            self.layout_dirty = true;
            self.needs_redraw = true;
        }
    }

    fn start_transitions(&mut self, n: NodeId, old: &Style, new: &Style, now: Instant) {
        let props: [(&'static str, TVal, bool); 4] = [
            ("background-color", TVal::Color(old.background_color), old.background_color != new.background_color),
            ("color", TVal::Color(old.color), old.color != new.color),
            ("box-shadow", TVal::Shadows(old.box_shadow.clone()), old.box_shadow != new.box_shadow),
            ("opacity", TVal::Opacity(old.opacity), old.opacity != new.opacity),
        ];
        for (prop, from, changed) in props {
            if !changed {
                continue;
            }
            let tr = new.transition.iter().rev().find(|t| t.property == prop || t.property == "all");
            let current = self.current_value(n, prop, now).unwrap_or(from);
            let node = self.node_mut(n);
            node.transitions.retain(|t| t.prop != prop);
            if let Some(tr) = tr
                && tr.duration > 0.0
            {
                node.transitions.push(Trans { prop, from: current, start: now, dur: tr.duration, delay: tr.delay, timing: tr.timing });
            }
        }
    }

    fn current_value(&self, n: NodeId, prop: &str, now: Instant) -> Option<TVal> {
        let node = self.node(n);
        let t = node.transitions.iter().find(|t| t.prop == prop)?;
        let st = &node.style;
        Some(match (&t.from, prop) {
            (TVal::Color(c), "background-color") => TVal::Color(c.lerp(st.background_color, progress(t, now))),
            (TVal::Color(c), _) => TVal::Color(c.lerp(st.color, progress(t, now))),
            (TVal::Shadows(s), _) => TVal::Shadows(lerp_shadows(s, &st.box_shadow, progress(t, now))),
            (TVal::Opacity(o), _) => TVal::Opacity(o + (st.opacity - o) * progress(t, now)),
        })
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.nodes.iter().flatten().any(|n| n.animating(now))
    }

    // --------------------------------------------------------------- layout

    /// Lays out and rasterizes a label for painting, constrained to `max_w` when it ellipsizes.
    fn label_layout(&mut self, n: NodeId, te: &mut TextEngine, max_w: Option<f32>) -> (f32, f32, f32) {
        let scale = self.scale;
        let style = self.node(n).style.clone();
        let node = self.node_mut(n);
        let Kind::Label(l) = &mut node.kind else { return (0.0, 0.0, 0.0) };
        let overflow = if l.fade.is_some() { Overflow::Clip } else { l.overflow };
        let eff_max = if overflow == Overflow::None { None } else { max_w };
        let key = label_key(l, &style, scale, eff_max);
        if let Some(c) = &l.cache
            && c.key == key
        {
            return (c.width, c.height, c.full_width);
        }
        let layout = te.layout(&l.spans, &style, scale, eff_max, overflow);
        let pixmap = te.rasterize(&layout, PAD).map(Rc::new);
        let res = (layout.width, layout.height, layout.full_width);
        l.cache = Some(LabelCache { key, pixmap, width: res.0, height: res.1, full_width: res.2 });
        res
    }

    /// (height, full width) of a label for measuring. Ellipsizing labels are measured without
    /// replacing the width-constrained layout that gets painted.
    fn label_natural(&mut self, n: NodeId, te: &mut TextEngine) -> (f32, f32) {
        let ellipsizes = matches!(&self.node(n).kind, Kind::Label(l) if l.ellipsizes());
        if !ellipsizes {
            let (_, h, full) = self.label_layout(n, te, None);
            return (h, full);
        }
        let scale = self.scale;
        let style = self.node(n).style.clone();
        let Kind::Label(l) = &mut self.node_mut(n).kind else { return (0.0, 0.0) };
        let key = label_key(l, &style, scale, None);
        if let Some((k, h, full)) = l.natural
            && k == key
        {
            return (h, full);
        }
        let layout = te.layout(&l.spans, &style, scale, None, Overflow::None);
        l.natural = Some((key, layout.height, layout.full_width));
        (layout.height, layout.full_width)
    }

    fn measure(&mut self, n: NodeId, vertical: bool, te: &mut TextEngine) -> (f32, f32) {
        if !self.node(n).visible {
            return (0.0, 0.0);
        }
        if let Some(v) = self.measure_cache.get(&(n, vertical)) {
            return *v;
        }
        let style = self.node(n).style.clone();
        let b = style.border();
        let extra = if vertical {
            style.margin[0] + style.margin[2] + b[0] + b[2] + style.padding[0] + style.padding[2]
        } else {
            style.margin[1] + style.margin[3] + b[1] + b[3] + style.padding[1] + style.padding[3]
        };
        let (mut cmin, mut cnat) = match &self.node(n).kind {
            Kind::Box { vertical: bv, spacing } => {
                let bv = *bv;
                let spacing = *spacing;
                let children = self.node(n).children.clone();
                let mut min = 0.0f32;
                let mut nat = 0.0f32;
                let mut count = 0;
                for c in children {
                    if !self.node(c).visible {
                        continue;
                    }
                    let (cm, cn) = self.measure(c, vertical, te);
                    if bv == vertical {
                        min += cm;
                        nat += cn;
                    } else {
                        min = min.max(cm);
                        nat = nat.max(cn);
                    }
                    count += 1;
                }
                if bv == vertical && count > 1 {
                    min += spacing * (count - 1) as f32;
                    nat += spacing * (count - 1) as f32;
                }
                (min, nat)
            }
            Kind::Scroll { max_content, fill, .. } => {
                let (max_content, fill) = (*max_content, *fill);
                let children = self.node(n).children.clone();
                let mut min = 0.0f32;
                let mut nat = 0.0f32;
                for c in children {
                    let (cm, cn) = self.measure(c, vertical, te);
                    if vertical {
                        min = min.max(cm);
                        nat = nat.max(cn);
                    } else {
                        nat += cn;
                    }
                }
                if !vertical {
                    min = 0.0;
                    nat = if fill { nat.min(max_content) } else { max_content };
                }
                (min, nat)
            }
            Kind::Label(l) => {
                let max_chars = l.max_width_chars;
                let ellipsize = l.ellipsizes();
                let (h, full) = self.label_natural(n, te);
                if vertical {
                    (h, h)
                } else if ellipsize {
                    let cw = te.char_width(&style);
                    let nat = match max_chars {
                        Some(c) if c >= 0 => full.min(c as f32 * cw),
                        _ => full,
                    };
                    (cw.min(nat), nat)
                } else {
                    (full, full)
                }
            }
            Kind::Image(i) => {
                let s = if i.pixmap.is_some() { i.size } else { 0.0 };
                (s, s)
            }
        };
        let mn = if vertical { style.min_height } else { style.min_width };
        cmin = cmin.max(mn);
        cnat = cnat.max(mn);
        let mut min = cmin + extra;
        let mut nat = cnat + extra;
        let req = if vertical { self.node(n).size_request.1 } else { self.node(n).size_request.0 };
        if req >= 0.0 {
            min = min.max(req);
            nat = nat.max(req);
        }
        let nat = nat.max(min);
        self.measure_cache.insert((n, vertical), (min, nat));
        (min, nat)
    }

    pub fn natural_height(&mut self, te: &mut TextEngine, now: Instant) -> f32 {
        self.update_styles(now);
        self.measure_cache.clear();
        self.measure(self.root, true, te).1
    }

    pub fn natural_size(&mut self, te: &mut TextEngine, now: Instant) -> (f32, f32) {
        self.update_styles(now);
        self.measure_cache.clear();
        let w = self.measure(self.root, false, te).1;
        let h = self.measure(self.root, true, te).1;
        (w, h)
    }

    pub fn layout(&mut self, te: &mut TextEngine, now: Instant) {
        self.update_styles(now);
        if !self.layout_dirty {
            return;
        }
        self.layout_dirty = false;
        self.measure_cache.clear();
        let i = self.root_inset;
        let r = R::new(i[3], i[0], (self.width - i[1] - i[3]).max(0.0), (self.height - i[0] - i[2]).max(0.0));
        self.allocate(self.root, r, te);
        self.refresh_hover();
    }

    fn allocate(&mut self, n: NodeId, r: R, te: &mut TextEngine) {
        self.node_mut(n).alloc = r;
        if !self.node(n).visible {
            return;
        }
        let style = self.node(n).style.clone();
        let b = style.border();
        let m = style.margin;
        let p = style.padding;
        let content = r.inset(m[0] + b[0] + p[0], m[1] + b[1] + p[1], m[2] + b[2] + p[2], m[3] + b[3] + p[3]);
        let (vertical, spacing, scroll) = match &self.node(n).kind {
            Kind::Box { vertical, spacing } => (*vertical, *spacing, None),
            Kind::Scroll { offset, .. } => (false, 0.0, Some(*offset)),
            Kind::Label(l) => {
                if l.ellipsizes() {
                    self.label_layout(n, te, Some(content.w));
                }
                return;
            }
            Kind::Image(_) => return,
        };
        let children: Vec<NodeId> = self.node(n).children.iter().copied().filter(|c| self.node(*c).visible).collect();
        if children.is_empty() {
            return;
        }
        if let Some(offset) = scroll {
            let mut x = content.x - offset;
            for c in children {
                let (_, nat) = self.measure(c, false, te);
                self.allocate(c, R::new(x, content.y, nat, content.h), te);
                x += nat;
            }
            return;
        }
        let total = if vertical { content.h } else { content.w };
        let sizes: Vec<(f32, f32)> = children.iter().map(|c| self.measure(*c, vertical, te)).collect();
        let n_children = children.len();
        let mut alloc: Vec<f32> = sizes.iter().map(|s| s.0).collect();
        let mut extra = total - alloc.iter().sum::<f32>() - spacing * (n_children.saturating_sub(1)) as f32;
        if extra > 0.0 {
            // GTK distributes the surplus to bring children towards their natural size,
            // smallest gap first.
            let mut order: Vec<usize> = (0..n_children).collect();
            order.sort_by(|a, b| (sizes[*a].1 - sizes[*a].0).partial_cmp(&(sizes[*b].1 - sizes[*b].0)).unwrap());
            let mut remaining = order.len();
            for i in order {
                let gap = sizes[i].1 - sizes[i].0;
                let give = gap.min(extra / remaining as f32).max(0.0);
                alloc[i] += give;
                extra -= give;
                remaining -= 1;
            }
            // GtkBin subclasses (window, button, event box, menu item, ...) give their child everything.
            let bin = matches!(self.node(n).tag, "window" | "button" | "widget" | "menuitem" | "decoration" | "tooltip");
            let expanders: Vec<usize> = (0..n_children).filter(|i| bin || self.node(children[*i]).expand).collect();
            if !expanders.is_empty() && extra > 0.0 {
                let share = extra / expanders.len() as f32;
                for i in expanders {
                    alloc[i] += share;
                }
            }
        }
        let mut start = if vertical { content.y } else { content.x };
        let mut end = start + total;
        for (i, c) in children.iter().enumerate() {
            let size = alloc[i].max(0.0);
            let pack_end = self.node(*c).pack_end;
            let pos = if pack_end {
                end -= size;
                let p = end;
                end -= spacing;
                p
            } else {
                let p = start;
                start += size + spacing;
                p
            };
            let valign = self.node(*c).valign;
            let cr = if vertical {
                R::new(content.x, pos, content.w, size)
            } else {
                let (_, nat_h) = self.measure(*c, true, te);
                match valign {
                    Align::Center => {
                        let h = nat_h.min(content.h);
                        R::new(pos, content.y + (content.h - h) / 2.0, size, h)
                    }
                    _ => R::new(pos, content.y, size, content.h),
                }
            };
            self.allocate(*c, cr, te);
        }
    }

    // ---------------------------------------------------------------- input

    fn hit_inner(&self, n: NodeId, x: f32, y: f32) -> Option<NodeId> {
        let node = self.node(n);
        if !node.visible || !node.alloc.contains(x, y) {
            return None;
        }
        for c in node.children.iter().rev() {
            if let Some(h) = self.hit_inner(*c, x, y) {
                return Some(h);
            }
        }
        Some(n)
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<NodeId> {
        self.hit_inner(self.root, x, y)
    }

    pub fn set_pointer(&mut self, p: Option<(f32, f32)>) {
        self.pointer = p;
        self.refresh_hover();
    }

    fn refresh_hover(&mut self) {
        let new: Vec<NodeId> = match self.pointer.and_then(|(x, y)| self.hit(x, y)) {
            Some(h) => self.ancestors(h),
            None => Vec::new(),
        };
        if new != self.hovered {
            for h in self.hovered.clone() {
                if self.exists(h) {
                    self.node_mut(h).hover = false;
                }
            }
            for h in &new {
                self.node_mut(*h).hover = true;
            }
            self.hovered = new;
            self.style_dirty = true;
            self.needs_redraw = true;
        }
    }

    // ---------------------------------------------------------------- paint

    pub fn paint(&mut self, target: &mut Pixmap, te: &mut TextEngine, now: Instant) {
        self.layout(te, now);
        target.fill(tiny_skia::Color::TRANSPARENT);
        self.paint_node(self.root, target, now, (0, 0));
        if let Some((pm, x, y, clip)) = &self.overlay {
            let s = self.scale;
            let c = clip.scale(s);
            if let Some(mut mask) = Mask::new(target.width(), target.height())
                && let Some(rect) = tiny_skia::Rect::from_xywh(c.x, c.y, c.w.max(0.0), c.h.max(0.0))
            {
                mask.fill_path(&tiny_skia::PathBuilder::from_rect(rect), tiny_skia::FillRule::Winding, false, Transform::identity());
                target.draw_pixmap((x * s).round() as i32, (y * s).round() as i32, pm.as_ref().as_ref(), &PixmapPaint::default(), Transform::identity(), Some(&mask));
            }
        }
        self.needs_redraw = false;
    }

    /// The picture `repaint` last produced.
    pub fn canvas(&self) -> Option<&Pixmap> {
        self.canvas.as_ref()
    }

    /// Brings the retained `w`x`h` canvas up to date, painting only what changed since the last call.
    /// Returns the areas that were painted.
    pub fn repaint(&mut self, w: u32, h: u32, te: &mut TextEngine, now: Instant) -> Vec<PxRect> {
        self.layout(te, now);
        let all = PxRect::new(0, 0, w as i32, h as i32);
        let mut old = std::mem::take(&mut self.painted);
        let mut new = HashMap::with_capacity(old.len());
        let mut damage = Vec::new();
        self.collect_damage(self.root, now, all, false, &mut old, &mut new, &mut damage);
        for p in old.values() {
            add_damage(&mut damage, p.ink);
        }
        self.painted = new;
        let overlay = self.overlay.is_some();
        let kept = self.canvas.take().filter(|c| c.width() == w && c.height() == h && !overlay && !self.overlay_painted);
        self.overlay_painted = overlay;
        let area: i64 = damage.iter().map(|d| d.w() as i64 * d.h() as i64).sum();
        let Some(mut canvas) = kept.filter(|_| area * 4 < w as i64 * h as i64 * 3) else {
            let Some(mut pm) = Pixmap::new(w, h) else { return Vec::new() };
            self.paint(&mut pm, te, now);
            self.canvas = Some(pm);
            return vec![all];
        };
        for d in &damage {
            let Some(mut part) = Pixmap::new(d.w() as u32, d.h() as u32) else { continue };
            self.paint_node(self.root, &mut part, now, (d.x0, d.y0));
            let row = d.w() as usize * 4;
            let stride = w as usize * 4;
            let start = d.y0 as usize * stride + d.x0 as usize * 4;
            for (dst, src) in canvas.data_mut()[start..].chunks_mut(stride).zip(part.data().chunks_exact(row)) {
                dst[..row].copy_from_slice(src);
            }
        }
        self.canvas = Some(canvas);
        self.needs_redraw = false;
        damage
    }

    /// Records how node `n` and its children look now, moving their entries out of `old` and adding
    /// the areas where they differ to `damage`. With `force` they count as changed.
    #[allow(clippy::too_many_arguments)]
    fn collect_damage(
        &self,
        n: NodeId,
        now: Instant,
        clip: PxRect,
        force: bool,
        old: &mut HashMap<NodeId, Painted>,
        new: &mut HashMap<NodeId, Painted>,
        damage: &mut Vec<PxRect>,
    ) {
        let node = self.node(n);
        if !node.visible || node.alloc.w <= 0.0 || node.alloc.h <= 0.0 {
            return;
        }
        let opacity = self.effective_opacity(n, now);
        if opacity <= 0.001 {
            return;
        }
        let (pixmap, placement) = match &node.kind {
            Kind::Label(l) => (l.cache.as_ref().and_then(|c| c.pixmap.clone()), (l.xalign, l.fade)),
            Kind::Image(i) => (i.pixmap.clone(), (i.size, None)),
            _ => (None, (0.0, None)),
        };
        let looks = Painted {
            ink: self.ink(n, now).intersect(&clip),
            alloc: node.alloc,
            style: node.style.clone(),
            opacity,
            active: node.animating(now),
            pixmap,
            placement,
        };
        let before = old.remove(&n);
        if force || before.as_ref().is_none_or(|b| !b.same(&looks)) {
            add_damage(damage, looks.ink);
            if let Some(b) = &before {
                add_damage(damage, b.ink);
            }
        }
        // Opacity covers the whole subtree.
        let force = force || before.is_some_and(|b| b.opacity != opacity);
        let clip = match node.kind {
            Kind::Scroll { .. } => clip.intersect(&self.viewport(n)),
            _ => clip,
        };
        new.insert(n, looks);
        for c in &self.node(n).children {
            self.collect_damage(*c, now, clip, force, old, new, damage);
        }
    }

    /// Pixels a scroll node shows its children in.
    fn viewport(&self, n: NodeId) -> PxRect {
        let s = self.scale;
        let vp = self.content_box(n);
        PxRect::new((vp.x * s).round() as i32, (vp.y * s).round() as i32, (vp.w * s).ceil() as i32, (vp.h * s).ceil() as i32)
    }

    /// Pixels node `n` itself may touch, children excluded.
    fn ink(&self, n: NodeId, now: Instant) -> PxRect {
        let s = self.scale;
        let node = self.node(n);
        let style = &node.style;
        let m = style.margin;
        let bbox = node.alloc.inset(m[0], m[1], m[2], m[3]).scale(s);
        let mut ink = PxRect::default();
        if bbox.w > 0.0 && bbox.h > 0.0 {
            let shadows = self.shadows(n, now);
            if self.background(n, now).a > 0.0
                || !shadows.is_empty()
                || style.background_image.iter().any(|b| *b != BgImage::None)
                || style.border().iter().any(|b| *b > 0.0)
            {
                ink = PxRect::around(bbox, 1.0);
            }
            for sh in shadows.iter().filter(|sh| !sh.inset) {
                let by = (sh.spread + sh.blur * 1.5) * s + 4.0;
                ink = ink.union(&PxRect::around(bbox.translate(sh.x * s, sh.y * s), by.max(0.0)));
            }
        }
        let content = self.content_box(n);
        match &node.kind {
            Kind::Label(l) => {
                if let Some(c) = &l.cache
                    && let Some(pm) = &c.pixmap
                {
                    let (x, y, shown) = label_place(l, c, content, s);
                    let (from, to) = shown.map_or((0, pm.width() as i32), |(a, b, _)| (a, b));
                    let text = PxRect::new(x - PAD as i32 + from, y - PAD as i32, to - from, pm.height() as i32);
                    ink = ink.union(&text);
                    for sh in &style.text_shadow {
                        let (dx, dy) = ((sh.x * s).round() as i32, (sh.y * s).round() as i32);
                        let by = (sh.blur * s * 1.5).ceil() as i32 + 2;
                        ink = ink.union(&PxRect { x0: text.x0 + dx - by, y0: text.y0 + dy, x1: text.x1 + dx + by, y1: text.y1 + dy });
                    }
                }
            }
            Kind::Image(i) if i.pixmap.is_some() => ink = ink.union(&PxRect::around(image_place(i, content, s), 1.0)),
            _ => {}
        }
        ink
    }

    fn background(&self, n: NodeId, now: Instant) -> Rgba {
        match self.current_value(n, "background-color", now) {
            Some(TVal::Color(c)) => c,
            _ => self.node(n).style.background_color,
        }
    }

    fn shadows(&self, n: NodeId, now: Instant) -> Vec<Shadow> {
        match self.current_value(n, "box-shadow", now) {
            Some(TVal::Shadows(sh)) => sh,
            _ => self.node(n).style.box_shadow.clone(),
        }
    }

    fn effective_opacity(&self, n: NodeId, now: Instant) -> f32 {
        let node = self.node(n);
        let mut o = match self.current_value(n, "opacity", now) {
            Some(TVal::Opacity(o)) => o,
            _ => node.style.opacity,
        };
        o *= node.opacity_override;
        if let (Some((name, start)), Some(a)) = (&node.anim_start, node.style.animation.first())
            && a.name == *name
            && a.duration > 0.0
        {
            let el = now.saturating_duration_since(*start).as_secs_f32() - a.delay;
            if el >= 0.0 {
                let iters = el / a.duration;
                if iters < a.iterations || a.fill_forwards {
                    let prog = if iters >= a.iterations { 1.0 } else { iters.fract() };
                    if let Some(k) = self.engine.keyframe_opacity(name, a.timing.eval(prog)) {
                        o *= k;
                    }
                }
            } else if let Some(k) = self.engine.keyframe_opacity(name, 0.0) {
                o *= k;
            }
        }
        o
    }

    /// Paints node `n` into `target`, whose top left corner is device pixel `org`.
    fn paint_node(&self, n: NodeId, target: &mut Pixmap, now: Instant, org: (i32, i32)) {
        let node = self.node(n);
        if !node.visible || node.alloc.w <= 0.0 || node.alloc.h <= 0.0 {
            return;
        }
        let opacity = self.effective_opacity(n, now);
        if opacity <= 0.001 {
            return;
        }
        if opacity < 0.999 {
            // Render into a layer covering the node plus room for its shadows.
            let s = self.scale;
            let a = node.alloc;
            let pad = shadow_extents(&node.style).iter().fold(16.0f32, |m, v| m.max(*v + 2.0));
            let lr = R::new(a.x - pad, a.y - pad, a.w + pad * 2.0, a.h + pad * 2.0);
            let area = PxRect::new((lr.x * s).floor() as i32, (lr.y * s).floor() as i32, (lr.w * s).ceil() as i32 + 1, (lr.h * s).ceil() as i32 + 1);
            let paint = PixmapPaint { opacity, ..Default::default() };
            paint_layer(target, area, org, &paint, |layer, org| self.paint_contents(n, layer, now, org));
            return;
        }
        self.paint_contents(n, target, now, org);
    }

    fn paint_contents(&self, n: NodeId, target: &mut Pixmap, now: Instant, org: (i32, i32)) {
        if self.ink(n, now).intersects(&pixels_of(target, org)) {
            self.paint_self(n, target, now, org);
        }
        let children = &self.node(n).children;
        if let Kind::Scroll { .. } = self.node(n).kind {
            paint_layer(target, self.viewport(n), org, &PixmapPaint::default(), |layer, org| {
                for c in children {
                    self.paint_node(*c, layer, now, org);
                }
            });
            return;
        }
        for c in children {
            self.paint_node(*c, target, now, org);
        }
    }

    fn paint_self(&self, n: NodeId, target: &mut Pixmap, now: Instant, org: (i32, i32)) {
        let s = self.scale;
        let node = self.node(n);
        let style = &*node.style;
        let (ox, oy) = (org.0 as f32, org.1 as f32);
        let m = style.margin;
        let bbox = node.alloc.inset(m[0], m[1], m[2], m[3]).scale(s).translate(-ox, -oy);
        if bbox.w > 0.0 && bbox.h > 0.0 {
            let shadows = self.shadows(n, now);
            if !shadows.is_empty() {
                draw::draw_box_shadows(target, style, &shadows, bbox, s, false);
            }
            draw::draw_background(target, style, self.background(n, now), bbox, s);
            if !shadows.is_empty() {
                draw::draw_box_shadows(target, style, &shadows, bbox, s, true);
            }
            draw::draw_border(target, style, bbox, s);
        }
        let content = self.content_box(n);
        let text_color_override = match self.current_value(n, "color", now) {
            Some(TVal::Color(c)) if c != style.color => Some(c),
            _ => None,
        };
        match &node.kind {
            Kind::Label(l) => {
                if let Some(cache) = &l.cache
                    && let Some(pm) = cache.pixmap.clone()
                {
                    let pm = match text_color_override {
                        Some(c) => Rc::new(recolor(&pm, c)),
                        None => pm,
                    };
                    let (x, y, shown) = label_place(l, cache, content, s);
                    let (x, y) = ((x - org.0) as f32, (y - org.1) as f32);
                    match shown {
                        Some((from, to, fade)) => {
                            // Clip to the label box and fade the overflowing edge.
                            let mut layer = (*pm).clone();
                            let lw = layer.width() as i32;
                            let lh = layer.height() as i32;
                            if from == 0 {
                                draw::fade_region(&mut layer, to - fade, to, 0, lh, true);
                                clear_region(&mut layer, to, lw);
                            } else {
                                draw::fade_region(&mut layer, from, from + fade, 0, lh, false);
                                clear_region(&mut layer, 0, from);
                            }
                            draw::draw_text(target, &layer, PAD, x, y, &style.text_shadow, s);
                        }
                        None => draw::draw_text(target, &pm, PAD, x, y, &style.text_shadow, s),
                    }
                }
            }
            Kind::Image(img) => {
                if let Some(pm) = &img.pixmap {
                    draw::draw_image(target, pm, image_place(img, content, s).translate(-ox, -oy), style.icon_dim);
                }
            }
            Kind::Scroll { .. } | Kind::Box { .. } => {}
        }
    }

    // -------------------------------------------------------------- helpers

    pub fn find_owner(&self, n: NodeId) -> Option<(NodeId, u32)> {
        let mut cur = Some(n);
        while let Some(c) = cur.filter(|c| self.exists(*c)) {
            let node = self.node(c);
            if node.owner != 0 {
                return Some((c, node.owner));
            }
            cur = node.parent;
        }
        None
    }

    /// Nearest ancestor-or-self tooltip.
    pub fn tooltip_at(&self, n: NodeId) -> Option<(NodeId, String)> {
        let mut cur = Some(n);
        while let Some(c) = cur.filter(|c| self.exists(*c)) {
            let node = self.node(c);
            if let Some(t) = &node.tooltip {
                return Some((c, t.clone()));
            }
            cur = node.parent;
        }
        None
    }

    pub fn wants_pointer_cursor(&self, n: NodeId) -> bool {
        let mut cur = Some(n);
        while let Some(c) = cur.filter(|c| self.exists(*c)) {
            let node = self.node(c);
            if let Some(p) = node.cursor_pointer {
                return p;
            }
            cur = node.parent;
        }
        false
    }

    pub fn visible_in_tree(&self, n: NodeId) -> bool {
        self.exists(n) && self.is_visible_tree(n)
    }

    pub fn set_active(&mut self, n: NodeId, on: bool) {
        self.set_state(n, ST_ACTIVE, on)
    }

    pub fn set_disabled(&mut self, n: NodeId, on: bool) {
        self.set_state(n, ST_DISABLED, on)
    }

    pub fn set_drop(&mut self, n: NodeId, on: bool) {
        self.set_state(n, ST_DROP, on)
    }

    /// Renders node `n` (and its subtree) into its own pixmap, used for drag ghosts.
    pub fn snapshot(&mut self, n: NodeId, now: Instant) -> Option<Pixmap> {
        let a = self.node(n).alloc;
        let s = self.scale;
        let mut pm = Pixmap::new((a.w * s).ceil().max(1.0) as u32, (a.h * s).ceil().max(1.0) as u32)?;
        let saved = self.node(n).opacity_override;
        self.node_mut(n).opacity_override = 1.0;
        self.paint_contents(n, &mut pm, now, ((a.x * s).round() as i32, (a.y * s).round() as i32));
        self.node_mut(n).opacity_override = saved;
        Some(pm)
    }
}

pub const PAD: u32 = 12;

/// How far a style's outer box shadows reach past its border box: top, right, bottom, left.
pub fn shadow_extents(style: &Style) -> [f32; 4] {
    let mut e = [0.0f32; 4];
    for s in style.box_shadow.iter().filter(|s| !s.inset) {
        let r = s.blur + s.spread;
        e[0] = e[0].max(r - s.y);
        e[1] = e[1].max(r + s.x);
        e[2] = e[2].max(r + s.y);
        e[3] = e[3].max(r - s.x);
    }
    e.map(|v| v.max(0.0).ceil())
}

/// The pixels `target` covers when its top left corner is `org`.
fn pixels_of(target: &Pixmap, org: (i32, i32)) -> PxRect {
    PxRect::new(org.0, org.1, target.width() as i32, target.height() as i32)
}

/// Paints the part of `area` that lies on `target` through a layer of its own.
fn paint_layer(target: &mut Pixmap, area: PxRect, org: (i32, i32), paint: &PixmapPaint, f: impl FnOnce(&mut Pixmap, (i32, i32))) {
    let part = area.intersect(&pixels_of(target, org));
    if part.is_empty() {
        return;
    }
    let Some(mut layer) = Pixmap::new(part.w() as u32, part.h() as u32) else { return };
    f(&mut layer, (part.x0, part.y0));
    target.draw_pixmap(part.x0 - org.0, part.y0 - org.1, layer.as_ref(), paint, Transform::identity(), None);
}

/// Adds `r` to a list of areas to paint, merging it with those it touches.
fn add_damage(damage: &mut Vec<PxRect>, mut r: PxRect) {
    if r.is_empty() {
        return;
    }
    while let Some(i) = damage.iter().position(|d| d.intersects(&r)) {
        r = r.union(&damage.swap_remove(i));
    }
    damage.push(r);
}

/// Where a label's text goes in device pixels, and when it overflows a fading label, the pixmap
/// columns that show and the width of the fade.
fn label_place(l: &LabelData, c: &LabelCache, content: R, s: f32) -> (i32, i32, Option<(i32, i32, i32)>) {
    let x = content.x + ((content.w - c.width) * l.xalign).max(0.0);
    let y = content.y + ((content.h - c.height) / 2.0).floor().max(-c.height);
    let y = (y * s).round() as i32;
    let pad = PAD as i32;
    match l.fade {
        Some((right, fw)) if c.full_width > content.w + 0.5 => {
            let fade = (fw * s).round() as i32;
            if right {
                ((x * s).round() as i32, y, Some((0, pad + (content.w * s).round() as i32, fade)))
            } else {
                let shift = c.full_width - content.w;
                let end = c.pixmap.as_ref().map_or(0, |p| p.width() as i32);
                (((content.x - shift) * s).round() as i32, y, Some((pad + (shift * s).round() as i32, end, fade)))
            }
        }
        _ => ((x * s).round() as i32, y, None),
    }
}

/// Where an image goes in device pixels.
fn image_place(img: &ImageData, content: R, s: f32) -> R {
    let size = img.size;
    let x = content.x + ((content.w - size) / 2.0).max(0.0);
    let y = content.y + ((content.h - size) / 2.0).max(0.0);
    R::new((x * s).round(), (y * s).round(), (size * s).round(), (size * s).round())
}

fn progress(t: &Trans, now: Instant) -> f32 {
    let el = now.saturating_duration_since(t.start).as_secs_f32() - t.delay;
    if el <= 0.0 {
        return 0.0;
    }
    if t.dur <= 0.0 {
        return 1.0;
    }
    t.timing.eval((el / t.dur).min(1.0))
}

fn clear_region(pm: &mut Pixmap, x0: i32, x1: i32) {
    let w = pm.width() as i32;
    let h = pm.height() as i32;
    let data = pm.data_mut();
    for y in 0..h {
        for x in x0.max(0)..x1.min(w) {
            let o = ((y * w + x) * 4) as usize;
            data[o..o + 4].fill(0);
        }
    }
}

fn recolor(pm: &Pixmap, c: Rgba) -> Pixmap {
    let mut out = pm.clone();
    let sc = c.to_skia();
    for px in out.data_mut().chunks_exact_mut(4) {
        let a = px[3] as f32 / 255.0;
        px[0] = (sc.red() * a * 255.0) as u8;
        px[1] = (sc.green() * a * 255.0) as u8;
        px[2] = (sc.blue() * a * 255.0) as u8;
    }
    out
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t - 1.0;
    t * t * t + 1.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::parse::Sheet;

    const CSS: &str = "
        window { background-color: rgba(20, 30, 40, 0.8); font-size: 13px; }
        label { color: #eee; text-shadow: 0 1px 2px rgba(0, 0, 0, 0.8); }
        button { padding: 0 6px; border-radius: 4px; background-image: linear-gradient(#333, #555); }
        button.on { box-shadow: inset 0 -3px 0 0 #81a1c1; background-color: #446; }
        button.up { box-shadow: 0 4px 8px rgba(0, 0, 0, 0.5); border: 1px solid #fff; }
        button.dim { opacity: 0.5; }
        .moving { transition: background-color 0.3s ease; }";

    /// How many bytes of what `repaint` keeps are off from a full paint, and by how much at most.
    /// A few are at rounded corners, whose antialiasing depends a little on where the canvas starts.
    fn drift(ui: &mut Ui, te: &mut TextEngine, now: Instant) -> (usize, u8) {
        let (w, h) = ((ui.width * ui.scale).round() as u32, (ui.height * ui.scale).round() as u32);
        ui.repaint(w, h, te, now);
        let mut full = Pixmap::new(w, h).unwrap();
        ui.paint(&mut full, te, now);
        let off = ui.canvas().unwrap().data().iter().zip(full.data()).map(|(a, b)| a.abs_diff(*b)).filter(|d| *d > 1);
        off.fold((0, 0), |(n, max), d| (n + 1, max.max(d)))
    }

    #[test]
    fn repaint_matches_a_full_paint() {
        let mut engine = Engine::default();
        engine.add_sheet(crate::css::style::ORIGIN_USER, Sheet::parse(CSS, None), 0);
        let engine = Rc::new(engine);
        let mut te = TextEngine::new();
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let mut ui = Ui::new(engine.clone(), "window");
            (ui.width, ui.height, ui.scale) = (700.0, 28.0, scale);
            let root = ui.root;
            let scroll = ui.add(root, "box", Kind::Scroll { offset: 0.0, max_content: 400.0, fill: true });
            let mut buttons = Vec::new();
            for i in 0..5 {
                let b = ui.add_box(scroll, "button", false);
                ui.set_size_request(b, 101.0, -1.0);
                let l = ui.add_label(b, &format!("window number {i}"), false);
                ui.node_mut(l).expand = true;
                ui.label_mut(l).unwrap().fade = Some((i % 2 == 0, 20.0));
                buttons.push((b, l));
            }
            let clock = ui.add_label(root, "12:00", false);
            let mut now = Instant::now();
            assert_eq!(drift(&mut ui, &mut te, now), (0, 0));
            let mut seed = 7u32;
            for step in 0..250 {
                seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                let r = seed >> 16;
                let (b, l) = buttons[(r % 5) as usize];
                let on = r & 8 == 0;
                match (r >> 4) % 10 {
                    0..=2 => ui.set_text(l, &format!("title {r} that is too long to fit")),
                    3 => ui.set_text(clock, &format!("12:{:02}", r % 60)),
                    4 => ui.set_class(b, "on", on),
                    5 => ui.set_class(b, "up", on),
                    6 => ui.set_class(b, "dim", on),
                    7 => ui.set_visible(b, on),
                    8 => ui.set_scroll(scroll, (r % 90) as f32 / 3.0),
                    _ => ui.set_class(b, "moving", on),
                }
                now += Duration::from_millis(70);
                let (n, max) = drift(&mut ui, &mut te, now);
                assert!(n <= 100 && max <= 60, "scale {scale}, step {step}: {n} bytes off by up to {max}");
            }
        }
    }

    #[test]
    fn a_title_change_paints_only_its_button() {
        let mut ui = Ui::new(Rc::new(Engine::default()), "window");
        (ui.width, ui.height) = (1000.0, 28.0);
        let mut te = TextEngine::new();
        let root = ui.root;
        let mut labels = Vec::new();
        for _ in 0..5 {
            let b = ui.add_box(root, "button", false);
            ui.set_size_request(b, 150.0, -1.0);
            labels.push(ui.add_label(b, "title", false));
        }
        let now = Instant::now();
        assert_eq!(ui.repaint(1000, 28, &mut te, now), [PxRect::new(0, 0, 1000, 28)]);
        assert_eq!(ui.repaint(1000, 28, &mut te, now), []);
        ui.set_text(labels[2], "other");
        let damage = ui.repaint(1000, 28, &mut te, now);
        assert_eq!(damage.len(), 1);
        assert!(damage[0].w() < 200, "{damage:?}");
    }
}
