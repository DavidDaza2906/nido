//! Vista de **lista** virtualizada de un panel (W2-2).
//!
//! [`ListView`] pinta un [`Pane`] como una tabla: un encabezado con las columnas de
//! `Pane::view` (o `layout.toml` → `list_columns`) y debajo solo las filas visibles. Con
//! 100 000 entradas, un cuadro cuesta lo mismo que con 40.
//!
//! - **Caché por entrada** (PLAN.md §2.1): cada fila guarda los layouts de texto de sus celdas
//!   la primera vez que se ve; hacer scroll no vuelve a dar forma a nada. La caché se
//!   invalida en [`Widget::sync`] (generación nueva del listado, columnas distintas) y fila por
//!   fila cuando cambia la entrada (firma de nombre, tamaño, fecha, MIME…).
//! - **Nunca escribe el estado.** Ordenar al clic en el encabezado devuelve `view.sort` /
//!   `view.sort_desc`; la rueda devuelve `view.scroll { dy }` para que `Pane::scroll` siga a
//!   la vista. Los clics sobre filas no se consumen: son de la selección con mouse (W2-4), que
//!   puede usar [`ListView::entry_at`] y [`ListView::entries_in_rect`].
//! - Estado efímero propio: el desplazamiento visible, el hover, el arrastre del borde de una
//!   columna y los anchos que dejó ese arrastre ([`ListView::column_widths`]). No hay acción
//!   integrada para persistir anchos de columna: ver `rfcs/0002-W2-2-lista.md`.
//! - El scroll sigue al cursor (`Pane::cursor`): si el cursor cambia y queda fuera de la vista,
//!   `sync` desplaza lo justo para mostrarlo.

pub(crate) mod format;

use crate::{Constraints, Cx, PlatformRequest, Response, Widget};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::entry::{Entry, EntryKind};
use nido_core::geom::{Point, Rect, Size};
use nido_core::i18n::tr;
use nido_core::ids::{ColumnId, EntryId, PaneId};
use nido_core::image::SharedImage;
use nido_core::input::{Button, HitTarget, Mods, PointerKind, UiEvent};
use nido_core::sort::{self, Sort, SortKey};
use nido_core::state::{Filter, ListStatus, Pane, State, ViewMode};
use nido_px::{Align, Canvas, Filter as ImgFilter, Overflow, TextLayout, TextStyle, Weight};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

pub use format::{kind_cell, mime_label, perms_cell, size as human_size};

/// Ancho mínimo de una columna al arrastrar su borde.
pub const MIN_COLUMN_WIDTH: f32 = 40.0;
/// Ancho mínimo de una columna flexible (`width = 0`).
const MIN_FLEX_WIDTH: f32 = 120.0;
/// Distancia al borde de una columna (a cada lado) en la que se agarra para redimensionar.
const GRAB: f32 = 4.0;
/// Filas de la caché antes de soltar las que quedan lejos de la vista.
const ROW_CACHE_MAX: usize = 8192;
/// Pasos de rueda: un paso (120) mueve tantas filas.
const WHEEL_ROWS: f32 = 4.0;
/// El touchpad avanza un poco más que el dedo (1:1 se sentía lento).
const TOUCH_FACTOR: f32 = 1.6;

/// Una columna como la ve la lista, antes de repartir el ancho.
#[derive(Clone, Debug, PartialEq)]
struct Spec {
    id: ColumnId,
    title: String,
    /// Ancho pedido; 0 = flexible.
    width: f32,
    kind: ColKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColKind {
    Name,
    Size,
    Mtime,
    Kind,
    Perms,
    Plugin,
}

impl ColKind {
    fn of(id: &ColumnId) -> ColKind {
        match id.0.as_str() {
            "name" => ColKind::Name,
            "size" => ColKind::Size,
            "mtime" => ColKind::Mtime,
            "kind" => ColKind::Kind,
            "perms" => ColKind::Perms,
            _ => ColKind::Plugin,
        }
    }

    fn title(self) -> &'static str {
        match self {
            ColKind::Name => tr("Name"),
            ColKind::Size => tr("Size"),
            ColKind::Mtime => tr("Modified"),
            ColKind::Kind => tr("Kind"),
            ColKind::Perms => tr("Permissions"),
            ColKind::Plugin => "",
        }
    }

    /// Se alinea a la derecha (números).
    fn align_end(self) -> bool {
        self == ColKind::Size
    }
}

/// Una columna ya ubicada: `x` relativo al borde izquierdo de la vista.
#[derive(Clone, Debug, PartialEq)]
struct Placed {
    x: f32,
    w: f32,
}

/// La clave de orden de una columna, si se puede ordenar por ella.
fn sort_key(id: &ColumnId) -> Option<(SortKey, String)> {
    match ColKind::of(id) {
        ColKind::Name => Some((SortKey::Name, "name".into())),
        ColKind::Size => Some((SortKey::Size, "size".into())),
        ColKind::Mtime => Some((SortKey::Mtime, "mtime".into())),
        ColKind::Kind => Some((SortKey::Kind, "kind".into())),
        ColKind::Perms => None,
        ColKind::Plugin => Some((SortKey::Column(id.clone()), id.0.clone())),
    }
}

/// Texto ya con forma, y el ancho máximo con el que se calculó.
#[derive(Clone, Debug)]
struct Cell {
    text: TextLayout,
    max: f32,
}

/// Una celda de la caché de una fila.
#[derive(Clone, Debug)]
enum Slot {
    /// Todavía no se calculó.
    Pending,
    /// La entrada no tiene valor en esta columna (una carpeta en «Tamaño»).
    Empty,
    Text(Cell),
}

/// Lo cacheado de una fila (PLAN.md §2.1: se da forma una sola vez por entrada).
#[derive(Clone, Debug)]
struct RowCache {
    sig: u64,
    /// Una celda por columna.
    cells: Vec<Slot>,
    /// Qué icono va (`m:<mime>` o `n:<nombre>`).
    icon: String,
    /// Es imagen o vídeo: se busca miniatura.
    thumb: bool,
}

/// Arrastre del borde derecho de una columna.
#[derive(Clone, Debug, PartialEq)]
struct Drag {
    col: usize,
    start_x: f32,
    start_w: f32,
}

/// Lo que define el orden visible: si no cambia, no se vuelve a ordenar.
#[derive(Clone, Debug, PartialEq)]
struct OrderKey {
    /// [`Listing::revision`](nido_core::state::Listing::revision) con que se armó.
    acc: u64,
    len: usize,
    sort: Sort,
    filter: Filter,
}

