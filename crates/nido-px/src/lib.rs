//! # nido-px
//!
//! Lienzo de dibujo por software, texto e iconos. Es el **único** crate que importa
//! `vello_cpu`, `tiny-skia`, `parley` y `fontique`; el resto de nido solo ve esta API.
//!
//! - Coordenadas **lógicas** ([`nido_core::geom`]). El lienzo multiplica por `scale` y redondea
//!   a píxeles físicos.
//! - El buffer de salida es ARGB8888 premultiplicado en little-endian (el `wl_shm` `Argb8888`
//!   de Wayland), listo para copiar a la superficie.
//! - Daño: [`Canvas::begin`] recibe las regiones sucias; todo lo que se dibuja fuera se
//!   descarta, y [`Canvas::finish`] devuelve lo que hay que reportar con `wl_surface.damage`.
//! - **Una sola copia del cuadro** ([`Canvas::set_deferred`]): en la sesión real el lienzo no
//!   tiene píxeles propios; [`Canvas::finish`] solo anota el cuadro y [`Canvas::render_into`] lo
//!   rasteriza directo en el buffer compartido de la plataforma. `nido shot` y los tests usan
//!   el modo normal, con memoria propia ([`Canvas::pixels`]).
//! - Texto: [`TextEngine::layout`] da forma una vez y devuelve un [`TextLayout`] que se guarda
//!   en caché; dibujarlo después no vuelve a dar forma (PLAN.md §2.1).
//!
//! **Contrato congelado (ola 0).** W1-6 implementa el cuerpo de cada función; las firmas no
//! cambian sin RFC.

mod builtin;
mod icons;
mod raster;
mod text;

use nido_core::geom::{Point, Rect, Size};
use nido_core::image::{Rgba, SharedImage};
pub use nido_theme::Color;
use raster::{IRect, Item, Op, Raster, Shape, Texture};
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use vello_cpu::kurbo;

/// Qué backend dibuja. `Vello` es el normal; `TinySkia` queda de reserva (PLAN.md §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backend {
    #[default]
    Vello,
    TinySkia,
}

/// Peso de la fuente (100…900).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Weight(pub u16);

impl Weight {
    pub const REGULAR: Weight = Weight(400);
    pub const MEDIUM: Weight = Weight(500);
    pub const BOLD: Weight = Weight(700);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

/// Cómo cortar lo que no entra.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Overflow {
    /// `nombre-muy-lar…`
    #[default]
    EllipsisEnd,
    /// `nombre-m….pdf`: conserva la extensión (para nombres de archivo).
    EllipsisMiddle,
    /// Partir en líneas (la cuadrícula usa hasta `max_lines`).
    Wrap,
    Clip,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// Familia de fontconfig; vacío = la del tema.
    pub family: Arc<str>,
    pub size: f32,
    pub weight: Weight,
    pub italic: bool,
    pub align: Align,
    pub overflow: Overflow,
    pub max_lines: u8,
}

/// Un texto con forma ya calculada. Barato de clonar; se dibuja cuantas veces haga falta sin
/// volver a darle forma. Lo produce [`TextEngine::layout`].
#[derive(Clone, Debug)]
pub struct TextLayout {
    pub size: Size,
    /// Distancia del borde de arriba a la línea base de la primera línea.
    pub baseline: f32,
    /// Si se cortó con elipsis.
    pub truncated: bool,
    /// Datos del backend (glifos posicionados). Opaco para el resto de nido.
    #[doc(hidden)]
    pub inner: Arc<dyn std::any::Any + Send + Sync>,
}

impl TextLayout {
    /// La posición del cursor de texto (para campos editables): índice de byte → x lógico.
    ///
    /// Los índices son del texto **original** pasado a [`TextEngine::layout`], aunque se haya
    /// cortado con elipsis: lo que quedó escondido se pega al comienzo de la elipsis.
    pub fn x_for_index(&self, byte: usize) -> f32 {
        self.inner.downcast_ref::<text::LayoutData>().map_or(0.0, |d| d.x_for_index(byte))
    }

    /// La caja que ocupan las letras (x0, y0, x1, y1) en coordenadas lógicas relativas al
    /// layout, con un poco de aire a los lados. `None` si no hay glifos.
    pub fn ink(&self) -> Option<(f32, f32, f32, f32)> {
        let d = self.inner.downcast_ref::<text::LayoutData>()?;
        let (x0, y0, x1, y1) = d.ink;
        (x1 > x0).then(|| (x0 / d.scale, y0 / d.scale, x1 / d.scale, y1 / d.scale))
    }

