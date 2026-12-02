//! Barra lateral (W3-2): lugares, dispositivos, red y papelera.
//!
//! [`Sidebar`] es una sola hoja que cabe dentro del scroll del esqueleto
//! ([`Slot::Sidebar`](crate::Slot::Sidebar)). Tiene tres secciones plegables:
//!
//! - **Lugares**: `config.places` en el orden local (se reordenan arrastrando). El que coincide
//!   con la ubicación del panel con foco se resalta. `trash:` muestra el icono lleno o vacío
//!   según [`Sidebar::trash_flag`].
//! - **Dispositivos**: `State::devices` que no son de red, con espacio libre (barra y texto) y,
//!   a la derecha, un botón de desmontar o expulsar.
//! - **Red**: los dispositivos de red guardados y la fila "Conectar a un servidor…".
//!
//! ## Qué devuelve cada clic
//!
//! | Clic izquierdo sobre | Acción |
//! |---|---|
//! | un lugar | `nav.place { place }` (en el panel con foco) |
//! | un dispositivo sin montar | `dev.mount { device }` |
//! | un dispositivo montado | `nav.open { device }` |
//! | el botón de un dispositivo | `dev.eject { device }` si `can_eject`, si no `dev.unmount` |
//! | "Conectar a un servidor…" | `dev.connect` |
//! | el título de una sección | `sidebar.toggle_section { section }` |
//! | soltar un lugar arrastrado | `sidebar.move_place { place, before }` |
//!
//! El clic medio y el derecho no pasan por aquí: los resuelve `keymap.toml`
//! (`mouse:middle@sidebar` → `nav.open_new_tab`, `mouse:right@sidebar` → `win.context_menu`)
//! con los argumentos de [`Widget::hit_args`] (`place` o `device`). El módulo del binario
//! (`places.rs`) le pasa a este widget los clics izquierdos *antes* que al keymap, porque
//! `mouse:left@sidebar` está ligado a `nav.open` y se llevaría el clic (y el arrastre).
//!
//! ## Estado
//!
//! El plegado y el orden de los lugares viven en el `State` (`Window::sidebar.collapsed` y
//! `place_order`; RFC 0008): el widget los lee en cada `layout`/`sync` y nunca los cambia por su
//! cuenta, solo devuelve las acciones. Ocultar un lugar es `sidebar.hide_place` (escribe
//! `config.places[i].hidden`, que el widget respeta). `set_collapsed`, `move_place` y
//! `set_place_hidden` quedan como API local (tests, uso sin estado): lo plegado y el orden se
//! pisan con el del estado en el siguiente `layout`.
//!
//! El widget nunca toca el disco: la papelera llena/vacía se la avisa el módulo con un
//! `AtomicBool`.

use crate::core::paint::text_style;
use crate::{Constraints, Cx, PlatformRequest, Response, Widget};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::config::expand_home;
use nido_core::geom::{Point, Rect, Size};
use nido_core::i18n::{tr, tr_dyn};
use nido_core::ids::DeviceId;
use nido_core::input::{Button, HitTarget, PointerKind, UiEvent};
use nido_core::location::Location;
use nido_core::state::{Device, DeviceKind, SidebarSection, State};
use nido_px::{Canvas, Filter, Weight};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(test)]
mod tests;

/// Alto de un título de sección.
const HEADER_H: f32 = 26.0;
/// Alto extra de un dispositivo montado con tamaño conocido (texto y barra de espacio libre).
const DEVICE_EXTRA: f32 = 6.0;
/// Entre la base del nombre de un disco y su barra de uso.
const GAP_BAR: f32 = 6.0;
const TOP: f32 = 12.0;
const SECTION_GAP: f32 = 10.0;
const BOTTOM: f32 = 8.0;
const ICON: f32 = 16.0;
const BUTTON: f32 = 22.0;
/// Cuánto hay que mover el mouse con el botón apretado para que sea un arrastre.
const DRAG_SLOP: f32 = 5.0;

/// Una fila de la barra lateral.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Header(SidebarSection),
    /// Índice en `config.places`.
    Place(usize),
    Device(DeviceId),
    /// "Conectar a un servidor…".
    Connect,
}

#[derive(Clone, Copy, Debug)]
struct Row {
    kind: Kind,
    /// Posición y alto relativos a lo alto del widget.
    y: f32,
    h: f32,
    /// Tiene botón de desmontar/expulsar a la derecha.
    button: bool,
}

