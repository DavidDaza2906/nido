//! Lista de dibujo y los dos backends que la rasterizan (vello_cpu y tiny-skia).
//!
//! El lienzo no dibuja en el momento: anota cada operación (ya en píxeles físicos) y en
//! `finish` la rasteriza **una vez por región dañada**, en un buffer del tamaño de esa región,
//! descartando las operaciones que no la tocan. Así redibujar una fila cuesta lo que la fila.

use crate::text::LayoutData;
use crate::{Backend, Color, Filter};
use std::sync::Arc;
use vello_cpu::kurbo::{self, Affine, BezPath, Shape as _};

/// Rectángulo entero en píxeles físicos, `[x0, x1) × [y0, y1)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub const EMPTY: IRect = IRect { x0: 0, y0: 0, x1: 0, y1: 0 };

    /// El rectángulo entero más chico que cubre `(x0, y0)–(x1, y1)`.
    pub fn cover(x0: f64, y0: f64, x1: f64, y1: f64) -> IRect {
        let c = |v: f64| v.clamp(-1.0e7, 1.0e7);
        IRect { x0: c(x0.floor()) as i32, y0: c(y0.floor()) as i32, x1: c(x1.ceil()) as i32, y1: c(y1.ceil()) as i32 }
    }

    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    pub fn w(&self) -> i32 {
        (self.x1 - self.x0).max(0)
    }

    pub fn h(&self) -> i32 {
        (self.y1 - self.y0).max(0)
    }

    pub fn intersect(&self, o: &IRect) -> IRect {
        let r = IRect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) };
        if r.is_empty() { IRect::EMPTY } else { r }
    }

    pub fn intersects(&self, o: &IRect) -> bool {
        !self.intersect(o).is_empty()
    }

    pub fn union(&self, o: &IRect) -> IRect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        IRect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }
}

/// Una figura en píxeles físicos.
#[derive(Clone, Debug)]
pub(crate) enum Shape {
    Rect(kurbo::Rect),
    Rounded(kurbo::Rect, f64),
}

impl Shape {
    pub fn path(&self) -> BezPath {
        match *self {
            Shape::Rect(r) => r.to_path(0.1),
            Shape::Rounded(r, rad) => kurbo::RoundedRect::from_rect(r, rad).to_path(0.1),
        }
    }
}

/// Una imagen ya premultiplicada, en el formato de cada backend.
pub(crate) struct Texture {
    pub vello: Option<Arc<vello_cpu::Pixmap>>,
    pub skia: Option<tiny_skia::Pixmap>,
    pub w: u32,
    pub h: u32,
}

/// Una operación anotada.
pub(crate) enum Op {
    Fill(Shape, Color),
    Stroke(Shape, f64, Color),
    Line(kurbo::Point, kurbo::Point, f64, Color),
    Shadow(kurbo::Rect, f64, f64, Color),
    /// `origin` físico, `ratio` = escala del lienzo / escala del layout.
    Text(Arc<LayoutData>, kurbo::Point, f64, Color),
    /// Textura, destino ya ajustado a la proporción, filtro y opacidad.
    Image(Arc<Texture>, kurbo::Rect, Filter, f32),
    /// Una foto: la imagen de `w × h` centrada en `center`, girada `angle` radianes, con un
    /// marco blanco de `frame` px y una sombra suave (todo en físicos). Opacidad.
    Photo(Arc<Texture>, kurbo::Point, f64, f64, f64, f64, f32),
    ClipPush(Shape),
    ClipPop,
}

/// Una operación con su caja de influencia (para descartar lo que no toca la región).
pub(crate) struct Item {
    pub op: Op,
    pub bounds: IRect,
}

fn vcolor(c: Color) -> vello_cpu::color::AlphaColor<vello_cpu::color::Srgb> {
    vello_cpu::color::AlphaColor::from_rgba8(c.r, c.g, c.b, c.a)
}

/// Caja de tinta de un texto en físicos, ya desplazada a `origin`.
pub(crate) fn text_bounds(d: &LayoutData, origin: kurbo::Point, ratio: f64) -> IRect {
    let (x0, y0, x1, y1) = d.ink;
    IRect::cover(
        origin.x + x0 as f64 * ratio,
        origin.y + y0 as f64 * ratio,
        origin.x + x1 as f64 * ratio,
        origin.y + y1 as f64 * ratio,
    )
}