    /// Lo inverso: x lógico → índice de byte más cercano.
    pub fn index_for_x(&self, x: f32) -> usize {
        self.inner.downcast_ref::<text::LayoutData>().map_or(0, |d| d.index_for_x(x))
    }
}

/// Sistema de fuentes + caché de layouts. Uno por proceso; vive en el hilo de la UI.
pub struct TextEngine {
    engine: text::Engine,
}

impl TextEngine {
    /// No lee las fuentes todavía: fontique usa la caché de fontconfig y carga perezoso.
    pub fn new(theme_font: &nido_theme::Font) -> Self {
        let mut engine = text::Engine::new(&theme_font.family);
        engine.set_font_files(&theme_font.files);
        TextEngine { engine }
    }

    /// Cambia la familia por defecto (la del tema) y vacía la caché.
    pub fn set_theme_font(&mut self, theme_font: &nido_theme::Font) {
        self.engine.set_family(&theme_font.family);
        self.engine.set_font_files(&theme_font.files);
        self.engine.cache.clear();
    }

    /// Cuántos layouts hay en caché.
    pub fn cache_len(&self) -> usize {
        self.engine.cache.len()
    }

    /// Da forma a `text` con `style` dentro de `max_width` (lógico). Se cachea por
    /// `(text, style, max_width, scale)`; la segunda llamada igual no hace trabajo.
    pub fn layout(&mut self, text: &str, style: &TextStyle, max_width: Option<f32>, scale: f32) -> TextLayout {
        self.engine.layout(text, style, max_width, scale)
    }

    /// Ancho sin cortar, sin guardar en caché (para medir columnas).
    pub fn measure(&mut self, text: &str, style: &TextStyle) -> Size {
        self.engine.measure(text, style)
    }

    /// Vacía la caché de layouts (al cambiar de tema o de escala).
    pub fn clear_cache(&mut self) {
        self.engine.cache.clear();
    }

    /// Límite de entradas en caché (LRU).
    pub fn set_cache_limit(&mut self, entries: usize) {
        self.engine.cache.set_limit(entries);
    }
}

/// Una imagen subida a la caché del lienzo (premultiplicada y lista para dibujar).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImageHandle(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    /// Para miniaturas y fotos.
    #[default]
    Smooth,
    /// Para pixel art e iconos chicos a escala entera.
    Nearest,
}

/// Iconos del tema freedesktop (`Papirus`, `breeze`…), con caché por `(nombre, tamaño físico)`.
pub struct Icons {
    inner: icons::IconsInner,
}

impl Icons {
    /// `theme`: nombre del tema de iconos; vacío = el de `gsettings`/`kdeglobals`, si no `hicolor`.
    ///
    /// No lee nada todavía: el `index.theme` se lee en el primer [`Icons::get`].
    pub fn new(theme: &str) -> Self {
        Icons { inner: icons::IconsInner::new(theme, icons::default_search_paths()) }
    }

    /// Como [`Icons::new`] pero buscando solo en `paths` (carpetas como `/usr/share/icons`).
    /// Para tests y para quien quiera aislar los iconos.
    pub fn with_search_paths(theme: &str, paths: Vec<std::path::PathBuf>) -> Self {
        Icons { inner: icons::IconsInner::new(theme, paths) }
    }

    /// El nombre del tema en uso (después de detectar el del usuario si se pidió vacío).
    pub fn theme_name(&self) -> &str {
        self.inner.theme_name()
    }

    /// Busca un icono por nombre (`folder-documents`, `image-png`) con sus alternativas
    /// (`image-x-generic`, `text-x-generic`). Devuelve una imagen al tamaño físico pedido.
    pub fn get(&mut self, name: &str, size_px: u32) -> Option<SharedImage> {
        self.inner.get(name, size_px)
    }

    /// Iconos de interfaz: los incluidos en nido (Lucide, `true`) o los del tema.
    pub fn set_builtin(&mut self, on: bool) {
        self.inner.set_builtin(on);
    }

    /// Un icono gris pintado de `rgb` (los de color quedan como vienen).
    pub fn get_mono(&mut self, name: &str, size_px: u32, rgb: [u8; 3]) -> Option<SharedImage> {
        self.inner.get_mono(name, size_px, rgb)
    }

    /// Tiñe los iconos de carpeta con este color (el del tema), o los deja como vienen (`None`).
    pub fn set_folder_tint(&mut self, rgb: Option<[u8; 3]>) {
        self.inner.set_folder_tint(rgb);
    }

