//! Texto: forma con parley, elipsis, caché de layouts y datos listos para dibujar.
//!
//! Un [`TextLayout`](crate::TextLayout) guarda dentro un [`LayoutData`]: los glifos ya
//! posicionados (en píxeles físicos de la escala con la que se le dio forma) y las posiciones
//! del cursor. Dibujarlo no vuelve a llamar a parley.

use crate::{Align, Overflow, TextLayout, TextStyle};
use nido_core::geom::Size;
use parley::{FontContext, FontFamily, FontStyle, FontWeight, Layout, LayoutContext, StyleProperty};
use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

/// El carácter de elipsis.
const ELLIPSIS: &str = "…";
/// Extensión máxima (en caracteres, sin el punto) que la elipsis del medio conserva.
const MAX_EXT: usize = 8;
/// Entradas en caché por defecto: de sobra para varias ventanas con cientos de filas visibles.
pub(crate) const DEFAULT_CACHE_LIMIT: usize = 4096;

/// Una tanda de glifos con la misma fuente y tamaño.
#[derive(Debug)]
pub(crate) struct GlyphRunData {
    pub font: parley::FontData,
    /// Tamaño en píxeles físicos.
    pub size: f32,
    pub coords: Vec<i16>,
    /// `(id, x, y)` en píxeles físicos, relativos a la esquina del layout.
    pub glyphs: Vec<(u32, f32, f32)>,
}

/// Un tramo del texto mostrado y el tramo del original al que corresponde. La elipsis es un
/// tramo de 3 bytes que representa todo lo que se quitó.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Segment {
    pub shown: Range<usize>,
    pub orig: Range<usize>,
}

/// Lo que va dentro de `TextLayout::inner`.
#[derive(Debug)]
pub(crate) struct LayoutData {
    /// Escala con la que se le dio forma (glifos en físicos = lógicos × `scale`).
    pub scale: f32,
    pub runs: Vec<GlyphRunData>,
    /// Paradas del cursor de la primera línea: `(byte del texto mostrado, x lógico)`, ordenadas
    /// por byte.
    pub stops: Vec<(usize, f32)>,
    /// Correspondencia mostrado → original. Vacío = son el mismo texto.
    pub segments: Vec<Segment>,
    /// Caja de tinta aproximada en físicos `(x0, y0, x1, y1)`, para recortar el daño.
    pub ink: (f32, f32, f32, f32),
}

impl LayoutData {
    /// Byte del original → byte del texto mostrado.
    fn orig_to_shown(&self, byte: usize) -> usize {
        if self.segments.is_empty() {
            return byte;
        }
        for s in &self.segments {
            if byte < s.orig.end || (s.orig.is_empty() && byte == s.orig.start) {
                if byte <= s.orig.start {
                    return s.shown.start;
                }
                // Dentro de un tramo literal la distancia se conserva; dentro de la elipsis,
                // el cursor se pega a su comienzo.
                return if s.shown.len() == s.orig.len() {
                    s.shown.start + (byte - s.orig.start)
                } else {
                    s.shown.start
                };
            }
        }
        self.segments.last().map_or(byte, |s| s.shown.end)
    }

    /// Byte del texto mostrado → byte del original.
    fn shown_to_orig(&self, byte: usize) -> usize {
        if self.segments.is_empty() {
            return byte;
        }
        for s in &self.segments {
            if byte < s.shown.end {
                if byte <= s.shown.start {
                    return s.orig.start;
                }
                return if s.shown.len() == s.orig.len() {
                    s.orig.start + (byte - s.shown.start)
                } else {
                    // En medio de la elipsis: el lado más cercano.
                    if byte - s.shown.start < s.shown.end - byte { s.orig.start } else { s.orig.end }
                };
            }
        }
        self.segments.last().map_or(byte, |s| s.orig.end)
    }

    pub(crate) fn x_for_index(&self, byte: usize) -> f32 {
        let b = self.orig_to_shown(byte);
        let mut best = 0.0;
        for &(sb, x) in &self.stops {
            if sb > b {
                break;
            }
            best = x;
        }
        best
    }