/// Bytes máximos de textos ya rasterizados que se guardan (todas las filas visibles de un
/// par de ventanas caben de sobra).
pub(crate) const TEXT_BITMAP_BUDGET: usize = 8 * 1024 * 1024;

/// Un texto ya rasterizado en su color: se dibuja como **un** rectángulo de imagen en vez de
/// un rectángulo por glifo, que es lo que cuesta en vello_cpu.
struct Bitmap {
    src: std::sync::Weak<LayoutData>,
    vello: Arc<vello_cpu::Pixmap>,
    skia: Option<tiny_skia::Pixmap>,
    /// Desplazamiento entero desde el origen del texto.
    dx: i32,
    dy: i32,
    last: u64,
    bytes: usize,
}

/// Caché de textos rasterizados por `(layout, color, proporción de escala)`.
pub(crate) struct TextBitmaps {
    ctx: Option<vello_cpu::RenderContext>,
    res: vello_cpu::Resources,
    map: std::collections::HashMap<(usize, u32, u64), Bitmap>,
    bytes: usize,
    budget: usize,
    pub frame: u64,
}

impl TextBitmaps {
    pub fn new() -> Self {
        TextBitmaps {
            ctx: None,
            res: vello_cpu::Resources::new(),
            map: std::collections::HashMap::new(),
            bytes: 0,
            budget: TEXT_BITMAP_BUDGET,
            frame: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes;
        self.trim();
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.bytes = 0;
    }

    /// El texto rasterizado (lo crea si hace falta). `None` si no tiene tinta.
    fn get(&mut self, d: &Arc<LayoutData>, ratio: f64, c: Color, want_skia: bool) -> Option<&Bitmap> {
        let key = (Arc::as_ptr(d) as usize, u32::from_le_bytes([c.r, c.g, c.b, c.a]), ratio.to_bits());
        let fresh = self.map.get(&key).is_some_and(|b| b.src.upgrade().is_some_and(|a| Arc::ptr_eq(&a, d)));
        if !fresh {
            if let Some(old) = self.map.remove(&key) {
                self.bytes -= old.bytes;
            }
            let b = self.rasterize(d, ratio, c)?;
            self.bytes += b.bytes;
            self.map.insert(key, b);
        }
        let frame = self.frame;
        let b = self.map.get_mut(&key)?;
        b.last = frame;
        if want_skia && b.skia.is_none() {
            let size = tiny_skia::IntSize::from_wh(b.vello.width() as u32, b.vello.height() as u32);
            b.skia = size.and_then(|s| tiny_skia::Pixmap::from_vec(b.vello.data_as_u8_slice().to_vec(), s));
        }
        Some(b)
    }

    fn rasterize(&mut self, d: &Arc<LayoutData>, ratio: f64, c: Color) -> Option<Bitmap> {
        let ink = text_bounds(d, kurbo::Point::ZERO, ratio);
        if ink.is_empty() || ink.w() > u16::MAX as i32 || ink.h() > u16::MAX as i32 {
            return None;
        }
        let (w, h) = (ink.w() as u16, ink.h() as u16);
        let settings = vello_cpu::RenderSettings { num_threads: 0, ..Default::default() };
        let ctx = self.ctx.get_or_insert_with(|| vello_cpu::RenderContext::new_with(w, h, settings));
        ctx.reset_and_resize(w, h);
        ctx.set_paint(vcolor(c));
        let t = Affine::translate((-ink.x0 as f64, -ink.y0 as f64)) * Affine::scale(ratio);
        Vello::glyphs(ctx, &mut self.res, d, t);
        ctx.flush();
        let mut pm = vello_cpu::Pixmap::new(w, h);
        ctx.render_with(vello_cpu::PixmapMut::from(&mut pm), &mut self.res, Default::default());
        let bytes = w as usize * h as usize * 4;
        Some(Bitmap {
            src: Arc::downgrade(d),
            vello: Arc::new(pm),
            skia: None,
            dx: ink.x0,
            dy: ink.y0,
            last: self.frame,
            bytes,
        })
    }

    /// Suelta los textos cuyo layout ya no existe (no se van a volver a pedir) y, si se pasa
    /// del presupuesto, los menos usados (LRU) que no se dibujaron en este cuadro hasta quedar
    /// en 3/4 del presupuesto.
    pub fn trim(&mut self) {
        let (frame, mut vivos) = (self.frame, 0);
        // `last` con los KiB en los 24 bits de abajo (hacia abajo, al menos 1): ordenado da el
        // cuadro de corte, sin otro `sort` genérico en el binario.
        let mut v: Vec<u64> = Vec::new();
        for b in self.map.values().filter(|b| b.src.strong_count() > 0) {
            vivos += b.bytes;
            if b.last < frame {
                v.push((b.last << 24) | (b.bytes as u64 >> 10).clamp(1, 0xFF_FFFF));
            }
        }
        let mut cut = None;
        if vivos > self.budget {
            v.sort_unstable();
            let mut sobra = vivos - self.budget * 3 / 4;
            for x in v {
                if sobra == 0 {
                    break;
                }
                cut = Some(x >> 24);
                sobra = sobra.saturating_sub(((x & 0xFF_FFFF) as usize) << 10);
            }
        }
        let mut freed = 0;
        self.map.retain(|_, b| {
            let keep = b.src.strong_count() > 0 && !cut.is_some_and(|c| b.last <= c);
            if !keep {
                freed += b.bytes;
            }
            keep
        });
        self.bytes -= freed;
    }
}

/// Estado de vello_cpu: el contexto se reutiliza entre cuadros y regiones.
pub(crate) struct Vello {
    ctx: vello_cpu::RenderContext,
    res: vello_cpu::Resources,
}

impl Vello {
    pub fn new() -> Self {
        // Un hilo: el lienzo vive en el hilo de la UI (y vello_cpu viene sin `multithreading`).
        let settings = vello_cpu::RenderSettings { num_threads: 0, ..Default::default() };
        Vello { ctx: vello_cpu::RenderContext::new_with(1, 1, settings), res: vello_cpu::Resources::new() }
    }