    /// El icono de un MIME (`image/png` → `image-png` → `image-x-generic`).
    pub fn for_mime(&mut self, mime: &str, size_px: u32) -> Option<SharedImage> {
        self.inner.for_mime(mime, size_px)
    }
}

/// Más regiones dañadas que esto en un cuadro se juntan en una sola (su unión).
const MAX_REGIONS: usize = 8;

/// Una imagen subida: la textura y desde qué `Arc` vino (débil: no la mantiene viva, pero
/// impide que otra imagen reciba la misma dirección mientras la entrada exista).
struct Uploaded {
    src: Weak<Rgba>,
    tex: Arc<Texture>,
    last: u64,
    bytes: usize,
}

/// Presupuesto de las texturas subidas con [`Canvas::upload`] cuya imagen sigue viva en otra
/// caché (iconos, miniaturas). Las de imágenes que ya nadie tiene se sueltan en cada cuadro.
pub const TEXTURE_BUDGET: usize = 8 << 20;

/// Un cuadro terminado en modo diferido que espera su buffer: las operaciones y sus regiones.
struct Pending {
    items: Vec<Item>,
    regions: Vec<IRect>,
}

/// El lienzo. Uno por superficie (ventana o popup).
pub struct Canvas {
    raster: Raster,
    width: u32,
    height: u32,
    scale: f32,
    /// ARGB8888 premultiplicado, little-endian. Vacío en modo diferido.
    buf: Vec<u8>,
    /// Modo diferido: sin `buf`; los cuadros esperan en `pending` hasta `render_into`.
    deferred: bool,
    pending: Vec<Pending>,
    /// Bytes de las texturas en `images`.
    tex_bytes: usize,
    /// Daño del cuadro actual, en físicos, sin solapes grandes.
    damage: Vec<IRect>,
    /// Unión de `damage` (para descartar rápido).
    damage_all: IRect,
    items: Vec<Item>,
    /// Pila de recortes: la caja física acumulada (para descartar lo que queda fuera).
    clips: Vec<IRect>,
    images: HashMap<u64, Uploaded>,
    by_ptr: HashMap<usize, u64>,
    next_image: u64,
    frame: u64,
}

impl Canvas {
    /// `width`/`height` en píxeles **físicos**; `scale` es la escala fraccional del monitor.
    #[inline]
    pub fn new(backend: Backend, width: u32, height: u32, scale: f32) -> Self {
        let mut c = Canvas {
            raster: Raster::new(backend),
            width: 0,
            height: 0,
            scale: 1.0,
            buf: Vec::new(),
            deferred: false,
            pending: Vec::new(),
            tex_bytes: 0,
            damage: Vec::new(),
            damage_all: IRect::EMPTY,
            items: Vec::new(),
            clips: Vec::new(),
            images: HashMap::new(),
            by_ptr: HashMap::new(),
            next_image: 1,
            frame: 0,
        };
        c.resize(width, height, scale);
        c
    }

    /// El backend en uso.
    pub fn backend(&self) -> Backend {
        self.raster.backend
    }

