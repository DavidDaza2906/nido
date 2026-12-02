//! Vista de **cuadrícula** virtualizada (un [`Widget`] para un `Pane` en modo `Grid`).
//!
//! - Celdas con icono (o miniatura) y el nombre en hasta 2 líneas con elipsis.
//! - El tamaño de la celda sale del zoom del panel (`ViewMode::Grid { zoom }` →
//!   `theme.grid_icon(zoom)`); las columnas, del ancho disponible.
//! - **Virtualizada**: solo se da forma al texto y se dibuja lo que se ve. Con 100 000 entradas
//!   el costo de un cuadro no depende del tamaño del listado.
//! - **Miniaturas perezosas**: se piden con [`ThumbSource::want`] solo para las filas visibles
//!   más un margen de [`PREFETCH_ROWS`]; mientras no llegan se dibuja el icono del tipo.
//! - Caché de layouts de texto **por entrada** (se invalida si cambia el nombre, el ancho, el
//!   tamaño de letra o la escala).
//! - El scroll vive en `Pane::scroll` (el widget nunca escribe el estado): la rueda devuelve
//!   `view.scroll { dy }` ya recortado a los límites, y si el cursor se sale de la vista el
//!   widget propone otro `view.scroll` ([`GridView::follow_action`]).
//!
//! ## Qué deja a otros
//!
//! - Clic, ctrl/shift+clic, rectángulo elástico y doble clic son de la selección con mouse
//!   (W2-4); aquí solo se exponen [`Widget::hit`], [`GridView::entry_at`] y
//!   [`GridView::entries_in`] para que lo hagan sobre esta geometría.
//! - **ctrl+rueda** cambia el tamaño de los iconos de forma continua (`view.set_icon_size`,
//!   de 24 a 256 px; el touchpad, de a poco). El cambio se anima en [`ZOOM_ANIM_MS`] con
//!   [`Widget::tick`]: solo se piden cuadros mientras dura, en reposo no hay timers. Los iconos
//!   se rasterizan a tamaños fijos ([`icon_bucket`]) y se escalan al dibujar, y una miniatura
//!   que todavía no está al tamaño nuevo se dibuja con la de otro tamaño: animar no llena las
//!   cachés ni pide miniaturas por cada tamaño intermedio.
//! - Las flechas arriba/abajo en 2D necesitan saber cuántas columnas hay: el keymap las manda a
//!   `sel.prev`/`sel.next` (de a uno). El binario debe usar [`GridView::move_cursor`], que
//!   devuelve `sel.set`/`sel.range` con la entrada vecina de la cuadrícula.

use crate::{Constraints, Cx, Response, Widget};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::config::InputContext;
use nido_core::entry::{Entry, EntryKind};
use nido_core::geom::{Point, Rect, Size};
use nido_core::ids::{EntryId, PaneId};
use nido_core::image::SharedImage;
use nido_core::input::{HitTarget, Mods, PointerKind, UiEvent};
use nido_core::sort::Sort;
use nido_core::state::{Filter, GRID_ICON_MAX, GRID_ICON_MIN, ListStatus, Pane, State, ViewMode};
use nido_px::{Align, Canvas, Color, Filter as ImgFilter, Overflow, TextLayout, TextStyle, Weight};
use nido_theme::Theme;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;

/// Filas extra, arriba y abajo de lo visible, para las que ya se piden miniaturas.
pub const PREFETCH_ROWS: usize = 2;
/// Mientras el listado está cargando, el orden no se rehace más seguido que esto (ms).
const REBUILD_MIN_MS: u32 = 120;
/// Y tampoco más seguido que este múltiplo de lo que tardó el último orden: con 100 000
/// entradas ordenar cuesta ~150 ms, y rehacerlo cada 120 ms congelaría el hilo de UI.
const REBUILD_COST_FACTOR: u32 = 6;
/// Layouts de texto en caché antes de soltar los que no se usaron en el último cuadro.
const TEXT_CACHE_MAX: usize = 1500;
/// Píxeles que baja un paso de rueda discreto (120 = un paso) si el evento no trae `dy`.
const WHEEL_STEP: f32 = 120.0;
/// El touchpad avanza un poco más que el dedo (1:1 se sentía lento).
const TOUCH_FACTOR: f32 = 1.6;
/// Margen interno de una celda.
const CELL_PAD: f32 = 6.0;
/// Espacio entre el icono y el nombre.
const ICON_GAP: f32 = 4.0;

/// Una dirección de flecha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// La geometría de la cuadrícula para un ancho dado. Es pura (no toca el estado), así que sirve
/// igual para pintar, para el hit-test, para el rectángulo elástico y para las flechas.
///
/// Las coordenadas son **locales al contenido**: `(0, 0)` es la esquina superior izquierda del
/// área del widget con scroll 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridGeometry {
    /// Ancho del área del widget.
    pub width: f32,
    /// Lado del icono (`theme.grid_icon(zoom)`).
    pub icon: f32,
    /// Columnas que caben (siempre ≥ 1).
    pub cols: usize,
    /// Ancho de cada celda (el sobrante se reparte entre las columnas).
    pub cell_w: f32,
    /// Alto de cada celda.
    pub cell_h: f32,
    /// Espacio vertical entre filas.
    pub row_gap: f32,
    /// Margen alrededor de todo el contenido.
    pub margin: f32,
    /// Entradas visibles (filtro aplicado).
    pub count: usize,
}

impl GridGeometry {
    /// `line_h`: alto de una línea de nombre. Cada celda reserva dos.
    pub fn new(width: f32, icon: f32, line_h: f32, theme: &Theme, count: usize) -> Self {
        let margin = theme.metrics.padding.max(0.0);
        let row_gap = theme.metrics.gap.max(0.0);
        let min_w = (icon + 24.0).max(72.0);
        let avail = (width - 2.0 * margin).max(1.0);
        let cols = ((avail / min_w).floor() as usize).max(1);
        GridGeometry {
            width,
            icon,
            cols,
            cell_w: avail / cols as f32,
            cell_h: CELL_PAD + icon + ICON_GAP + 2.0 * line_h + CELL_PAD,
            row_gap,
            margin,
            count,
        }
    }

    pub fn rows(&self) -> usize {
        self.count.div_ceil(self.cols)
    }

    /// Alto total del contenido (con márgenes).
    pub fn content_height(&self) -> f32 {
        let r = self.rows();
        if r == 0 {
            return 0.0;
        }
        2.0 * self.margin + r as f32 * self.cell_h + (r - 1) as f32 * self.row_gap
    }

