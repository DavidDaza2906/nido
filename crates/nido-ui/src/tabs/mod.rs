//! La barra de pestañas (W3-3), para `Slot::Tabs`.
//!
//! - Cada pestaña muestra el nombre de la carpeta del panel con foco, un icono y un botón de
//!   cerrar; la activa lleva el fondo de la ventana y una raya de acento.
//! - Clic (al soltar): activa (`tab.goto`). Botón de cerrar o clic medio (lo resuelve el keymap con
//!   `mouse:middle@tab`, porque [`Widget::hit_args`] aporta `tab`): `tab.close tab=<id>`.
//!   `+`: `tab.new`.
//! - Arrastrar una pestaña dentro de la barra la reordena (`tab.move_left`/`tab.move_right`
//!   con `tab=<id>`, tantas veces como lugares). Arrastrarla fuera de la barra, sobre una
//!   mitad de los paneles, anota un soltar en el [`DropState`]; el binario lo convierte en
//!   acciones con [`drop_actions`].
//! - Si no caben (`TAB_MIN_W`), la tira se desplaza con la rueda y se asegura de que la
//!   pestaña activa quede a la vista.
//! - El modo `layout.tabs` (`auto`, `always`, `never`) lo aplica el esqueleto (oculta el nodo).
//!
//! La barra solo devuelve acciones; nunca toca el estado.

pub mod geom;
#[cfg(test)]
mod tests;

use crate::core::text_style;
use crate::split::DropState;
use crate::{Constraints, Cx, PlatformRequest, Response, Widget};
use geom::{BarGeom, DRAG_SLOP, dragged_order};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::geom::{Point, Rect, Size};
use nido_core::ids::TabId;
use nido_core::input::{Button, HitTarget, PointerKind, UiEvent};
use nido_core::location::Location;
use nido_core::state::{Panes, Side, State};
use nido_px::{Canvas, Filter, Weight};
use std::rc::Rc;

/// Una acción con sus argumentos.
pub type Act = (ActionId, ActionArgs);

/// El título de una pestaña: el nombre de la carpeta.
pub fn tab_title(l: &Location) -> String {
    match l {
        Location::Local(p) => match p.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => p.to_string_lossy().into_owned(),
        },
        other => crate::core::skeleton::location_label(other),
    }
}

fn with_tab(id: &'static str, tab: TabId) -> Act {
    (ActionId::new(id), ActionArgs::new().with("tab", ActionArgs::id_value(tab.0)))
}

/// Activar la pestaña de posición `index` de `count`. `tab.goto n=9` es "la última" (como en los
/// navegadores), así que la novena de una lista más larga se alcanza con `tab.goto 1` y ocho
/// `tab.next` (ver `rfcs/0010`).
pub fn activate_actions(count: usize, index: usize) -> Vec<Act> {
    let goto = |n: usize| (ActionId::new("tab.goto"), ActionArgs::new().with("n", n as i64));
    if index == 8 && count > 9 {
        let mut v = vec![goto(1)];
        v.extend((0..8).map(|_| (ActionId::new("tab.next"), ActionArgs::new())));
        v
    } else {
        vec![goto(index + 1)]
    }
}

/// Mover la pestaña `tab` de la posición `from` a la `to`.
pub fn reorder_actions(tab: TabId, from: usize, to: usize) -> Vec<Act> {
    let id = if to > from { "tab.move_right" } else { "tab.move_left" };
    (0..from.abs_diff(to)).map(|_| with_tab(id, tab)).collect()
}

/// Los argumentos para llevar un panel a `loc`, o `None` si `nav.go` no sabe ir ahí.
fn go_args(loc: &Location) -> Option<ActionArgs> {
    match loc {
        Location::Local(p) => Some(ActionArgs::new().set_path("path", p)),
        Location::Trash => Some(ActionArgs::new().with("path", "trash:")),
        Location::Remote(u) => Some(ActionArgs::new().with("path", u.as_str())),
        Location::Device(_) | Location::Search { .. } => None,
    }
}