    pub fn resize(&mut self, width: u32, height: u32, scale: f32) {
        // vello_cpu trabaja con u16: más de 65535 px por lado no tiene sentido en una ventana.
        let width = width.min(u16::MAX as u32);
        let height = height.min(u16::MAX as u32);
        self.scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        if width != self.width || height != self.height {
            self.width = width;
            self.height = height;
            self.buf = if self.deferred { Vec::new() } else { vec![0; width as usize * height as usize * 4] };
        }
        self.pending.clear();
        self.items.clear();
        self.clips.clear();
        self.damage.clear();
        self.damage_all = IRect::EMPTY;
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Modo diferido: el lienzo suelta sus píxeles y no vuelve a reservarlos. [`Canvas::finish`]
    /// anota el cuadro sin rasterizarlo y [`Canvas::render_into`] lo dibuja directo en el buffer
    /// que preste la plataforma (que ya tiene el cuadro anterior). Así hay una sola copia del
    /// cuadro en memoria. Al cambiar de modo se descarta lo anotado y lo dibujado.
    pub fn set_deferred(&mut self, on: bool) {
        if self.deferred != on {
            self.deferred = on;
            let (w, h) = (self.width, self.height);
            self.width = 0;
            self.resize(w, h, self.scale);
        }
    }

    pub fn is_deferred(&self) -> bool {
        self.deferred
    }

    /// Hay cuadros terminados que esperan [`Canvas::render_into`].
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Olvida los cuadros que esperaban (la plataforma pidió repintar todo).
    pub fn discard_pending(&mut self) {
        self.pending.clear();
    }

    /// Rasteriza los cuadros anotados (en orden) directo en `out`: ARGB8888 premultiplicado de
    /// `ancho × alto × 4` bytes sin relleno, que ya debe tener el cuadro anterior (solo se tocan
    /// las regiones dañadas). Devuelve el daño físico de todos ellos, `(x, y, w, h)`.
    ///
    /// `None` (y se conservan) si `out` no tiene el tamaño del lienzo.
    pub fn render_into(&mut self, out: &mut [u8]) -> Option<Vec<(i32, i32, i32, i32)>> {
        if out.len() != self.width as usize * self.height as usize * 4 {
            return None;
        }
        let stride = self.width as usize;
        let mut dmg = Vec::new();
        for p in std::mem::take(&mut self.pending) {
            for r in &p.regions {
                self.raster.draw(&p.items, *r, out, stride);
                dmg.push((r.x0, r.y0, r.w(), r.h()));
            }
        }
        self.after_frame();
        Some(dmg)
    }

    /// Después de rasterizar: suelta textos y texturas que ya no hacen falta.
    fn after_frame(&mut self) {
        self.raster.text.trim();
        self.trim_textures();
    }

    /// Suelta las texturas cuya imagen ya nadie tiene (no se pueden volver a pedir) y, si se
    /// pasa de [`TEXTURE_BUDGET`], las menos usadas recientemente hasta volver a entrar, nunca
    /// una dibujada en este cuadro (son copias: si vuelven a la vista se suben otra vez desde la
    /// imagen). Con repintados parciales (un hover) no se tira todo lo que no se repintó.
    fn trim_textures(&mut self) {
        let now = self.frame;
        let huerfanas: Vec<u64> =
            self.images.iter().filter(|(_, u)| u.last != now && u.src.strong_count() == 0).map(|(id, _)| *id).collect();
        for id in huerfanas {
            self.drop_image(id);
        }
        if self.tex_bytes <= TEXTURE_BUDGET {
            return;
        }
        let mut viejas: Vec<(u64, u64)> =
            self.images.iter().filter(|(_, u)| u.last != now).map(|(id, u)| (u.last, *id)).collect();
        viejas.sort_unstable();
        for (_, id) in viejas {
            if self.tex_bytes <= TEXTURE_BUDGET {
                break;
            }
            self.drop_image(id);
        }
    }

    fn drop_image(&mut self, id: u64) {
        if let Some(u) = self.images.remove(&id) {
            self.tex_bytes -= u.bytes;
            let ptr = u.src.as_ptr() as usize;
            if self.by_ptr.get(&ptr) == Some(&id) {
                self.by_ptr.remove(&ptr);
            }
        }
    }

    /// Bytes de las texturas subidas (copias premultiplicadas de iconos y miniaturas).
    pub fn texture_bytes(&self) -> usize {
        self.tex_bytes
    }

    /// Tamaño lógico.
    pub fn size(&self) -> Size {
        Size::new(self.width as f32 / self.scale, self.height as f32 / self.scale)
    }

    fn full(&self) -> IRect {
        IRect { x0: 0, y0: 0, x1: self.width as i32, y1: self.height as i32 }
    }

    /// Lógico → físico, cubriendo los píxeles tocados.
    fn cover(&self, r: Rect) -> IRect {
        let s = self.scale as f64;
        IRect::cover(r.x as f64 * s, r.y as f64 * s, r.right() as f64 * s, r.bottom() as f64 * s)
    }

    /// Lógico → físico, con los bordes redondeados al píxel (bordes nítidos).
    fn snap(&self, r: Rect) -> kurbo::Rect {
        let s = self.scale as f64;
        let x0 = (r.x as f64 * s).round();
        let y0 = (r.y as f64 * s).round();
        let x1 = (r.right() as f64 * s).round();
        let y1 = (r.bottom() as f64 * s).round();
        kurbo::Rect::new(x0, y0, x1.max(x0), y1.max(y0))
    }

    /// Empieza un cuadro que solo redibuja `damage` (lógico). Vacío = todo.
    pub fn begin(&mut self, damage: &[Rect]) {
        self.frame += 1;
        self.raster.text.frame = self.frame;
        self.items.clear();
        self.clips.clear();
        let full = self.full();
        let mut v: Vec<IRect> = if damage.is_empty() {
            vec![full]
        } else {
            damage.iter().map(|r| self.cover(*r).intersect(&full)).collect()
        };
        v.retain(|r| !r.is_empty());
        // Junta las que se tocan, hasta que no quede ninguna superpuesta.
        let mut merged = true;
        while merged {
            merged = false;
            'outer: for i in 0..v.len() {
                for j in i + 1..v.len() {
                    if v[i].intersects(&v[j]) {
                        let u = v[i].union(&v[j]);
                        v[i] = u;
                        v.swap_remove(j);
                        merged = true;
                        break 'outer;
                    }
                }
            }
        }
        if v.len() > MAX_REGIONS {
            let u = v.iter().fold(IRect::EMPTY, |a, r| a.union(r));
            v = vec![u];
        }
        self.damage_all = v.iter().fold(IRect::EMPTY, |a, r| a.union(r));
        self.damage = v;
    }