    /// Cuánto se puede bajar con una ventana de `viewport_h` de alto.
    pub fn max_scroll(&self, viewport_h: f32) -> f32 {
        (self.content_height() - viewport_h).max(0.0)
    }

    fn row_pitch(&self) -> f32 {
        self.cell_h + self.row_gap
    }

    /// La celda `i` en coordenadas de contenido.
    pub fn cell(&self, i: usize) -> Rect {
        let (r, c) = (i / self.cols, i % self.cols);
        Rect::new(
            self.margin + c as f32 * self.cell_w,
            self.margin + r as f32 * self.row_pitch(),
            self.cell_w,
            self.cell_h,
        )
    }

    /// El índice de la celda bajo `p` (coordenadas de contenido), si hay una entrada ahí.
    pub fn index_at(&self, p: Point) -> Option<usize> {
        let (x, y) = (p.x - self.margin, p.y - self.margin);
        if x < 0.0 || y < 0.0 || x >= self.cell_w * self.cols as f32 {
            return None;
        }
        let (row, in_row) = ((y / self.row_pitch()) as usize, y % self.row_pitch());
        if in_row >= self.cell_h {
            return None; // en el hueco entre filas
        }
        let i = row * self.cols + (x / self.cell_w) as usize;
        (i < self.count).then_some(i)
    }

    /// Las filas que tocan el intervalo vertical `[top, top + h)` (coordenadas de contenido),
    /// ampliadas `extra` filas por cada lado.
    pub fn rows_in(&self, top: f32, h: f32, extra: usize) -> Range<usize> {
        let rows = self.rows();
        if rows == 0 || h <= 0.0 {
            return 0..0;
        }
        let p = self.row_pitch();
        let first = (((top - self.margin) / p).floor().max(0.0) as usize).min(rows);
        let last = ((((top + h - self.margin) / p).floor().max(-1.0) + 1.0) as usize).min(rows);
        first.saturating_sub(extra)..(last + extra).min(rows)
    }

    /// Los índices de entradas de esas filas.
    pub fn indices_of_rows(&self, rows: Range<usize>) -> Range<usize> {
        (rows.start * self.cols).min(self.count)..(rows.end * self.cols).min(self.count)
    }

    /// La entrada vecina de `i` en la dirección `d`, o `None` si ya está en el borde.
    /// Izquierda/derecha avanzan de a una (siguen el orden del listado); arriba/abajo, de a una
    /// fila. Si debajo hay una fila corta que no llega a la columna, baja a la última entrada.
    pub fn neighbor(&self, i: usize, d: Dir) -> Option<usize> {
        if i >= self.count {
            return None;
        }
        match d {
            Dir::Left => i.checked_sub(1),
            Dir::Right => (i + 1 < self.count).then_some(i + 1),
            Dir::Up => i.checked_sub(self.cols),
            Dir::Down if i + self.cols < self.count => Some(i + self.cols),
            Dir::Down => ((i / self.cols) + 1 < self.rows()).then_some(self.count - 1),
        }
    }

    /// Reduce el scroll para que quepa `i` completa en una ventana de `viewport_h`.
    pub fn reveal(&self, i: usize, scroll: f32, viewport_h: f32) -> f32 {
        let c = self.cell(i);
        let mut s = scroll;
        if c.y - self.margin < s {
            s = c.y - self.margin;
        }
        if c.bottom() + self.margin > s + viewport_h {
            s = c.bottom() + self.margin - viewport_h;
        }
        s.clamp(0.0, self.max_scroll(viewport_h))
    }
}

/// Lado (px físicos) de la miniatura que se pide para un icono de `icon` px lógicos: los tamaños
/// de la caché freedesktop que sirve `nido-thumbs` (128, 256, 512).
/// Lo que dura la animación del tamaño de los iconos.
pub const ZOOM_ANIM_MS: u32 = 140;

/// Cuánto agranda cada muesca de la rueda con ctrl (de 24 a 256 px son unas 11).
const WHEEL_ZOOM: f32 = 1.25;
/// Con el touchpad: el factor por px de desplazamiento.
const TOUCH_ZOOM: f32 = 0.006;

/// El lado del icono de una vista de cuadrícula: el continuo si hay, si no el del nivel.
pub fn grid_icon_of(theme: &Theme, zoom: u8, icon: Option<f32>) -> f32 {
    icon.map_or_else(|| theme.grid_icon(zoom), |s| s.clamp(GRID_ICON_MIN, GRID_ICON_MAX))
}

/// El nivel (0…4) más grande cuyo icono no pasa de `size` (manda el tamaño de la letra).
pub fn level_for(theme: &Theme, size: f32) -> u8 {
    (0..=4u8).rev().find(|z| theme.grid_icon(*z) <= size + 0.5).unwrap_or(0)
}

/// El tamaño físico al que se rasteriza un icono: el escalón fijo que no es más chico que lo
/// que se dibuja. Con zoom continuo, la caché de iconos guarda pocos tamaños.
pub fn icon_bucket(px: f32) -> u32 {
    const STEPS: [u32; 12] = [16, 24, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768];
    let px = px.ceil().max(1.0) as u32;
    STEPS.into_iter().find(|s| *s >= px).unwrap_or(px)
}

/// La miniatura a `size`, o si todavía no está, la de otro tamaño ya en memoria (se escala al
/// dibujar): cambiar el zoom no deja los iconos genéricos mientras llega la nueva.
fn any_thumb(cx: &Cx, path: &std::path::Path, size: u32) -> Option<SharedImage> {
    cx.thumbs
        .get(path, size)
        .or_else(|| [256, 512, 128].into_iter().filter(|s| *s != size).find_map(|s| cx.thumbs.get(path, s)))
}

/// Si se apilan las imágenes de las carpetas en su icono.
fn folders_on(state: &State) -> bool {
    let t = &state.config.thumbnails;
    t.enabled && t.folders
}

/// Desde este tamaño de icono se apilan fotos en las carpetas (más chico no se distinguen).
const STACK_MIN_ICON: f32 = 40.0;

/// Lado de cada foto apilada, respecto del icono.
const STACK_FIT: f32 = 0.5;