/// A qué apunta el puntero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Row(usize),
    /// El botón de desmontar/expulsar de la fila `n`.
    Button(usize),
}

#[derive(Clone, Copy, Debug)]
struct Press {
    target: Target,
    pos: Point,
    dragging: bool,
}

/// La barra lateral.
pub struct Sidebar {
    rows: Vec<Row>,
    /// Alto de fila de lugares (del tema; el hit-test no tiene `cx`).
    row_h: f32,
    /// Secciones plegadas (copia de `Window::sidebar.collapsed`).
    collapsed: Vec<SidebarSection>,
    /// Orden de `config.places` (una permutación de `0..n`; copia de `sidebar.place_order`).
    order: Vec<usize>,
    /// Lugares ocultos solo en este widget (además de los `hidden` de `config.places`).
    hidden: HashSet<usize>,
    hover: Option<Target>,
    press: Option<Press>,
    /// Posición de soltado de un arrastre en curso (índice entre los lugares visibles).
    drop_slot: Option<usize>,
    trash_full: Arc<AtomicBool>,
}

impl Default for Sidebar {
    fn default() -> Self {
        Self::new()
    }
}

/// Una fila de dispositivo con texto de espacio libre y barra.
fn two_lines(d: &Device) -> bool {
    d.mount.is_some() && d.size.is_some() && d.free.is_some()
}

/// La acción del botón de un dispositivo: expulsar si se puede, si no desmontar.
fn button_action(d: &Device) -> Option<&'static str> {
    if d.can_eject {
        Some("dev.eject")
    } else if d.mount.is_some() && d.can_unmount {
        Some("dev.unmount")
    } else {
        None
    }
}

/// El mismo tamaño legible que la lista (un solo redondeo en toda la interfaz).
pub fn human_size(bytes: u64) -> String {
    crate::list::format::size(bytes)
}

fn device_icons(d: &Device) -> Vec<&str> {
    let mut v: Vec<&str> = vec![];
    if let Some(i) = &d.icon {
        v.push(i);
    }
    v.extend(match d.kind {
        DeviceKind::Disk => ["drive-harddisk", "drive-harddisk-symbolic"],
        DeviceKind::Usb => ["drive-removable-media-usb", "drive-removable-media"],
        DeviceKind::Card => ["media-flash", "drive-removable-media"],
        DeviceKind::Optical => ["media-optical", "drive-optical"],
        DeviceKind::Phone => ["phone", "multimedia-player"],
        DeviceKind::Camera => ["camera-photo", "camera"],
        DeviceKind::Network => ["folder-remote", "network-server"],
    });
    v.push("drive-harddisk");
    v
}

/// ¿Esta ubicación es la de este lugar?
fn place_is_here(path: &str, here: &Location) -> bool {
    match here {
        Location::Trash => path == "trash:" || path == "trash:///",
        Location::Local(p) => !path.contains("://") && path != "trash:" && expand_home(path) == *p,
        Location::Remote(u) => path == u,
        _ => false,
    }
}

fn device_is_here(d: &Device, here: &Location) -> bool {
    match here {
        Location::Device(id) => *id == d.id,
        Location::Local(p) => {
            d.mount.as_ref().is_some_and(|m| p == m || (m != std::path::Path::new("/") && p.starts_with(m)))
        }
        _ => false,
    }
}

impl Sidebar {
    pub fn new() -> Self {
        Sidebar {
            rows: vec![],
            row_h: 30.0,
            collapsed: vec![],
            order: vec![],
            hidden: HashSet::new(),
            hover: None,
            press: None,
            drop_slot: None,
            trash_full: Arc::new(AtomicBool::new(false)),
        }
    }

    /// El aviso de "la papelera tiene cosas". Lo escribe quien mira el disco (en otro hilo).
    pub fn trash_flag(&self) -> Arc<AtomicBool> {
        self.trash_full.clone()
    }

    /// Usa este aviso en lugar del propio (para compartirlo entre ventanas).
    pub fn set_trash_flag(&mut self, f: Arc<AtomicBool>) {
        self.trash_full = f;
    }

    /// Pliega o despliega una sección (solo en el widget; el estado manda en el siguiente layout).
    pub fn set_collapsed(&mut self, s: SidebarSection, collapsed: bool) {
        self.collapsed.retain(|x| *x != s);
        if collapsed {
            self.collapsed.push(s);
        }
    }

