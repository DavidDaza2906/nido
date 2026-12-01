//! Selección con el mouse: componente reutilizable de la lista y la cuadrícula (W2-4).
//!
//! No es un [`Widget`](crate::Widget): lo **posee** la vista (lista o cuadrícula) y le delega
//! los eventos del puntero. La vista le dice dónde están las entradas con [`SelectView`]
//! (hit-test entrada↔rectángulo, en coordenadas del *contenido*, es decir sin el scroll) y
//! recibe de vuelta una [`Response`] con acciones de `BUILTIN` y, si hace falta, cuánto
//! desplazar ([`SelectOutcome::scroll_by`]).
//!
//! | Gesto | Resultado |
//! |---|---|
//! | clic en una entrada | `sel.set { pane, entry }` |
//! | ctrl+clic | `sel.toggle { pane, entry }` |
//! | shift+clic | `sel.range { pane, entry }` |
//! | clic en vacío | `sel.none { pane }` (al soltar, si no fue un arrastre) |
//! | doble clic en una entrada | `nav.open { pane, entry }` |
//! | clic medio y botones laterales | nada: no se consume, que lo resuelva el keymap |
//! | clic derecho en una entrada sin seleccionar | `sel.set` (sin consumir: sigue el menú) |
//! | arrastre desde vacío | `sel.rect { pane, entries, add }` en vivo (`add` con ctrl) |
//! | arrastre de una entrada seleccionada | `PlatformRequest::StartDrag` con sus rutas |
//!
//! ## Autoscroll sin polling
//!
//! Mientras se arrastra el rectángulo y el puntero está en el borde (o fuera) de la vista,
//! la respuesta incluye `PlatformRequest::WakeIn { ms: 16 }`. Cuando llega ese despertar, la
//! vista llama a [`MouseSelect::tick`], que devuelve cuánto desplazar y vuelve a pedir otro
//! despertar mientras siga hacia el borde. Quieto el puntero (o soltado el botón) no se pide
//! nada: cero CPU en reposo.

use crate::{PlatformRequest, Response};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::geom::{Point, Rect};
use nido_core::ids::{EntryId, PaneId};
use nido_core::image::SharedImage;
use nido_core::input::{Button, HitTarget, KeyName, Mods, PointerKind, UiEvent};
use nido_px::Canvas;
use nido_theme::Theme;
use std::borrow::Cow;
use std::path::PathBuf;

/// Lo que la vista (lista o cuadrícula) le cuenta al componente. Todas las posiciones y
/// rectángulos son del **contenido** (sin descontar el scroll): `ventana = contenido -
/// scroll + origen de la vista`.
pub trait SelectView {
    /// La entrada bajo `p`, si hay una (no en el hueco entre celdas ni en el vacío).
    fn entry_at(&self, p: Point) -> Option<EntryId>;
    /// Las entradas cuya celda toca `r`, aunque estén fuera de la pantalla (la vista está
    /// virtualizada: debe calcularlo por geometría, no por lo que pintó).
    fn entries_in(&self, r: Rect) -> Vec<EntryId>;
    /// Desplazamiento actual del contenido (esquina superior izquierda visible).
    fn scroll(&self) -> Point;
    /// Desplazamiento máximo en cada eje (`0` si en ese eje no hay scroll). El autoscroll no
    /// pide despertares hacia un eje que ya llegó a su límite.
    fn max_scroll(&self) -> Point;
    /// Si la entrada está seleccionada **ahora** (según el `State`).
    fn is_selected(&self, id: EntryId) -> bool;
    /// La selección actual, para llevar al arrastre y para restaurar al cancelar o achicar el
    /// rectángulo con ctrl.
    fn selected(&self) -> Vec<EntryId>;
    /// La ruta de una entrada, para el arrastre de archivos.
    fn path_of(&self, id: EntryId) -> Option<PathBuf>;
    /// Icono que acompaña al puntero durante el arrastre de archivos.
    fn drag_icon(&self) -> Option<SharedImage> {
        None
    }
}

/// Lado del icono que acompaña al puntero durante un arrastre de archivos.
pub const DRAG_ICON: u32 = 64;

/// El icono del arrastre: la imagen del primer archivo a [`DRAG_ICON`] px, un poco transparente,
/// con hasta dos más apiladas detrás (desplazadas) si se arrastran varios. `None` sin imágenes.
pub fn drag_icon_of(imgs: &[SharedImage]) -> Option<SharedImage> {
    const PASO: u32 = 6;
    let capas = imgs.iter().filter(|i| i.width > 0 && i.height > 0).take(3).collect::<Vec<_>>();
    let n = capas.len() as u32;
    if n == 0 {
        return None;
    }
    let lado = DRAG_ICON + PASO * (n - 1);
    let mut out = vec![0u8; (lado * lado * 4) as usize];
    // De atrás hacia adelante: la primera queda adelante, abajo a la izquierda; las otras asoman
    // detrás, hacia arriba a la derecha.
    for (k, img) in capas.iter().enumerate().rev() {
        let (ox, oy) = (PASO * k as u32, PASO * (n - 1 - k as u32));
        let alpha = if k == 0 { 0.85 } else { 0.55 };
        // Escala al cuadrado de DRAG_ICON conservando la proporción (vecino más cercano).
        let esc = DRAG_ICON as f32 / img.width.max(img.height) as f32;
        let (w, h) =
            (((img.width as f32 * esc).round() as u32).max(1), ((img.height as f32 * esc).round() as u32).max(1));
        let (bx, by) = (ox + (DRAG_ICON - w.min(DRAG_ICON)) / 2, oy + (DRAG_ICON - h.min(DRAG_ICON)) / 2);
        for y in 0..h.min(DRAG_ICON) {
            let sy = ((y as f32 + 0.5) / esc) as u32;
            for x in 0..w.min(DRAG_ICON) {
                let sx = ((x as f32 + 0.5) / esc) as u32;
                let si = ((sy.min(img.height - 1) * img.width + sx.min(img.width - 1)) * 4) as usize;
                let di = (((by + y) * lado + bx + x) * 4) as usize;
                let (Some(src), Some(_)) = (img.data.get(si..si + 4), out.get(di..di + 4)) else { continue };
                let a = src[3] as f32 / 255.0 * alpha;
                let da = out[di + 3] as f32 / 255.0;
                let oa = a + da * (1.0 - a);
                if oa <= 0.0 {
                    continue;
                }
                for c in 0..3 {
                    let v = (src[c] as f32 * a + out[di + c] as f32 * da * (1.0 - a)) / oa;
                    out[di + c] = v.round() as u8;
                }
                out[di + 3] = (oa * 255.0).round() as u8;
            }
        }
    }
    nido_core::image::Rgba::new(lado, lado, out).map(std::sync::Arc::new)
}

/// Ajustes de tiempos y distancias (lógicos). Los valores por defecto son los habituales.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectConfig {
    /// Distancia que el puntero debe recorrer con el botón apretado para que deje de ser un
    /// clic y pase a ser un arrastre.
    pub drag_threshold: f32,
    /// Tiempo máximo entre dos clics para que cuenten como doble clic (ms).
    pub double_click_ms: u32,
    /// Ancho de la franja junto al borde de la vista donde se activa el autoscroll.
    pub edge: f32,
    /// Velocidad máxima de autoscroll (px lógicos por segundo).
    pub max_speed: f32,
    /// Cada cuántos ms se despierta mientras se desplaza (≈ 60 Hz).
    pub tick_ms: u32,
    /// `single_click`: un clic sin modificadores ni arrastre abre (al soltar).
    pub single_click: bool,
}