    /// Dibuja un texto en el contexto actual (con su transformación ya puesta por fuera).
    fn glyphs(ctx: &mut vello_cpu::RenderContext, res: &mut vello_cpu::Resources, d: &LayoutData, base: Affine) {
        ctx.set_transform(base);
        for run in &d.runs {
            let glyphs = run.glyphs.iter().map(|&(id, x, y)| vello_cpu::Glyph { id, x, y });
            let r = ctx
                .glyph_run(res, &run.font)
                .font_size(run.size)
                .normalized_coords(&run.coords)
                .hint(true)
                .fill_glyphs(glyphs);
            if let Err(e) = r {
                log::debug!("nido-px: glifos sin dibujar: {e:?}");
            }
        }
    }

    /// Anota en el contexto las operaciones de `items` que tocan `region` (sin rasterizar
    /// todavía). Devuelve el tamaño de la región.
    fn encode(&mut self, items: &[Item], region: IRect, bm: &mut TextBitmaps) -> (u16, u16) {
        let (w, h) = (region.w().clamp(1, u16::MAX as i32) as u16, region.h().clamp(1, u16::MAX as i32) as u16);
        let Vello { ctx, .. } = self;
        ctx.reset_and_resize(w, h);
        let base = Affine::translate((-region.x0 as f64, -region.y0 as f64));
        let mut clips = 0usize;
        for it in items {
            let skip = !matches!(it.op, Op::ClipPush(_) | Op::ClipPop) && !it.bounds.intersects(&region);
            if skip {
                continue;
            }
            ctx.set_transform(base);
            match &it.op {
                Op::Fill(s, c) => {
                    ctx.set_paint(vcolor(*c));
                    match s {
                        Shape::Rect(r) => ctx.fill_rect(r),
                        _ => ctx.fill_path(&s.path()),
                    }
                }
                Op::Stroke(s, wd, c) => {
                    ctx.set_paint(vcolor(*c));
                    ctx.set_stroke(kurbo::Stroke::new(*wd));
                    ctx.stroke_path(&s.path());
                }
                Op::Line(a, b, wd, c) => {
                    ctx.set_paint(vcolor(*c));
                    ctx.set_stroke(kurbo::Stroke::new(*wd).with_caps(kurbo::Cap::Butt));
                    let mut p = BezPath::new();
                    p.move_to(*a);
                    p.line_to(*b);
                    ctx.stroke_path(&p);
                }
                Op::Shadow(r, rad, blur, c) => {
                    ctx.set_paint(vcolor(*c));
                    ctx.fill_blurred_rounded_rect(r, *rad as f32, (*blur / 2.0) as f32);
                }
                Op::Text(d, origin, ratio, c) => {
                    let Some(b) = bm.get(d, *ratio, *c, false) else { continue };
                    let (x, y) = (origin.x + b.dx as f64, origin.y + b.dy as f64);
                    let (w, h) = (b.vello.width() as f64, b.vello.height() as f64);
                    let sampler = vello_cpu::peniko::ImageSampler {
                        quality: vello_cpu::peniko::ImageQuality::Low,
                        ..Default::default()
                    };
                    ctx.set_paint(vello_cpu::Image { image: vello_cpu::ImageSource::Pixmap(b.vello.clone()), sampler });
                    ctx.set_paint_transform(Affine::translate((x, y)));
                    ctx.fill_rect(&kurbo::Rect::new(x, y, x + w, y + h));
                    ctx.reset_paint_transform();
                }
                Op::Image(tex, dst, filter, opacity) => {
                    let Some(pm) = tex.vello.clone() else { continue };
                    let quality = match filter {
                        Filter::Smooth => vello_cpu::peniko::ImageQuality::Medium,
                        Filter::Nearest => vello_cpu::peniko::ImageQuality::Low,
                    };
                    let sampler = vello_cpu::peniko::ImageSampler {
                        quality,
                        alpha: opacity.clamp(0.0, 1.0),
                        ..Default::default()
                    };
                    ctx.set_paint(vello_cpu::Image { image: vello_cpu::ImageSource::Pixmap(pm), sampler });
                    let sx = dst.width() / tex.w.max(1) as f64;
                    let sy = dst.height() / tex.h.max(1) as f64;
                    ctx.set_paint_transform(Affine::translate((dst.x0, dst.y0)) * Affine::scale_non_uniform(sx, sy));
                    ctx.fill_rect(dst);
                    ctx.reset_paint_transform();
                }
                Op::Photo(tex, center, w, h, angle, frame, opacity) => {
                    let Some(pm) = tex.vello.clone() else { continue };
                    let (hw, hh, f) = (w / 2.0, h / 2.0, *frame);
                    let a = (opacity.clamp(0.0, 1.0) * 255.0) as u8;
                    ctx.set_transform(base * Affine::translate((center.x, center.y)) * Affine::rotate(*angle));
                    // Sombra corrida hacia abajo, y el marco.
                    let card = kurbo::Rect::new(-hw - f, -hh - f, hw + f, hh + f);
                    ctx.set_paint(vcolor(Color::rgba(0, 0, 0, a / 3)));
                    ctx.fill_blurred_rounded_rect(
                        &(card + kurbo::Vec2::new(0.0, f.max(1.0))),
                        f as f32,
                        f.max(1.0) as f32 * 1.5,
                    );
                    ctx.set_paint(vcolor(Color::rgba(250, 250, 250, a)));
                    ctx.fill_rect(&card);
                    let sampler = vello_cpu::peniko::ImageSampler {
                        quality: vello_cpu::peniko::ImageQuality::Medium,
                        alpha: opacity.clamp(0.0, 1.0),
                        ..Default::default()
                    };
                    ctx.set_paint(vello_cpu::Image { image: vello_cpu::ImageSource::Pixmap(pm), sampler });
                    let (sx, sy) = (w / tex.w.max(1) as f64, h / tex.h.max(1) as f64);
                    ctx.set_paint_transform(Affine::translate((-hw, -hh)) * Affine::scale_non_uniform(sx, sy));
                    ctx.fill_rect(&kurbo::Rect::new(-hw, -hh, hw, hh));
                    ctx.reset_paint_transform();
                }
                Op::ClipPush(s) => {
                    match s {
                        Shape::Rect(r) => ctx.push_clip_rect(r),
                        _ => ctx.push_clip_path(&s.path()),
                    }
                    clips += 1;
                }
                Op::ClipPop => {
                    if clips > 0 {
                        ctx.pop_clip();
                        clips -= 1;
                    }
                }
            }
        }
        for _ in 0..clips {
            ctx.pop_clip();
        }
        ctx.flush();
        (w, h)
    }
}

/// Estado de tiny-skia. El texto lo rasteriza vello_cpu una vez en [`TextBitmaps`] (tiny-skia
/// no dibuja glifos) y tiny-skia lo compone.
pub(crate) struct Skia {
    tmp: Option<tiny_skia::Pixmap>,
}

fn skia_path(p: &BezPath) -> Option<tiny_skia::Path> {
    let mut pb = tiny_skia::PathBuilder::new();
    for el in p.elements() {
        match *el {
            kurbo::PathEl::MoveTo(a) => pb.move_to(a.x as f32, a.y as f32),
            kurbo::PathEl::LineTo(a) => pb.line_to(a.x as f32, a.y as f32),
            kurbo::PathEl::QuadTo(a, b) => pb.quad_to(a.x as f32, a.y as f32, b.x as f32, b.y as f32),
            kurbo::PathEl::CurveTo(a, b, c) => {
                pb.cubic_to(a.x as f32, a.y as f32, b.x as f32, b.y as f32, c.x as f32, c.y as f32)
            }
            kurbo::PathEl::ClosePath => pb.close(),
        }
    }
    pb.finish()
}

fn spaint(c: Color) -> tiny_skia::Paint<'static> {
    let mut p = tiny_skia::Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p.anti_alias = true;
    p
}