    pub fn is_collapsed(&self, s: SidebarSection) -> bool {
        self.collapsed.contains(&s)
    }

    /// Oculta o muestra un lugar (índice de `config.places`) solo en el widget. Lo normal es
    /// `sidebar.hide_place`, que lo guarda en `config.places`.
    pub fn set_place_hidden(&mut self, place: usize, hidden: bool) {
        if hidden {
            self.hidden.insert(place);
        } else {
            self.hidden.remove(&place);
        }
    }

    /// El orden actual de los lugares (índices de `config.places`), incluidos los ocultos.
    pub fn place_order(&self) -> &[usize] {
        &self.order
    }

    /// Mueve el lugar `place` para que quede antes de `before` (`None` = al final), solo en el
    /// widget. Lo normal es `sidebar.move_place`, que lo guarda en el estado.
    pub fn move_place(&mut self, place: usize, before: Option<usize>) {
        let Some(from) = self.order.iter().position(|p| *p == place) else { return };
        if before == Some(place) {
            return;
        }
        self.order.remove(from);
        let at = before.and_then(|b| self.order.iter().position(|p| *p == b)).unwrap_or(self.order.len());
        self.order.insert(at, place);
    }

    /// Cuántas filas hay (títulos incluidos), para los tests.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// El alto de contenido que ocupa.
    pub fn content_height(&self) -> f32 {
        self.rows.last().map(|r| r.y + r.h + BOTTOM).unwrap_or(TOP + BOTTOM)
    }

    /// Los lugares visibles, en orden.
    fn visible_places(&self, state: &State) -> Vec<usize> {
        self.order
            .iter()
            .copied()
            .filter(|i| state.config.places.get(*i).is_some_and(|p| !p.hidden) && !self.hidden.contains(i))
            .collect()
    }

    /// Rehace la lista de filas a partir del estado. Devuelve si cambió algo que pida layout.
    fn rebuild(&mut self, state: &State, win: nido_core::ids::WindowId, row_h: f32) -> bool {
        self.row_h = row_h;
        // Plegado y orden salen del estado (RFC 0008); un orden que ya no es una permutación de
        // `config.places` (cambió la cantidad) se ignora.
        let n = state.config.places.len();
        match state.window(win) {
            Some(w) => {
                self.collapsed.clone_from(&w.sidebar.collapsed);
                self.order = w.sidebar.order(n);
            }
            None => {
                if self.order.len() != n {
                    self.order = (0..n).collect();
                }
            }
        }
        let sig = |rows: &[Row]| -> Vec<(Kind, i32, i32, bool)> {
            rows.iter().map(|r| (r.kind, r.y as i32, r.h as i32, r.button)).collect()
        };
        let before = sig(&self.rows);
        let mut rows = vec![];
        let mut y = TOP;
        let push = |rows: &mut Vec<Row>, kind: Kind, h: f32, button: bool, y: &mut f32| {
            rows.push(Row { kind, y: *y, h, button });
            *y += h;
        };

        let is_trash =
            |i: &usize| state.config.places.get(*i).is_some_and(|p| p.path == "trash:" || p.path == "trash:///");
        let (trash, places): (Vec<usize>, Vec<usize>) = self.visible_places(state).into_iter().partition(is_trash);
        if !places.is_empty() {
            push(&mut rows, Kind::Header(SidebarSection::Places), HEADER_H, false, &mut y);
            if !self.is_collapsed(SidebarSection::Places) {
                for i in places {
                    push(&mut rows, Kind::Place(i), row_h, false, &mut y);
                }
            }
            y += SECTION_GAP;
        }
        let (net, local): (Vec<&Device>, Vec<&Device>) =
            state.devices.iter().partition(|d| d.kind == DeviceKind::Network);
        if !local.is_empty() {
            push(&mut rows, Kind::Header(SidebarSection::Devices), HEADER_H, false, &mut y);
            if !self.is_collapsed(SidebarSection::Devices) {
                for d in local {
                    let h = row_h + if two_lines(d) { DEVICE_EXTRA } else { 0.0 };
                    push(&mut rows, Kind::Device(d.id), h, button_action(d).is_some(), &mut y);
                }
            }
            y += SECTION_GAP;
        }
        push(&mut rows, Kind::Header(SidebarSection::Network), HEADER_H, false, &mut y);
        if !self.is_collapsed(SidebarSection::Network) {
            for d in net {
                push(&mut rows, Kind::Device(d.id), row_h, button_action(d).is_some(), &mut y);
            }
            push(&mut rows, Kind::Connect, row_h, false, &mut y);
        }
        if !trash.is_empty() {
            y += SECTION_GAP;
            push(&mut rows, Kind::Header(SidebarSection::System), HEADER_H, false, &mut y);
            if !self.is_collapsed(SidebarSection::System) {
                for i in trash {
                    push(&mut rows, Kind::Place(i), row_h, false, &mut y);
                }
            }
        }
        self.rows = rows;
        if self.hover.is_some_and(|t| self.row_of(t).is_none()) {
            self.hover = None;
        }
        if self.press.is_some_and(|p| self.row_of(p.target).is_none()) {
            self.press = None;
            self.drop_slot = None;
        }
        before != sig(&self.rows)
    }