impl Default for SelectConfig {
    fn default() -> Self {
        SelectConfig {
            drag_threshold: 4.0,
            double_click_ms: 400,
            edge: 28.0,
            max_speed: 900.0,
            tick_ms: 16,
            single_click: false,
        }
    }
}

/// Respuesta de [`MouseSelect`]: lo normal más cuánto debe desplazar la vista.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelectOutcome {
    pub response: Response,
    /// Desplazamiento a aplicar al contenido (px lógicos; positivo = hacia abajo/derecha).
    /// La vista lo recorta a sus límites.
    pub scroll_by: Option<Point>,
}

/// Qué está haciendo el botón izquierdo.
#[derive(Clone, Debug)]
enum Drag {
    Idle,
    /// Botón abajo sobre una entrada; todavía puede ser un clic o el inicio de un arrastre.
    Entry {
        entry: EntryId,
        start: Point,
        /// Al soltar sin arrastrar hay que dejar solo esta entrada (clic sobre una selección
        /// múltiple: se difiere para no perderla si en realidad era un arrastre).
        collapse_on_up: bool,
        /// Se puede arrastrar (con ctrl+clic que la deseleccionó, no).
        draggable: bool,
        /// El clic ya pidió seleccionarla, aunque el `State` aún no lo refleje.
        selecting: bool,
    },
    /// Botón abajo sobre el vacío.
    Band {
        /// Ancla en coordenadas del contenido.
        anchor: Point,
        start: Point,
        active: bool,
        add: bool,
        /// Selección al empezar: base sobre la que se suma con ctrl y lo que restaura Escape.
        base: Vec<EntryId>,
        /// Último conjunto emitido, ordenado.
        emitted: Option<Vec<EntryId>>,
    },
}

#[derive(Clone, Copy, Debug)]
struct LastClick {
    entry: EntryId,
    time_ms: u32,
}

/// El componente. Una instancia por vista (lista o cuadrícula) y por panel.
#[derive(Debug)]
pub struct MouseSelect {
    pub config: SelectConfig,
    drag: Drag,
    last_click: Option<LastClick>,
    /// Última posición del puntero (ventana).
    pointer: Point,
    /// Se pidió un `WakeIn` que aún no llegó.
    wake_pending: bool,
    last_tick_ms: Option<u32>,
    /// Último rectángulo pintado (ventana), para el daño.
    last_band: Option<Rect>,
}

impl Default for MouseSelect {
    fn default() -> Self {
        Self::new()
    }
}

fn id(s: &'static str) -> ActionId {
    ActionId(Cow::Borrowed(s))
}

fn entry_args(pane: PaneId, e: EntryId) -> ActionArgs {
    ActionArgs::new().with("pane", ActionArgs::id_value(pane.0)).with("entry", ActionArgs::id_value(e.0))
}

fn pane_args(pane: PaneId) -> ActionArgs {
    ActionArgs::new().with("pane", ActionArgs::id_value(pane.0))
}

fn rect_args(pane: PaneId, entries: &[EntryId], add: bool) -> ActionArgs {
    let list: Vec<_> = entries.iter().map(|e| ActionArgs::id_value(e.0)).collect();
    pane_args(pane).with("entries", list).with("add", add)
}

fn sorted(mut v: Vec<EntryId>) -> Vec<EntryId> {
    v.sort();
    v.dedup();
    v
}

fn dist(a: Point, b: Point) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

impl MouseSelect {
    pub fn new() -> Self {
        Self::with_config(SelectConfig::default())
    }

    pub fn with_config(config: SelectConfig) -> Self {
        MouseSelect {
            config,
            drag: Drag::Idle,
            last_click: None,
            pointer: Point::default(),
            wake_pending: false,
            last_tick_ms: None,
            last_band: None,
        }
    }

    /// Hay un rectángulo elástico activo (ya pasó el umbral).
    pub fn is_banding(&self) -> bool {
        matches!(self.drag, Drag::Band { active: true, .. })
    }

    /// Hay algún gesto con el botón apretado en curso.
    pub fn is_pressed(&self) -> bool {
        !matches!(self.drag, Drag::Idle)
    }

    /// Qué hay en `p` (ventana): para `Widget::hit` de la lista y la cuadrícula.
    pub fn hit(&self, p: Point, viewport: Rect, view: &dyn SelectView) -> Option<HitTarget> {
        if !viewport.contains(p) {
            return None;
        }
        Some(if view.entry_at(to_content(p, viewport, view.scroll())).is_some() {
            HitTarget::Entry
        } else {
            HitTarget::Empty
        })
    }

    /// El rectángulo elástico en coordenadas de ventana, si se está dibujando.
    pub fn band_rect(&self, viewport: Rect, scroll: Point) -> Option<Rect> {
        match &self.drag {
            Drag::Band { anchor, active: true, .. } => {
                let cur = to_content(self.pointer, viewport, scroll);
                let r = Rect::from_points(*anchor, cur);
                Some(r.translate(viewport.x - scroll.x, viewport.y - scroll.y).intersection(&viewport))
            }
            _ => None,
        }
    }

    /// Procesa un evento del puntero (o `Escape`/`Focus` para cancelar). Las posiciones del
    /// evento son de la ventana; `viewport` es dónde está la vista.
    pub fn event(&mut self, ev: &UiEvent, pane: PaneId, viewport: Rect, view: &dyn SelectView) -> SelectOutcome {
        match ev {
            UiEvent::Pointer { kind, pos, mods, time_ms } => {
                self.pointer = *pos;
                match kind {
                    PointerKind::Down(Button::Left) => self.down_left(*pos, *mods, *time_ms, pane, viewport, view),
                    PointerKind::Down(Button::Right) => self.down_right(*pos, pane, viewport, view),
                    PointerKind::Up(Button::Left) => self.up_left(pane, viewport, view),
                    PointerKind::Move => self.motion(pane, viewport, view),
                    // Clic medio, botones laterales, rueda: que lo resuelva el keymap.
                    _ => SelectOutcome::default(),
                }
            }
            UiEvent::Key { key: KeyName(k), pressed: true, .. } if k == "escape" => self.cancel(pane, view),
            UiEvent::Focus(false) | UiEvent::DragFinished { .. } => {
                self.drag = Drag::Idle;
                self.wake_pending = false;
                self.damage_band(viewport, view.scroll())
            }
            _ => SelectOutcome::default(),
        }
    }