impl Skia {
    pub fn new() -> Self {
        Skia { tmp: None }
    }

    pub fn render(&mut self, items: &[Item], region: IRect, bm: &mut TextBitmaps) -> Option<&tiny_skia::Pixmap> {
        let (w, h) = (region.w().max(1) as u32, region.h().max(1) as u32);
        let reuse = self.tmp.as_ref().is_some_and(|p| p.width() == w && p.height() == h);
        if !reuse {
            self.tmp = tiny_skia::Pixmap::new(w, h);
        }
        let Skia { tmp } = self;
        let pm = tmp.as_mut()?;
        pm.fill(tiny_skia::Color::TRANSPARENT);
        let tr = tiny_skia::Transform::from_translate(-region.x0 as f32, -region.y0 as f32);
        let mut masks: Vec<Option<tiny_skia::Mask>> = Vec::new();
        for it in items {
            let skip = !matches!(it.op, Op::ClipPush(_) | Op::ClipPop) && !it.bounds.intersects(&region);
            if skip {
                continue;
            }
            let mask = masks.last().and_then(|m| m.as_ref());
            match &it.op {
                Op::Fill(s, c) => {
                    if let Some(p) = skia_path(&s.path()) {
                        pm.fill_path(&p, &spaint(*c), tiny_skia::FillRule::Winding, tr, mask);
                    }
                }
                Op::Stroke(s, wd, c) => {
                    if let Some(p) = skia_path(&s.path()) {
                        let st = tiny_skia::Stroke { width: *wd as f32, ..Default::default() };
                        pm.stroke_path(&p, &spaint(*c), &st, tr, mask);
                    }
                }
                Op::Line(a, b, wd, c) => {
                    let mut p = BezPath::new();
                    p.move_to(*a);
                    p.line_to(*b);
                    if let Some(p) = skia_path(&p) {
                        let st = tiny_skia::Stroke { width: *wd as f32, ..Default::default() };
                        pm.stroke_path(&p, &spaint(*c), &st, tr, mask);
                    }
                }
                Op::Shadow(r, rad, blur, c) => {
                    // Sin desenfoque gaussiano en tiny-skia: capas concéntricas con alfa
                    // decreciente, que a simple vista dan lo mismo.
                    const N: usize = 8;
                    let a = (c.a as f64 / N as f64).ceil() as u8;
                    for i in 0..N {
                        let t = (i as f64 + 0.5) / N as f64;
                        let d = blur * (1.0 - 2.0 * t);
                        let rr = r.inflate(d, d);
                        if rr.width() <= 0.0 || rr.height() <= 0.0 {
                            continue;
                        }
                        let s = Shape::Rounded(rr, (rad + d).max(0.0));
                        if let Some(p) = skia_path(&s.path()) {
                            pm.fill_path(&p, &spaint(c.with_alpha(a)), tiny_skia::FillRule::Winding, tr, mask);
                        }
                    }
                }
                Op::Text(d, origin, ratio, c) => {
                    let Some(b) = bm.get(d, *ratio, *c, true) else { continue };
                    let Some(sp) = b.skia.as_ref() else { continue };
                    pm.draw_pixmap(
                        origin.x as i32 + b.dx - region.x0,
                        origin.y as i32 + b.dy - region.y0,
                        sp.as_ref(),
                        &tiny_skia::PixmapPaint::default(),
                        tiny_skia::Transform::identity(),
                        mask,
                    );
                }
                Op::Image(tex, dst, filter, opacity) => {
                    let Some(src) = tex.skia.as_ref() else { continue };
                    let quality = match filter {
                        Filter::Smooth => tiny_skia::FilterQuality::Bilinear,
                        Filter::Nearest => tiny_skia::FilterQuality::Nearest,
                    };
                    let sx = (dst.width() / tex.w.max(1) as f64) as f32;
                    let sy = (dst.height() / tex.h.max(1) as f64) as f32;
                    let pat = tiny_skia::Pattern::new(
                        src.as_ref(),
                        tiny_skia::SpreadMode::Pad,
                        quality,
                        opacity.clamp(0.0, 1.0),
                        tiny_skia::Transform::from_row(sx, 0.0, 0.0, sy, dst.x0 as f32, dst.y0 as f32),
                    );
                    let paint = tiny_skia::Paint { shader: pat, anti_alias: true, ..Default::default() };
                    if let Some(rect) =
                        tiny_skia::Rect::from_ltrb(dst.x0 as f32, dst.y0 as f32, dst.x1 as f32, dst.y1 as f32)
                    {
                        pm.fill_rect(rect, &paint, tr, mask);
                    }
                }
                Op::Photo(tex, center, w, h, angle, frame, opacity) => {
                    let Some(src) = tex.skia.as_ref() else { continue };
                    let (hw, hh, f) = ((w / 2.0) as f32, (h / 2.0) as f32, *frame as f32);
                    let a = (opacity.clamp(0.0, 1.0) * 255.0) as u8;
                    let rot = tr
                        .pre_translate(center.x as f32, center.y as f32)
                        .pre_concat(tiny_skia::Transform::from_rotate(angle.to_degrees() as f32));
                    let solid = |c: Color| tiny_skia::Paint { anti_alias: true, ..spaint(c) };
                    if let Some(r) = tiny_skia::Rect::from_ltrb(-hw - f, -hh, hw + f, hh + 2.0 * f + 1.0) {
                        pm.fill_rect(r, &solid(Color::rgba(0, 0, 0, a / 4)), rot, mask);
                    }
                    if let Some(r) = tiny_skia::Rect::from_ltrb(-hw - f, -hh - f, hw + f, hh + f) {
                        pm.fill_rect(r, &solid(Color::rgba(250, 250, 250, a)), rot, mask);
                    }
                    let (sx, sy) = ((*w / tex.w.max(1) as f64) as f32, (*h / tex.h.max(1) as f64) as f32);
                    let pat = tiny_skia::Pattern::new(
                        src.as_ref(),
                        tiny_skia::SpreadMode::Pad,
                        tiny_skia::FilterQuality::Bilinear,
                        opacity.clamp(0.0, 1.0),
                        tiny_skia::Transform::from_row(sx, 0.0, 0.0, sy, -hw, -hh),
                    );
                    let paint = tiny_skia::Paint { shader: pat, anti_alias: true, ..Default::default() };
                    if let Some(r) = tiny_skia::Rect::from_ltrb(-hw, -hh, hw, hh) {
                        pm.fill_rect(r, &paint, rot, mask);
                    }
                }
                Op::ClipPush(s) => {
                    let m = skia_path(&s.path()).and_then(|p| {
                        let mut m = match masks.last() {
                            Some(Some(prev)) => prev.clone(),
                            Some(None) => return None,
                            None => {
                                let mut m = tiny_skia::Mask::new(w, h)?;
                                m.fill_path(
                                    &tiny_skia::PathBuilder::from_rect(tiny_skia::Rect::from_xywh(
                                        0.0, 0.0, w as f32, h as f32,
                                    )?),
                                    tiny_skia::FillRule::Winding,
                                    false,
                                    tiny_skia::Transform::identity(),
                                );
                                m
                            }
                        };
                        m.intersect_path(&p, tiny_skia::FillRule::Winding, true, tr);
                        Some(m)
                    });
                    masks.push(m);
                }
                Op::ClipPop => {
                    masks.pop();
                }
            }
        }
        tmp.as_ref()
    }
}