    fn row_of(&self, t: Target) -> Option<&Row> {
        match t {
            Target::Row(i) | Target::Button(i) => self.rows.get(i),
        }
    }

    fn row_rect(&self, i: usize, b: Rect) -> Rect {
        match self.rows.get(i) {
            Some(r) => Rect::new(b.x + 10.0, b.y + r.y, (b.w - 20.0).max(0.0), r.h),
            None => Rect::default(),
        }
    }

    /// El botón de desmontar/expulsar de la fila `i` (si tiene).
    fn button_rect(&self, i: usize, b: Rect) -> Option<Rect> {
        if !self.rows.get(i)?.button {
            return None;
        }
        let r = self.row_rect(i, b);
        Some(Rect::new(r.right() - BUTTON - 4.0, r.y + (self.row_h - BUTTON) / 2.0, BUTTON, BUTTON))
    }

    /// Qué hay bajo `p`.
    fn target_at(&self, p: Point, b: Rect) -> Option<Target> {
        if !b.contains(p) {
            return None;
        }
        let y = p.y - b.y;
        let i = self.rows.iter().position(|r| y >= r.y && y < r.y + r.h)?;
        if self.button_rect(i, b).is_some_and(|r| r.contains(p)) {
            return Some(Target::Button(i));
        }
        Some(Target::Row(i))
    }

    fn target_rect(&self, t: Target, b: Rect) -> Rect {
        match t {
            Target::Row(i) => self.row_rect(i, b),
            Target::Button(i) => self.button_rect(i, b).unwrap_or_else(|| self.row_rect(i, b)),
        }
    }

    /// Entre los lugares visibles, antes de cuál cae `y` (0…n).
    fn slot_for(&self, y: f32, b: Rect) -> usize {
        let mut n = 0;
        for r in self.rows.iter().filter(|r| matches!(r.kind, Kind::Place(_))) {
            if y < b.y + r.y + r.h / 2.0 {
                return n;
            }
            n += 1;
        }
        n
    }

    /// Y (absoluta) de la línea que marca dónde caería un arrastre.
    fn slot_y(&self, slot: usize, b: Rect) -> Option<f32> {
        let places: Vec<&Row> = self.rows.iter().filter(|r| matches!(r.kind, Kind::Place(_))).collect();
        match places.get(slot) {
            Some(r) => Some(b.y + r.y),
            None => places.last().map(|r| b.y + r.y + r.h),
        }
    }

    fn act(id: &'static str, args: ActionArgs) -> Response {
        Response::action(ActionId::new(id), args)
    }

    fn click(&mut self, t: Target, b: Rect, cx: &Cx) -> Response {
        let Some(row) = self.row_of(t).copied() else { return Response::default() };
        match (t, row.kind) {
            (Target::Button(_), Kind::Device(id)) => {
                let act = cx.state.devices.iter().find(|d| d.id == id).and_then(button_action);
                match act {
                    Some(a) => Self::act(a, ActionArgs::new().with("device", ActionArgs::id_value(id.0))),
                    None => Response::default(),
                }
            }
            (_, Kind::Header(s)) => {
                let name = match s {
                    SidebarSection::Places => "places",
                    SidebarSection::Devices => "devices",
                    SidebarSection::Network => "network",
                    SidebarSection::System => "system",
                };
                self.hover = None;
                let mut r = Self::act("sidebar.toggle_section", ActionArgs::new().with("section", name));
                r.damage = Some(b);
                r.consumed = true;
                r
            }
            (_, Kind::Place(i)) => Self::act("nav.place", ActionArgs::new().with("place", i as i64)),
            (_, Kind::Device(id)) => {
                let Some(d) = cx.state.devices.iter().find(|d| d.id == id) else { return Response::default() };
                let args = ActionArgs::new().with("device", ActionArgs::id_value(id.0));
                if d.mount.is_none() { Self::act("dev.mount", args) } else { Self::act("nav.open", args) }
            }
            (_, Kind::Connect) => Self::act("dev.connect", ActionArgs::new()),
        }
    }