    fn down_left(
        &mut self,
        pos: Point,
        mods: Mods,
        time_ms: u32,
        pane: PaneId,
        viewport: Rect,
        view: &dyn SelectView,
    ) -> SelectOutcome {
        if !viewport.contains(pos) {
            return SelectOutcome::default();
        }
        let scroll = view.scroll();
        let content = to_content(pos, viewport, scroll);
        let mut out = SelectOutcome::default();
        out.response.consumed = true;
        let ctrl = mods.contains(Mods::CTRL);
        let shift = mods.contains(Mods::SHIFT);

        match view.entry_at(content) {
            Some(e) => {
                // Doble clic: el primer clic ya seleccionó; este solo abre.
                let double = !ctrl
                    && !shift
                    && self.last_click.is_some_and(|c| {
                        c.entry == e && time_ms.saturating_sub(c.time_ms) <= self.config.double_click_ms
                    });
                if double {
                    self.last_click = None;
                    self.drag = Drag::Idle;
                    out.response.actions.push((id("nav.open"), entry_args(pane, e)));
                    return out;
                }
                self.last_click = (!ctrl && !shift).then_some(LastClick { entry: e, time_ms });
                let was_selected = view.is_selected(e);
                let mut drag =
                    Drag::Entry { entry: e, start: pos, collapse_on_up: false, draggable: true, selecting: true };
                if let Drag::Entry { collapse_on_up, draggable, selecting, .. } = &mut drag {
                    if ctrl {
                        out.response.actions.push((id("sel.toggle"), entry_args(pane, e)));
                        // Si estaba seleccionada, el clic la quita: no hay nada que arrastrar.
                        *draggable = !was_selected;
                    } else if shift {
                        out.response.actions.push((id("sel.range"), entry_args(pane, e)));
                    } else if was_selected {
                        // Puede ser el inicio de un arrastre de toda la selección.
                        *collapse_on_up = view.selected().len() > 1;
                        *selecting = false;
                    } else {
                        out.response.actions.push((id("sel.set"), entry_args(pane, e)));
                    }
                }
                self.drag = drag;
            }
            None => {
                self.last_click = None;
                self.drag = Drag::Band {
                    anchor: content,
                    start: pos,
                    active: false,
                    add: ctrl,
                    base: sorted(view.selected()),
                    emitted: None,
                };
            }
        }
        out
    }

    fn down_right(&mut self, pos: Point, pane: PaneId, viewport: Rect, view: &dyn SelectView) -> SelectOutcome {
        let mut out = SelectOutcome::default();
        if !viewport.contains(pos) {
            return out;
        }
        if let Some(e) = view.entry_at(to_content(pos, viewport, view.scroll()))
            && !view.is_selected(e)
        {
            // El menú contextual actúa sobre lo seleccionado: primero se selecciona. No se
            // consume, para que el keymap/menú siga su camino.
            out.response.actions.push((id("sel.set"), entry_args(pane, e)));
        }
        out
    }

    fn up_left(&mut self, pane: PaneId, viewport: Rect, view: &dyn SelectView) -> SelectOutcome {
        let mut out = SelectOutcome::default();
        match std::mem::replace(&mut self.drag, Drag::Idle) {
            Drag::Idle => return out,
            Drag::Entry { entry, collapse_on_up, .. } => {
                if collapse_on_up {
                    out.response.actions.push((id("sel.set"), entry_args(pane, entry)));
                }
                // Con un clic: abre al soltar, si fue un clic sin modificadores (el único que
                // deja `last_click`) y no se arrastró (eso ya habría cambiado `drag`).
                if self.config.single_click && self.last_click.is_some_and(|c| c.entry == entry) {
                    self.last_click = None;
                    out.response.actions.push((id("nav.open"), entry_args(pane, entry)));
                }
            }
            Drag::Band { active, add, .. } => {
                if !active && !add {
                    // Clic en vacío sin arrastrar.
                    out.response.actions.push((id("sel.none"), pane_args(pane)));
                }
            }
        }
        self.wake_pending = false;
        self.last_tick_ms = None;
        out.response.consumed = true;
        let d = self.damage_band(viewport, view.scroll());
        out.response.damage = d.response.damage;
        out
    }

    fn motion(&mut self, pane: PaneId, viewport: Rect, view: &dyn SelectView) -> SelectOutcome {
        match &mut self.drag {
            Drag::Idle => SelectOutcome::default(),
            Drag::Entry { start, draggable, entry, selecting, .. } => {
                if dist(*start, self.pointer) < self.config.drag_threshold {
                    return SelectOutcome::default();
                }
                let (entry, draggable, selecting) = (*entry, *draggable, *selecting);
                self.drag = Drag::Idle;
                let mut out = SelectOutcome::default();
                out.response.consumed = true;
                if !draggable {
                    return out;
                }
                let sel = view.selected();
                let ids = if sel.contains(&entry) && (sel.len() > 1 || !selecting) { sel } else { vec![entry] };
                let paths: Vec<PathBuf> = ids.into_iter().filter_map(|e| view.path_of(e)).collect();
                if !paths.is_empty() {
                    out.response.platform.push(PlatformRequest::StartDrag { paths, icon: view.drag_icon() });
                }
                out
            }
            Drag::Band { start, active, .. } => {
                if !*active {
                    if dist(*start, self.pointer) < self.config.drag_threshold {
                        return SelectOutcome::default();
                    }
                    *active = true;
                }
                self.update_band(pane, viewport, view, Point::default())
            }
        }
    }

    /// Recalcula el rectángulo, emite `sel.rect` si cambió el conjunto y arma el autoscroll.
    /// `extra` es el desplazamiento recién pedido que la vista todavía no aplicó.
    fn update_band(&mut self, pane: PaneId, viewport: Rect, view: &dyn SelectView, extra: Point) -> SelectOutcome {
        let scroll = view.scroll();
        let mut out = SelectOutcome::default();
        out.response.consumed = true;
        let Drag::Band { anchor, add, base, emitted, .. } = &mut self.drag else {
            return out;
        };
        let cur = to_content(self.pointer, viewport, Point::new(scroll.x + extra.x, scroll.y + extra.y));
        let now = sorted(view.entries_in(Rect::from_points(*anchor, cur)));
        if emitted.as_ref() != Some(&now) {
            if *add {
                // Con ctrl se suma a lo que había. Si el rectángulo se achicó y soltó
                // entradas, primero se vuelve a la base para poder quitarlas.
                let shrank = emitted.as_ref().is_some_and(|prev| prev.iter().any(|e| !now.contains(e)));
                if shrank {
                    if base.is_empty() {
                        out.response.actions.push((id("sel.none"), pane_args(pane)));
                    } else {
                        out.response.actions.push((id("sel.rect"), rect_args(pane, base, false)));
                    }
                }
                if !now.is_empty() {
                    out.response.actions.push((id("sel.rect"), rect_args(pane, &now, true)));
                }
            } else {
                out.response.actions.push((id("sel.rect"), rect_args(pane, &now, false)));
            }
            *emitted = Some(now);
        }
        // Daño: el rectángulo anterior y el nuevo.
        let new_band = self.band_rect_with(viewport, Point::new(scroll.x + extra.x, scroll.y + extra.y));
        out.response.damage = union_opt(self.last_band, new_band).map(|r| r.inset(-2.0));
        self.last_band = new_band;
        // Autoscroll.
        let v = self.velocity(viewport, view, extra);
        if (v.x != 0.0 || v.y != 0.0) && !self.wake_pending {
            self.wake_pending = true;
            out.response.platform.push(PlatformRequest::WakeIn { ms: self.config.tick_ms });
        }
        out
    }

    fn band_rect_with(&self, viewport: Rect, scroll: Point) -> Option<Rect> {
        self.band_rect(viewport, scroll)
    }