    pub(crate) fn index_for_x(&self, x: f32) -> usize {
        let mut best = (f32::INFINITY, 0usize);
        for &(sb, sx) in &self.stops {
            let d = (sx - x).abs();
            if d < best.0 {
                best = (d, sb);
            }
        }
        self.shown_to_orig(best.1)
    }
}

/// Arma el contexto de fuentes y da forma a un texto corto con la familia del tema, para que
/// la búsqueda de la familia y el archivo de la fuente queden ya cargados. Corre en otro hilo.
fn warm_fonts(family: &str) -> FontContext {
    let mut fcx = FontContext::new();
    let mut lcx: LayoutContext<()> = LayoutContext::new();
    let stack = if family.trim().is_empty() { "sans-serif".to_string() } else { format!("{family}, sans-serif") };
    let text = "Aa 0…";
    let mut b = lcx.ranged_builder(&mut fcx, text, 1.0, true);
    b.push_default(StyleProperty::FontFamily(FontFamily::Source(Cow::Owned(stack))));
    let mut l: Layout<()> = Layout::default();
    b.build_into(&mut l, text);
    l.break_all_lines(None);
    fcx
}

/// Clave de la caché. Se compara campo por campo, sin reservar memoria en un acierto.
struct Entry {
    text: Box<str>,
    style: TextStyle,
    width: u32,
    scale: u32,
    layout: TextLayout,
    tick: u64,
}

fn width_bits(w: Option<f32>) -> u32 {
    w.map_or(u32::MAX, |w| w.max(0.0).to_bits())
}

fn key_hash(text: &str, style: &TextStyle, width: u32, scale: u32) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    style.family.hash(&mut h);
    style.size.to_bits().hash(&mut h);
    style.weight.hash(&mut h);
    style.italic.hash(&mut h);
    style.align.hash(&mut h);
    style.overflow.hash(&mut h);
    style.max_lines.hash(&mut h);
    width.hash(&mut h);
    scale.hash(&mut h);
    h.finish()
}

/// Caché LRU de layouts. Un acierto no reserva memoria.
pub(crate) struct LayoutCache {
    map: HashMap<u64, Vec<Entry>>,
    len: usize,
    limit: usize,
    tick: u64,
}

impl LayoutCache {
    pub fn new(limit: usize) -> Self {
        LayoutCache { map: HashMap::new(), len: 0, limit: limit.max(1), tick: 0 }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn get(&mut self, hash: u64, text: &str, style: &TextStyle, width: u32, scale: u32) -> Option<TextLayout> {
        self.tick += 1;
        let tick = self.tick;
        let bucket = self.map.get_mut(&hash)?;
        let e = bucket
            .iter_mut()
            .find(|e| e.width == width && e.scale == scale && &*e.text == text && e.style == *style)?;
        e.tick = tick;
        Some(e.layout.clone())
    }

    pub fn insert(&mut self, hash: u64, text: &str, style: &TextStyle, width: u32, scale: u32, layout: TextLayout) {
        self.tick += 1;
        let e = Entry { text: text.into(), style: style.clone(), width, scale, layout, tick: self.tick };
        self.map.entry(hash).or_default().push(e);
        self.len += 1;
        if self.len > self.limit {
            self.evict();
        }
    }

    /// Saca el octavo más viejo (al menos lo que sobra). Amortiza el costo de ordenar.
    fn evict(&mut self) {
        let over = self.len.saturating_sub(self.limit);
        let n = over.max(self.limit / 8).max(1).min(self.len);
        let mut ticks: Vec<u64> = self.map.values().flat_map(|b| b.iter().map(|e| e.tick)).collect();
        ticks.sort_unstable();
        let cut = ticks[n - 1];
        let mut removed = 0;
        self.map.retain(|_, b| {
            let before = b.len();
            b.retain(|e| e.tick > cut);
            removed += before - b.len();
            !b.is_empty()
        });
        self.len -= removed;
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.len = 0;
    }

    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit.max(1);
        if self.len > self.limit {
            self.evict();
        }
    }
}