    /// Termina un arrastre: reordena si soltó en otro lugar.
    fn finish_drag(&mut self, p: Press, state: &State, b: Rect) -> Response {
        if let Some(slot) = self.drop_slot.take()
            && let Some(Kind::Place(pi)) = self.row_of(p.target).map(|r| r.kind)
        {
            let visible = self.visible_places(state);
            if let Some(from) = visible.iter().position(|v| *v == pi)
                && slot != from
                && slot != from + 1
            {
                let mut args = ActionArgs::new().with("place", pi as i64);
                if let Some(before) = visible.get(slot) {
                    args = args.with("before", *before as i64);
                }
                return Response {
                    damage: Some(b),
                    relayout: true,
                    consumed: true,
                    platform: vec![PlatformRequest::Cursor("default")],
                    ..Self::act("sidebar.move_place", args)
                };
            }
        }
        Response {
            damage: Some(b),
            relayout: true,
            consumed: true,
            platform: vec![PlatformRequest::Cursor("default")],
            ..Default::default()
        }
    }

    fn moved(&mut self, pos: Point, b: Rect) -> Response {
        if let Some(p) = self.press.as_mut() {
            if !p.dragging
                && ((pos.x - p.pos.x).abs() > DRAG_SLOP || (pos.y - p.pos.y).abs() > DRAG_SLOP)
                && let Target::Row(i) = p.target
                && matches!(self.rows.get(i).map(|r| r.kind), Some(Kind::Place(_)))
            {
                p.dragging = true;
            }
            if p.dragging {
                let slot = self.slot_for(pos.y, b);
                self.drop_slot = Some(slot);
                return Response {
                    damage: Some(b),
                    consumed: true,
                    platform: vec![PlatformRequest::Cursor("grabbing")],
                    ..Default::default()
                };
            }
        }
        let now = self.target_at(pos, b);
        if now == self.hover {
            return Response::default();
        }
        let mut dmg = None;
        for t in [self.hover, now].into_iter().flatten() {
            let r = self.target_rect(t, b);
            dmg = Some(dmg.map_or(r, |d: Rect| d.union(&r)));
        }
        self.hover = now;
        Response { damage: dmg, ..Default::default() }
    }

    /// Una fila de lugar o dispositivo sin botón (donde el keymap puede actuar).
    fn row_icon(cx: &mut Cx, canvas: &mut Canvas, names: &[&str], dst: Rect) {
        let s = canvas.scale();
        if cx.theme.effects.gloss {
            // Vidrio (Frutiger Aero): cada lugar es una burbuja de su color con el dibujo en
            // blanco, como los iconos de Vista.
            let orb = dst.inset(-2.5);
            let c = orb_color(names.first().copied().unwrap_or(""));
            let white = nido_px::Color::rgba(255, 255, 255, 255);
            let r = orb.w * 0.3;
            crate::core::effects::vgradient(
                canvas,
                orb,
                orb,
                r,
                c.mix(white, 0.35),
                c.mix(nido_px::Color::rgba(0, 0, 0, 255), 0.12),
            );
            crate::core::effects::gloss_with(canvas, orb, r, cx.theme, 0.7);
            for n in names {
                if let Some(img) = cx.icons.get_mono(n, (ICON * s).round() as u32, [255, 255, 255]) {
                    let h = canvas.upload(&img);
                    canvas.image(&h, dst.inset(2.0), Filter::Smooth, 1.0);
                    return;
                }
            }
            return;
        }
        let dst = if crate::core::effects::medallion(canvas, dst.inset(-4.0), cx.theme) { dst.inset(1.5) } else { dst };
        for n in names {
            // Los iconos de lugares toman el acento del tema (matugen), como en la maqueta.
            let a = cx.theme.colors.accent;
            if let Some(img) = cx.icons.get_mono(n, (ICON * s).round() as u32, [a.r, a.g, a.b]) {
                let h = canvas.upload(&img);
                canvas.image(&h, dst, Filter::Smooth, 1.0);
                return;
            }
        }
    }
}