/// La vista de lista de un panel.
/// Lo que se muestra en un panel sin filas (lista y cuadrícula): cargando, carpeta que no
/// existe o no se puede abrir, vacía o sin coincidencias con el filtro.
pub fn status_message(pane: &Pane) -> String {
    use nido_core::error::FsError;
    match &pane.listing.status {
        ListStatus::Loading => tr("Loading…").to_string(),
        ListStatus::Error(FsError::NotFound(p)) => format!("{}\n{}", tr("Folder not found"), p.display()),
        ListStatus::Error(FsError::PermissionDenied(p)) => {
            format!("{}\n{}", tr("You don't have permission to open this folder"), p.display())
        }
        ListStatus::Error(FsError::NotADirectory(p)) => format!("{}\n{}", tr("Not a folder"), p.display()),
        ListStatus::Error(e) => format!("{}\n{e}", tr("Couldn't open the folder")),
        ListStatus::Ready if pane.listing.entries.is_empty() => tr("Empty folder").to_string(),
        ListStatus::Ready => tr("Nothing matches the filter").to_string(),
    }
}

pub struct ListView {
    pane: PaneId,
    size: Size,
    row_h: f32,
    specs: Vec<Spec>,
    /// Anchos que dejó el usuario arrastrando bordes (efímero hasta que exista una acción para
    /// persistirlos).
    widths: HashMap<ColumnId, f32>,
    // Orden visible.
    order: Vec<usize>,
    ids: Vec<EntryId>,
    order_key: Option<OrderKey>,
    /// El orden sin el texto del filtro y su clave (con el texto vacío): cada tecla del filtro
    /// solo filtra esto, sin volver a ordenar.
    base: Option<(OrderKey, Vec<usize>)>,
    generation: Option<u64>,
    // Scroll.
    scroll: f32,
    /// Lo dibujado alcanzando a la rueda.
    glide: crate::glide::Glide,
    /// El último `Pane::scroll` visto en `sync`.
    state_scroll: f32,
    /// A dónde pedimos llevar `Pane::scroll` con cada `view.scroll` que todavía no llegó, en
    /// orden.
    sent: Vec<f32>,
    last_cursor: Option<EntryId>,
    // Cachés.
    rows: HashMap<EntryId, RowCache>,
    /// Escala y métricas del tema con que se dio forma a la caché (si cambian, se suelta).
    cache_key: [u32; 4],
    icons: HashMap<String, Option<SharedImage>>,
    /// La imagen con que se pintó cada fila visible en el último cuadro (icono del arrastre).
    drawn: Vec<(EntryId, SharedImage)>,
    titles: HashMap<(usize, u32), Option<TextLayout>>,
    // Interacción.
    hover: Option<usize>,
    on_border: bool,
    drag: Option<Drag>,
    press: Option<usize>,
    /// Arrastrando la barra de desplazamiento: dónde se la agarró (desde su borde de arriba).
    bar_drag: Option<f32>,
    /// El puntero está sobre la barra (se dibuja más ancha).
    bar_hot: bool,
    // Contadores para tests y mediciones.
    shaped: u64,
}

impl ListView {
    /// La imagen con que se pintó `id` en el último cuadro, si estaba a la vista.
    pub fn image_of(&self, id: EntryId) -> Option<SharedImage> {
        self.drawn.iter().find(|(e, _)| *e == id).map(|(_, i)| i.clone())
    }

    pub fn new(pane: PaneId) -> Self {
        ListView {
            pane,
            size: Size::default(),
            row_h: 28.0,
            specs: vec![],
            widths: HashMap::new(),
            order: vec![],
            ids: vec![],
            order_key: None,
            base: None,
            generation: None,
            scroll: 0.0,
            glide: crate::glide::Glide::default(),
            state_scroll: 0.0,
            sent: vec![],
            last_cursor: None,
            rows: HashMap::new(),
            cache_key: [0; 4],
            icons: HashMap::new(),
            titles: HashMap::new(),
            hover: None,
            on_border: false,
            drag: None,
            press: None,
            bar_drag: None,
            bar_hot: false,
            shaped: 0,
            drawn: Vec::new(),
        }
    }

    /// El panel que muestra.
    pub fn pane(&self) -> PaneId {
        self.pane
    }

    /// Desplazamiento vertical visible (lógico). Puede ir por delante de `Pane::scroll` hasta
    /// que se despache el `view.scroll` que devolvió la vista.
    pub fn scroll(&self) -> f32 {
        self.scroll
    }

    /// Los ids en el orden visible (filtro y orden ya aplicados), para rangos con shift+clic.
    pub fn order(&self) -> &[EntryId] {
        &self.ids
    }

    /// Cuántas filas enteras caben (para página arriba/abajo).
    pub fn visible_rows(&self) -> usize {
        (self.body_h() / self.row_h).floor().max(1.0) as usize
    }

    /// Alto del encabezado (lógico).
    pub fn header_height(&self) -> f32 {
        self.row_h
    }

    /// El ancho efectivo de cada columna, en orden. Lo que el binario persistiría en
    /// `layout.toml` si hubiera una acción para eso (RFC 0001-W2-2).
    pub fn column_widths(&self) -> Vec<(ColumnId, f32)> {
        let placed = self.place(self.size.w);
        self.specs.iter().zip(placed).map(|(s, p)| (s.id.clone(), p.w)).collect()
    }

    /// La entrada bajo `p` (posición de la ventana), si hay.
    pub fn entry_at(&self, p: Point, bounds: Rect) -> Option<EntryId> {
        let i = self.row_at(p, bounds)?;
        self.ids.get(i).copied()
    }

    /// Las entradas cuyas filas toca `r` (rectángulo elástico, en coordenadas de la ventana).
    pub fn entries_in_rect(&self, r: Rect, bounds: Rect) -> Vec<EntryId> {
        let body = self.body(bounds);
        let r = r.intersection(&Rect::new(body.x, f32::MIN / 4.0, body.w, f32::MAX / 2.0));
        if r.is_empty() || self.ids.is_empty() {
            return vec![];
        }
        let top = r.y - body.y + self.scroll;
        let bottom = r.bottom() - body.y + self.scroll;
        let first = (top / self.row_h).floor().max(0.0) as usize;
        let last = ((bottom / self.row_h).ceil().max(0.0) as usize).min(self.ids.len());
        self.ids.get(first..last).map(<[EntryId]>::to_vec).unwrap_or_default()
    }

    /// El rectángulo de la fila de `id` (coordenadas de la ventana), aunque esté fuera de la
    /// vista.
    pub fn row_rect(&self, id: EntryId, bounds: Rect) -> Option<Rect> {
        let i = self.ids.iter().position(|&x| x == id)?;
        Some(self.row_rect_at(i, bounds))
    }