    /// Anota una operación si toca el daño y el recorte actual.
    fn push(&mut self, op: Op, bounds: IRect) {
        let mut b = bounds.intersect(&self.damage_all);
        if let Some(c) = self.clips.last() {
            b = b.intersect(c);
        }
        if b.is_empty() || !self.damage.iter().any(|d| d.intersects(&b)) {
            return;
        }
        self.items.push(Item { op, bounds: b });
    }

    pub fn fill_rect(&mut self, r: Rect, c: Color) {
        if c.a == 0 || r.is_empty() {
            return;
        }
        let k = self.snap(r);
        self.push(Op::Fill(Shape::Rect(k), c), IRect::cover(k.x0, k.y0, k.x1, k.y1));
    }

    pub fn fill_rounded(&mut self, r: Rect, radius: f32, c: Color) {
        if c.a == 0 || r.is_empty() {
            return;
        }
        let k = self.snap(r);
        let rad = (radius as f64 * self.scale as f64).clamp(0.0, k.width().min(k.height()) / 2.0);
        let shape = if rad < 0.01 { Shape::Rect(k) } else { Shape::Rounded(k, rad) };
        self.push(Op::Fill(shape, c), IRect::cover(k.x0, k.y0, k.x1, k.y1));
    }

    /// Borde de `width` lógico, por dentro de `r`.
    pub fn stroke_rounded(&mut self, r: Rect, radius: f32, width: f32, c: Color) {
        if c.a == 0 || r.is_empty() || width <= 0.0 {
            return;
        }
        let k = self.snap(r);
        let w = (width as f64 * self.scale as f64).max(0.5);
        let h = w / 2.0;
        let inner = k.inset(-h);
        if inner.width() <= 0.0 || inner.height() <= 0.0 {
            return;
        }
        let rad = ((radius as f64 * self.scale as f64) - h).clamp(0.0, inner.width().min(inner.height()) / 2.0);
        let shape = if rad < 0.01 { Shape::Rect(inner) } else { Shape::Rounded(inner, rad) };
        self.push(Op::Stroke(shape, w, c), IRect::cover(k.x0, k.y0, k.x1, k.y1));
    }

    pub fn line(&mut self, a: Point, b: Point, width: f32, c: Color) {
        if c.a == 0 || width <= 0.0 {
            return;
        }
        let s = self.scale as f64;
        let w = (width as f64 * s).max(0.5);
        let (mut pa, mut pb) =
            (kurbo::Point::new(a.x as f64 * s, a.y as f64 * s), kurbo::Point::new(b.x as f64 * s, b.y as f64 * s));
        // Líneas horizontales y verticales: centradas en el píxel para que queden nítidas.
        let snap = |v: f64| if (w.round() as i64) % 2 == 1 { v.floor() + 0.5 } else { v.round() };
        if (pa.y - pb.y).abs() < 1e-6 {
            pa.y = snap(pa.y);
            pb.y = pa.y;
        } else if (pa.x - pb.x).abs() < 1e-6 {
            pa.x = snap(pa.x);
            pb.x = pa.x;
        }
        let bounds = IRect::cover(pa.x.min(pb.x) - w, pa.y.min(pb.y) - w, pa.x.max(pb.x) + w, pa.y.max(pb.y) + w);
        self.push(Op::Line(pa, pb, w, c), bounds);
    }

    /// Sombra difusa bajo un rectángulo (menús, diálogos).
    pub fn shadow(&mut self, r: Rect, radius: f32, blur: f32, c: Color) {
        if c.a == 0 || r.is_empty() {
            return;
        }
        let s = self.scale as f64;
        let k = kurbo::Rect::new(r.x as f64 * s, r.y as f64 * s, r.right() as f64 * s, r.bottom() as f64 * s);
        let blur = (blur.max(0.0) as f64) * s;
        let rad = (radius.max(0.0) as f64 * s).min(k.width().min(k.height()) / 2.0);
        // vello corta el gaussiano a 2,5 desviaciones; la desviación es blur / 2.
        let m = blur * 1.25 + 1.0;
        let bounds = IRect::cover(k.x0 - m, k.y0 - m, k.x1 + m, k.y1 + m);
        self.push(Op::Shadow(k, rad, blur, c), bounds);
    }