    /// Velocidad de autoscroll (px/s) según qué tan cerca (o afuera) está el puntero del
    /// borde. Solo con el rectángulo activo, y cero en un eje que ya está en su límite (así no
    /// hay despertares inútiles con el puntero quieto al final de la lista o en un costado de
    /// una vista sin scroll horizontal). `extra` es scroll pedido y aún no aplicado.
    fn velocity(&self, viewport: Rect, view: &dyn SelectView, extra: Point) -> Point {
        if !self.is_banding() {
            return Point::default();
        }
        let axis = |p: f32, lo: f32, hi: f32| -> f32 {
            let edge = self.config.edge.min((hi - lo) / 2.0).max(1.0);
            let depth = if p < lo + edge {
                -((lo + edge - p) / edge).min(1.0)
            } else if p > hi - edge {
                ((p - (hi - edge)) / edge).min(1.0)
            } else {
                0.0
            };
            depth * self.config.max_speed
        };
        let (s, max) = (view.scroll(), view.max_scroll());
        let limit =
            |v: f32, s: f32, max: f32| -> f32 { if (v < 0.0 && s <= 0.0) || (v > 0.0 && s >= max) { 0.0 } else { v } };
        Point::new(
            limit(axis(self.pointer.x, viewport.x, viewport.right()), s.x + extra.x, max.x),
            limit(axis(self.pointer.y, viewport.y, viewport.bottom()), s.y + extra.y, max.y),
        )
    }

    /// Llegó el despertar pedido con `WakeIn`: calcula cuánto desplazar según el tiempo
    /// transcurrido, actualiza la selección con la zona nueva y pide otro despertar si el
    /// puntero sigue en el borde.
    pub fn tick(&mut self, now_ms: u32, pane: PaneId, viewport: Rect, view: &dyn SelectView) -> SelectOutcome {
        self.wake_pending = false;
        let v = self.velocity(viewport, view, Point::default());
        if v.x == 0.0 && v.y == 0.0 {
            self.last_tick_ms = None;
            return SelectOutcome::default();
        }
        let dt = match self.last_tick_ms {
            Some(t) => now_ms.saturating_sub(t).clamp(1, 100),
            None => self.config.tick_ms,
        };
        self.last_tick_ms = Some(now_ms);
        // Recortado a lo que queda hasta el límite: la zona del rectángulo no se adelanta a lo
        // que la vista realmente puede desplazar.
        let (s, max) = (view.scroll(), view.max_scroll());
        let by = Point::new(
            (v.x * dt as f32 / 1000.0).clamp(-s.x.max(0.0), (max.x - s.x).max(0.0)),
            (v.y * dt as f32 / 1000.0).clamp(-s.y.max(0.0), (max.y - s.y).max(0.0)),
        );
        let mut out = self.update_band(pane, viewport, view, by);
        out.scroll_by = Some(by);
        // `update_band` ya pidió el despertar si seguía en el borde.
        out
    }

    /// Escape: cancela el gesto y deja la selección como estaba al empezar.
    fn cancel(&mut self, pane: PaneId, view: &dyn SelectView) -> SelectOutcome {
        let mut out = SelectOutcome::default();
        if let Drag::Band { active: true, base, emitted: Some(_), .. } = &self.drag {
            if base.is_empty() {
                out.response.actions.push((id("sel.none"), pane_args(pane)));
            } else {
                out.response.actions.push((id("sel.rect"), rect_args(pane, base, false)));
            }
            out.response.consumed = true;
        }
        let was = self.is_pressed();
        self.drag = Drag::Idle;
        self.wake_pending = false;
        self.last_tick_ms = None;
        if was {
            out.response.consumed = true;
            out.response.damage = self.last_band.take().map(|r| r.inset(-2.0));
        }
        let _ = view;
        out
    }

    fn damage_band(&mut self, _viewport: Rect, _scroll: Point) -> SelectOutcome {
        let mut out = SelectOutcome::default();
        if let Some(r) = self.last_band.take() {
            out.response.damage = Some(r.inset(-2.0));
        }
        out
    }

    /// Pinta el rectángulo elástico (si lo hay) con los colores del tema. Va **encima** de
    /// las filas o celdas, recortado a la vista.
    pub fn paint(&self, canvas: &mut Canvas, viewport: Rect, scroll: Point, theme: &Theme) {
        let Some(r) = self.band_rect(viewport, scroll) else { return };
        if r.is_empty() {
            return;
        }
        let c = &theme.colors;
        canvas.clip_push(viewport, 0.0);
        let r = Rect::new(r.x, r.y, r.w.max(1.0), r.h.max(1.0));
        canvas.fill_rounded(r, theme.metrics.radius_small, c.accent.with_alpha(0x2e));
        canvas.stroke_rounded(r, theme.metrics.radius_small, 1.0, c.accent.with_alpha(0xc8));
        canvas.clip_pop();
    }
}

fn to_content(p: Point, viewport: Rect, scroll: Point) -> Point {
    Point::new(p.x - viewport.x + scroll.x, p.y - viewport.y + scroll.y)
}