    /// El `view.scroll` que lleva `Pane::scroll` a lo que muestra la vista, si difieren (por
    /// ejemplo después de seguir al cursor). El binario puede despacharlo cuando quiera
    /// persistir el desplazamiento; la rueda ya lo devuelve sola.
    pub fn scroll_action(&self) -> Option<(ActionId, ActionArgs)> {
        let dy = self.scroll - self.expected_state_scroll();
        (dy.abs() > 0.01).then(|| self.scroll_args(dy))
    }

    /// Lo que valdrá `Pane::scroll` cuando se despache lo ya pedido.
    fn expected_state_scroll(&self) -> f32 {
        self.sent.last().copied().unwrap_or(self.state_scroll)
    }

    fn scroll_args(&self, dy: f32) -> (ActionId, ActionArgs) {
        (ActionId::new("view.scroll"), self.pane_args().with("dy", dy as f64))
    }

    fn pane_args(&self) -> ActionArgs {
        ActionArgs::new().with("pane", ActionArgs::id_value(self.pane.0))
    }

    fn body_h(&self) -> f32 {
        (self.size.h - self.row_h).max(0.0)
    }

    fn header(&self, b: Rect) -> Rect {
        Rect::new(b.x, b.y, b.w, self.row_h.min(b.h))
    }

    fn body(&self, b: Rect) -> Rect {
        let h = self.row_h.min(b.h);
        Rect::new(b.x, b.y + h, b.w, (b.h - h).max(0.0))
    }

    fn max_scroll(&self) -> f32 {
        (self.ids.len() as f32 * self.row_h - self.body_h()).max(0.0)
    }

    fn clamp_scroll(&mut self) {
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
    }

    fn row_rect_at(&self, i: usize, bounds: Rect) -> Rect {
        let body = self.body(bounds);
        Rect::new(body.x, body.y + i as f32 * self.row_h - self.scroll, body.w, self.row_h)
    }

    /// La fila (índice en el orden visible, puede pasarse del final) bajo `p`.
    fn row_index_at(&self, p: Point, bounds: Rect) -> Option<usize> {
        let body = self.body(bounds);
        if !body.contains(p) {
            return None;
        }
        Some(((p.y - body.y + self.scroll) / self.row_h).floor().max(0.0) as usize)
    }

    fn row_at(&self, p: Point, bounds: Rect) -> Option<usize> {
        self.row_index_at(p, bounds).filter(|&i| i < self.ids.len())
    }

    /// Reparte el ancho entre las columnas.
    fn place(&self, total: f32) -> Vec<Placed> {
        let ws: Vec<Option<f32>> =
            self.specs.iter().map(|s| self.widths.get(&s.id).copied().or((s.width > 0.0).then_some(s.width))).collect();
        let fixed: f32 = ws.iter().flatten().sum();
        let flex = ws.iter().filter(|w| w.is_none()).count();
        let each = if flex > 0 { ((total - fixed) / flex as f32).max(MIN_FLEX_WIDTH) } else { 0.0 };
        let mut x = 0.0;
        ws.iter()
            .map(|w| {
                let w = w.unwrap_or(each);
                let p = Placed { x, w };
                x += w;
                p
            })
            .collect()
    }

    /// El borde de columna bajo `p` (índice de la columna a su izquierda).
    fn border_at(&self, p: Point, bounds: Rect) -> Option<usize> {
        if !self.header(bounds).contains(p) {
            return None;
        }
        let placed = self.place(bounds.w);
        placed.iter().enumerate().rev().find(|(_, c)| (p.x - (bounds.x + c.x + c.w)).abs() <= GRAB).map(|(i, _)| i)
    }

    fn column_at(&self, p: Point, bounds: Rect) -> Option<usize> {
        if !self.header(bounds).contains(p) {
            return None;
        }
        let x = p.x - bounds.x;
        self.place(bounds.w).iter().position(|c| x >= c.x && x < c.x + c.w)
    }

    /// Lee las columnas del panel (o de `layout.toml`) y les pone título.
    fn resolve_specs(pane: &Pane, cx: &mut Cx) -> Vec<Spec> {
        let cols = match &pane.view {
            ViewMode::List { columns } if !columns.is_empty() => columns.clone(),
            _ => cx.layout.list_columns.clone(),
        };
        let plugin_cols =
            if cols.iter().any(|c| ColKind::of(&c.id) == ColKind::Plugin) { cx.plugins.columns() } else { vec![] };
        cols.into_iter()
            .map(|c| {
                let kind = ColKind::of(&c.id);
                let (title, width) = match kind {
                    ColKind::Plugin => match plugin_cols.iter().find(|p| p.id == c.id) {
                        Some(p) => (p.title.clone(), if c.width > 0.0 { c.width } else { p.width }),
                        None => (c.id.0.rsplit('.').next().unwrap_or(&c.id.0).to_string(), c.width),
                    },
                    k => (k.title().to_string(), c.width),
                };
                Spec { id: c.id, title, width, kind }
            })
            .collect()
    }