/// Qué hacer cuando se suelta la pestaña `tab` sobre la mitad `side` de los paneles.
///
/// - Una pestaña que no es la activa: su ubicación (la del panel con foco) se abre en ese panel
///   y la pestaña se cierra. Con un solo panel, la mitad derecha lo divide primero y abre ahí;
///   la izquierda reemplaza lo que muestra.
/// - La pestaña activa: arrastrada a la derecha con un solo panel, divide la vista (el nuevo
///   panel muestra la misma carpeta); en cualquier otro caso no hay nada que hacer.
/// - Ubicaciones a las que `nav.go` no sabe ir (dispositivos, búsquedas) no se sueltan.
pub fn drop_actions(state: &State, window: nido_core::ids::WindowId, tab: TabId, side: Side) -> Vec<Act> {
    let Some(win) = state.window(window) else { return vec![] };
    let Some(dragged) = win.tabs.iter().find(|t| t.id == tab) else { return vec![] };
    let split = |_: ()| (ActionId::new("pane.toggle_split"), ActionArgs::new());
    let active = win.tab();
    if active.id == tab {
        return match (&active.panes, side) {
            (Panes::Single(_), Side::Right) => vec![split(())],
            _ => vec![],
        };
    }
    let Some(args) = go_args(&dragged.panes.focused().location) else { return vec![] };
    let go = |a: ActionArgs| (ActionId::new("nav.go"), a);
    let mut out = vec![];
    match &active.panes {
        Panes::Single(p) => match side {
            Side::Left => out.push(go(args.with("pane", ActionArgs::id_value(p.id.0)))),
            Side::Right => {
                out.push(split(()));
                out.push((ActionId::new("pane.focus_other"), ActionArgs::new()));
                out.push(go(args));
            }
        },
        Panes::Split { left, right, .. } => {
            let p = if side == Side::Left { left } else { right };
            let pane = ActionArgs::id_value(p.id.0);
            out.push(go(args.with("pane", pane.clone())));
            out.push((ActionId::new("pane.focus"), ActionArgs::new().with("pane", pane)));
        }
    }
    out.push(with_tab("tab.close", tab));
    out
}

struct TabInfo {
    id: TabId,
    title: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    Nothing,
    Tab(usize),
    Close(usize),
    Plus,
}

struct Drag {
    from: usize,
    id: TabId,
    /// Dónde agarró la pestaña, desde su borde izquierdo.
    grab: f32,
    pos: Point,
}

struct Press {
    spot: Spot,
    start: Point,
    drag: Option<Drag>,
}

/// La barra de pestañas.
pub struct TabBar {
    shared: Rc<DropState>,
    tabs: Vec<TabInfo>,
    active: usize,
    last_active: Option<TabId>,
    reveal: bool,
    offset: f32,
    hover: Spot,
    press: Option<Press>,
}

impl TabBar {
    pub fn new(shared: Rc<DropState>) -> Self {
        TabBar {
            shared,
            tabs: vec![],
            active: 0,
            last_active: None,
            reveal: false,
            offset: 0.0,
            hover: Spot::Nothing,
            press: None,
        }
    }

    /// Cuántas pestañas conoce (para los tests).
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Cuánto está desplazada la tira.
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// Se está arrastrando una pestaña.
    pub fn dragging(&self) -> bool {
        self.press.as_ref().is_some_and(|p| p.drag.is_some())
    }

    /// Copia del estado lo que se pinta. Devuelve si cambió algo.
    fn refresh(&mut self, state: &State, window: nido_core::ids::WindowId) -> bool {
        let Some(win) = state.window(window) else { return false };
        let tabs: Vec<TabInfo> =
            win.tabs.iter().map(|t| TabInfo { id: t.id, title: tab_title(&t.panes.focused().location) }).collect();
        let active = win.active_tab.min(tabs.len().saturating_sub(1));
        let changed = tabs.len() != self.tabs.len()
            || active != self.active
            || tabs.iter().zip(&self.tabs).any(|(a, b)| a.id != b.id || a.title != b.title);
        self.tabs = tabs;
        self.active = active;
        let now = self.tabs.get(active).map(|t| t.id);
        if now != self.last_active {
            self.last_active = now;
            self.reveal = true;
        }
        changed
    }