/// Las fotos apiladas sobre el icono de una carpeta, de la más vieja (atrás) a la más
/// reciente (adelante), un poco giradas como un montón de fotos sueltas.
fn paint_stack(canvas: &mut Canvas, ibox: Rect, photos: &[SharedImage], opacity: f32) {
    // Por cantidad de fotos: (dx, dy, grados) de cada una, de atrás hacia adelante.
    const POSES: [&[(f32, f32, f32)]; 3] = [
        &[(0.0, 0.0, -4.0)],
        &[(-0.08, -0.02, -9.0), (0.07, 0.02, 5.0)],
        &[(-0.11, -0.03, -12.0), (0.11, -0.03, 9.0), (0.0, 0.03, -2.0)],
    ];
    let n = photos.len().min(POSES.len());
    if n == 0 {
        return;
    }
    let s = ibox.w;
    let fit = Size::new(s * STACK_FIT, s * STACK_FIT * 0.82);
    let frame = (s * 0.025).max(1.5);
    let (cx, cy) = (ibox.x + s / 2.0, ibox.y + s * 0.47);
    for (im, &(dx, dy, deg)) in photos[..n].iter().rev().zip(POSES[n - 1]) {
        let h = canvas.upload(im);
        canvas.photo(&h, Point::new(cx + dx * s, cy + dy * s), fit, deg, frame, opacity);
    }
}

pub fn thumb_px(icon: f32, scale: f32) -> u32 {
    let px = (icon * scale).ceil().max(1.0) as u32;
    match px {
        0..=128 => 128,
        129..=256 => 256,
        _ => 512,
    }
}

/// Si vale la pena pedir miniatura de esta entrada (imágenes, video, PDF).
fn thumbable(e: &Entry) -> bool {
    if matches!(e.kind, EntryKind::Dir | EntryKind::Other) || e.is_dir_like() {
        return false;
    }
    match guess_mime(e) {
        Some(m) => m.starts_with("image/") || m.starts_with("video/") || m == "application/pdf",
        None => false,
    }
}

/// El MIME que se conoce o se adivina por la extensión, solo para elegir icono/miniatura
/// (el MIME real lo completa `nido-open`).
fn guess_mime(e: &Entry) -> Option<&str> {
    if let Some(m) = &e.mime {
        return Some(m.0.as_str());
    }
    if e.is_dir_like() {
        return Some("inode/directory");
    }
    let name = e.name.as_bytes();
    let dot = name.iter().rposition(|&b| b == b'.')?;
    let ext = &name[dot + 1..];
    let eq = |s: &str| ext.eq_ignore_ascii_case(s.as_bytes());
    Some(match () {
        _ if eq("png") => "image/png",
        _ if eq("jpg") || eq("jpeg") => "image/jpeg",
        _ if eq("gif") => "image/gif",
        _ if eq("webp") => "image/webp",
        _ if eq("svg") => "image/svg+xml",
        _ if eq("mp4") || eq("mkv") || eq("webm") => "video/mp4",
        _ if eq("pdf") => "application/pdf",
        _ if eq("mp3") || eq("flac") || eq("ogg") => "audio/mpeg",
        _ if eq("zip") || eq("tar") || eq("gz") => "application/zip",
        _ if eq("txt") || eq("md") || eq("rs") || eq("toml") => "text/plain",
        _ => "application/octet-stream",
    })
}

fn mix(h: u64, x: u64) -> u64 {
    (h.rotate_left(5) ^ x).wrapping_mul(0x517c_c1b7_2722_0a95)
}

fn hash_bytes(mut h: u64, b: &[u8]) -> u64 {
    for c in b.chunks(8) {
        let mut a = [0u8; 8];
        a[..c.len()].copy_from_slice(c);
        h = mix(h, u64::from_le_bytes(a));
    }
    mix(h, b.len() as u64)
}

/// Huella barata de lo que determina el orden visible: si no cambia, no se vuelve a ordenar.
#[derive(Clone, Debug, PartialEq)]
struct Fingerprint {
    generation: u64,
    len: usize,
    loading: bool,
    sort: Sort,
    filter: Filter,
    entries: u64,
}

impl Fingerprint {
    fn of(p: &Pane) -> Self {
        Fingerprint {
            generation: p.listing.generation,
            len: p.listing.entries.len(),
            loading: p.listing.status == ListStatus::Loading,
            sort: p.sort.clone(),
            filter: p.filter.clone(),
            // Antes era un hash de todas las entradas en cada cuadro: cuadrático mientras llega
            // un listado de un millón. Los MIME no cuentan (no cambian el orden por nombre).
            entries: p.listing.order_revision(),
        }
    }
}

struct CachedText {
    name_hash: u64,
    layout: TextLayout,
    used: u64,
}

/// El widget. Uno por panel en modo cuadrícula.
pub struct GridView {
    pane: PaneId,
    family: Arc<str>,
    /// Índices en `listing.entries` en orden de pantalla.
    order: Vec<u32>,
    print: Option<Fingerprint>,
    /// El orden sin el texto del filtro y la huella (con el texto vacío) con que se armó: cada
    /// tecla del filtro solo filtra esto, sin volver a ordenar.
    base: Option<(Fingerprint, Vec<u32>)>,
    /// Hay cambios sin reflejar en `order` (se difirieron por estar cargando).
    stale: bool,
    last_build_ms: Option<u32>,
    /// Lo que tardó el último orden (ms), para espaciar los siguientes mientras carga.
    last_build_cost_ms: u32,
    zoom: u8,
    /// El lado del icono que manda el estado, y el que se dibuja (distinto mientras anima).
    target_icon: f32,
    shown_icon: f32,
    /// Animación del tamaño: `(desde, hasta, inicio en ms)`.
    anim: Option<(f32, f32, u32)>,
    /// Lo dibujado alcanzando a la rueda.
    glide: crate::glide::Glide,
    cursor_seen: Option<EntryId>,
    /// El cursor cambió y hay que traerlo a la vista.
    follow: bool,
    /// `Pane::scroll` cuando se empezó a seguir al cursor: si cambia (rueda o la acción de
    /// seguimiento ya aplicada), se deja de seguir.
    follow_scroll: f32,
    geo: Option<GridGeometry>,
    /// Posición del cursor en `order`.
    cursor_idx: Option<usize>,
    /// El scroll con el que se dibujó por última vez (para el hit-test).
    last_scroll: f32,
    /// Alto del área visible (de la última vez que se pintó o se lo preguntó).
    viewport_h: f32,
    line_h: Option<(u32, f32)>,
    hover: Option<usize>,
    texts: HashMap<EntryId, CachedText>,
    text_key: (u32, u32, u32),
    frame: u64,
    /// Miniaturas ya pedidas y todavía en la ventana de interés.
    requested: HashSet<(EntryId, u32)>,
    wants_sent: u64,
    /// La imagen (miniatura o icono) con que se pintó cada celda visible en el último cuadro:
    /// la usa el icono del arrastre.
    drawn: Vec<(EntryId, SharedImage)>,
    /// Las imágenes de las carpetas cercanas (fotos apiladas): también cuentan como visibles.
    folder_imgs: Vec<std::path::PathBuf>,
    /// Arrastrando la barra de desplazamiento: distancia del puntero al borde de arriba de la
    /// barra cuando se agarró.
    bar_drag: Option<f32>,
    /// El puntero está sobre la zona de la barra (se dibuja más ancha).
    bar_hot: bool,
}