    /// Vuelve a calcular el orden visible si cambió algo que lo afecta.
    ///
    /// Ordenar 100 000 nombres con orden natural cuesta ~250 ms, y el listado llega en tandas
    /// de 512: reordenar todo en cada tanda trabaría la UI. Por eso:
    /// - si solo se **agregaron** entradas al final (listado progresivo), se ordenan las nuevas
    ///   y se intercalan con búsqueda binaria;
    /// - si cambió otra cosa con el mismo orden y filtro (el watcher), se reordena partiendo del
    ///   orden anterior, que ya está casi ordenado (el sort estable lo aprovecha);
    /// - si cambió el orden, el filtro o es una columna de plugin, se ordena todo.
    fn update_order(&mut self, pane: &Pane, cx: &mut Cx) -> bool {
        let entries = &pane.listing.entries;
        let n = entries.len();
        // La revisión del listado en vez de recorrer todas las entradas en cada `sync` (con un
        // millón, recorrerlas en cada tanda del listado era cuadrático).
        let acc = pane.listing.revision();
        let key = OrderKey { acc, len: n, sort: pane.sort.clone(), filter: pane.filter.clone() };
        if self.order_key.as_ref() == Some(&key) {
            return false;
        }
        let sort = &pane.sort;
        let prev = self.order_key.take();
        let same_view = prev.as_ref().is_some_and(|p| p.sort == key.sort && p.filter == key.filter)
            && !matches!(sort.key, SortKey::Column(_));
        let appended = same_view && prev.as_ref().is_some_and(|p| p.len < n && pane.listing.only_appended_since(p.acc));
        // Solo cambió el texto del filtro: se filtra el orden sin texto (la base), sin ordenar.
        let only_text = !matches!(sort.key, SortKey::Column(_))
            && prev.as_ref().is_some_and(|p| {
                p.acc == key.acc
                    && p.len == key.len
                    && p.sort == key.sort
                    && p.filter.show_hidden == key.filter.show_hidden
                    && p.filter.globs == key.filter.globs
                    && p.filter.pattern != key.filter.pattern
            });
        self.order = if only_text {
            let mut base_key = key.clone();
            base_key.filter.pattern.clear();
            if self.base.as_ref().is_none_or(|(k, _)| *k != base_key) {
                let b = if prev.as_ref().is_some_and(|p| p.filter.pattern.is_empty()) {
                    std::mem::take(&mut self.order)
                } else {
                    sort::sorted(entries, pane.visible_without_pattern(), sort)
                };
                self.base = Some((base_key, b));
            }
            pane.filter_pattern(self.base.as_ref().map(|(_, b)| b.clone()).unwrap_or_default())
        } else if appended {
            let from = prev.as_ref().map_or(0, |p| p.len);
            let new: Vec<usize> = pane.visible_unsorted().into_iter().filter(|&i| i >= from).collect();
            let new = sort::sorted(entries, new, sort);
            merge_sorted(entries, sort, &self.order, &new)
        } else if same_view && !self.ids.is_empty() {
            let vis = pane.visible_unsorted();
            let pos: HashMap<EntryId, usize> = entries.iter().enumerate().map(|(i, e)| (e.id, i)).collect();
            let mut pending = vec![false; n];
            for &i in &vis {
                pending[i] = true;
            }
            let mut hint = Vec::with_capacity(vis.len());
            for id in &self.ids {
                if let Some(&i) = pos.get(id)
                    && std::mem::take(&mut pending[i])
                {
                    hint.push(i);
                }
            }
            hint.extend(vis.into_iter().filter(|&i| pending[i]));
            sort::sorted(entries, hint, sort)
        } else {
            let idx = pane.visible_unsorted();
            match &sort.key {
                SortKey::Column(col) => {
                    let mut vals: Vec<Option<String>> = vec![None; n];
                    for &i in &idx {
                        vals[i] = cx.plugins.column_value(col, &entries[i]);
                    }
                    let f = |i: usize| vals[i].clone();
                    sort::sorted_with(entries, idx, sort, Some(&f))
                }
                _ => sort::sorted(entries, idx, sort),
            }
        };
        self.ids = self.order.iter().map(|&i| entries[i].id).collect();
        self.order_key = Some(key);
        if self.hover.is_some_and(|h| h >= self.ids.len()) {
            self.hover = None;
        }
        true
    }

    /// Desplaza lo justo para que se vea la fila de `id`. Devuelve si se movió.
    fn ensure_visible(&mut self, i: usize) -> bool {
        let body = self.body_h();
        if body <= 0.0 {
            return false;
        }
        let top = i as f32 * self.row_h;
        let before = self.scroll;
        if top < self.scroll {
            self.scroll = top;
        } else if top + self.row_h > self.scroll + body {
            self.scroll = top + self.row_h - body;
        }
        self.clamp_scroll();
        (self.scroll - before).abs() > 0.01
    }

    /// Suelta la caché si se pasó del límite, conservando lo que está cerca de la vista.
    fn trim_cache(&mut self, first: usize, last: usize) {
        if self.rows.len() <= ROW_CACHE_MAX {
            return;
        }
        let span = (last - first).max(1) * 4;
        let lo = first.saturating_sub(span);
        let hi = (last + span).min(self.ids.len());
        let keep: HashSet<EntryId> = self.ids[lo..hi].iter().copied().collect();
        self.rows.retain(|id, _| keep.contains(id));
    }

    fn name_style(cx: &Cx) -> TextStyle {
        TextStyle {
            family: Arc::from(""),
            size: cx.theme.font.size,
            weight: Weight::REGULAR,
            italic: false,
            align: Align::Start,
            overflow: Overflow::EllipsisMiddle,
            max_lines: 1,
        }
    }

    fn small_style(cx: &Cx) -> TextStyle {
        TextStyle { size: cx.theme.font.size_small, overflow: Overflow::EllipsisEnd, ..Self::name_style(cx) }
    }

    /// Asegura la caché de la fila de `e` con los anchos actuales. Solo da forma a lo que falta
    /// o a lo que ya no entra (o que se cortó y ahora tiene otro ancho).
    fn ensure_row(&mut self, e: &Entry, placed: &[Placed], scale: f32, cx: &mut Cx) {
        let sig = entry_sig(e);
        let n = self.specs.len();
        let stale = self.rows.get(&e.id).is_none_or(|r| r.sig != sig || r.cells.len() != n);
        if stale {
            let (icon, thumb) = icon_key(e);
            if thumb && cx.state.config.thumbnails.enabled {
                let px = (cx.theme.metrics.list_icon * scale).round().max(1.0) as u32;
                cx.thumbs.want(&e.path, px);
            }
            self.rows.insert(e.id, RowCache { sig, cells: vec![Slot::Pending; n], icon, thumb });
        }
        let Some(row) = self.rows.get_mut(&e.id) else { return };
        let name_style = Self::name_style(cx);
        let small = Self::small_style(cx);
        for (ci, spec) in self.specs.iter().enumerate() {
            let max = text_max(spec.kind, &placed[ci], cx);
            match &row.cells[ci] {
                Slot::Empty => continue,
                Slot::Text(c) if c.max == max || !c.text.truncated && c.text.size.w <= max => continue,
                _ => {}
            }
            let text = match spec.kind {
                ColKind::Name => e.name_lossy().into_owned(),
                ColKind::Size => format::size_cell(e),
                ColKind::Mtime => format::mtime_cell(e),
                ColKind::Kind => format::kind_cell(e),
                ColKind::Perms => format::perms_cell(e),
                ColKind::Plugin => cx.plugins.column_value(&spec.id, e).unwrap_or_default(),
            };
            row.cells[ci] = if text.is_empty() {
                Slot::Empty
            } else {
                let st = if spec.kind == ColKind::Name { &name_style } else { &small };
                self.shaped += 1;
                Slot::Text(Cell { text: cx.text.layout(&text, st, Some(max), scale), max })
            };
        }
    }

    fn icon(&mut self, key: &str, px: u32, cx: &mut Cx) -> Option<SharedImage> {
        if let Some(i) = self.icons.get(key) {
            return i.clone();
        }
        let img = match key.split_once(':') {
            Some(("m", mime)) => cx.icons.for_mime(mime, px).or_else(|| cx.icons.get("text-x-generic", px)),
            Some((_, name)) => cx.icons.get(name, px).or_else(|| cx.icons.get("text-x-generic", px)),
            None => None,
        };
        self.icons.insert(key.to_string(), img.clone());
        img
    }