    /// Dibuja texto con la esquina superior izquierda en `origin`.
    pub fn text(&mut self, t: &TextLayout, origin: Point, c: Color) {
        if c.a == 0 {
            return;
        }
        let Ok(d) = t.inner.clone().downcast::<text::LayoutData>() else { return };
        if d.runs.is_empty() {
            return;
        }
        let s = self.scale as f64;
        let ratio = s / d.scale as f64;
        // Origen redondeado al píxel: la línea base cae siempre en el mismo lugar del píxel y
        // el texto no "tiembla" al hacer scroll.
        let o = kurbo::Point::new((origin.x as f64 * s).round(), (origin.y as f64 * s).round());
        let bounds = raster::text_bounds(&d, o, ratio);
        self.push(Op::Text(d, o, ratio, c), bounds);
    }

    /// Sube una imagen a la caché del lienzo. Misma `Arc` = mismo handle.
    pub fn upload(&mut self, img: &SharedImage) -> ImageHandle {
        let ptr = Arc::as_ptr(img) as usize;
        if let Some(&id) = self.by_ptr.get(&ptr)
            && let Some(u) = self.images.get_mut(&id)
            && u.src.upgrade().is_some_and(|a| Arc::ptr_eq(&a, img))
        {
            u.last = self.frame;
            return ImageHandle(id);
        }
        let id = self.next_image;
        self.next_image += 1;
        let tex = Arc::new(make_texture(img, self.raster.backend));
        let bytes = tex.w as usize * tex.h as usize * 4;
        self.tex_bytes += bytes;
        self.images.insert(id, Uploaded { src: Arc::downgrade(img), tex, last: self.frame, bytes });
        // Si la dirección ya estaba, la entrada vieja era de una imagen muerta: se suelta.
        if let Some(old) = self.by_ptr.insert(ptr, id)
            && let Some(u) = self.images.remove(&old)
        {
            self.tex_bytes -= u.bytes;
        }
        ImageHandle(id)
    }

    /// Bytes que ocupan los textos ya rasterizados (cada texto visible se rasteriza una vez
    /// por color y después se copia como una imagen).
    pub fn text_cache_bytes(&self) -> usize {
        self.raster.text.bytes()
    }

    /// Cuántos textos rasterizados hay en caché.
    pub fn text_cache_len(&self) -> usize {
        self.raster.text.len()
    }

    /// Presupuesto en bytes de la caché de textos rasterizados (por defecto 8 MiB). Al pasarse,
    /// se suelta lo más viejo que no se dibujó en el último cuadro.
    pub fn set_text_cache_budget(&mut self, bytes: usize) {
        self.raster.text.set_budget(bytes);
    }

    /// Suelta los textos rasterizados (al cambiar de tema o de fuente).
    pub fn clear_text_cache(&mut self) {
        self.raster.text.clear();
    }

    /// Cuántas imágenes hay subidas.
    pub fn images_len(&self) -> usize {
        self.images.len()
    }

    /// Libera imágenes que no se usaron en los últimos `frames` cuadros.
    pub fn evict_unused(&mut self, frames: u32) {
        let now = self.frame;
        let gone: Vec<u64> =
            self.images.iter().filter(|(_, u)| now.saturating_sub(u.last) > frames as u64).map(|(id, _)| *id).collect();
        for id in gone {
            self.drop_image(id);
        }
    }

    /// Dibuja una imagen ajustada dentro de `dst` conservando la proporción.
    /// Como [`Canvas::image`], con las esquinas de lo dibujado (ya encajado) redondeadas.
    pub fn image_rounded(&mut self, h: &ImageHandle, dst: Rect, filter: Filter, opacity: f32, radius: f32) {
        let Some(u) = self.images.get(&h.0) else { return };
        let (tw, th) = (u.tex.w as f32, u.tex.h as f32);
        if tw <= 0.0 || th <= 0.0 || dst.is_empty() {
            return;
        }
        let k = (dst.w / tw).min(dst.h / th);
        let (w, hh) = (tw * k, th * k);
        let fit = Rect::new(dst.x + (dst.w - w) / 2.0, dst.y + (dst.h - hh) / 2.0, w, hh);
        self.clip_push(fit, radius);
        self.image(h, dst, filter, opacity);
        self.clip_pop();
    }