/// El motor: contextos de parley + caché.
pub(crate) struct Engine {
    fcx: Option<FontContext>,
    /// fontique leyendo la caché de fontconfig en otro hilo (unos 20 ms con mil fuentes):
    /// empieza en [`Engine::new`] y se recoge en el primer uso.
    pending: Option<std::thread::JoinHandle<FontContext>>,
    lcx: LayoutContext<()>,
    scratch: Layout<()>,
    family: Arc<str>,
    pub cache: LayoutCache,
    /// Fuentes del tema (`font.files`) y las que ya se registraron en el contexto.
    font_files: Vec<String>,
    registered: std::collections::HashSet<String>,
    /// Ancho de "…" por estilo y escala (se usa en cada corte).
    ellipsis: HashMap<u64, f32>,
}

impl Engine {
    pub fn new(family: &str) -> Self {
        let fam = family.to_string();
        let pending = std::thread::Builder::new()
            .name("nido-fuentes".into())
            .spawn(move || warm_fonts(&fam))
            .map_err(|e| log::debug!("nido-px: sin hilo para las fuentes: {e}"))
            .ok();
        Engine {
            fcx: None,
            pending,
            lcx: LayoutContext::new(),
            scratch: Layout::default(),
            family: family.into(),
            cache: LayoutCache::new(DEFAULT_CACHE_LIMIT),
            font_files: Vec::new(),
            registered: Default::default(),
            ellipsis: HashMap::new(),
        }
    }

    /// El contexto de fuentes: el que preparó el hilo de [`Engine::new`] (si todavía no
    /// terminó, se espera lo que le falte) o uno nuevo si el hilo no estaba o falló.
    fn fcx(&mut self) -> &mut FontContext {
        let pending = &mut self.pending;
        self.fcx.get_or_insert_with(|| pending.take().and_then(|h| h.join().ok()).unwrap_or_default())
    }

    /// Fija las fuentes que trae el tema; se registran en el próximo uso.
    pub fn set_font_files(&mut self, files: &[String]) {
        self.font_files = files.to_vec();
    }

    /// Registra en el contexto las fuentes del tema que falten; si entró alguna, la caché de
    /// layouts ya no sirve.
    fn sync_fonts(&mut self) {
        if self.font_files.iter().all(|f| self.registered.contains(f)) {
            return;
        }
        let files: Vec<String> = self.font_files.iter().filter(|f| !self.registered.contains(*f)).cloned().collect();
        let fcx = self.fcx();
        for f in &files {
            match std::fs::read(f) {
                Ok(data) => {
                    fcx.collection.register_fonts(fontique::Blob::new(Arc::new(data)), None);
                }
                Err(e) => log::warn!("nido-px: no se pudo leer la fuente {f}: {e}"),
            }
        }
        self.registered.extend(files);
        self.cache.clear();
        self.ellipsis.clear();
    }

    /// Da forma a `text` en una sola línea (o partido en `wrap` físicos) dentro de `scratch`.
    fn shape(&mut self, text: &str, style: &TextStyle, scale: f32, wrap: Option<f32>) {
        self.sync_fonts();
        let fam = if style.family.is_empty() { self.family.clone() } else { style.family.clone() };
        let stack: Cow<'_, str> =
            if fam.trim().is_empty() { Cow::Borrowed("sans-serif") } else { Cow::Owned(format!("{fam}, sans-serif")) };
        self.fcx();
        let Engine { fcx, lcx, scratch, .. } = self;
        let Some(fcx) = fcx.as_mut() else { return };
        let mut b = lcx.ranged_builder(fcx, text, scale, true);
        b.push_default(StyleProperty::FontFamily(FontFamily::Source(stack)));
        b.push_default(StyleProperty::FontSize(style.size.max(1.0)));
        b.push_default(StyleProperty::FontWeight(FontWeight::new(style.weight.0 as f32)));
        if style.italic {
            b.push_default(StyleProperty::FontStyle(FontStyle::Italic));
        }
        b.build_into(scratch, text);
        scratch.break_all_lines(wrap);
    }