impl GridView {
    pub fn new(pane: PaneId) -> Self {
        GridView {
            pane,
            family: Arc::from(""),
            order: Vec::new(),
            print: None,
            base: None,
            stale: false,
            last_build_ms: None,
            last_build_cost_ms: 0,
            zoom: 0,
            target_icon: 0.0,
            shown_icon: 0.0,
            anim: None,
            glide: crate::glide::Glide::default(),
            cursor_seen: None,
            follow: false,
            follow_scroll: 0.0,
            geo: None,
            cursor_idx: None,
            last_scroll: 0.0,
            viewport_h: 0.0,
            line_h: None,
            hover: None,
            texts: HashMap::new(),
            text_key: (0, 0, 0),
            frame: 0,
            requested: HashSet::new(),
            wants_sent: 0,
            drawn: Vec::new(),
            folder_imgs: Vec::new(),
            bar_drag: None,
            bar_hot: false,
        }
    }

    /// La imagen con que se pintó `id` en el último cuadro, si estaba a la vista.
    pub fn image_of(&self, id: EntryId) -> Option<SharedImage> {
        self.drawn.iter().find(|(e, _)| *e == id).map(|(_, i)| i.clone())
    }

    pub fn pane(&self) -> PaneId {
        self.pane
    }

    /// Columnas de la última geometría calculada (1 si todavía no se pintó). Es lo que
    /// necesitan `sel.up`/`sel.down` y `sel.page_*` para moverse en 2D.
    pub fn columns(&self) -> usize {
        self.geo.map_or(1, |g| g.cols)
    }

    /// Filas que caben en una página (para `sel.page_down`/`sel.page_up`).
    pub fn rows_per_page(&self) -> usize {
        match self.geo {
            Some(g) if self.viewport_h > 0.0 => ((self.viewport_h / g.row_pitch()).floor() as usize).max(1),
            _ => 1,
        }
    }

    /// La última geometría calculada.
    pub fn geometry(&self) -> Option<GridGeometry> {
        self.geo
    }

    /// Cuántas veces se llamó a `ThumbSource::want` desde que existe el widget.
    pub fn thumb_requests(&self) -> u64 {
        self.wants_sent
    }

    /// Cuántos layouts de texto hay en caché.
    pub fn text_cache_len(&self) -> usize {
        self.texts.len()
    }