/// Rasteriza con el backend elegido y copia al buffer ARGB8888 de salida.
pub(crate) struct Raster {
    pub backend: Backend,
    vello: Option<Vello>,
    skia: Option<Skia>,
    /// tiny-skia se elige al construir: con `Backend::Vello` constante (el binario), el
    /// compilador ve que nunca se usa y lo deja fuera del ejecutable.
    skia_draw: SkiaDraw,
    pub text: TextBitmaps,
}

type SkiaDraw = fn(&mut Raster, &[Item], IRect, &mut [u8], usize);

impl Raster {
    #[inline]
    pub fn new(backend: Backend) -> Self {
        let skia_draw: SkiaDraw = match backend {
            Backend::TinySkia => Raster::draw_skia,
            Backend::Vello => |_, _, _, _, _| {},
        };
        Raster { backend, vello: None, skia: None, skia_draw, text: TextBitmaps::new() }
    }

    fn draw_skia(&mut self, items: &[Item], region: IRect, out: &mut [u8], stride_px: usize) {
        if let Some(p) = self.skia.get_or_insert_with(Skia::new).render(items, region, &mut self.text) {
            copy_rgba_to_argb(
                p.data(),
                region.w() as usize,
                region.h() as usize,
                out,
                stride_px,
                region.x0 as usize,
                region.y0 as usize,
            );
        }
    }