fn union_opt(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.union(&b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icono_del_arrastre() {
        use nido_core::image::Rgba;
        let cuadro =
            |w: u32, h: u32, c: [u8; 4]| std::sync::Arc::new(Rgba::new(w, h, c.repeat((w * h) as usize)).unwrap());
        assert!(drag_icon_of(&[]).is_none());
        // Uno: 64×64, centrado y algo transparente; una imagen ancha conserva la proporción.
        let a = drag_icon_of(&[cuadro(256, 128, [255, 0, 0, 255])]).unwrap();
        assert_eq!((a.width, a.height), (DRAG_ICON, DRAG_ICON));
        let px = |i: &Rgba, x: u32, y: u32| i.data[((y * i.width + x) * 4) as usize..][..4].to_vec();
        assert_eq!(px(&a, 32, 32), vec![255, 0, 0, 217]);
        assert_eq!(px(&a, 32, 2)[3], 0, "arriba queda vacío (la imagen es apaisada)");
        // Varios: se apilan (más grande que uno), el primero adelante.
        let v = drag_icon_of(&[
            cuadro(16, 16, [0, 0, 255, 255]),
            cuadro(16, 16, [0, 255, 0, 255]),
            cuadro(16, 16, [9, 9, 9, 255]),
        ])
        .unwrap();
        assert_eq!(v.width, DRAG_ICON + 12);
        let p = px(&v, 10, v.height - 10);
        assert!(p[2] > 200 && p[1] < 60, "abajo a la izquierda manda el primero: {p:?}");
        assert_eq!(px(&v, v.width - 2, 1)[..3], [9, 9, 9], "arriba a la derecha asoma el último");
    }
    use nido_core::input::DndAction;
    use nido_px::Backend;
    use std::cell::{Cell, RefCell};

    const PANE: PaneId = PaneId(7);
    const VIEWPORT: Rect = Rect { x: 10.0, y: 20.0, w: 400.0, h: 300.0 };

    /// Cuadrícula de prueba: celdas de 80×60 con 4 columnas, id = fila*4 + col + 1.
    struct Grid {
        cols: usize,
        n: usize,
        cell: (f32, f32),
        scroll: Cell<Point>,
        sel: RefCell<Vec<EntryId>>,
    }

    impl Grid {
        fn new(n: usize) -> Self {
            Grid { cols: 4, n, cell: (80.0, 60.0), scroll: Cell::new(Point::default()), sel: RefCell::new(vec![]) }
        }
        fn cell_rect(&self, i: usize) -> Rect {
            let (cw, ch) = self.cell;
            Rect::new((i % self.cols) as f32 * cw + 4.0, (i / self.cols) as f32 * ch + 4.0, cw - 8.0, ch - 8.0)
        }
        fn select(&self, ids: &[u64]) {
            *self.sel.borrow_mut() = ids.iter().map(|&i| EntryId(i)).collect();
        }
    }

    impl SelectView for Grid {
        fn entry_at(&self, p: Point) -> Option<EntryId> {
            (0..self.n).find(|&i| self.cell_rect(i).contains(p)).map(|i| EntryId(i as u64 + 1))
        }
        fn entries_in(&self, r: Rect) -> Vec<EntryId> {
            (0..self.n).filter(|&i| self.cell_rect(i).intersects(&r)).map(|i| EntryId(i as u64 + 1)).collect()
        }
        fn scroll(&self) -> Point {
            self.scroll.get()
        }
        fn max_scroll(&self) -> Point {
            // Sin scroll horizontal; vertical hasta la última fila (vista de 300 de alto).
            let rows = self.n.div_ceil(self.cols) as f32;
            Point::new(0.0, (rows * self.cell.1 - VIEWPORT.h).max(0.0))
        }
        fn is_selected(&self, id: EntryId) -> bool {
            self.sel.borrow().contains(&id)
        }
        fn selected(&self) -> Vec<EntryId> {
            self.sel.borrow().clone()
        }
        fn path_of(&self, id: EntryId) -> Option<PathBuf> {
            Some(PathBuf::from(format!("/tmp/nido-test/archivo{}", id.0)))
        }
    }

    /// Ventana → contenido: la entrada `i` (0-based) tiene su centro aquí, en ventana.
    fn center(g: &Grid, i: usize) -> Point {
        let r = g.cell_rect(i);
        let s = g.scroll();
        Point::new(r.x + r.w / 2.0 + VIEWPORT.x - s.x, r.y + r.h / 2.0 + VIEWPORT.y - s.y)
    }

    fn ptr(kind: PointerKind, pos: Point, mods: Mods, t: u32) -> UiEvent {
        UiEvent::Pointer { kind, pos, mods, time_ms: t }
    }

    fn down(ms: &mut MouseSelect, g: &Grid, p: Point, mods: Mods, t: u32) -> SelectOutcome {
        ms.event(&ptr(PointerKind::Down(Button::Left), p, mods, t), PANE, VIEWPORT, g)
    }
    fn up(ms: &mut MouseSelect, g: &Grid, p: Point, t: u32) -> SelectOutcome {
        ms.event(&ptr(PointerKind::Up(Button::Left), p, Mods::NONE, t), PANE, VIEWPORT, g)
    }
    fn mv(ms: &mut MouseSelect, g: &Grid, p: Point, mods: Mods, t: u32) -> SelectOutcome {
        ms.event(&ptr(PointerKind::Move, p, mods, t), PANE, VIEWPORT, g)
    }

    fn names(o: &SelectOutcome) -> Vec<&str> {
        o.response.actions.iter().map(|(a, _)| a.0.as_ref()).collect()
    }

    fn arg_ids(a: &ActionArgs, k: &str) -> Vec<u64> {
        a.entries(k).iter().map(|e| e.0).collect()
    }

    /// Un punto vacío (entre celdas, dentro de la vista).
    fn gap() -> Point {
        Point::new(VIEWPORT.x + 83.0, VIEWPORT.y + 30.0)
    }

    #[test]
    fn clic_selecciona_con_set() {
        let g = Grid::new(12);
        let mut ms = MouseSelect::new();
        let o = down(&mut ms, &g, center(&g, 5), Mods::NONE, 100);
        assert_eq!(names(&o), ["sel.set"]);
        let a = &o.response.actions[0].1;
        assert_eq!(a.entry("entry"), Some(EntryId(6)));
        assert_eq!(a.pane(), Some(PANE));
        assert!(o.response.consumed);
        let o = up(&mut ms, &g, center(&g, 5), 120);
        assert!(o.response.actions.is_empty());
    }

    #[test]
    fn ctrl_clic_alterna_y_shift_clic_rango() {
        let g = Grid::new(12);
        let mut ms = MouseSelect::new();
        let o = down(&mut ms, &g, center(&g, 2), Mods::CTRL, 0);
        assert_eq!(names(&o), ["sel.toggle"]);
        assert_eq!(o.response.actions[0].1.entry("entry"), Some(EntryId(3)));
        up(&mut ms, &g, center(&g, 2), 10);
        let o = down(&mut ms, &g, center(&g, 9), Mods::SHIFT, 20);
        assert_eq!(names(&o), ["sel.range"]);
        assert_eq!(o.response.actions[0].1.entry("entry"), Some(EntryId(10)));
    }

    #[test]
    fn clic_en_vacio_deselecciona_al_soltar() {
        let g = Grid::new(12);
        g.select(&[1, 2]);
        let mut ms = MouseSelect::new();
        let o = down(&mut ms, &g, gap(), Mods::NONE, 0);
        assert!(o.response.actions.is_empty(), "no se borra al apretar: podría ser un rectángulo");
        let o = up(&mut ms, &g, gap(), 30);
        assert_eq!(names(&o), ["sel.none"]);
        assert_eq!(o.response.actions[0].1.pane(), Some(PANE));
    }

    #[test]
    fn ctrl_clic_en_vacio_no_borra() {
        let g = Grid::new(12);
        g.select(&[1]);
        let mut ms = MouseSelect::new();
        down(&mut ms, &g, gap(), Mods::CTRL, 0);
        assert!(up(&mut ms, &g, gap(), 5).response.actions.is_empty());
    }

    #[test]
    fn con_single_click_un_clic_abre_al_soltar() {
        let g = Grid::new(12);
        let mut ms = MouseSelect::with_config(SelectConfig { single_click: true, ..SelectConfig::default() });
        let p = center(&g, 1);
        down(&mut ms, &g, p, Mods::NONE, 1000);
        let o = up(&mut ms, &g, p, 1050);
        assert!(names(&o).contains(&"nav.open"), "{:?}", names(&o));
        // Con ctrl no abre: es para seleccionar.
        down(&mut ms, &g, p, Mods::CTRL, 3000);
        assert!(!names(&up(&mut ms, &g, p, 3050)).contains(&"nav.open"));
    }

    #[test]
    fn doble_clic_abre_y_lento_no() {
        let g = Grid::new(12);
        let mut ms = MouseSelect::new();
        let p = center(&g, 1);
        down(&mut ms, &g, p, Mods::NONE, 1000);
        up(&mut ms, &g, p, 1050);
        g.select(&[2]);
        let o = down(&mut ms, &g, p, Mods::NONE, 1200);
        assert_eq!(names(&o), ["nav.open"]);
        assert_eq!(o.response.actions[0].1.entry("entry"), Some(EntryId(2)));
        assert_eq!(o.response.actions[0].1.pane(), Some(PANE));
        up(&mut ms, &g, p, 1230);
        // Un tercer clic rápido no vuelve a abrir: empieza una cuenta nueva.
        let o = down(&mut ms, &g, p, Mods::NONE, 1300);
        assert!(!names(&o).contains(&"nav.open"));
        // Muy lento: no es doble clic.
        up(&mut ms, &g, p, 1310);
        let o = down(&mut ms, &g, p, Mods::NONE, 2000);
        assert!(!names(&o).contains(&"nav.open"));
        // Dos clics en entradas distintas tampoco.
        up(&mut ms, &g, p, 2010);
        let o = down(&mut ms, &g, center(&g, 3), Mods::NONE, 2100);
        assert_eq!(names(&o), ["sel.set"]);
    }

    #[test]
    fn clic_medio_y_laterales_pasan_al_keymap() {
        let g = Grid::new(12);
        let mut ms = MouseSelect::new();
        for b in [Button::Middle, Button::Back, Button::Forward] {
            let o = ms.event(&ptr(PointerKind::Down(b), center(&g, 1), Mods::NONE, 0), PANE, VIEWPORT, &g);
            assert_eq!(o, SelectOutcome::default());
            assert!(!o.response.consumed);
        }
    }

    #[test]
    fn clic_derecho_selecciona_si_no_estaba() {
        let g = Grid::new(12);
        let mut ms = MouseSelect::new();
        let ev = ptr(PointerKind::Down(Button::Right), center(&g, 4), Mods::NONE, 0);
        let o = ms.event(&ev, PANE, VIEWPORT, &g);
        assert_eq!(names(&o), ["sel.set"]);
        assert!(!o.response.consumed, "el menú contextual sigue su camino");
        g.select(&[5]);
        assert!(ms.event(&ev, PANE, VIEWPORT, &g).response.actions.is_empty());
    }

    #[test]
    fn fuera_de_la_vista_no_hace_nada() {
        let g = Grid::new(12);
        let mut ms = MouseSelect::new();
        let o = down(&mut ms, &g, Point::new(2.0, 2.0), Mods::NONE, 0);
        assert_eq!(o, SelectOutcome::default());
        assert!(!ms.is_pressed());
    }

    #[test]
    fn rectangulo_elastico_sin_ctrl() {
        let g = Grid::new(12);
        g.select(&[12]);
        let mut ms = MouseSelect::new();
        // Desde el hueco arriba a la izquierda de la celda 0 hasta el centro de la celda 5.
        let start = Point::new(VIEWPORT.x + 1.0, VIEWPORT.y + 1.0);
        assert!(down(&mut ms, &g, start, Mods::NONE, 0).response.actions.is_empty());
        let o = mv(&mut ms, &g, center(&g, 5), Mods::NONE, 10);
        assert_eq!(names(&o), ["sel.rect"]);
        let a = &o.response.actions[0].1;
        assert_eq!(arg_ids(a, "entries"), vec![1, 2, 5, 6]);
        assert_eq!(a.bool("add"), Some(false));
        assert_eq!(a.pane(), Some(PANE));
        assert!(ms.is_banding());
        assert!(o.response.damage.is_some());
        // Mismo conjunto: no se repite la acción.
        let o = mv(&mut ms, &g, Point::new(center(&g, 5).x + 1.0, center(&g, 5).y), Mods::NONE, 12);
        assert!(o.response.actions.is_empty());
        // Se achica: baja a la celda 1 y 2 (ids 1, 2).
        let o = mv(&mut ms, &g, center(&g, 1), Mods::NONE, 20);
        assert_eq!(arg_ids(&o.response.actions[0].1, "entries"), vec![1, 2]);
        // Soltar no agrega ni quita nada (ni sel.none).
        let o = up(&mut ms, &g, center(&g, 1), 30);
        assert!(o.response.actions.is_empty());
        assert!(!ms.is_pressed());
        assert!(o.response.damage.is_some(), "hay que borrar el rectángulo");
    }

    #[test]
    fn rectangulo_con_ctrl_suma_y_restaura_la_base() {
        let g = Grid::new(12);
        g.select(&[12]);
        let mut ms = MouseSelect::new();
        let start = Point::new(VIEWPORT.x + 1.0, VIEWPORT.y + 1.0);
        down(&mut ms, &g, start, Mods::CTRL, 0);
        let o = mv(&mut ms, &g, center(&g, 5), Mods::CTRL, 10);
        assert_eq!(names(&o), ["sel.rect"]);
        let a = &o.response.actions[0].1;
        assert_eq!(arg_ids(a, "entries"), vec![1, 2, 5, 6]);
        assert_eq!(a.bool("add"), Some(true));
        // Al achicar, primero vuelve a la base (12) y luego suma lo nuevo.
        let o = mv(&mut ms, &g, center(&g, 1), Mods::CTRL, 20);
        assert_eq!(names(&o), ["sel.rect", "sel.rect"]);
        let (reset, add) = (&o.response.actions[0].1, &o.response.actions[1].1);
        assert_eq!((arg_ids(reset, "entries"), reset.bool("add")), (vec![12], Some(false)));
        assert_eq!((arg_ids(add, "entries"), add.bool("add")), (vec![1, 2], Some(true)));
        // Sin base, restaurar es sel.none.
        let g2 = Grid::new(12);
        let mut ms = MouseSelect::new();
        down(&mut ms, &g2, start, Mods::CTRL, 0);
        mv(&mut ms, &g2, center(&g2, 5), Mods::CTRL, 10);
        let o = mv(&mut ms, &g2, center(&g2, 1), Mods::CTRL, 20);
        assert_eq!(names(&o), ["sel.none", "sel.rect"]);
    }

    #[test]
    fn rectangulo_vacio_sin_ctrl_limpia() {
        let g = Grid::new(12);
        g.select(&[3]);
        let mut ms = MouseSelect::new();
        down(&mut ms, &g, gap(), Mods::NONE, 0);
        // Se mueve pero no toca ninguna celda (queda en el hueco vertical).
        let o = mv(&mut ms, &g, Point::new(gap().x + 1.0, gap().y + 10.0), Mods::NONE, 5);
        assert_eq!(names(&o), ["sel.rect"]);
        assert!(arg_ids(&o.response.actions[0].1, "entries").is_empty());
    }

    #[test]
    fn umbral_distingue_clic_de_arrastre() {
        let g = Grid::new(12);
        let mut ms = MouseSelect::new();
        // Sobre el vacío: moverse 3 px no es rectángulo; al soltar es un clic.
        down(&mut ms, &g, gap(), Mods::NONE, 0);
        let o = mv(&mut ms, &g, Point::new(gap().x + 3.0, gap().y), Mods::NONE, 5);
        assert!(o.response.actions.is_empty() && !ms.is_banding());
        let o = up(&mut ms, &g, gap(), 10);
        assert_eq!(names(&o), ["sel.none"]);
        // Sobre una entrada: moverse 3 px no empieza arrastre.
        g.select(&[2]);
        let p = center(&g, 1);
        down(&mut ms, &g, p, Mods::NONE, 100);
        let o = mv(&mut ms, &g, Point::new(p.x + 3.0, p.y), Mods::NONE, 105);
        assert!(o.response.platform.is_empty());
        // 5 px sí.
        let o = mv(&mut ms, &g, Point::new(p.x + 5.0, p.y), Mods::NONE, 110);
        assert!(matches!(o.response.platform[0], PlatformRequest::StartDrag { .. }));
    }

    #[test]
    fn arrastrar_una_entrada_seleccionada_inicia_el_drag_con_toda_la_seleccion() {
        let g = Grid::new(12);
        g.select(&[2, 3, 7]);
        let mut ms = MouseSelect::new();
        let p = center(&g, 2);
        let o = down(&mut ms, &g, p, Mods::NONE, 0);
        assert!(o.response.actions.is_empty(), "no se colapsa la selección al apretar");
        let o = mv(&mut ms, &g, Point::new(p.x + 20.0, p.y + 20.0), Mods::NONE, 10);
        match &o.response.platform[..] {
            [PlatformRequest::StartDrag { paths, .. }] => assert_eq!(
                paths,
                &["/tmp/nido-test/archivo2", "/tmp/nido-test/archivo3", "/tmp/nido-test/archivo7"].map(PathBuf::from)
            ),
            otro => panic!("se esperaba StartDrag, salió {otro:?}"),
        }
        // El gesto terminó: soltar después no hace nada.
        assert!(up(&mut ms, &g, p, 20).response.actions.is_empty());
        let _ = DndAction::Copy;
    }

    #[test]
    fn clic_sin_arrastrar_en_seleccion_multiple_la_colapsa_al_soltar() {
        let g = Grid::new(12);
        g.select(&[2, 3, 7]);
        let mut ms = MouseSelect::new();
        let p = center(&g, 2);
        down(&mut ms, &g, p, Mods::NONE, 0);
        let o = up(&mut ms, &g, p, 10);
        assert_eq!(names(&o), ["sel.set"]);
        assert_eq!(o.response.actions[0].1.entry("entry"), Some(EntryId(3)));
    }

    #[test]
    fn arrastrar_una_entrada_sin_seleccionar_la_selecciona_y_arrastra_sola() {
        let g = Grid::new(12);
        g.select(&[9]);
        let mut ms = MouseSelect::new();
        let p = center(&g, 0);
        let o = down(&mut ms, &g, p, Mods::NONE, 0);
        assert_eq!(names(&o), ["sel.set"]);
        // El State todavía no aplicó sel.set (sigue siendo [9]): se arrastra solo la 1.
        let o = mv(&mut ms, &g, Point::new(p.x + 30.0, p.y), Mods::NONE, 10);
        match &o.response.platform[..] {
            [PlatformRequest::StartDrag { paths, .. }] => {
                assert_eq!(paths, &[PathBuf::from("/tmp/nido-test/archivo1")])
            }
            otro => panic!("{otro:?}"),
        }
    }

    #[test]
    fn ctrl_clic_que_deselecciona_no_arrastra() {
        let g = Grid::new(12);
        g.select(&[1, 2]);
        let mut ms = MouseSelect::new();
        let p = center(&g, 0);
        let o = down(&mut ms, &g, p, Mods::CTRL, 0);
        assert_eq!(names(&o), ["sel.toggle"]);
        let o = mv(&mut ms, &g, Point::new(p.x + 30.0, p.y), Mods::CTRL, 10);
        assert!(o.response.platform.is_empty());
    }

    #[test]
    fn autoscroll_con_wakein_y_sin_polling() {
        let mut g = Grid::new(40);
        g.cell = (80.0, 60.0);
        let mut ms = MouseSelect::new();
        let start = Point::new(VIEWPORT.x + 1.0, VIEWPORT.y + 1.0);
        down(&mut ms, &g, start, Mods::NONE, 0);
        // En medio de la vista: arrastra pero no hay autoscroll ni despertar.
        let o = mv(&mut ms, &g, Point::new(VIEWPORT.x + 100.0, VIEWPORT.y + 150.0), Mods::NONE, 10);
        assert!(!o.response.platform.iter().any(|p| matches!(p, PlatformRequest::WakeIn { .. })));
        assert_eq!(o.scroll_by, None);
        // Pegado al borde inferior: pide despertar (una sola vez aunque haya más Move).
        let edge = Point::new(VIEWPORT.x + 100.0, VIEWPORT.bottom() - 2.0);
        let o = mv(&mut ms, &g, edge, Mods::NONE, 20);
        assert!(o.response.platform.contains(&PlatformRequest::WakeIn { ms: 16 }));
        let o = mv(&mut ms, &g, Point::new(edge.x + 1.0, edge.y), Mods::NONE, 22);
        assert!(!o.response.platform.iter().any(|p| matches!(p, PlatformRequest::WakeIn { .. })));
        // Llega el despertar: desplaza hacia abajo y pide el siguiente.
        let before = ms.band_rect(VIEWPORT, g.scroll());
        let o = ms.tick(36, PANE, VIEWPORT, &g);
        let by = o.scroll_by.expect("debe desplazar");
        assert!(by.y > 0.0 && by.x == 0.0, "{by:?}");
        assert!(o.response.platform.contains(&PlatformRequest::WakeIn { ms: 16 }));
        // El rectángulo en pantalla se estira hacia arriba con el scroll pedido.
        let before = before.expect("hay rectángulo");
        assert!(o.response.damage.is_some_and(|d| d.y <= before.y));
        // La vista aplica el desplazamiento y el siguiente tick sigue.
        g.scroll.set(Point::new(0.0, by.y));
        let o = ms.tick(52, PANE, VIEWPORT, &g);
        assert!(o.scroll_by.is_some_and(|b| b.y > 0.0));
        // El puntero vuelve al centro: el siguiente despertar no desplaza ni pide otro.
        mv(&mut ms, &g, Point::new(VIEWPORT.x + 100.0, VIEWPORT.y + 150.0), Mods::NONE, 60);
        let o = ms.tick(68, PANE, VIEWPORT, &g);
        assert_eq!(o.scroll_by, None);
        assert!(o.response.platform.is_empty());
        // Al soltar no queda nada pendiente.
        up(&mut ms, &g, edge, 70);
        assert_eq!(ms.tick(90, PANE, VIEWPORT, &g), SelectOutcome::default());
    }

    #[test]
    fn autoscroll_arriba_y_proporcional_a_la_cercania() {
        let g = Grid::new(40);
        g.scroll.set(Point::new(0.0, 400.0));
        let mut ms = MouseSelect::new();
        down(&mut ms, &g, Point::new(VIEWPORT.x + 80.0, VIEWPORT.y + 100.0), Mods::NONE, 0);
        // Justo dentro de la franja: lento.
        mv(&mut ms, &g, Point::new(VIEWPORT.x + 100.0, VIEWPORT.y + 20.0), Mods::NONE, 5);
        let lento = ms.tick(21, PANE, VIEWPORT, &g).scroll_by.unwrap();
        // Afuera de la vista: máxima velocidad.
        mv(&mut ms, &g, Point::new(VIEWPORT.x + 100.0, VIEWPORT.y - 50.0), Mods::NONE, 25);
        let rapido = ms.tick(37, PANE, VIEWPORT, &g).scroll_by.unwrap();
        assert!(lento.y < 0.0 && rapido.y < lento.y, "{lento:?} {rapido:?}");
        // 900 px/s * 16 ms = 14.4 px.
        assert!((rapido.y + 14.4).abs() < 0.1, "{rapido:?}");
    }

    #[test]
    fn autoscroll_se_detiene_en_el_limite_y_sin_scroll_horizontal() {
        // 12 entradas = 3 filas de 60 en una vista de 300: no hay nada que desplazar.
        let g = Grid::new(12);
        let mut ms = MouseSelect::new();
        down(&mut ms, &g, Point::new(VIEWPORT.x + 1.0, VIEWPORT.y + 1.0), Mods::NONE, 0);
        let o = mv(&mut ms, &g, Point::new(VIEWPORT.x + 100.0, VIEWPORT.bottom() - 2.0), Mods::NONE, 10);
        assert!(o.response.platform.is_empty(), "sin scroll posible no se pide despertar");
        // Al costado derecho de una vista sin scroll horizontal, tampoco.
        let o = mv(&mut ms, &g, Point::new(VIEWPORT.right() - 2.0, VIEWPORT.y + 150.0), Mods::NONE, 20);
        assert!(o.response.platform.is_empty());
        // Con contenido de sobra, al llegar al final se deja de pedir despertares.
        let g = Grid::new(40); // 10 filas = 600, máximo 300
        g.scroll.set(Point::new(0.0, 290.0));
        let mut ms = MouseSelect::new();
        down(&mut ms, &g, Point::new(VIEWPORT.x + 1.0, VIEWPORT.y + 1.0), Mods::NONE, 0);
        let o = mv(&mut ms, &g, Point::new(VIEWPORT.x + 100.0, VIEWPORT.bottom() + 40.0), Mods::NONE, 10);
        assert!(o.response.platform.contains(&PlatformRequest::WakeIn { ms: 16 }));
        let o = ms.tick(26, PANE, VIEWPORT, &g);
        let by = o.scroll_by.expect("desplaza lo que queda");
        assert_eq!(by.y, 10.0, "recortado al límite");
        assert!(o.response.platform.is_empty(), "ya en el límite: no hay otro despertar");
        g.scroll.set(Point::new(0.0, 300.0));
        assert_eq!(ms.tick(42, PANE, VIEWPORT, &g), SelectOutcome::default());
    }

    #[test]
    fn la_zona_crece_con_el_scroll_aplicado() {
        let g = Grid::new(40);
        let mut ms = MouseSelect::new();
        down(&mut ms, &g, Point::new(VIEWPORT.x + 1.0, VIEWPORT.y + 1.0), Mods::NONE, 0);
        let edge = Point::new(VIEWPORT.x + 60.0, VIEWPORT.bottom() - 1.0);
        let o = mv(&mut ms, &g, edge, Mods::NONE, 10);
        let n0 = arg_ids(&o.response.actions[0].1, "entries").len();
        let mut last = n0;
        let mut t = 10;
        for _ in 0..30 {
            t += 16;
            let o = ms.tick(t, PANE, VIEWPORT, &g);
            if let Some(b) = o.scroll_by {
                let s = g.scroll();
                g.scroll.set(Point::new(s.x, s.y + b.y));
            }
            if let Some((_, a)) = o.response.actions.last() {
                last = arg_ids(a, "entries").len();
            }
        }
        assert!(last > n0, "la selección debe crecer al desplazar: {n0} -> {last}");
    }

    #[test]
    fn escape_cancela_y_restaura() {
        let g = Grid::new(12);
        g.select(&[12]);
        let mut ms = MouseSelect::new();
        down(&mut ms, &g, Point::new(VIEWPORT.x + 1.0, VIEWPORT.y + 1.0), Mods::NONE, 0);
        mv(&mut ms, &g, center(&g, 5), Mods::NONE, 10);
        let esc =
            UiEvent::Key { key: KeyName("escape".into()), mods: Mods::NONE, text: None, pressed: true, repeat: false };
        let o = ms.event(&esc, PANE, VIEWPORT, &g);
        // Vuelve a la selección de antes del rectángulo ([12]), no la borra.
        assert_eq!(names(&o), ["sel.rect"]);
        let a = &o.response.actions[0].1;
        assert_eq!((arg_ids(a, "entries"), a.bool("add")), (vec![12], Some(false)));
        assert!(!ms.is_pressed());
        // Sin selección previa, restaurar es sel.none.
        let g = Grid::new(12);
        down(&mut ms, &g, Point::new(VIEWPORT.x + 1.0, VIEWPORT.y + 1.0), Mods::NONE, 100);
        mv(&mut ms, &g, center(&g, 5), Mods::NONE, 110);
        assert_eq!(names(&ms.event(&esc, PANE, VIEWPORT, &g)), ["sel.none"]);
        // Sin gesto, escape pasa de largo.
        assert_eq!(ms.event(&esc, PANE, VIEWPORT, &g), SelectOutcome::default());
    }

    #[test]
    fn el_rectangulo_se_recorta_a_la_vista_y_sigue_el_scroll() {
        let g = Grid::new(40);
        let mut ms = MouseSelect::new();
        down(&mut ms, &g, Point::new(VIEWPORT.x + 80.0, VIEWPORT.y + 58.0), Mods::NONE, 0);
        mv(&mut ms, &g, Point::new(VIEWPORT.x + 200.0, VIEWPORT.y + 120.0), Mods::NONE, 5);
        let r = ms.band_rect(VIEWPORT, Point::default()).unwrap();
        assert_eq!(r, Rect::new(VIEWPORT.x + 80.0, VIEWPORT.y + 58.0, 120.0, 62.0));
        // Con el contenido desplazado 30 px, el ancla sube 30 px en pantalla.
        let r = ms.band_rect(VIEWPORT, Point::new(0.0, 30.0)).unwrap();
        assert_eq!(r.y, VIEWPORT.y + 28.0);
        // Si el puntero sale de la vista, el rectángulo queda recortado.
        mv(&mut ms, &g, Point::new(VIEWPORT.x - 40.0, VIEWPORT.y + 120.0), Mods::NONE, 9);
        let r = ms.band_rect(VIEWPORT, Point::default()).unwrap();
        assert_eq!(r.x, VIEWPORT.x);
    }

    #[test]
    fn hit_distingue_entrada_y_vacio() {
        let g = Grid::new(12);
        let ms = MouseSelect::new();
        assert_eq!(ms.hit(center(&g, 3), VIEWPORT, &g), Some(HitTarget::Entry));
        assert_eq!(ms.hit(gap(), VIEWPORT, &g), Some(HitTarget::Empty));
        assert_eq!(ms.hit(Point::new(0.0, 0.0), VIEWPORT, &g), None);
    }

    /// Snapshot del rectángulo elástico sobre una grilla de prueba.
    #[test]
    fn snapshot_rectangulo_elastico() {
        let theme = Theme::default();
        let g = Grid::new(20);
        g.select(&[1, 2, 5, 6]);
        let mut ms = MouseSelect::new();
        down(&mut ms, &g, Point::new(VIEWPORT.x + 2.0, VIEWPORT.y + 2.0), Mods::NONE, 0);
        mv(&mut ms, &g, center(&g, 5), Mods::NONE, 10);
        let (w, h) = (420u32, 330u32);
        let mut canvas = Canvas::new(Backend::default(), w, h, 1.0);
        canvas.begin(&[]);
        canvas.fill_rect(Rect::new(0.0, 0.0, w as f32, h as f32), theme.colors.bg);
        canvas.fill_rect(VIEWPORT, theme.colors.surface);
        canvas.clip_push(VIEWPORT, 0.0);
        let sel = g.selected();
        for i in 0..g.n {
            let c = g.cell_rect(i).translate(VIEWPORT.x, VIEWPORT.y);
            let on = sel.contains(&EntryId(i as u64 + 1));
            let (fill, edge) = if on {
                (theme.colors.selection, theme.colors.accent)
            } else {
                (theme.colors.surface_alt, theme.colors.border)
            };
            canvas.fill_rounded(c, theme.metrics.radius, fill);
            canvas.stroke_rounded(c, theme.metrics.radius, 1.0, edge);
        }
        canvas.clip_pop();
        ms.paint(&mut canvas, VIEWPORT, g.scroll(), &theme);
        canvas.finish();
        let dir = nido_core::test_shots_dir("ola-2");
        std::fs::create_dir_all(&dir).unwrap();
        canvas.save_png(&dir.join("W2-4-rectangulo-elastico.png")).unwrap();
        // Algo se pintó encima de la grilla: el pixel dentro del rectángulo difiere del fondo.
        let px = |x: usize, y: usize| {
            let o = (y * w as usize + x) * 4;
            canvas.pixels()[o..o + 4].to_vec()
        };
        assert_ne!(px(100, 100), px(300, 300));
        // Sin rectángulo, paint no dibuja nada.
        ms.event(&ptr(PointerKind::Up(Button::Left), center(&g, 5), Mods::NONE, 20), PANE, VIEWPORT, &g);
        assert!(ms.band_rect(VIEWPORT, g.scroll()).is_none());
    }
}