    pub fn image(&mut self, h: &ImageHandle, dst: Rect, filter: Filter, opacity: f32) {
        if dst.is_empty() || opacity <= 0.0 {
            return;
        }
        let frame = self.frame;
        let Some(u) = self.images.get_mut(&h.0) else { return };
        u.last = frame;
        let tex = u.tex.clone();
        if tex.w == 0 || tex.h == 0 {
            return;
        }
        let s = self.scale as f64;
        let (dw, dh) = (dst.w as f64 * s, dst.h as f64 * s);
        let k = (dw / tex.w as f64).min(dh / tex.h as f64);
        let (w, h) = (tex.w as f64 * k, tex.h as f64 * k);
        let x0 = dst.x as f64 * s + (dw - w) / 2.0;
        let y0 = dst.y as f64 * s + (dh - h) / 2.0;
        // Esquina al píxel: si el tamaño coincide, la imagen se copia sin re-muestrear.
        let (x0, y0) = (x0.round(), y0.round());
        let r = kurbo::Rect::new(x0, y0, x0 + w, y0 + h);
        self.push(Op::Image(tex, r, filter, opacity), IRect::cover(r.x0, r.y0, r.x1, r.y1));
    }

    /// Dibuja la imagen como una foto: ajustada (sin deformar) dentro de `fit` lógicos, centrada
    /// en `center`, girada `degrees` grados, con un marco blanco de `frame` lógicos y una sombra
    /// suave. Las carpetas con imágenes la usan para apilar sus fotos.
    pub fn photo(&mut self, h: &ImageHandle, center: Point, fit: Size, degrees: f32, frame: f32, opacity: f32) {
        if fit.w <= 0.0 || fit.h <= 0.0 || opacity <= 0.0 {
            return;
        }
        let frame_no = self.frame;
        let Some(u) = self.images.get_mut(&h.0) else { return };
        u.last = frame_no;
        let tex = u.tex.clone();
        if tex.w == 0 || tex.h == 0 {
            return;
        }
        let s = self.scale as f64;
        let k = (fit.w as f64 * s / tex.w as f64).min(fit.h as f64 * s / tex.h as f64);
        let (w, h) = (tex.w as f64 * k, tex.h as f64 * k);
        let c = kurbo::Point::new(center.x as f64 * s, center.y as f64 * s);
        let f = (frame as f64 * s).max(0.0);
        // Caja de influencia: la diagonal de la tarjeta girada en cualquier ángulo, y la sombra.
        let r = ((w / 2.0 + f).hypot(h / 2.0 + f) + 3.0 * f.max(1.0)).ceil();
        let bounds = IRect::cover(c.x - r, c.y - r, c.x + r, c.y + r);
        self.push(Op::Photo(tex, c, w, h, (degrees as f64).to_radians(), f, opacity), bounds);
    }

    /// Recorta lo que se dibuje hasta el `clip_pop` correspondiente. Se pueden anidar.
    pub fn clip_push(&mut self, r: Rect, radius: f32) {
        let k = self.snap(r);
        let rad = (radius.max(0.0) as f64 * self.scale as f64).min(k.width().min(k.height()) / 2.0);
        let shape = if rad < 0.01 { Shape::Rect(k) } else { Shape::Rounded(k, rad) };
        let mut b = IRect::cover(k.x0, k.y0, k.x1, k.y1);
        if let Some(prev) = self.clips.last() {
            b = b.intersect(prev);
        }
        self.clips.push(b);
        self.items.push(Item { op: Op::ClipPush(shape), bounds: b });
    }

    pub fn clip_pop(&mut self) {
        if self.clips.pop().is_some() {
            self.items.push(Item { op: Op::ClipPop, bounds: IRect::EMPTY });
        }
    }

    /// Termina el cuadro. Devuelve el daño en píxeles **físicos** `(x, y, w, h)` para
    /// `wl_surface.damage_buffer`. En modo diferido no rasteriza: el cuadro queda anotado para
    /// [`Canvas::render_into`].
    pub fn finish(&mut self) -> Vec<(i32, i32, i32, i32)> {
        while !self.clips.is_empty() {
            self.clip_pop();
        }
        // Quita los recortes que no encierran nada.
        let items = std::mem::take(&mut self.items);
        let items = prune_clips(items);
        let out = self.damage.iter().map(|r| (r.x0, r.y0, r.w(), r.h())).collect();
        let regions = std::mem::take(&mut self.damage);
        self.damage_all = IRect::EMPTY;
        if self.deferred {
            if !regions.is_empty() {
                self.pending.push(Pending { items, regions });
            }
            return out;
        }
        let stride = self.width as usize;
        for r in &regions {
            self.raster.draw(&items, *r, &mut self.buf, stride);
        }
        self.items = items;
        self.items.clear();
        self.damage = regions;
        self.damage.clear();
        self.after_frame();
        out
    }