    /// Las entradas visibles, en orden de pantalla.
    pub fn visible_ids<'a>(&'a self, state: &'a State) -> impl Iterator<Item = &'a Entry> + 'a {
        let entries = state.pane(self.pane).map(|p| &p.listing.entries[..]).unwrap_or(&[]);
        self.order.iter().filter_map(move |&i| entries.get(i as usize))
    }

    /// Cuántas entradas tiene el orden actual.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    fn entry<'a>(&self, p: &'a Pane, i: usize) -> Option<&'a Entry> {
        p.listing.entries.get(*self.order.get(i)? as usize)
    }

    /// La entrada bajo `pos` (coordenadas de ventana) para un widget en `bounds`.
    pub fn entry_at(&self, pos: Point, bounds: Rect, state: &State) -> Option<EntryId> {
        let p = state.pane(self.pane)?;
        let i = self.index_at(pos, bounds, p)?;
        self.entry(p, i).map(|e| e.id)
    }

    fn index_at(&self, pos: Point, bounds: Rect, p: &Pane) -> Option<usize> {
        if !bounds.contains(pos) {
            return None;
        }
        let g = self.geo_for(bounds.w)?;
        let s = self.scroll_for(p, &g, bounds.h);
        g.index_at(Point::new(pos.x - bounds.x, pos.y - bounds.y + s))
    }

    /// Las entradas cuya celda toca `r` (coordenadas de ventana): para el rectángulo elástico.
    pub fn entries_in(&self, r: Rect, bounds: Rect, state: &State) -> Vec<EntryId> {
        let (Some(p), Some(g)) = (state.pane(self.pane), self.geo_for(bounds.w)) else { return vec![] };
        let s = self.scroll_for(p, &g, bounds.h);
        let local = Rect::new(r.x - bounds.x, r.y - bounds.y + s, r.w, r.h);
        let rows = g.rows_in(local.y, local.h, 0);
        g.indices_of_rows(rows)
            .filter(|&i| g.cell(i).intersects(&local))
            .filter_map(|i| self.entry(p, i).map(|e| e.id))
            .collect()
    }

    /// Las rutas de lo que se ve (y el margen de [`PREFETCH_ROWS`]), para
    /// `Command::ThumbsVisible`.
    pub fn visible_paths(&self, state: &State, bounds: Rect) -> Vec<std::path::PathBuf> {
        let (Some(p), Some(g)) = (state.pane(self.pane), self.geo_for(bounds.w)) else { return vec![] };
        let s = self.scroll_for(p, &g, bounds.h);
        let rows = g.rows_in(s, bounds.h, PREFETCH_ROWS);
        g.indices_of_rows(rows)
            .filter_map(|i| self.entry(p, i))
            .filter(|e| thumbable(e) || (folders_on(state) && e.is_dir_like()))
            .map(|e| e.path.clone())
            .chain(self.folder_imgs.iter().cloned())
            .collect()
    }

    /// La geometría para este ancho, reutilizando la última si el ancho no cambió.
    fn geo_for(&self, width: f32) -> Option<GridGeometry> {
        let g = self.geo?;
        (g.width == width).then_some(g)
    }

    /// El scroll con el que se dibuja: el del estado, recortado y con el cursor a la vista si
    /// hace falta (aunque la acción todavía no se haya despachado).
    fn scroll_for(&self, p: &Pane, g: &GridGeometry, viewport_h: f32) -> f32 {
        let mut s = p.scroll.clamp(0.0, g.max_scroll(viewport_h));
        if self.follow
            && let Some(i) = self.cursor_index(p)
        {
            s = g.reveal(i, s, viewport_h);
        }
        s
    }

    fn cursor_index(&self, _p: &Pane) -> Option<usize> {
        self.cursor_idx
    }

    /// Busca el cursor en `order` (una pasada; solo al cambiar el cursor o el orden).
    fn find_cursor(&mut self, p: &Pane) {
        self.cursor_idx = p.cursor.and_then(|c| {
            let ents = &p.listing.entries;
            self.order.iter().position(|&i| ents.get(i as usize).is_some_and(|e| e.id == c))
        });
    }

    fn line_height(&mut self, cx: &mut Cx, zoom: u8) -> f32 {
        let size = name_size(cx.theme, zoom);
        if let Some((k, v)) = self.line_h
            && k == size.to_bits()
        {
            return v;
        }
        let v = cx.text.measure("Ag", &self.name_style(size)).h.max(size);
        self.line_h = Some((size.to_bits(), v));
        v
    }

    fn name_style(&self, size: f32) -> TextStyle {
        TextStyle {
            family: self.family.clone(),
            size,
            weight: Weight::REGULAR,
            italic: false,
            align: Align::Center,
            overflow: Overflow::Wrap,
            max_lines: 2,
        }
    }

    /// Recalcula la geometría para `width`.
    fn update_geometry(&mut self, width: f32, cx: &mut Cx) -> Option<GridGeometry> {
        let (zoom, icon) = match &cx.state.pane(self.pane)?.view {
            ViewMode::Grid { zoom, icon } => (*zoom, *icon),
            ViewMode::List { .. } => return None,
        };
        let lh = self.line_height(cx, zoom);
        // El primer cuadro sin `sync` previo: el tamaño del estado, sin animar.
        if self.shown_icon <= 0.0 {
            self.target_icon = grid_icon_of(cx.theme, zoom, icon);
            self.shown_icon = self.target_icon;
        }
        let g = GridGeometry::new(width, self.shown_icon, lh, cx.theme, self.order.len());
        self.zoom = zoom;
        self.geo = Some(g);
        Some(g)
    }

    fn rebuild(&mut self, p: &Pane, print: Fingerprint, now_ms: u32) {
        let t0 = std::time::Instant::now();
        let mut clave = print.clone();
        clave.filter.pattern.clear();
        if self.base.as_ref().is_none_or(|(k, _)| *k != clave) {
            // Si lo que se ve ahora no tenía texto de filtro y nada más cambió, ya es la base.
            let base = if self.print.as_ref() == Some(&clave) {
                std::mem::take(&mut self.order)
            } else {
                nido_core::sort::sorted(&p.listing.entries, p.visible_without_pattern(), &p.sort)
                    .into_iter()
                    .map(|i| i as u32)
                    .collect()
            };
            self.base = Some((clave, base));
        }
        let base = self.base.as_ref().map(|(_, b)| b.clone()).unwrap_or_default();
        self.order = p.filter_pattern(base);
        self.last_build_cost_ms = t0.elapsed().as_millis().min(u32::MAX as u128) as u32;
        self.print = Some(print);
        self.stale = false;
        self.last_build_ms = Some(now_ms);
        self.hover = None;
        self.find_cursor(p);
        if let Some(g) = &mut self.geo {
            g.count = self.order.len();
        }
    }

    /// Dibuja o prepara; devuelve el `view.scroll` que alinea el estado con lo que se ve, si
    /// hace falta. Ver [`GridView::follow_action`].
    fn fix_scroll(&self, p: &Pane) -> Option<f32> {
        let g = self.geo?;
        if self.viewport_h <= 0.0 {
            return None;
        }
        let target = self.scroll_for(p, &g, self.viewport_h);
        let dy = target - p.scroll;
        (dy.abs() >= 0.5).then_some(dy)
    }

    /// Si el cursor se salió de la vista (o el scroll del estado se pasó del final), el
    /// `view.scroll` relativo que lo corrige. El binario lo despacha después de cada `sync`;
    /// `event` también lo agrega a sus respuestas.
    pub fn follow_action(&self, state: &State) -> Option<(ActionId, ActionArgs)> {
        let p = state.pane(self.pane)?;
        self.fix_scroll(p).map(|dy| self.scroll_action(dy))
    }

    /// ctrl+rueda: el tamaño nuevo a partir del que se está yendo (si anima, su destino).
    fn zoom_wheel(&self, dy: f32, discrete_y: i32, cx: &Cx) -> Response {
        let base = if self.target_icon > 0.0 { self.target_icon } else { return Response::consumed() };
        let factor =
            if discrete_y != 0 { WHEEL_ZOOM.powf(-(discrete_y as f32) / 120.0) } else { (-dy * TOUCH_ZOOM).exp() };
        let size = (base * factor).clamp(GRID_ICON_MIN, GRID_ICON_MAX);
        if (size - base).abs() < 0.25 {
            return Response::consumed();
        }
        let args = ActionArgs::new()
            .with("size", f64::from(size))
            .with("zoom", i64::from(level_for(cx.theme, size)))
            .with("pane", ActionArgs::id_value(self.pane.0));
        Response { actions: vec![(ActionId::new("view.set_icon_size"), args)], consumed: true, ..Default::default() }
    }

    fn scroll_action(&self, dy: f32) -> (ActionId, ActionArgs) {
        (
            ActionId::new("view.scroll"),
            ActionArgs::new().with("dy", dy as f64).with("pane", ActionArgs::id_value(self.pane.0)),
        )
    }

    /// Mueve el cursor en 2D. Devuelve `sel.set { entry }` o, con `extend`, `sel.range { entry }`
    /// (desde el ancla). Sin cursor, parte de la primera entrada. `None` si ya está en el borde
    /// o no hay entradas. Es lo que el binario debe despachar en lugar de `sel.next`/`sel.prev`
    /// cuando el panel está en cuadrícula.
    pub fn move_cursor(&self, state: &State, d: Dir, extend: bool) -> Option<Response> {
        let p = state.pane(self.pane)?;
        let g = self.geo?;
        let to = match self.cursor_index(p) {
            Some(i) => g.neighbor(i, d)?,
            None => 0,
        };
        Some(self.select_action(p, to, extend))
    }

    /// Salta una página hacia abajo o arriba conservando la columna.
    pub fn move_page(&self, state: &State, down: bool, extend: bool) -> Option<Response> {
        let p = state.pane(self.pane)?;
        let g = self.geo?;
        let cur = self.cursor_index(p).unwrap_or(0);
        let step = self.rows_per_page() * g.cols;
        let to = if down { (cur + step).min(g.count.checked_sub(1)?) } else { cur.saturating_sub(step) };
        (to != cur || self.cursor_index(p).is_none()).then(|| self.select_action(p, to, extend))
    }

    fn select_action(&self, p: &Pane, to: usize, extend: bool) -> Response {
        let id = self.entry(p, to).map_or(0, |e| e.id.0);
        let args =
            ActionArgs::new().with("entry", ActionArgs::id_value(id)).with("pane", ActionArgs::id_value(self.pane.0));
        Response::action(ActionId::new(if extend { "sel.range" } else { "sel.set" }), args)
    }

    fn text_for(&mut self, e: &Entry, style: &TextStyle, width: f32, scale: f32, cx: &mut Cx) -> TextLayout {
        let key = (width.to_bits(), style.size.to_bits(), scale.to_bits());
        if key != self.text_key {
            self.texts.clear();
            self.text_key = key;
        }
        let name = e.name_lossy();
        let h = hash_bytes(0, name.as_bytes());
        if let Some(c) = self.texts.get_mut(&e.id)
            && c.name_hash == h
        {
            c.used = self.frame;
            return c.layout.clone();
        }
        let shown = breakable(&name, width, style.size);
        let layout = cx.text.layout(&shown, style, Some(width), scale);
        self.texts.insert(e.id, CachedText { name_hash: h, layout: layout.clone(), used: self.frame });
        layout
    }
}