    fn title(&mut self, ci: usize, w: f32, scale: f32, cx: &mut Cx) -> Option<TextLayout> {
        let key = (ci, w.to_bits());
        if let Some(t) = self.titles.get(&key) {
            return t.clone();
        }
        let spec = self.specs.get(ci)?;
        let st = TextStyle { weight: Weight::MEDIUM, ..Self::small_style(cx) };
        let max = (w - 2.0 * cx.theme.metrics.padding - 12.0).max(1.0);
        let t = (!spec.title.is_empty()).then(|| cx.text.layout(&spec.title, &st, Some(max), scale));
        self.titles.insert(key, t.clone());
        t
    }

    fn paint_header(&mut self, canvas: &mut Canvas, bounds: Rect, placed: &[Placed], pane: &Pane, cx: &mut Cx) {
        let th = cx.theme;
        let k = &th.colors;
        let hr = self.header(bounds);
        let scale = canvas.scale();
        canvas.fill_rect(hr, k.surface);
        let pad = th.metrics.padding;
        for (ci, p) in placed.iter().enumerate() {
            let x = bounds.x + p.x;
            if x >= bounds.right() {
                break;
            }
            let sorted = sort_key(&self.specs[ci].id).is_some_and(|(sk, _)| sk == pane.sort.key);
            let pressed = self.press == Some(ci);
            if pressed {
                canvas.fill_rect(Rect::new(x, hr.y, p.w, hr.h), k.hover);
            }
            let end = self.specs[ci].kind.align_end();
            if let Some(t) = self.title(ci, p.w, scale, cx) {
                let ty = hr.y + (hr.h - t.size.h) / 2.0;
                let tx = if end { x + p.w - pad - t.size.w } else { x + pad };
                canvas.text(&t, Point::new(tx, ty), if sorted { k.fg } else { k.fg_dim });
                if sorted {
                    // Flecha de orden: ˄ ascendente, ˅ descendente.
                    let ax = if end { tx - 10.0 } else { (tx + t.size.w + 8.0).min(x + p.w - 8.0) };
                    let cy = hr.y + hr.h / 2.0;
                    let s = if pane.sort.desc { -1.0 } else { 1.0 };
                    let tip = Point::new(ax, cy - 2.0 * s);
                    canvas.line(Point::new(ax - 4.0, cy + 2.0 * s), tip, 1.5, k.accent);
                    canvas.line(tip, Point::new(ax + 4.0, cy + 2.0 * s), 1.5, k.accent);
                }
            }
            if ci + 1 < placed.len() {
                let bx = x + p.w;
                let c = if self.drag.as_ref().is_some_and(|d| d.col == ci) { k.accent } else { k.border };
                canvas.line(Point::new(bx, hr.y + 6.0), Point::new(bx, hr.bottom() - 6.0), 1.0, c);
            }
        }
        canvas.line(Point::new(hr.x, hr.bottom() - 0.5), Point::new(hr.right(), hr.bottom() - 0.5), 1.0, k.border);
    }

    fn paint_rows(&mut self, canvas: &mut Canvas, bounds: Rect, placed: &[Placed], pane: &Pane, cx: &mut Cx) {
        let th = cx.theme;
        let k = th.colors.clone();
        let m = th.metrics.clone();
        let body = self.body(bounds);
        let scale = canvas.scale();
        let rh = self.row_h;
        let first = (self.scroll / rh).floor().max(0.0) as usize;
        let last = (((self.scroll + body.h) / rh).ceil().max(0.0) as usize).min(self.ids.len());
        let stripe = k.bg.mix(k.fg.with_alpha(k.bg.a), 0.035);
        let icon_px = (m.list_icon * scale).round().max(1.0) as u32;
        let name_col = self.specs.iter().position(|s| s.kind == ColKind::Name);
        let clip = &cx.state.clipboard;
        let cutting = clip.mode == nido_core::state::ClipMode::Cut && !clip.paths.is_empty();
        self.drawn.clear();
        for i in first..last {
            let Some(e) = self.order.get(i).and_then(|&j| pane.listing.entries.get(j)) else { continue };
            self.ensure_row(e, placed, scale, cx);
            let r = self.row_rect_at(i, bounds);
            let selected = pane.selection.ids.contains(&e.id);
            let is_cursor = pane.cursor == Some(e.id);
            let pill = Rect::new(r.x + 4.0, r.y + 1.0, (r.w - 8.0).max(0.0), r.h - 2.0);
            if i % 2 == 1 {
                canvas.fill_rounded(pill, m.radius_small, stripe);
            }
            // Como en Finder: la fila elegida va en una pastilla del acento.
            let ornate = cx.theme.effects.frame;
            if selected && let Some(gold) = ornate {
                // Con marco: rojo de la selección con filete de oro, como un objeto equipado.
                canvas.fill_rounded(pill, m.radius_small, k.selection);
                canvas.stroke_rounded(pill.inset(0.5), m.radius_small, 1.0, gold);
            } else if selected {
                canvas.fill_rounded(pill, m.radius_small, k.accent);
                crate::core::effects::gloss_with(canvas, pill, m.radius_small, cx.theme, 0.35);
            } else if self.hover == Some(i) {
                canvas.fill_rounded(pill, m.radius_small, k.hover);
            }
            if is_cursor && !selected {
                canvas.stroke_rounded(pill, m.radius_small, m.border_width.max(1.0), k.accent);
            }
            let (fg, dim) = if selected && ornate.is_some() {
                (k.selection_fg, k.selection_fg)
            } else if selected {
                (k.accent_fg, k.accent_fg)
            } else {
                (k.fg, k.fg_dim)
            };
            let faded = cutting && clip.paths.contains(&e.path);
            let name_fg = if faded {
                th.dimmed(fg)
            } else if e.hidden && !selected {
                k.fg_dim
            } else {
                fg
            };
            let Some(row) = self.rows.get(&e.id) else { continue };
            let (icon_key, wants_thumb) = (row.icon.clone(), row.thumb);
            let cells: Vec<Slot> = row.cells.clone();
            for (ci, p) in placed.iter().enumerate() {
                let x = bounds.x + p.x;
                if x >= bounds.right() {
                    break;
                }
                let mut tx = x + m.padding;
                if Some(ci) == name_col {
                    let ir = Rect::new(tx, r.y + (rh - m.list_icon) / 2.0, m.list_icon, m.list_icon);
                    let thumb = if wants_thumb { cx.thumbs.get(&e.path, icon_px) } else { None };
                    let drawn = thumb.is_none()
                        && (cx.state.config.general.icon_style == nido_core::config::IconStyle::Nido
                            || (e.is_dir_like() && cx.state.folder_color_of(&e.path).is_some()));
                    if drawn {
                        let op = if faded { 0.5 } else { 1.0 };
                        if e.is_dir_like() {
                            let c = crate::fileicon::folder_color(cx, &e.path);
                            crate::fileicon::paint_folder(canvas, ir, c, op, cx.theme);
                        } else {
                            crate::fileicon::paint_page(canvas, ir, e, op, cx);
                        }
                    }
                    let img = if drawn { None } else { thumb.or_else(|| self.icon(&icon_key, icon_px, cx)) };
                    if let Some(img) = img {
                        let h = canvas.upload(&img);
                        canvas.image_rounded(&h, ir, ImgFilter::Smooth, if faded { 0.5 } else { 1.0 }, 3.0);
                        self.drawn.push((e.id, img));
                    }
                    tx += m.list_icon + m.gap;
                }
                let Slot::Text(c) = &cells[ci] else { continue };
                let ty = r.y + (rh - c.text.size.h) / 2.0;
                if self.specs[ci].kind.align_end() {
                    tx = x + p.w - m.padding - c.text.size.w;
                }
                let color = if Some(ci) == name_col { name_fg } else { dim };
                canvas.text(&c.text, Point::new(tx, ty), color);
            }
        }
        self.trim_cache(first, last);
    }