    fn geom(&self, b: Rect) -> BarGeom {
        BarGeom::new(b, self.tabs.len(), self.offset)
    }

    /// Aplica el pedido pendiente de mostrar la pestaña activa, y acota el desplazamiento.
    fn fit(&mut self, b: Rect) {
        let g = self.geom(b);
        self.offset = if self.reveal && !self.tabs.is_empty() { g.reveal(self.active) } else { g.offset };
        self.reveal = false;
    }

    fn spot_at(&self, g: &BarGeom, p: Point) -> Spot {
        if let Some(i) = g.index_at(p) {
            if i < self.tabs.len() && g.close_rect(i).contains(p) && self.close_visible(i) {
                return Spot::Close(i);
            }
            return Spot::Tab(i);
        }
        if g.plus_rect().contains(p) { Spot::Plus } else { Spot::Nothing }
    }

    /// El botón de cerrar se ve en la activa y en la que tiene el puntero.
    fn close_visible(&self, i: usize) -> bool {
        i == self.active || matches!(self.hover, Spot::Tab(j) | Spot::Close(j) if j == i)
    }

    /// Mientras se arrastra: ¿el puntero sigue en la franja de la barra (reordenar)?
    fn in_band(b: Rect, p: Point) -> bool {
        p.y >= b.y - 14.0 && p.y <= b.bottom() + 14.0
    }

    fn paint_tab(&self, canvas: &mut Canvas, cx: &mut Cx, cell: Rect, i: usize, ghost: bool) {
        let k = &cx.theme.colors;
        let m = &cx.theme.metrics;
        let s = canvas.scale();
        let active = i == self.active;
        let hovered = matches!(self.hover, Spot::Tab(j) | Spot::Close(j) if j == i);
        if ghost {
            canvas.shadow(cell, m.radius_small, 8.0, nido_px::Color::rgba(0, 0, 0, 90));
            canvas.fill_rounded(cell, m.radius_small, k.surface_alt);
            canvas.stroke_rounded(cell, m.radius_small, 1.0, k.accent);
        } else if active {
            canvas.fill_rounded(cell, m.radius_small, k.bg);
        } else if hovered {
            canvas.fill_rounded(cell, m.radius_small, k.hover);
        }
        let Some(info) = self.tabs.get(i) else { return };
        let side = 14.0;
        let ix = cell.x + 10.0;
        if let Some(img) = cx.icons.get("folder", (side * s).round() as u32) {
            let h = canvas.upload(&img);
            canvas.image(&h, Rect::new(ix, cell.y + (cell.h - side) / 2.0, side, side), Filter::Smooth, 1.0);
        }
        let show_close = !ghost && self.close_visible(i);
        let right = if show_close { cell.right() - 30.0 } else { cell.right() - 10.0 };
        let tx = ix + side + 7.0;
        let st = text_style(cx.theme.font.size_small, if active { Weight::MEDIUM } else { Weight::REGULAR });
        let l = cx.text.layout(&info.title, &st, Some((right - tx).max(8.0)), s);
        let col = if active || ghost { k.fg } else { k.fg_dim };
        canvas.text(&l, Point::new(tx, cell.y + (cell.h - l.size.h) / 2.0), col);
        if active && !ghost {
            canvas.fill_rounded(Rect::new(cell.x + 10.0, cell.bottom() - 2.0, cell.w - 20.0, 2.0), 1.0, k.accent);
        }
        if show_close {
            let r = Rect::new(
                cell.right() - geom::CLOSE - 6.0,
                cell.y + (cell.h - geom::CLOSE) / 2.0,
                geom::CLOSE,
                geom::CLOSE,
            );
            let over = self.hover == Spot::Close(i);
            if over {
                canvas.fill_rounded(r, 4.0, k.selection);
            }
            cross(canvas, r, if over { k.fg } else { k.fg_dim });
        }
    }
}