impl Widget for Sidebar {
    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size {
        self.rebuild(cx.state, cx.window, cx.theme.metrics.sidebar_row_height);
        c.clamp(Size::new(c.max.w.min(1e6), self.content_height()))
    }

    fn paint(&mut self, canvas: &mut Canvas, b: Rect, cx: &mut Cx) {
        let theme = cx.theme;
        let k = &theme.colors;
        let s = canvas.scale();
        let Some(win) = cx.state.window(cx.window) else { return };
        let here = win.pane().location.clone();
        let title = text_style(theme.font.size_small, Weight::BOLD);
        let normal = text_style(theme.font.size, Weight::REGULAR);
        let radius = theme.metrics.radius - 2.0;
        let dragged = self.press.filter(|p| p.dragging).map(|p| p.target);
        let rh = self.row_h;
        let full = self.trash_full.load(Ordering::Relaxed);
        // El centro óptico de la letra: entre lo alto de las mayúsculas y la base (sin contar
        // lo que baja de la «p» o la «g»), igual para todas las filas.
        let cap_mid = {
            let h = cx.text.layout("H", &normal, None, s);
            h.ink().map_or(h.size.h / 2.0, |(_, y0, _, y1)| (y0 + y1) / 2.0)
        };
        let cap_h = {
            let h = cx.text.layout("H", &normal, None, s);
            h.ink().map_or(h.size.h * 0.7, |(_, y0, _, y1)| y1 - y0)
        };

        for i in 0..self.rows.len() {
            let row = self.rows[i];
            let r = self.row_rect(i, b);
            let hovered = self.hover == Some(Target::Row(i)) || self.hover == Some(Target::Button(i));
            let mid = r.y + rh / 2.0;
            match row.kind {
                Kind::Header(sec) => {
                    // Como Finder: el título en gris pequeño y la flechita de plegar solo con el
                    // puntero encima (o si está plegada, para que se note).
                    let (mx, my) = (r.right() - 12.0, r.y + r.h / 2.0);
                    let pts = if self.is_collapsed(sec) {
                        [(mx - 2.0, my - 4.0), (mx + 2.0, my), (mx - 2.0, my + 4.0)]
                    } else {
                        [(mx - 4.0, my - 2.0), (mx, my + 2.0), (mx + 4.0, my - 2.0)]
                    };
                    if hovered || self.is_collapsed(sec) {
                        canvas.line(Point::new(pts[0].0, pts[0].1), Point::new(pts[1].0, pts[1].1), 1.5, k.fg_dim);
                        canvas.line(Point::new(pts[1].0, pts[1].1), Point::new(pts[2].0, pts[2].1), 1.5, k.fg_dim);
                    }
                    let name = match sec {
                        SidebarSection::Places => tr("Favorites"),
                        SidebarSection::Devices => tr("Locations"),
                        SidebarSection::Network => tr("Network"),
                        SidebarSection::System => tr("System"),
                    };
                    let l = cx.text.layout(name, &title, Some(r.w - 32.0), s);
                    canvas.text(&l, Point::new(r.x + 8.0, r.y + r.h - l.size.h - 2.0), k.fg_dim);
                }
                Kind::Place(pi) => {
                    let Some(p) = cx.state.config.places.get(pi) else { continue };
                    let selected = place_is_here(&p.path, &here);
                    let is_trash = p.path == "trash:" || p.path == "trash:///";
                    if selected {
                        canvas.fill_rounded(r, radius, k.sidebar_selection.unwrap_or(k.accent.with_alpha(56)));
                        crate::core::effects::gloss(canvas, r, radius, cx.theme);
                    } else if hovered && dragged.is_none() {
                        canvas.fill_rounded(r, radius, k.hover);
                    }
                    let icon = [p.icon.as_deref().unwrap_or("folder"), "folder"];
                    let trash = ["user-trash-full", "user-trash", "folder"];
                    let empty = ["user-trash", "user-trash-empty", "folder"];
                    let names: &[&str] = if is_trash { if full { &trash } else { &empty } } else { &icon };
                    Self::row_icon(cx, canvas, names, Rect::new(r.x + 8.0, mid - ICON / 2.0, ICON, ICON));
                    let is_dragged = dragged == Some(Target::Row(i));
                    let color = if is_dragged { k.fg_dim } else { k.fg };
                    let l = cx.text.layout(&tr_dyn(&p.label), &normal, Some(r.w - 40.0), s);
                    canvas.text(&l, Point::new(r.x + 32.0, mid - cap_mid), color);
                }
                Kind::Device(id) => {
                    let Some(d) = cx.state.devices.iter().find(|d| d.id == id) else { continue };
                    let selected = device_is_here(d, &here);
                    if selected {
                        canvas.fill_rounded(r, radius, k.sidebar_selection.unwrap_or(k.accent.with_alpha(56)));
                        crate::core::effects::gloss(canvas, r, radius, cx.theme);
                    } else if hovered {
                        canvas.fill_rounded(r, radius, k.hover);
                    }
                    Self::row_icon(
                        cx,
                        canvas,
                        &device_icons(d),
                        Rect::new(r.x + 8.0, r.y + (r.h - ICON) / 2.0, ICON, ICON),
                    );
                    let button = self.button_rect(i, b);
                    let tw = r.w - 40.0 - if button.is_some() { BUTTON + 4.0 } else { 0.0 };
                    let mounted = d.mount.is_some();
                    let color = if selected || mounted { k.fg } else { k.fg_dim };
                    // Un servidor con nombre propio («Cambiar nombre») lo muestra en vez del suyo.
                    let label = d.url.as_ref().and_then(|u| cx.state.config.server_names.get(u)).unwrap_or(&d.label);
                    let l = cx.text.layout(label, &normal, Some(tw), s);
                    // Con barra de uso: el nombre y la barra juntos quedan al centro de la fila,
                    // y el icono también.
                    let (mid, bar_y) = if two_lines(d) {
                        let block = cap_h + GAP_BAR + 4.0;
                        let top = r.y + (r.h - block) / 2.0;
                        (top + cap_h / 2.0, top + cap_h + GAP_BAR)
                    } else {
                        (mid, 0.0)
                    };
                    if two_lines(d) {
                        let (size, free) = (d.size.unwrap_or(0), d.free.unwrap_or(0).min(d.size.unwrap_or(0)));
                        // Como la maqueta: el nombre y debajo solo la barra de uso (el espacio
                        // libre va en la barra de estado).
                        canvas.text(&l, Point::new(r.x + 32.0, mid - cap_mid), color);
                        let track = Rect::new(r.x + 32.0, bar_y, (r.w - 40.0).max(0.0), 4.0);
                        let gilt = cx.theme.effects.frame.is_some();
                        // Con marco: un frasco hundido con filete de oro y un líquido que brilla.
                        let track = if gilt { Rect::new(track.x, track.y - 2.0, track.w, 8.0) } else { track };
                        if gilt {
                            canvas.fill_rounded(
                                track,
                                4.0,
                                k.bg.with_alpha(255).mix(nido_px::Color::rgba(0, 0, 0, 255), 0.6),
                            );
                        } else {
                            canvas.fill_rounded(track, 2.0, k.border);
                        }
                        if size > 0 {
                            let used = 1.0 - free as f32 / size as f32;
                            let fill = Rect::new(track.x, track.y, (track.w * used).max(2.0).min(track.w), track.h);
                            let c = if used > 0.9 { k.danger } else { k.accent };
                            if gilt {
                                let liq = fill.inset(1.5);
                                let white = nido_px::Color::rgba(255, 240, 200, 255);
                                let black = nido_px::Color::rgba(0, 0, 0, 255);
                                crate::core::effects::vgradient(
                                    canvas,
                                    liq,
                                    liq,
                                    2.5,
                                    c.mix(white, 0.35),
                                    c.mix(black, 0.35),
                                );
                            } else {
                                canvas.fill_rounded(fill, 2.0, c);
                            }
                        }
                        if gilt {
                            crate::core::effects::gilt_edge(canvas, track.inset(-1.0), 5.0, cx.theme);
                        }
                    } else {
                        canvas.text(&l, Point::new(r.x + 32.0, mid - cap_mid), color);
                    }
                    if let Some(br) = button {
                        let over = self.hover == Some(Target::Button(i));
                        if over {
                            canvas.fill_rounded(br, radius, k.hover.mix(k.fg, 0.15));
                        }
                        let c = if over { k.fg } else { k.fg_dim };
                        // Un símbolo de expulsar: triángulo y barra.
                        let (cx0, cy0) = (br.x + br.w / 2.0, br.y + br.h / 2.0);
                        let p = |dx: f32, dy: f32| Point::new(cx0 + dx, cy0 + dy);
                        canvas.line(p(-5.0, 1.0), p(0.0, -4.0), 1.5, c);
                        canvas.line(p(0.0, -4.0), p(5.0, 1.0), 1.5, c);
                        canvas.line(p(-5.0, 1.0), p(5.0, 1.0), 1.5, c);
                        canvas.line(p(-5.0, 4.5), p(5.0, 4.5), 1.5, c);
                    }
                }
                Kind::Connect => {
                    if hovered {
                        canvas.fill_rounded(r, radius, k.hover);
                    }
                    Self::row_icon(
                        cx,
                        canvas,
                        &["network-server", "folder-remote", "network-workgroup"],
                        Rect::new(r.x + 8.0, mid - ICON / 2.0, ICON, ICON),
                    );
                    let l = cx.text.layout(tr("Connect to server…"), &normal, Some(r.w - 40.0), s);
                    canvas.text(&l, Point::new(r.x + 32.0, mid - cap_mid), k.fg_dim);
                }
            }
        }
        if let (Some(slot), true) = (self.drop_slot, dragged.is_some())
            && let Some(y) = self.slot_y(slot, b)
        {
            canvas.fill_rounded(Rect::new(b.x + 10.0, y - 1.0, (b.w - 20.0).max(0.0), 2.0), 1.0, k.accent);
        }
    }