    /// Ancho físico de "…" con este estilo (cacheado; si hay que calcularlo, pisa `scratch`).
    fn ellipsis_width(&mut self, style: &TextStyle, scale: f32) -> f32 {
        let k = key_hash(ELLIPSIS, style, 0, scale.to_bits());
        if let Some(w) = self.ellipsis.get(&k) {
            return *w;
        }
        self.shape(ELLIPSIS, style, scale, None);
        let w = self.scratch_width();
        if self.ellipsis.len() > 256 {
            self.ellipsis.clear();
        }
        self.ellipsis.insert(k, w);
        w
    }

    /// Ancho físico de la primera línea de `scratch`.
    fn scratch_width(&self) -> f32 {
        self.scratch.lines().next().map_or(0.0, |l| l.metrics().advance)
    }

    /// Bordes de clústeres de la primera línea en orden lógico: `(byte inicial, ancho acumulado
    /// hasta antes del clúster)`, más el final. Para texto de izquierda a derecha.
    fn prefix_widths(&self) -> Vec<(usize, f32)> {
        let mut v = Vec::new();
        let Some(line) = self.scratch.lines().next() else { return v };
        let mut clusters: Vec<(usize, f32)> = Vec::new();
        for run in line.runs() {
            for c in run.visual_clusters() {
                clusters.push((c.text_range().start, c.advance()));
            }
        }
        clusters.sort_by_key(|c| c.0);
        let mut acc = 0.0;
        for (b, adv) in clusters {
            v.push((b, acc));
            acc += adv;
        }
        v.push((line.text_range().end, acc));
        v
    }

    pub fn measure(&mut self, text: &str, style: &TextStyle) -> Size {
        self.shape(text, style, 1.0, None);
        Size::new(self.scratch.full_width().max(self.scratch_width()), self.scratch.height())
    }

    pub fn layout(&mut self, text: &str, style: &TextStyle, max_width: Option<f32>, scale: f32) -> TextLayout {
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let wb = width_bits(max_width);
        let sb = scale.to_bits();
        let h = key_hash(text, style, wb, sb);
        if let Some(l) = self.cache.get(h, text, style, wb, sb) {
            return l;
        }
        let l = self.build(text, style, max_width, scale);
        self.cache.insert(h, text, style, wb, sb, l.clone());
        l
    }

    fn build(&mut self, text: &str, style: &TextStyle, max_width: Option<f32>, scale: f32) -> TextLayout {
        let max_phys = max_width.filter(|w| w.is_finite()).map(|w| w.max(0.0) * scale);
        let mut segments = Vec::new();
        let mut truncated = false;
        let mut clip_at = None;
        match (style.overflow, max_phys) {
            (Overflow::Wrap, Some(maxw)) => {
                self.shape(text, style, scale, Some(maxw));
                let lines: Vec<Range<usize>> = self.scratch.lines().map(|l| l.text_range()).collect();
                let max_lines = style.max_lines as usize;
                if max_lines > 0 && lines.len() > max_lines {
                    truncated = true;
                    let cut = lines[max_lines - 1].start;
                    let head = text[..cut].trim_end();
                    let rest = &text[cut..];
                    // La última línea visible se corta con elipsis al final.
                    self.shape(rest, style, scale, None);
                    let (last, mut last_segs) = self.elide_end(rest, style, scale, maxw);
                    let mut shown = String::with_capacity(head.len() + 1 + last.len());
                    shown.push_str(head);
                    if !head.is_empty() {
                        segments.push(Segment { shown: 0..head.len(), orig: 0..head.len() });
                        shown.push('\n');
                        segments.push(Segment { shown: head.len()..head.len() + 1, orig: head.len()..cut });
                    }
                    let base = shown.len();
                    for s in &mut last_segs {
                        s.shown = s.shown.start + base..s.shown.end + base;
                        s.orig = s.orig.start + cut..s.orig.end + cut;
                    }
                    segments.extend(last_segs);
                    shown.push_str(&last);
                    self.shape(&shown, style, scale, Some(maxw));
                }
            }
            (Overflow::EllipsisEnd | Overflow::EllipsisMiddle, Some(maxw)) => {
                self.shape(text, style, scale, None);
                if self.scratch_width() > maxw + 0.01 {
                    truncated = true;
                    let (shown, segs) = if style.overflow == Overflow::EllipsisMiddle {
                        self.elide_middle(text, style, scale, maxw)
                    } else {
                        self.elide_end(text, style, scale, maxw)
                    };
                    segments = segs;
                    self.shape(&shown, style, scale, None);
                }
            }
            (Overflow::Clip, Some(maxw)) => {
                self.shape(text, style, scale, None);
                clip_at = Some(maxw);
            }
            (_, None) => self.shape(text, style, scale, None),
        }
        self.extract(style, scale, max_phys, clip_at, truncated, segments)
    }