/// Una `x` centrada en `r`.
fn cross(canvas: &mut Canvas, r: Rect, c: nido_px::Color) {
    let (cx, cy, d) = (r.x + r.w / 2.0, r.y + r.h / 2.0, 3.5);
    canvas.line(Point::new(cx - d, cy - d), Point::new(cx + d, cy + d), 1.5, c);
    canvas.line(Point::new(cx - d, cy + d), Point::new(cx + d, cy - d), 1.5, c);
}

impl Widget for TabBar {
    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size {
        self.refresh(cx.state, cx.window);
        c.clamp(Size::new(c.max.w.min(1e6), c.min.h))
    }

    fn paint(&mut self, canvas: &mut Canvas, b: Rect, cx: &mut Cx) {
        self.refresh(cx.state, cx.window);
        self.fit(b);
        let g = self.geom(b);
        let k = &cx.theme.colors;
        canvas.fill_rect(Rect::new(b.x, b.bottom() - 1.0, b.w, 1.0), k.border);

        let drag = self.press.as_ref().and_then(|p| p.drag.as_ref());
        let reorder = drag.filter(|d| Self::in_band(b, d.pos));
        // `order[ranura] = pestaña`: mientras se arrastra dentro de la barra, las demás se corren.
        let order = match reorder {
            Some(d) => dragged_order(self.tabs.len(), d.from, g.slot_for_x(d.pos.x)),
            None => (0..self.tabs.len()).collect(),
        };
        canvas.clip_push(g.strip, 0.0);
        for (slot, &i) in order.iter().enumerate() {
            let cell = g.cell(slot);
            if cell.right() < g.strip.x || cell.x > g.strip.right() {
                continue;
            }
            if drag.is_some_and(|d| d.from == i) {
                // El hueco de la pestaña que se lleva el puntero.
                let m = cx.theme.metrics.radius_small;
                canvas.fill_rounded(cell, m, k.hover.with_alpha(k.hover.a / 2));
                canvas.stroke_rounded(cell, m, 1.0, k.accent.with_alpha(120));
            } else {
                self.paint_tab(canvas, cx, cell, i, false);
            }
        }
        canvas.clip_pop();
        if g.overflows() {
            // Marcas de que hay más pestañas escondidas a cada lado.
            if g.offset > 0.5 {
                canvas.fill_rect(Rect::new(g.strip.x, b.y + 8.0, 2.0, b.h - 16.0), k.accent.with_alpha(160));
            }
            if g.offset < g.max_offset() - 0.5 {
                canvas
                    .fill_rect(Rect::new(g.strip.right() - 2.0, b.y + 8.0, 2.0, b.h - 16.0), k.accent.with_alpha(160));
            }
        }
        // El botón `+`.
        let p = g.plus_rect();
        if self.hover == Spot::Plus {
            canvas.fill_rounded(Rect::new(p.x + 2.0, p.y, p.w - 4.0, p.h), cx.theme.metrics.radius_small, k.hover);
        }
        let (cxp, cyp) = (p.x + p.w / 2.0, p.y + p.h / 2.0);
        let col = if self.hover == Spot::Plus { k.fg } else { k.fg_dim };
        canvas.line(Point::new(cxp - 5.0, cyp), Point::new(cxp + 5.0, cyp), 1.5, col);
        canvas.line(Point::new(cxp, cyp - 5.0), Point::new(cxp, cyp + 5.0), 1.5, col);
        // La pestaña que se arrastra, siguiendo al puntero (dentro de la barra).
        if let Some(d) = drag {
            let w = g.tab_w;
            let x = (d.pos.x - d.grab).clamp(b.x, (b.right() - w).max(b.x));
            let mut cell = g.cell(0);
            cell.x = x + 1.0;
            self.paint_tab(canvas, cx, cell, d.from, true);
        }
    }