    fn event(&mut self, ev: &UiEvent, b: Rect, cx: &mut Cx) -> Response {
        let UiEvent::Pointer { kind, pos, .. } = ev else { return Response::default() };
        match kind {
            PointerKind::Enter | PointerKind::Move => self.moved(*pos, b),
            PointerKind::Leave => match self.hover.take() {
                Some(t) => Response { damage: Some(self.target_rect(t, b)), ..Default::default() },
                None => Response::default(),
            },
            PointerKind::Down(Button::Left) => {
                self.press = self.target_at(*pos, b).map(|target| Press { target, pos: *pos, dragging: false });
                Response::consumed()
            }
            PointerKind::Up(Button::Left) => {
                let Some(p) = self.press.take() else { return Response::default() };
                if p.dragging {
                    return self.finish_drag(p, cx.state, b);
                }
                // Solo cuenta si se suelta donde se apretó.
                match self.target_at(*pos, b) {
                    Some(t) if t == p.target => self.click(t, b, cx),
                    _ => Response::consumed(),
                }
            }
            _ => Response::default(),
        }
    }

    fn hit(&self, p: Point, b: Rect) -> Option<HitTarget> {
        // Los títulos, los botones y "Conectar" quedan sin zona: el clic llega al widget en vez
        // de al keymap.
        match self.target_at(p, b)? {
            Target::Row(i) => {
                matches!(self.rows[i].kind, Kind::Place(_) | Kind::Device(_)).then_some(HitTarget::Sidebar)
            }
            Target::Button(_) => None,
        }
    }