    /// Texto centrado cuando no hay filas: cargando, error o carpeta vacía.
    fn paint_placeholder(&mut self, canvas: &mut Canvas, bounds: Rect, pane: &Pane, cx: &mut Cx) {
        let msg = status_message(pane);
        let body = self.body(bounds);
        let st = TextStyle { align: Align::Center, ..Self::name_style(cx) };
        let t = cx.text.layout(&msg, &st, Some((body.w - 32.0).max(1.0)), canvas.scale());
        let p = Point::new(body.x + (body.w - t.size.w) / 2.0, body.y + 3.0 * self.row_h);
        canvas.text(&t, p, cx.theme.colors.fg_dim);
    }

    /// Alto de todas las filas.
    fn content_h(&self) -> f32 {
        self.ids.len() as f32 * self.row_h
    }

    /// Lleva el desplazamiento a `to` (lo pinta ya y avisa a `Pane::scroll`, como la rueda).
    fn scroll_to(&mut self, to: f32, bounds: Rect) -> Response {
        let before = self.scroll;
        self.scroll = to;
        self.clamp_scroll();
        if (self.scroll - before).abs() < 0.01 {
            return Response::consumed();
        }
        let mut r = Response::repaint(bounds);
        let (id, args) = self.scroll_args(self.scroll - self.expected_state_scroll());
        if self.sent.len() >= 64 {
            self.sent.remove(0);
        }
        self.sent.push(self.scroll);
        r.actions.push((id, args));
        r
    }

    /// La barra de desplazamiento: agarrarla y arrastrar, o un clic en el recorrido salta ahí.
    /// `None` si el evento no es para ella.
    fn scrollbar_pointer(&mut self, kind: PointerKind, pos: Point, bounds: Rect) -> Option<Response> {
        use crate::scrollbar as sb;
        let body = self.body(bounds);
        let bar = sb::geo(body, self.content_h(), self.scroll);
        let in_zone = sb::in_zone(body, pos, bar);
        let max = self.max_scroll();
        match kind {
            PointerKind::Down(nido_core::input::Button::Left) if in_zone => {
                let b = bar?;
                let grab = sb::grab(b, pos.y);
                self.bar_drag = Some(grab);
                let mut r = self.scroll_to(sb::scroll_at(b, grab, pos.y, max), bounds);
                r.damage = Some(bounds);
                r.consumed = true;
                Some(r)
            }
            PointerKind::Move if self.bar_drag.is_some() => {
                let (Some(grab), Some(b)) = (self.bar_drag, bar) else { return Some(Response::consumed()) };
                Some(self.scroll_to(sb::scroll_at(b, grab, pos.y, max), bounds))
            }
            PointerKind::Up(nido_core::input::Button::Left) if self.bar_drag.is_some() => {
                self.bar_drag = None;
                self.bar_hot = in_zone;
                Some(Response::repaint(bounds))
            }
            PointerKind::Move | PointerKind::Enter | PointerKind::Leave if self.drag.is_none() => {
                let hot = in_zone && !matches!(kind, PointerKind::Leave);
                if hot != self.bar_hot {
                    self.bar_hot = hot;
                    if hot {
                        let mut r = self.hover_damage(None, bounds);
                        r = r.merge(Response::repaint(sb::strip(body)));
                        r.consumed = true;
                        return Some(r);
                    }
                    // Salió de la barra: el resto (hover de filas) lo atiende `pointer`, que
                    // también redibuja la barra angosta.
                    return None;
                }
                hot.then(Response::consumed)
            }
            _ => None,
        }
    }

    fn pointer(&mut self, kind: PointerKind, pos: Point, mods: Mods, bounds: Rect, cx: &mut Cx) -> Response {
        let was_hot = self.bar_hot;
        if let Some(r) = self.scrollbar_pointer(kind, pos, bounds) {
            return r;
        }
        let r = self.pointer_rows(kind, pos, mods, bounds, cx);
        if was_hot && !self.bar_hot {
            return r.merge(Response::repaint(crate::scrollbar::strip(self.body(bounds))));
        }
        r
    }