    /// Los píxeles ARGB8888 premultiplicados (little-endian), fila por fila. Vacío en modo
    /// diferido (los píxeles viven en el buffer de la plataforma).
    pub fn pixels(&self) -> &[u8] {
        &self.buf
    }

    /// Guarda el lienzo como PNG (para `nido shot` y tests de snapshot).
    pub fn save_png(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut rgba = Vec::with_capacity(self.buf.len());
        for p in self.buf.chunks_exact(4) {
            let (b, g, r, a) = (p[0] as u32, p[1] as u32, p[2] as u32, p[3] as u32);
            let un = |c: u32| (c * 255 + a / 2).checked_div(a).map_or(0, |v| v.min(255) as u8);
            rgba.extend_from_slice(&[un(r), un(g), un(b), a as u8]);
        }
        let img = image::RgbaImage::from_raw(self.width, self.height, rgba)
            .ok_or_else(|| std::io::Error::other("tamaño de lienzo inválido"))?;
        img.save_with_format(path, image::ImageFormat::Png).map_err(std::io::Error::other)
    }
}

/// Saca los pares `ClipPush`/`ClipPop` sin nada dibujado adentro (abundan: cada fila recorta
/// su texto aunque esté fuera del daño).
fn prune_clips(items: Vec<Item>) -> Vec<Item> {
    if !items.iter().any(|i| matches!(i.op, Op::ClipPush(_))) {
        return items;
    }
    let mut out: Vec<Item> = Vec::with_capacity(items.len());
    for it in items {
        if matches!(it.op, Op::ClipPop) && out.last().is_some_and(|l| matches!(l.op, Op::ClipPush(_))) {
            out.pop();
            continue;
        }
        out.push(it);
    }
    out
}

/// RGBA recto → textura premultiplicada para el backend.
fn make_texture(img: &Rgba, backend: Backend) -> Texture {
    let (w, h) = (img.width, img.height);
    let ok =
        w > 0 && h > 0 && w <= u16::MAX as u32 && h <= u16::MAX as u32 && img.data.len() == w as usize * h as usize * 4;
    if !ok {
        return Texture { vello: None, skia: None, w: 0, h: 0 };
    }
    match backend {
        Backend::Vello => {
            let meta = vello_cpu::PixelMetadata {
                may_have_transparency: true,
                alpha_type: vello_cpu::peniko::ImageAlphaType::Alpha,
            };
            let pm = vello_cpu::Pixmap::from_parts(img.data.clone(), w as u16, h as u16, meta);
            Texture { vello: Some(Arc::new(pm)), skia: None, w, h }
        }
        Backend::TinySkia => {
            let mut data = img.data.clone();
            for p in data.chunks_exact_mut(4) {
                let a = p[3] as u32;
                for c in &mut p[..3] {
                    *c = ((*c as u32 * a + 127) / 255) as u8;
                }
            }
            let pm = tiny_skia::IntSize::from_wh(w, h).and_then(|s| tiny_skia::Pixmap::from_vec(data, s));
            Texture { vello: None, skia: pm, w, h }
        }
    }
}

/// Lee una imagen (png, jpeg, webp, gif) del disco. Si mide más de `max` px de lado, la achica.
pub fn load_image(path: &std::path::Path, max: u32) -> Option<SharedImage> {
    let img = image::open(path).ok()?;
    let img = if img.width() > max || img.height() > max {
        img.resize(max, max, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Rgba::new(w, h, rgba.into_raw()).map(Arc::new)
}

/// `img` reflejada en horizontal, en vertical o en las dos (para ornamentos de esquina).
pub fn flip_image(img: &SharedImage, horizontal: bool, vertical: bool) -> SharedImage {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let sx = if horizontal { w - 1 - x } else { x };
            let sy = if vertical { h - 1 - y } else { y };
            let (si, di) = ((sy * w + sx) * 4, (y * w + x) * 4);
            out[di..di + 4].copy_from_slice(&img.data[si..si + 4]);
        }
    }
    Arc::new(Rgba { width: img.width, height: img.height, data: out })
}