    /// Dibuja `region` en `out` (ARGB8888 de `stride_px` píxeles por fila).
    ///
    /// Con vello_cpu no hay buffer intermedio: rasteriza **directo** en las filas de la región
    /// dentro de `out` (con `offset` en x) y después reordena los canales ahí mismo. Si la
    /// región no ocupa todo el ancho, primero la deja transparente y compone encima (`SrcOver`
    /// sobre transparente da los mismos bytes que limpiar), para no tocar lo de los costados.
    // Se llama desde varios lugares: una sola copia en el binario (PLAN §1, presupuesto).
    #[inline(never)]
    pub fn draw(&mut self, items: &[Item], region: IRect, out: &mut [u8], stride_px: usize) {
        if region.is_empty() || region.x0 < 0 || region.y0 < 0 {
            return;
        }
        let (rw, rh) = (region.w() as usize, region.h() as usize);
        let (x0, y0) = (region.x0 as usize, region.y0 as usize);
        match self.backend {
            Backend::Vello => {
                let full = x0 == 0 && rw == stride_px;
                let Some(rows) = out.get_mut(y0 * stride_px * 4..(y0 + rh) * stride_px * 4) else { return };
                let each_row = |rows: &mut [u8], f: fn(&mut [u8])| {
                    for row in rows.chunks_exact_mut(stride_px * 4) {
                        if let Some(px) = row.get_mut(x0 * 4..(x0 + rw) * 4) {
                            f(px);
                        }
                    }
                };
                if !full {
                    each_row(rows, |px| px.fill(0));
                }
                let v = self.vello.get_or_insert_with(Vello::new);
                v.encode(items, region, &mut self.text);
                let (Ok(w), Ok(h)) = (u16::try_from(stride_px), u16::try_from(rh)) else { return };
                let Some(pm) = vello_cpu::PixmapMut::new(w, h, rows) else { return };
                let settings = vello_cpu::RasterizerSettings {
                    target_init: if full {
                        vello_cpu::TargetInit::Clear(vello_cpu::color::AlphaColor::TRANSPARENT)
                    } else {
                        vello_cpu::TargetInit::SrcOver
                    },
                    offset: (region.x0, 0),
                    ..Default::default()
                };
                v.ctx.render_with(pm, &mut v.res, settings);
                each_row(rows, rgba_to_argb_in_place);
            }
            Backend::TinySkia => (self.skia_draw)(self, items, region, out, stride_px),
        }
    }
}

/// RGBA premultiplicado → ARGB8888 little-endian (B, G, R, A) sobre el mismo buffer.
fn rgba_to_argb_in_place(buf: &mut [u8]) {
    for p in buf.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
}

/// RGBA premultiplicado → ARGB8888 little-endian (bytes B, G, R, A), en su lugar dentro de `out`.
pub(crate) fn copy_rgba_to_argb(src: &[u8], w: usize, h: usize, out: &mut [u8], stride: usize, x: usize, y: usize) {
    for row in 0..h {
        let s = &src[row * w * 4..(row + 1) * w * 4];
        let o0 = ((y + row) * stride + x) * 4;
        let Some(d) = out.get_mut(o0..o0 + w * 4) else { return };
        for (dp, sp) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
            dp[0] = sp[2];
            dp[1] = sp[1];
            dp[2] = sp[0];
            dp[3] = sp[3];
        }
    }
}