/// El nombre con oportunidades de corte de línea: después de `-` y `_`, y cada cierto número
/// de caracteres dentro de una palabra más ancha que `width` (si no, un nombre sin espacios
/// como `foto-000272.png` se saldría de la celda en lugar de partirse en dos líneas).
/// Se usa U+200B (espacio de ancho cero), que no se dibuja.
fn breakable(name: &str, width: f32, size: f32) -> String {
    const ZWSP: char = '\u{200B}';
    let per_line = ((width / (size * 0.52)).floor() as usize).max(3);
    let mut out = String::with_capacity(name.len() + 8);
    let mut run = 0usize;
    for ch in name.chars() {
        if ch.is_whitespace() {
            run = 0;
        } else if run >= per_line {
            out.push(ZWSP);
            run = 0;
        }
        out.push(ch);
        run += 1;
        if ch == '-' || ch == '_' {
            out.push(ZWSP);
            run = 0;
        }
    }
    out
}

fn name_size(theme: &Theme, zoom: u8) -> f32 {
    if zoom == 0 { theme.font.size_small } else { theme.font.size }
}

impl Widget for GridView {
    fn animating(&self) -> bool {
        self.anim.is_some() || self.glide.active()
    }

    fn tick(&mut self, now: u32) -> bool {
        let gliding = self.glide.tick(now);
        let Some((from, to, start)) = self.anim else { return gliding };
        let t = (now.wrapping_sub(start) as f32 / ZOOM_ANIM_MS as f32).clamp(0.0, 1.0);
        // Sale rápido y frena al llegar.
        let e = 1.0 - (1.0 - t).powi(3);
        self.shown_icon = from + (to - from) * e;
        if t >= 1.0 {
            self.shown_icon = to;
            self.anim = None;
        }
        self.anim.is_some() || gliding
    }

    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        let s = c.clamp(Size::new(fin(c.max.w, 800.0), fin(c.max.h, 600.0)));
        self.viewport_h = s.h;
        self.update_geometry(s.w, cx);
        s
    }

    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        let colors = &cx.theme.colors;
        canvas.fill_rect(bounds, colors.bg);
        self.viewport_h = bounds.h;
        let state = cx.state;
        let (Some(pane), Some(g)) = (state.pane(self.pane), self.update_geometry(bounds.w, cx)) else { return };
        if self.print.is_none() {
            // Primer cuadro sin `sync` previo.
            self.rebuild(pane, Fingerprint::of(pane), cx.now_ms);
            self.update_geometry(bounds.w, cx);
        }
        let g = self.geo.unwrap_or(g);
        self.frame += 1;
        let scale = canvas.scale();
        let scroll = (self.scroll_for(pane, &g, bounds.h) - self.glide.lag()).max(0.0);
        self.last_scroll = scroll;

        let style = self.name_style(name_size(cx.theme, self.zoom));
        let text_w = (g.cell_w - 8.0).max(8.0);
        // Mientras anima, las miniaturas siguen al tamaño de donde partió (no se piden de nuevo
        // por cada tamaño intermedio).
        let thumb = thumb_px(self.anim.map_or(g.icon, |(from, _, _)| from), scale);
        let icon_px = icon_bucket(g.icon * scale);
        let stack = folders_on(state) && g.icon >= STACK_MIN_ICON;
        let stack_px = thumb_px(self.anim.map_or(g.icon, |(from, _, _)| from) * STACK_FIT, scale);

        // Lo que se ve, y el margen para las miniaturas.
        let vis_rows = g.rows_in(scroll, bounds.h, 0);
        let pre_rows = g.rows_in(scroll, bounds.h, PREFETCH_ROWS);
        let vis = g.indices_of_rows(vis_rows);
        let pre = g.indices_of_rows(pre_rows);

        canvas.clip_push(bounds, 0.0);
        let col = &cx.theme.colors;
        let (fg, hover_bg, accent, dim) = (col.fg, col.hover, col.accent, col.fg_dim);
        let radius = cx.theme.metrics.radius;
        let (radius_small, accent_fg) = (cx.theme.metrics.radius_small, col.accent_fg);
        self.drawn.clear();
        let clip = &state.clipboard;
        let cutting = clip.mode == nido_core::state::ClipMode::Cut && !clip.paths.is_empty();
        for i in vis.clone() {
            let Some(e) = self.entry(pane, i) else { continue };
            let cell = g.cell(i).translate(bounds.x, bounds.y - scroll);
            let selected = pane.selection.ids.contains(&e.id);
            let is_cursor = pane.cursor == Some(e.id);
            // Icono o miniatura.
            let ibox = Rect::new(cell.x + (cell.w - g.icon) / 2.0, cell.y + CELL_PAD, g.icon, g.icon);
            // Como en Finder: lo seleccionado lleva un halo suave tras el icono y el nombre en
            // una pastilla del acento; el hover, solo el halo.
            let halo = ibox.inset(-CELL_PAD * 0.75);
            let slots = cx.theme.effects.slots;
            if slots {
                crate::core::effects::slot(canvas, ibox.inset(-CELL_PAD * 0.65), selected, cx.theme);
            } else if selected {
                // Neutro, como en la maqueta: el color va en la pastilla del nombre.
                canvas.fill_rounded(halo, radius, fg.with_alpha(28));
                crate::core::effects::gloss(canvas, halo, radius, cx.theme);
            } else if self.hover == Some(i) {
                // Toda la celda: también marca la carpeta donde se va a soltar un arrastre.
                canvas.fill_rounded(cell.inset(1.0), radius, hover_bg);
            }
            if is_cursor && !selected {
                canvas.stroke_rounded(halo, radius, 1.5, accent);
            }
            // Lo cortado (ctrl+x) se ve atenuado hasta que se pega.
            let cut = cutting && clip.paths.contains(&e.path);
            let opacity = if cut {
                0.45
            } else if e.hidden {
                0.55
            } else {
                1.0
            };
            let img = if thumbable(e) { any_thumb(cx, &e.path, thumb) } else { None };
            // Una carpeta con color propio se dibuja aunque se use el tema de iconos.
            let page = img.is_none()
                && (cx.state.config.general.icon_style == nido_core::config::IconStyle::Nido
                    || (e.is_dir_like() && cx.state.folder_color_of(&e.path).is_some()));
            let img = match img {
                Some(t) => Some(t),
                None if page => None,
                None => guess_mime(e).and_then(|m| cx.icons.for_mime(m, icon_px)),
            };
            if page {
                if e.is_dir_like() {
                    let c = crate::fileicon::folder_color(cx, &e.path);
                    crate::fileicon::paint_folder(canvas, ibox, c, opacity, cx.theme);
                } else {
                    crate::fileicon::paint_page(canvas, ibox, e, opacity, cx);
                }
            }
            match img {
                Some(im) => {
                    let h = canvas.upload(&im);
                    // Esquinas redondeadas, como las miniaturas de Finder.
                    let rad = (ibox.w * 0.06).clamp(3.0, 8.0);
                    canvas.image_rounded(&h, ibox, ImgFilter::Smooth, opacity, rad);
                    self.drawn.push((e.id, im));
                }
                None if page => {}
                None => {
                    // Sin tema de iconos: un bloque con el color del tipo.
                    let base = if e.is_dir_like() { accent } else { dim };
                    let b = ibox.inset(g.icon * 0.12);
                    canvas.fill_rounded(b, radius, base.with_alpha((255.0 * opacity * 0.5) as u8));
                }
            }
            if stack
                && e.is_dir_like()
                && let Some(imgs) = cx.thumbs.folder(&e.path, e.mtime)
            {
                let photos: Vec<SharedImage> = imgs.iter().filter_map(|p| any_thumb(cx, p, stack_px)).collect();
                paint_stack(canvas, ibox, &photos, opacity);
            }

            // Nombre.
            let t = self.text_for(e, &style, text_w, scale, cx);
            let tx = cell.x + (cell.w - text_w) / 2.0;
            let ty = ibox.bottom() + ICON_GAP;
            if selected && let Some((x0, _, x1, _)) = t.ink() {
                let pill = Rect::new(tx + x0, ty - 1.0, x1 - x0, t.size.h + 2.0);
                canvas.fill_rounded(pill, radius_small.min(pill.h / 2.0), accent);
                crate::core::effects::gloss_with(canvas, pill, radius_small.min(pill.h / 2.0), cx.theme, 0.35);
            }
            let c: Color = if selected { accent_fg } else { fg };
            let c = if cut { cx.theme.dimmed(c) } else { c };
            canvas.text(&t, Point::new(tx, ty), c);
        }

        // Miniaturas del margen (arriba y abajo de lo visible) y de lo visible que falta.
        let mut keep: HashSet<(EntryId, u32)> = HashSet::new();
        if self.anim.is_none() {
            self.folder_imgs.clear();
        }
        for i in pre {
            if self.anim.is_some() {
                // Se piden al terminar, ya con el tamaño final.
                keep = std::mem::take(&mut self.requested);
                break;
            }
            let Some(e) = self.entry(pane, i) else { continue };
            if stack && e.is_dir_like() {
                if let Some(imgs) = cx.thumbs.folder(&e.path, e.mtime) {
                    for p in imgs.iter() {
                        if any_thumb(cx, p, stack_px).is_none() {
                            cx.thumbs.want(p, stack_px);
                        }
                        self.folder_imgs.push(p.clone());
                    }
                }
                continue;
            }
            if !thumbable(e) {
                continue;
            }
            let k = (e.id, thumb);
            if self.requested.contains(&k) {
                keep.insert(k);
            } else if cx.thumbs.get(&e.path, thumb).is_none() {
                cx.thumbs.want(&e.path, thumb);
                self.wants_sent += 1;
                keep.insert(k);
            }
        }
        // Lo que salió de la ventana se olvida: si vuelve y no llegó, se pide otra vez.
        self.requested = keep;

        if self.order.is_empty() {
            // Sin celdas: el mismo aviso que la lista (cargando, no existe, vacía…).
            let msg = crate::list::status_message(pane);
            let st = self.name_style(name_size(cx.theme, 1));
            let t = cx.text.layout(&msg, &st, Some((bounds.w - 32.0).max(1.0)), scale);
            let p = Point::new(bounds.x + (bounds.w - t.size.w) / 2.0, bounds.y + (bounds.h - t.size.h) / 3.0);
            canvas.text(&t, p, dim);
        }
        canvas.clip_pop();
        let wide = self.bar_hot || self.bar_drag.is_some();
        crate::scrollbar::paint(canvas, bounds, g.content_height(), scroll, cx.theme, wide);

        // Caché de textos acotada: suelta lo que no se usó en este cuadro.
        if self.texts.len() > TEXT_CACHE_MAX {
            let f = self.frame;
            self.texts.retain(|_, c| c.used == f);
        }
    }

    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        let UiEvent::Pointer { kind, pos, mods, .. } = ev else {
            if let UiEvent::Resize(_) | UiEvent::Scale(_) = ev {
                return Response { relayout: true, ..Default::default() };
            }
            return Response::default();
        };
        let Some(p) = cx.state.pane(self.pane) else { return Response::default() };
        if !matches!(p.view, ViewMode::Grid { .. }) {
            return Response::default();
        }
        // La barra de desplazamiento: agarrarla y arrastrar, o un clic en el recorrido salta ahí.
        if let Some(g) = self.geo_for(bounds.w) {
            let scroll = self.scroll_for(p, &g, bounds.h);
            let bar = crate::scrollbar::geo(bounds, g.content_height(), scroll);
            let in_zone = crate::scrollbar::in_zone(bounds, *pos, bar);
            let to_scroll = |grab: f32, b: crate::scrollbar::Bar| {
                crate::scrollbar::scroll_at(b, grab, pos.y, g.max_scroll(bounds.h))
            };
            match kind {
                PointerKind::Down(nido_core::input::Button::Left) if in_zone => {
                    let Some(b) = bar else { return Response::default() };
                    let grab = crate::scrollbar::grab(b, pos.y);
                    self.bar_drag = Some(grab);
                    let step = to_scroll(grab, b) - p.scroll;
                    let mut r = Response { damage: Some(bounds), consumed: true, ..Default::default() };
                    if step.abs() >= 0.01 {
                        r.actions.push(self.scroll_action(step));
                    }
                    return r;
                }
                PointerKind::Move if self.bar_drag.is_some() => {
                    let (Some(grab), Some(b)) = (self.bar_drag, bar) else { return Response::consumed() };
                    let step = to_scroll(grab, b) - p.scroll;
                    if step.abs() < 0.01 {
                        return Response::consumed();
                    }
                    let (id, args) = self.scroll_action(step);
                    return Response {
                        actions: vec![(id, args)],
                        damage: Some(bounds),
                        consumed: true,
                        ..Default::default()
                    };
                }
                PointerKind::Up(nido_core::input::Button::Left) if self.bar_drag.is_some() => {
                    self.bar_drag = None;
                    self.bar_hot = in_zone;
                    return Response { damage: Some(bounds), consumed: true, ..Default::default() };
                }
                PointerKind::Move | PointerKind::Enter | PointerKind::Leave => {
                    let hot = in_zone && !matches!(kind, PointerKind::Leave);
                    if hot != self.bar_hot {
                        self.bar_hot = hot;
                        let strip = crate::scrollbar::strip(bounds);
                        if hot {
                            // Sin hover de celdas mientras se está sobre la barra.
                            return Response { damage: Some(strip), consumed: true, ..Default::default() };
                        }
                        // Salió de la barra: se redibuja angosta, y el hover de celdas sigue abajo.
                        self.hover = None;
                        return Response { damage: Some(bounds), ..Default::default() };
                    }
                    if hot {
                        return Response::consumed();
                    }
                }
                _ => {}
            }
        }
        match kind {
            PointerKind::Move | PointerKind::Enter => {
                let new = self.index_at(*pos, bounds, p);
                if new == self.hover {
                    return Response::default();
                }
                let (old, g) = (self.hover, self.geo);
                self.hover = new;
                let s = g.map_or(0.0, |g| self.scroll_for(p, &g, bounds.h));
                let mut damage: Option<Rect> = None;
                for i in [old, new].into_iter().flatten() {
                    if let Some(g) = g {
                        let r = g.cell(i).translate(bounds.x, bounds.y - s);
                        damage = Some(damage.map_or(r, |d| d.union(&r)));
                    }
                }
                Response { damage, ..Default::default() }
            }
            PointerKind::Leave => match self.hover.take() {
                Some(_) => Response { damage: Some(bounds), ..Default::default() },
                None => Response::default(),
            },
            PointerKind::Scroll { dy, discrete_y, .. } => {
                if !bounds.contains(*pos) {
                    return Response::default();
                }
                if mods.contains(Mods::CTRL) {
                    return self.zoom_wheel(*dy, *discrete_y, cx);
                }
                let Some(g) = self.geo_for(bounds.w) else { return Response::default() };
                // Con rueda manda el paso; con touchpad, el desplazamiento continuo.
                let delta = if *discrete_y != 0 { *discrete_y as f32 / 120.0 * WHEEL_STEP } else { *dy * TOUCH_FACTOR }
                    * crate::scroll_speed(cx);
                let cur = p.scroll.clamp(0.0, g.max_scroll(bounds.h));
                let to = (cur + delta).clamp(0.0, g.max_scroll(bounds.h));
                let step = to - p.scroll;
                if step.abs() < 0.01 {
                    return Response::consumed();
                }
                if *discrete_y != 0 {
                    self.glide.push(to - cur, cx.now_ms);
                } else {
                    self.glide.stop();
                }
                let (id, args) = self.scroll_action(step);
                Response { actions: vec![(id, args)], damage: Some(bounds), consumed: true, ..Default::default() }
            }
            // Los clics son de la selección con mouse (W2-4).
            PointerKind::Down(_) | PointerKind::Up(_) => Response::default(),
        }
    }

    fn hit(&self, p: Point, bounds: Rect) -> Option<HitTarget> {
        if !bounds.contains(p) || self.geo.is_none() {
            return None;
        }
        // Sin el estado no se conoce el scroll exacto: se usa el último dibujado.
        let g = self.geo_for(bounds.w)?;
        let local = Point::new(p.x - bounds.x, p.y - bounds.y + self.last_scroll);
        Some(if g.index_at(local).is_some() { HitTarget::Entry } else { HitTarget::Empty })
    }

    fn input_context(&self) -> InputContext {
        InputContext::List
    }

    fn sync(&mut self, state: &State, cx: &mut Cx) -> bool {
        let Some(p) = state.pane(self.pane) else { return false };
        let mut relayout = false;
        let (zoom, icon) = match &p.view {
            ViewMode::Grid { zoom, icon } => (*zoom, *icon),
            ViewMode::List { .. } => return false,
        };
        if zoom != self.zoom {
            self.zoom = zoom;
            relayout = true;
        }
        let target = grid_icon_of(cx.theme, zoom, icon);
        if target != self.target_icon {
            if self.shown_icon > 0.0 {
                self.anim = Some((self.shown_icon, target, cx.now_ms));
            } else {
                self.shown_icon = target;
            }
            self.target_icon = target;
            relayout = true;
        }
        let print = Fingerprint::of(p);
        if self.print.as_ref() != Some(&print) {
            // Otro contenido (otra carpeta, otra lista): nada que alcanzar.
            self.glide.stop();
            let throttled = print.loading
                && self.print.is_some()
                && self.last_build_ms.is_some_and(|t| {
                    let min = REBUILD_MIN_MS.max(self.last_build_cost_ms.saturating_mul(REBUILD_COST_FACTOR));
                    cx.now_ms.wrapping_sub(t) < min
                });
            if throttled {
                self.stale = true;
            } else {
                let before = self.order.len();
                self.rebuild(p, print, cx.now_ms);
                relayout |= before != self.order.len();
            }
        }
        if p.cursor != self.cursor_seen {
            self.cursor_seen = p.cursor;
            self.find_cursor(p);
            self.follow = p.cursor.is_some();
            self.follow_scroll = p.scroll;
        } else if self.follow && (p.scroll != self.follow_scroll || self.fix_scroll(p).is_none()) {
            // Ya se aplicó el seguimiento, o el usuario movió el scroll (p. ej. con la rueda):
            // desde ahora manda `Pane::scroll`, aunque el cursor quede fuera de la vista.
            self.follow = false;
        }
        relayout
    }
}

#[cfg(test)]
mod tests;