    /// Corta `text` al final para que con la elipsis entre en `maxw` (físicos).
    ///
    /// Supone que `scratch` tiene `text` ya con forma en una línea (así no se repite).
    fn elide_end(&mut self, text: &str, style: &TextStyle, scale: f32, maxw: f32) -> (String, Vec<Segment>) {
        let pw = self.prefix_widths();
        let ell = self.ellipsis_width(style, scale);
        let mut k = pw.iter().rposition(|&(_, w)| w + ell <= maxw).unwrap_or(0);
        loop {
            let cut = pw.get(k).map_or(0, |p| p.0);
            let head = text[..cut].trim_end();
            let mut shown = String::with_capacity(head.len() + ELLIPSIS.len());
            shown.push_str(head);
            shown.push_str(ELLIPSIS);
            // La forma del conjunto puede diferir un poco (interletraje): se verifica.
            self.shape(&shown, style, scale, None);
            if self.scratch_width() <= maxw + 0.01 || k == 0 {
                let segs = vec![
                    Segment { shown: 0..head.len(), orig: 0..head.len() },
                    Segment { shown: head.len()..shown.len(), orig: head.len()..text.len() },
                ];
                return (shown, segs);
            }
            k -= 1;
        }
    }

    /// `nombre-m….pdf`: conserva la extensión (o la segunda mitad si no hay) y corta el medio.
    ///
    /// Igual que [`Self::elide_end`], supone `text` ya con forma en `scratch`.
    fn elide_middle(&mut self, text: &str, style: &TextStyle, scale: f32, maxw: f32) -> (String, Vec<Segment>) {
        let pw = self.prefix_widths();
        let ell = self.ellipsis_width(style, scale);
        let total = pw.last().map_or(0.0, |p| p.1);
        let width_at = |b: usize| pw.iter().find(|p| p.0 >= b).map_or(total, |p| p.1);
        let tail_start = match text.rfind('.') {
            Some(d) if d > 0 && text[d + 1..].chars().count() <= MAX_EXT && !text[d + 1..].is_empty() => d,
            _ => {
                // Sin extensión: la cola ocupa la mitad del espacio que queda.
                let budget = (maxw - ell) / 2.0;
                pw.iter().find(|p| total - p.1 <= budget).map_or(text.len(), |p| p.0)
            }
        };
        let tail_w = total - width_at(tail_start);
        if tail_w + ell > maxw {
            self.shape(text, style, scale, None);
            return self.elide_end(text, style, scale, maxw);
        }
        let mut k = pw.iter().rposition(|&(b, w)| b <= tail_start && w + ell + tail_w <= maxw).unwrap_or(0);
        loop {
            let cut = pw.get(k).map_or(0, |p| p.0).min(tail_start);
            let head = &text[..cut];
            let tail = &text[tail_start..];
            let mut shown = String::with_capacity(head.len() + ELLIPSIS.len() + tail.len());
            shown.push_str(head);
            shown.push_str(ELLIPSIS);
            shown.push_str(tail);
            self.shape(&shown, style, scale, None);
            if self.scratch_width() <= maxw + 0.01 || k == 0 {
                let e = head.len() + ELLIPSIS.len();
                let segs = vec![
                    Segment { shown: 0..head.len(), orig: 0..cut },
                    Segment { shown: head.len()..e, orig: cut..tail_start },
                    Segment { shown: e..shown.len(), orig: tail_start..text.len() },
                ];
                return (shown, segs);
            }
            k -= 1;
        }
    }