    fn hit_args(&self, p: Point, b: Rect) -> ActionArgs {
        match self.target_at(p, b) {
            Some(Target::Row(i)) => match self.rows[i].kind {
                Kind::Place(pi) => ActionArgs::new().with("place", pi as i64),
                Kind::Device(id) => ActionArgs::new().with("device", ActionArgs::id_value(id.0)),
                _ => ActionArgs::new(),
            },
            _ => ActionArgs::new(),
        }
    }

    fn sync(&mut self, state: &State, cx: &mut Cx) -> bool {
        self.rebuild(state, cx.window, cx.theme.metrics.sidebar_row_height)
    }
}

/// El color de la burbuja de cada lugar con `effects.gloss`.
fn orb_color(name: &str) -> nido_px::Color {
    let rgb = match name {
        "user-home" | "go-home" => 0x2f8ae0,
        "user-desktop" => 0x18a3a8,
        "folder-documents" | "text-x-generic" => 0xe08a1e,
        "folder-download" => 0x3aa63a,
        "folder-pictures" | "image" => 0x8a5cd0,
        "folder-music" => 0xd84f9a,
        "folder-videos" => 0xd8503c,
        "user-trash" | "user-trash-full" | "user-trash-empty" | "edit-delete" => 0x6f8393,
        "network-workgroup" | "network-server" | "folder-remote" => 0x1fa0c8,
        _ => 0x4f78a8,
    };
    nido_px::Color::rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255)
}