    fn pointer_rows(&mut self, kind: PointerKind, pos: Point, mods: Mods, bounds: Rect, cx: &mut Cx) -> Response {
        let state = cx.state;
        let Some(pane) = state.pane(self.pane) else { return Response::default() };
        match kind {
            PointerKind::Move | PointerKind::Enter => {
                if let Some(d) = self.drag.clone() {
                    let w = (d.start_w + pos.x - d.start_x).max(MIN_COLUMN_WIDTH).round();
                    let id = self.specs[d.col].id.clone();
                    if self.widths.get(&id) != Some(&w) {
                        self.widths.insert(id, w);
                        return Response::repaint(bounds);
                    }
                    return Response::consumed();
                }
                let mut r = Response::default();
                let on_border = self.border_at(pos, bounds).is_some();
                if on_border != self.on_border {
                    self.on_border = on_border;
                    r.platform.push(PlatformRequest::Cursor(if on_border { "col-resize" } else { "default" }));
                }
                let hover = self.row_at(pos, bounds);
                if hover != self.hover {
                    r = r.merge(self.hover_damage(hover, bounds));
                    r.consumed = false;
                }
                r
            }
            PointerKind::Leave => {
                let mut r = self.hover_damage(None, bounds);
                r.consumed = false;
                if self.on_border && self.drag.is_none() {
                    self.on_border = false;
                    r.platform.push(PlatformRequest::Cursor("default"));
                }
                r
            }
            PointerKind::Down(Button::Left) => {
                if let Some(col) = self.border_at(pos, bounds) {
                    let placed = self.place(bounds.w);
                    self.drag = Some(Drag { col, start_x: pos.x, start_w: placed[col].w });
                    let mut r = Response::repaint(self.header(bounds));
                    r.platform.push(PlatformRequest::Cursor("col-resize"));
                    return r;
                }
                if let Some(col) = self.column_at(pos, bounds) {
                    self.press = Some(col);
                    return Response::repaint(self.header(bounds));
                }
                Response::default()
            }
            PointerKind::Up(Button::Left) => {
                if self.drag.take().is_some() {
                    // No hay acción integrada para guardar el ancho (RFC 0001-W2-2): queda en
                    // la vista hasta cerrarla.
                    self.on_border = self.border_at(pos, bounds).is_some();
                    let mut r = Response::repaint(bounds);
                    r.relayout = true;
                    r.platform.push(PlatformRequest::Cursor(if self.on_border { "col-resize" } else { "default" }));
                    return r;
                }
                let Some(pressed) = self.press.take() else { return Response::default() };
                let mut r = Response::repaint(self.header(bounds));
                if self.column_at(pos, bounds) == Some(pressed)
                    && let Some((key, name)) = sort_key(&self.specs[pressed].id)
                {
                    let args = self.pane_args();
                    let a = if pane.sort.key == key {
                        (ActionId::new("view.sort_desc"), args.with("desc", !pane.sort.desc))
                    } else {
                        (ActionId::new("view.sort"), args.with("key", name))
                    };
                    r.actions.push(a);
                }
                r
            }
            PointerKind::Scroll { dy, discrete_y, .. } => {
                if mods.contains(Mods::CTRL) || !bounds.contains(pos) {
                    return Response::default();
                }
                // Con rueda manda el paso (el `dy` que acompaña es chico, ~15 px por paso); con
                // touchpad, el desplazamiento continuo.
                let speed = crate::scroll_speed(cx);
                let dy = if discrete_y != 0 {
                    discrete_y as f32 / 120.0 * WHEEL_ROWS * self.row_h
                } else {
                    dy * TOUCH_FACTOR
                } * speed;
                let before = self.scroll;
                self.scroll += dy;
                self.clamp_scroll();
                if (self.scroll - before).abs() < 0.01 {
                    return Response::consumed();
                }
                if discrete_y != 0 {
                    self.glide.push(self.scroll - before, cx.now_ms);
                } else {
                    self.glide.stop();
                }
                let mut r = Response::repaint(bounds);
                let (id, args) = self.scroll_args(self.scroll - self.expected_state_scroll());
                if self.sent.len() >= 64 {
                    self.sent.remove(0);
                }
                self.sent.push(self.scroll);
                r.actions.push((id, args));
                // La fila bajo el puntero cambió con el scroll.
                self.hover = self.row_at(pos, bounds);
                r
            }
            _ => Response::default(),
        }
    }

    fn hover_damage(&mut self, hover: Option<usize>, bounds: Rect) -> Response {
        let old = std::mem::replace(&mut self.hover, hover);
        if old == hover {
            return Response::default();
        }
        let mut r = Response::default();
        for i in [old, hover].into_iter().flatten() {
            r = r.merge(Response::repaint(self.row_rect_at(i, bounds).intersection(&self.body(bounds))));
        }
        r
    }
}

#[cfg(test)]
impl ListView {
    /// Termina de golpe la animación de la rueda (las pruebas miran el resultado).
    pub(crate) fn settle(&mut self) {
        self.glide.stop();
    }
}

impl Widget for ListView {
    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size {
        let want = Size::new(
            if c.max.w.is_finite() { c.max.w } else { c.min.w.max(600.0) },
            if c.max.h.is_finite() { c.max.h } else { c.min.h.max(400.0) },
        );
        self.size = c.clamp(want);
        self.row_h = cx.theme.metrics.row_height.max(1.0);
        if self.specs.is_empty()
            && let Some(p) = cx.state.pane(self.pane)
        {
            self.specs = Self::resolve_specs(p, cx);
        }
        self.clamp_scroll();
        self.size
    }

    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        canvas.fill_rect(bounds, cx.theme.colors.bg);
        let state = cx.state;
        let Some(pane) = state.pane(self.pane) else { return };
        if self.order_key.as_ref().is_none_or(|k| k.len != pane.listing.entries.len())
            || self.generation != Some(pane.listing.generation)
        {
            // Nunca se sincronizó, o el listado cambió sin `sync`: los índices de `order`
            // apuntarían a entradas que ya no están.
            self.sync(state, cx);
        }
        let scale = canvas.scale();
        let f = &cx.theme.font;
        let key = [scale, f.size, f.size_small, cx.theme.metrics.list_icon].map(f32::to_bits);
        if key != self.cache_key {
            // Otra escala o el tema se recargó con otra letra: lo que tenía forma ya no sirve.
            self.rows.clear();
            self.icons.clear();
            self.titles.clear();
            self.cache_key = key;
        }
        let placed = self.place(bounds.w);
        let body = self.body(bounds);
        // Se dibuja donde va la animación de la rueda; la posición de verdad vuelve al final.
        let real = self.scroll;
        self.scroll = (real - self.glide.lag()).max(0.0);
        canvas.clip_push(bounds, 0.0);
        canvas.clip_push(body, 0.0);
        if self.ids.is_empty() {
            self.paint_placeholder(canvas, bounds, pane, cx);
        } else {
            self.paint_rows(canvas, bounds, &placed, pane, cx);
        }
        let wide = self.bar_hot || self.bar_drag.is_some();
        crate::scrollbar::paint(canvas, body, self.content_h(), self.scroll, cx.theme, wide);
        canvas.clip_pop();
        self.paint_header(canvas, bounds, &placed, pane, cx);
        canvas.clip_pop();
        self.scroll = real;
    }

    fn animating(&self) -> bool {
        self.glide.active()
    }

    fn tick(&mut self, now: u32) -> bool {
        self.glide.tick(now)
    }

    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        match ev {
            UiEvent::Pointer { kind, pos, mods, .. } => self.pointer(*kind, *pos, *mods, bounds, cx),
            UiEvent::Focus(false) => {
                // Si se pierde el puntero a mitad de un arrastre, se termina ahí.
                let mut r = Response::default();
                if self.drag.take().is_some() | self.press.take().is_some() | self.bar_drag.take().is_some() {
                    r = Response::repaint(bounds);
                    r.consumed = false;
                }
                r
            }
            _ => Response::default(),
        }
    }

    fn hit(&self, p: Point, bounds: Rect) -> Option<HitTarget> {
        if !bounds.contains(p) {
            return None;
        }
        // El encabezado tiene su propia zona (`mouse:right@header`, RFC 0010).
        if self.header(bounds).contains(p) {
            return Some(HitTarget::Header);
        }
        Some(if self.row_at(p, bounds).is_some() { HitTarget::Entry } else { HitTarget::Empty })
    }

    /// Sobre el encabezado, la columna bajo el puntero (`column`) para el menú contextual.
    fn hit_args(&self, p: Point, bounds: Rect) -> ActionArgs {
        match self.column_at(p, bounds).and_then(|i| self.specs.get(i)) {
            Some(c) => ActionArgs::new().with("column", c.id.0.as_str()),
            None => ActionArgs::new(),
        }
    }

    fn sync(&mut self, state: &State, cx: &mut Cx) -> bool {
        let Some(pane) = state.pane(self.pane) else {
            let had = !self.ids.is_empty();
            self.order.clear();
            self.ids.clear();
            self.rows.clear();
            self.order_key = None;
            return had;
        };
        self.row_h = cx.theme.metrics.row_height.max(1.0);
        let mut relayout = false;
        let specs = Self::resolve_specs(pane, cx);
        if specs != self.specs {
            self.specs = specs;
            self.rows.clear();
            self.titles.clear();
            relayout = true;
        }
        if self.generation != Some(pane.listing.generation) {
            self.generation = Some(pane.listing.generation);
            // Otro listado: nada que alcanzar.
            self.glide.stop();
            self.rows.clear();
            self.hover = None;
            self.scroll = pane.scroll;
            self.state_scroll = pane.scroll;
            self.sent.clear();
            self.last_cursor = None;
            relayout = true;
        }
        relayout |= self.update_order(pane, cx);
        if pane.scroll != self.state_scroll {
            // ¿Es uno de los `view.scroll` que pedimos? Entonces la vista ya está ahí (o más
            // adelante): no se toca. Si no, alguien más movió el panel y se adopta.
            match self.sent.iter().position(|t| (t - pane.scroll).abs() < 0.5) {
                Some(i) => {
                    self.sent.drain(..=i);
                }
                None => {
                    self.sent.clear();
                    self.scroll = pane.scroll;
                    relayout = true;
                }
            }
            self.state_scroll = pane.scroll;
        }
        if pane.cursor != self.last_cursor {
            match pane.cursor {
                Some(c) => {
                    // Si el cursor todavía no está en el orden visible (listado progresivo), se
                    // reintenta en el próximo `sync` en vez de olvidarlo.
                    if let Some(i) = self.ids.iter().position(|&x| x == c) {
                        self.last_cursor = Some(c);
                        relayout |= self.ensure_visible(i);
                    }
                }
                None => self.last_cursor = None,
            }
        }
        let before = self.scroll;
        self.clamp_scroll();
        relayout | ((self.scroll - before).abs() > 0.01)
    }
}