    /// Copia de `scratch` lo necesario para dibujar y editar.
    fn extract(
        &self,
        style: &TextStyle,
        scale: f32,
        max_phys: Option<f32>,
        clip_at: Option<f32>,
        truncated: bool,
        segments: Vec<Segment>,
    ) -> TextLayout {
        let l = &self.scratch;
        let content_w = l.lines().map(|ln| ln.metrics().advance).fold(0.0f32, f32::max);
        let box_w = match (style.align, max_phys) {
            (Align::Start, _) | (_, None) => content_w.min(clip_at.unwrap_or(f32::INFINITY)),
            (_, Some(m)) => m,
        };
        let k = match style.align {
            Align::Start => 0.0,
            Align::Center => 0.5,
            Align::End => 1.0,
        };
        let mut runs: Vec<GlyphRunData> = Vec::new();
        let mut stops = Vec::new();
        let mut ink = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for (li, line) in l.lines().enumerate() {
            let m = line.metrics();
            let shift = if k > 0.0 { ((box_w - m.advance) * k).max(0.0) } else { 0.0 };
            for item in line.items() {
                let parley::PositionedLayoutItem::GlyphRun(gr) = item else { continue };
                let run = gr.run();
                let font = run.font();
                let size = run.font_size();
                let coords: Vec<i16> = run.normalized_coords().iter().map(|c| c.to_bits()).collect();
                let idx = match runs.last() {
                    Some(r) if r.font == *font && r.size == size && r.coords == coords => runs.len() - 1,
                    _ => {
                        runs.push(GlyphRunData { font: font.clone(), size, coords, glyphs: Vec::new() });
                        runs.len() - 1
                    }
                };
                let fm = run.font_metrics();
                for g in gr.positioned_glyphs() {
                    let x = g.x + shift;
                    if clip_at.is_some_and(|c| x >= c) {
                        continue;
                    }
                    runs[idx].glyphs.push((g.id, x, g.y));
                    ink.0 = ink.0.min(x - size * 0.25);
                    ink.2 = ink.2.max(x + g.advance + size * 0.25);
                    ink.1 = ink.1.min(g.y - fm.ascent.abs().max(size) * 1.2);
                    ink.3 = ink.3.max(g.y + fm.descent.abs().max(size * 0.3) * 1.5);
                }
            }
            if li == 0 {
                let mut x = m.offset + m.inline_min_coord + shift;
                for run in line.runs() {
                    for c in run.visual_clusters() {
                        let adv = c.advance();
                        let edge = if c.is_rtl() { x + adv } else { x };
                        stops.push((c.text_range().start, edge / scale));
                        x += adv;
                    }
                }
                stops.push((line.text_range().end, x / scale));
                stops.sort_by_key(|s| s.0);
                stops.dedup_by_key(|s| s.0);
            }
        }
        runs.retain(|r| !r.glyphs.is_empty());
        if !ink.0.is_finite() {
            ink = (0.0, 0.0, 0.0, 0.0);
        }
        let baseline = l.lines().next().map_or(0.0, |ln| ln.metrics().baseline) / scale;
        let data = LayoutData { scale, runs, stops, segments, ink };
        TextLayout { size: Size::new(box_w / scale, l.height() / scale), baseline, truncated, inner: Arc::new(data) }
    }

    pub fn set_family(&mut self, family: &str) {
        self.family = family.into();
        self.ellipsis.clear();
    }
}