    fn event(&mut self, ev: &UiEvent, b: Rect, cx: &mut Cx) -> Response {
        let UiEvent::Pointer { kind, pos, .. } = ev else { return Response::default() };
        self.refresh(cx.state, cx.window);
        self.fit(b);
        let g = self.geom(b);
        let pos = *pos;
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                if let Some(press) = self.press.as_mut() {
                    // Un clic se vuelve arrastre al pasar el umbral (solo desde una pestaña).
                    let mut started = false;
                    if press.drag.is_none()
                        && let Spot::Tab(i) | Spot::Close(i) = press.spot
                        && ((pos.x - press.start.x).hypot(pos.y - press.start.y)) >= DRAG_SLOP
                        && let Some(t) = self.tabs.get(i)
                    {
                        let grab = press.start.x - g.slot_rect(i).x;
                        press.drag = Some(Drag { from: i, id: t.id, grab, pos });
                        started = true;
                    }
                    let Some(d) = press.drag.as_mut() else { return Response::default() };
                    d.pos = pos;
                    let side = if Self::in_band(b, pos) { None } else { self.shared.side_at(pos) };
                    self.shared.target.set(side);
                    let mut r = Response::repaint(b);
                    if started {
                        r.platform.push(PlatformRequest::Cursor("grabbing"));
                    }
                    return r;
                }
                let now = self.spot_at(&g, pos);
                if now != self.hover {
                    self.hover = now;
                    return Response { damage: Some(b), ..Default::default() };
                }
                Response::default()
            }
            PointerKind::Leave => {
                if self.press.is_none() && self.hover != Spot::Nothing {
                    self.hover = Spot::Nothing;
                    return Response { damage: Some(b), ..Default::default() };
                }
                Response::default()
            }
            PointerKind::Down(Button::Left) => {
                let spot = self.spot_at(&g, pos);
                self.press = Some(Press { spot, start: pos, drag: None });
                Response::repaint(b)
            }
            PointerKind::Up(Button::Left) => {
                let Some(press) = self.press.take() else { return Response::default() };
                self.shared.target.set(None);
                let mut r = Response::repaint(b);
                if let Some(d) = press.drag {
                    r.platform.push(PlatformRequest::Cursor("default"));
                    if Self::in_band(b, pos) {
                        r.actions = reorder_actions(d.id, d.from, g.slot_for_x(pos.x));
                    } else if let Some(side) = self.shared.side_at(pos) {
                        self.shared.set_drop(d.id, side);
                    }
                    self.hover = Spot::Nothing;
                    return r;
                }
                match (press.spot, self.spot_at(&g, pos)) {
                    (Spot::Close(i), Spot::Close(j)) if i == j => {
                        if let Some(t) = self.tabs.get(i) {
                            r.actions.push(with_tab("tab.close", t.id));
                        }
                    }
                    (Spot::Plus, Spot::Plus) => r.actions.push((ActionId::new("tab.new"), ActionArgs::new())),
                    // El clic activa al soltar: así una pestaña inactiva se puede arrastrar
                    // (a otro lugar de la barra o a un panel) sin pasar a ser la activa.
                    (Spot::Tab(i), Spot::Tab(j)) if i == j && i != self.active => {
                        r.actions = activate_actions(self.tabs.len(), i);
                    }
                    _ => {}
                }
                r
            }
            PointerKind::Scroll { dx, dy, .. } => {
                if !g.overflows() {
                    return Response::default();
                }
                let d = if *dy != 0.0 { *dy } else { *dx };
                let to = (g.offset + d).clamp(0.0, g.max_offset());
                if (to - self.offset).abs() < 0.01 {
                    return Response::consumed();
                }
                self.offset = to;
                Response::repaint(b)
            }
            _ => Response::default(),
        }
    }

    fn hit(&self, p: Point, b: Rect) -> Option<HitTarget> {
        // Fuera de las pestañas (el `+`, el espacio sobrante) no es "una pestaña": así un clic
        // medio ahí no cierra la activa.
        Some(if self.geom(b).index_at(p).is_some() { HitTarget::Tab } else { HitTarget::Empty })
    }

    fn hit_args(&self, p: Point, b: Rect) -> ActionArgs {
        match self.geom(b).index_at(p).and_then(|i| self.tabs.get(i)) {
            Some(t) => ActionArgs::new().with("tab", ActionArgs::id_value(t.id.0)),
            None => ActionArgs::new(),
        }
    }

    fn sync(&mut self, state: &State, cx: &mut Cx) -> bool {
        self.refresh(state, cx.window);
        false
    }
}