/// El espacio para el texto de una celda.
fn text_max(kind: ColKind, p: &Placed, cx: &Cx) -> f32 {
    let m = &cx.theme.metrics;
    let icon = if kind == ColKind::Name { m.list_icon + m.gap } else { 0.0 };
    (p.w - 2.0 * m.padding - icon).max(1.0)
}

/// Icono de una entrada: `n:<nombre>` o `m:<mime>`, y si vale la pena pedir miniatura.
fn icon_key(e: &Entry) -> (String, bool) {
    if e.is_dir_like() {
        return ("n:folder".into(), false);
    }
    match &e.kind {
        EntryKind::Symlink { broken: true, .. } => return ("n:emblem-unreadable".into(), false),
        EntryKind::Other => return ("n:application-x-executable".into(), false),
        _ => {}
    }
    match &e.mime {
        Some(m) => (format!("m:{}", m.0), m.top() == "image" || m.top() == "video"),
        None => ("n:text-x-generic".into(), false),
    }
}

// --- firmas baratas para saber si algo cambió -------------------------------------------

const K: u64 = 0x517c_c1b7_2722_0a95;

fn mix(h: u64, v: u64) -> u64 {
    (h.rotate_left(5) ^ v).wrapping_mul(K)
}

fn mix_bytes(mut h: u64, b: &[u8]) -> u64 {
    let mut chunks = b.chunks_exact(8);
    for c in &mut chunks {
        let mut a = [0u8; 8];
        a.copy_from_slice(c);
        h = mix(h, u64::from_le_bytes(a));
    }
    let mut a = [0u8; 8];
    let rest = chunks.remainder();
    a[..rest.len()].copy_from_slice(rest);
    mix(mix(h, u64::from_le_bytes(a)), b.len() as u64)
}

/// Todo lo que se ve de una entrada en la lista.
fn entry_sig(e: &Entry) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    let mut h = mix(0, e.id.0);
    h = mix_bytes(h, e.name.as_bytes());
    h = mix(h, e.size.unwrap_or(u64::MAX));
    let t = e.mtime.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(u64::MAX, |d| d.as_nanos() as u64);
    h = mix(h, t);
    let kind = match &e.kind {
        EntryKind::File => 1,
        EntryKind::Dir => 2,
        EntryKind::Symlink { broken, .. } => 3 + *broken as u64 * 2 + e.is_dir_like() as u64 * 4,
        EntryKind::Other => 4,
    };
    h = mix(h, kind | (e.hidden as u64) << 8 | (e.mode as u64) << 16);
    match &e.mime {
        Some(m) => mix_bytes(h, m.0.as_bytes()),
        None => mix(h, 0),
    }
}

/// `a` va antes que `b` con este orden. `nido_core::sort` no expone el comparador, así que se
/// le pregunta con dos elementos (el orden es total: los nombres de una carpeta no se repiten,
/// y `natural_cmp` desempata por bytes).
fn goes_before(entries: &[Entry], sort: &Sort, a: usize, b: usize) -> bool {
    sort::sorted(entries, vec![b, a], sort)[0] == a
}

/// Intercala `new` (ya ordenado) en `old` (ya ordenado) con búsqueda binaria: `k · log n`
/// comparaciones en vez de reordenar todo.
fn merge_sorted(entries: &[Entry], sort: &Sort, old: &[usize], new: &[usize]) -> Vec<usize> {
    let mut out = Vec::with_capacity(old.len() + new.len());
    let mut start = 0;
    for &x in new {
        let rel = old[start..].partition_point(|&o| goes_before(entries, sort, o, x));
        out.extend_from_slice(&old[start..start + rel]);
        out.push(x);
        start += rel;
    }
    out.extend_from_slice(&old[start..]);
    out
}

#[cfg(test)]
mod tests;
