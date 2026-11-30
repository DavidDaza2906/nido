//! Una superficie dibujable (la ventana o un popup): su árbol, su daño, su foco y el ruteo de
//! eventos hacia las hojas. Lo que es propio de la ventana (tooltips, foco de panel) lo agrega
//! [`crate::Ui`] por encima.

use super::focus;
use super::hit::{self, Hit, scrollbar};
use super::keys::{self, ClickTracker};
use super::layout;
use super::paint;
use super::tree::{Axis, Kind, NodeId, SplitMode, Tree};
use crate::{Cx, PlatformRequest, Response};
use nido_core::config::InputContext;
use nido_core::geom::{Point, Rect, Size};
use nido_core::input::{Button, Mods, MouseTrigger, PointerKind, UiEvent};
use nido_px::{Canvas, Color};
use std::collections::HashMap;

/// Más regiones dañadas que esto se juntan en su unión (el lienzo junta igual a partir de 8).
const MAX_DAMAGE: usize = 16;
/// Cuadro de animación de la rueda suave (ms).
pub(crate) const FRAME_MS: u32 = 16;

pub(crate) struct Surface {
    pub tree: Tree,
    pub size: Size,
    pub scale: f32,
    pub damage: Vec<Rect>,
    /// Repintar todo en el próximo cuadro.
    pub full: bool,
    pub needs_layout: bool,
    laid_out: bool,
    pub focus: Option<NodeId>,
    /// Hojas que ganaron o perdieron el foco y todavía no lo saben ([`UiEvent::LeafFocus`]).
    pub(crate) focus_moves: Vec<(NodeId, bool)>,
    /// La hoja o el contenedor que agarró el puntero con un botón.
    pub capture: Option<(NodeId, Button)>,
    /// Un botón cuyo `Down` lo consumió el keymap: su `Up` no va a nadie.
    swallow_up: Option<Button>,
    pub hover: Option<NodeId>,
    pub pointer: Option<Point>,
    clicks: ClickTracker,
    cursor: &'static str,
}

fn main_of(axis: Axis, p: Point) -> f32 {
    match axis {
        Axis::Horizontal => p.x,
        Axis::Vertical => p.y,
    }
}

impl Surface {
    pub fn new(tree: Tree, size: Size, scale: f32) -> Self {
        Surface {
            tree,
            size,
            scale,
            damage: vec![],
            full: true,
            needs_layout: true,
            laid_out: false,
            focus: None,
            focus_moves: vec![],
            capture: None,
            swallow_up: None,
            hover: None,
            pointer: None,
            clicks: ClickTracker::default(),
            cursor: "default",
        }
    }

    pub fn full_rect(&self) -> Rect {
        Rect::new(0.0, 0.0, self.size.w, self.size.h)
    }

    pub fn add_damage(&mut self, r: Rect) {
        let r = r.intersection(&self.full_rect());
        if r.is_empty() || self.full {
            return;
        }
        if self.damage.iter().any(|d| d.intersection(&r) == r) {
            return;
        }
        self.damage.push(r);
        if self.damage.len() > MAX_DAMAGE {
            let u = self.damage.iter().fold(Rect::default(), |a, b| a.union(b));
            self.damage = vec![u];
        }
    }

    pub fn damage_node(&mut self, id: NodeId) {
        if let Some(c) = self.tree.get(id).map(|n| n.clip) {
            self.add_damage(c);
        }
    }

    pub fn needs_paint(&self) -> bool {
        self.full || self.needs_layout || !self.damage.is_empty()
    }

    /// Anota lo que pide una respuesta de widget (daño, relayout).
    pub fn absorb(&mut self, r: &Response) {
        if let Some(d) = r.damage {
            self.add_damage(d);
        }
        if r.relayout {
            self.needs_layout = true;
        }
    }

    /// Rehace el layout y daña solo los nodos que se movieron o cambiaron de tamaño.
    pub fn relayout(&mut self, cx: &mut Cx) {
        let before: HashMap<NodeId, Rect> =
            self.tree.ids().filter_map(|id| self.tree.get(id).map(|n| (id, n.clip))).collect();
        layout::layout(&mut self.tree, self.size, cx);
        self.needs_layout = false;
        if !self.laid_out {
            self.laid_out = true;
            self.full = true;
            return;
        }
        let ids: Vec<NodeId> = self.tree.ids().collect();
        for id in ids {
            let Some(n) = self.tree.get(id) else { continue };
            let now = n.clip;
            match before.get(&id) {
                Some(old) if *old == now => {}
                Some(old) => {
                    let (o, c) = (*old, now);
                    self.add_damage(o);
                    self.add_damage(c);
                }
                None => self.add_damage(now),
            }
        }
    }

    pub fn ensure_layout(&mut self, cx: &mut Cx) {
        if self.needs_layout {
            self.relayout(cx);
        }
    }

    /// Manda un evento a una hoja (si `id` es una hoja) y anota su respuesta.
    /// Avisa a cada hoja que ganó o perdió el foco desde la última vez.
    pub(crate) fn deliver_focus(&mut self, cx: &mut Cx) -> Response {
        let mut out = Response::default();
        for (id, on) in std::mem::take(&mut self.focus_moves) {
            out = out.merge(self.send(id, &UiEvent::LeafFocus(on), cx));
        }
        out.consumed = false;
        out
    }

    pub fn send(&mut self, id: NodeId, ev: &UiEvent, cx: &mut Cx) -> Response {
        let Some(n) = self.tree.get_mut(id) else { return Response::default() };
        let b = n.bounds;
        let Some(w) = n.widget_mut() else { return Response::default() };
        let r = w.event(ev, b, cx);
        self.absorb(&r);
        r
    }

    /// Manda un evento a las hojas en orden, hasta que una lo consuma. `skip` ya lo vio.
    pub fn broadcast(&mut self, ev: &UiEvent, skip: Option<NodeId>, cx: &mut Cx) -> Response {
        let mut out = Response::default();
        for id in self.tree.visible_preorder(self.tree.root()) {
            if Some(id) == skip || !self.tree.get(id).is_some_and(|n| n.is_leaf()) {
                continue;
            }
            let r = self.send(id, ev, cx);
            let consumed = r.consumed;
            out = out.merge(r);
            if consumed {
                break;
            }
        }
        out
    }

    pub fn hit(&self, p: Point) -> Option<Hit> {
        hit::hit(&self.tree, p)
    }

    fn leaf_at(&self, p: Point) -> Option<NodeId> {
        hit::node_at(&self.tree, p).filter(|id| self.tree.get(*id).is_some_and(|n| n.is_leaf()))
    }

    /// El contexto de teclado de la hoja con foco (`list` si no hay foco).
    pub fn focus_context(&self) -> InputContext {
        self.focus
            .and_then(|f| self.tree.get(f))
            .and_then(|n| n.widget())
            .map(|w| w.input_context())
            .unwrap_or(InputContext::List)
    }

    /// Mueve el foco. Daña la hoja que lo pierde y la que lo gana.
    pub fn set_focus(&mut self, id: Option<NodeId>) -> bool {
        let id = id.filter(|i| focus::valid(&self.tree, *i));
        if id == self.focus {
            return false;
        }
        if let Some(old) = self.focus {
            self.damage_node(old);
            self.focus_moves.push((old, false));
        }
        self.focus = id;
        if let Some(new) = id {
            self.damage_node(new);
            self.focus_moves.push((new, true));
        }
        true
    }

    /// Si el foco quedó oculto o desapareció, lo suelta.
    pub fn check_focus(&mut self) {
        if let Some(f) = self.focus
            && !focus::valid(&self.tree, f)
        {
            self.focus = None;
        }
        if let Some((c, _)) = self.capture
            && self.tree.get(c).is_none()
        {
            self.capture = None;
        }
        if let Some(h) = self.hover
            && self.tree.get(h).is_none()
        {
            self.hover = None;
        }
    }

    /// Teclado: primero la hoja con foco si captura texto, después el keymap (`ctx`), después
    /// la hoja con foco, después el resto; si nadie la quiere, `tab`/`shift+tab` mueven el foco.
    pub fn key(&mut self, ev: &UiEvent, ctx: InputContext, cx: &mut Cx) -> Response {
        let UiEvent::Key { key, mods, pressed, .. } = ev else { return Response::default() };
        let focused = self.focus.filter(|f| self.tree.get(*f).is_some());
        if !pressed {
            return focused.map(|f| self.send(f, ev, cx)).unwrap_or_default();
        }
        let mut tried_focus = false;
        if let Some(f) = focused
            && self.focus_context() == InputContext::Text
        {
            tried_focus = true;
            let r = self.send(f, ev, cx);
            if r.consumed {
                return r;
            }
        }
        let chord = keys::chord(key, *mods);
        if let Some(b) = cx.keymap.lookup_key(&chord, ctx) {
            let pane = focused.and_then(|f| self.tree.pane_of(f));
            let mut args = keys::with_target(&b.args, pane, &Default::default());
            // Un atajo de teclado (la tecla menú) abre lo que pida donde está el puntero.
            if let Some(p) = self.pointer {
                args = args.with_default("x", p.x as f64).with_default("y", p.y as f64);
            }
            return Response::action(b.action.clone(), args);
        }
        let mut out = Response::default();
        if let Some(f) = focused
            && !tried_focus
        {
            let r = self.send(f, ev, cx);
            if r.consumed {
                return r;
            }
            out = out.merge(r);
        }
        if key.0 == "tab" && (mods.is_empty() || *mods == Mods::SHIFT) {
            let back = *mods == Mods::SHIFT;
            let next = focus::next(&self.tree, self.focus, back);
            self.set_focus(next);
            return out.merge(Response::consumed());
        }
        out.merge(self.broadcast(ev, focused, cx))
    }

    fn set_cursor(&mut self, c: &'static str, out: &mut Response) {
        if self.cursor != c {
            self.cursor = c;
            out.platform.push(PlatformRequest::Cursor(c));
        }
    }

    /// Mouse. Devuelve la respuesta y, en un `Down`, lo que había bajo el puntero.
    pub fn pointer(
        &mut self,
        kind: PointerKind,
        pos: Point,
        mods: Mods,
        time_ms: u32,
        ev: &UiEvent,
        cx: &mut Cx,
    ) -> (Response, Option<Hit>) {
        self.ensure_layout(cx);
        let mut out = Response::default();
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                self.pointer = Some(pos);
                if let Some((cap, _)) = self.capture {
                    if self.drag_container(cap, pos) {
                        return (Response::consumed(), None);
                    }
                    return (self.send(cap, ev, cx), None);
                }
                out = self.update_hover(pos, ev, cx);
                (out, None)
            }
            PointerKind::Leave => {
                self.pointer = None;
                if let Some(h) = self.hover.take() {
                    out = self.send(h, ev, cx);
                    self.unhover_container(h);
                }
                (out, None)
            }
            PointerKind::Down(b) => {
                self.pointer = Some(pos);
                let h = self.hit(pos);
                let Some(hit) = h.clone() else { return (out, None) };
                // Contenedores: separador y barra de scroll.
                if self.start_container_drag(hit.node, b, pos) {
                    self.capture = Some((hit.node, b));
                    return (Response::consumed(), h);
                }
                if let Some(t) = focus::target(&self.tree, hit.node) {
                    self.set_focus(Some(t));
                }
                let count = self.clicks.press(b, pos, time_ms);
                let target = hit.target.unwrap_or(nido_core::input::HitTarget::Any);
                if let Some(bind) = cx.keymap.lookup_mouse(mods, MouseTrigger::Click { button: b, count }, target) {
                    // Dónde fue el clic (para que un menú contextual se abra ahí).
                    let args = keys::with_target(&bind.args, hit.pane, &hit.args)
                        .with_default("x", pos.x as f64)
                        .with_default("y", pos.y as f64);
                    self.swallow_up = Some(b);
                    return (Response::action(bind.action.clone(), args), h);
                }
                if self.tree.get(hit.node).is_some_and(|n| n.is_leaf()) {
                    self.capture = Some((hit.node, b));
                    out = self.send(hit.node, ev, cx);
                }
                (out, h)
            }
            PointerKind::Up(b) => {
                self.pointer = Some(pos);
                if self.swallow_up == Some(b) {
                    self.swallow_up = None;
                    return (Response::consumed(), None);
                }
                if let Some((cap, cb)) = self.capture
                    && cb == b
                {
                    self.capture = None;
                    if self.end_container_drag(cap) {
                        let r = self.update_hover(pos, ev, cx);
                        return (r.merge(Response::consumed()), None);
                    }
                    let r = self.send(cap, ev, cx);
                    // Al soltar puede haber quedado sobre otra hoja.
                    let r2 =
                        self.update_hover(pos, &UiEvent::Pointer { kind: PointerKind::Move, pos, mods, time_ms }, cx);
                    return (r.merge(r2), None);
                }
                if let Some(l) = self.leaf_at(pos) {
                    out = self.send(l, ev, cx);
                }
                (out, None)
            }
            PointerKind::Scroll { dx, dy, discrete_x, discrete_y } => {
                self.pointer = Some(pos);
                let h = self.hit(pos);
                let target = h.as_ref().and_then(|h| h.target).unwrap_or(nido_core::input::HitTarget::Any);
                for t in keys::wheel_triggers(discrete_x, discrete_y) {
                    if let Some(bind) = cx.keymap.lookup_mouse(mods, t, target) {
                        let (pane, extra) = h.as_ref().map(|h| (h.pane, h.args.clone())).unwrap_or_default();
                        let args = keys::with_target(&bind.args, pane, &extra);
                        return (Response::action(bind.action.clone(), args), h);
                    }
                }
                let Some(hit) = h.clone() else { return (out, None) };
                if self.tree.get(hit.node).is_some_and(|n| n.is_leaf()) {
                    out = self.send(hit.node, ev, cx);
                    if out.consumed {
                        return (out, h);
                    }
                }
                if let Some(s) = self.tree.scroll_ancestor(hit.node)
                    && let Some(ms) = self.wheel(s, dx, dy, discrete_x, discrete_y, time_ms)
                {
                    out = out.merge(Response::consumed());
                    if ms > 0 {
                        out.platform.push(PlatformRequest::WakeIn { ms });
                    }
                }
                (out, h)
            }
        }
    }

    /// Hover: avisa `Leave`/`Enter` a las hojas cuando cambia, y manda el `Move` a la de abajo.
    fn update_hover(&mut self, pos: Point, ev: &UiEvent, cx: &mut Cx) -> Response {
        let mut out = Response::default();
        let node = hit::node_at(&self.tree, pos);
        if node != self.hover {
            if let Some(old) = self.hover {
                let (t, m) = match ev {
                    UiEvent::Pointer { time_ms, mods, .. } => (*time_ms, *mods),
                    _ => (0, Mods::NONE),
                };
                out = out.merge(self.send(
                    old,
                    &UiEvent::Pointer { kind: PointerKind::Leave, pos, mods: m, time_ms: t },
                    cx,
                ));
                self.unhover_container(old);
            }
            self.hover = node;
            if let Some(new) = node {
                if let UiEvent::Pointer { time_ms, mods, .. } = ev {
                    out = out.merge(self.send(
                        new,
                        &UiEvent::Pointer { kind: PointerKind::Enter, pos, mods: *mods, time_ms: *time_ms },
                        cx,
                    ));
                }
                let cursor = match self.tree.get(new).map(|n| &n.kind) {
                    Some(Kind::Splitter(sp)) => {
                        Some(if sp.axis == Axis::Horizontal { "col-resize" } else { "row-resize" })
                    }
                    _ => None,
                };
                if let Some(Kind::Splitter(sp)) = self.tree.get_mut(new).map(|n| &mut n.kind) {
                    sp.hover = true;
                    self.damage_node(new);
                }
                self.set_cursor(cursor.unwrap_or("default"), &mut out);
            } else {
                self.set_cursor("default", &mut out);
            }
        }
        if let Some(n) = node
            && !matches!(ev, UiEvent::Pointer { kind: PointerKind::Enter, .. })
        {
            out = out.merge(self.send(n, ev, cx));
        }
        out
    }

    fn unhover_container(&mut self, id: NodeId) {
        if let Some(Kind::Splitter(sp)) = self.tree.get_mut(id).map(|n| &mut n.kind) {
            sp.hover = false;
            self.damage_node(id);
        }
    }

    /// Empieza a arrastrar un separador o la barra de un scroll.
    fn start_container_drag(&mut self, id: NodeId, b: Button, pos: Point) -> bool {
        if b != Button::Left {
            return false;
        }
        let Some(n) = self.tree.get(id) else { return false };
        let bounds = n.bounds;
        match &n.kind {
            Kind::Splitter(sp) => {
                let start = match sp.mode {
                    SplitMode::Size { target, .. } => self.tree.get(target).map(|t| match sp.axis {
                        Axis::Horizontal => t.props.width.unwrap_or(t.bounds.w),
                        Axis::Vertical => t.props.height.unwrap_or(t.bounds.h),
                    }),
                    SplitMode::Ratio { first, second } => {
                        let g1 = self.tree.get(first).map(|n| n.props.grow).unwrap_or(1.0);
                        let g2 = self.tree.get(second).map(|n| n.props.grow).unwrap_or(1.0);
                        Some(if g1 + g2 > 0.0 { g1 / (g1 + g2) } else { 0.5 })
                    }
                };
                let axis = sp.axis;
                let Some(start) = start else { return false };
                if let Some(Kind::Splitter(sp)) = self.tree.get_mut(id).map(|n| &mut n.kind) {
                    sp.drag = Some((main_of(axis, pos), start));
                }
                self.damage_node(id);
                true
            }
            Kind::Scroll(s) => {
                let Some((track, thumb)) = scrollbar(bounds, s) else { return false };
                if !track.contains(pos) {
                    return false;
                }
                let axis = s.axis;
                let (vp, offset) = (s.viewport, s.offset);
                let on_thumb = thumb.inset(-2.0).contains(pos);
                if let Some(Kind::Scroll(s)) = self.tree.get_mut(id).map(|n| &mut n.kind) {
                    if on_thumb {
                        s.drag = Some((main_of(axis, pos), offset));
                    } else {
                        // Clic en la barra fuera del pulgar: una página hacia ese lado.
                        let before = main_of(axis, pos) < main_of(axis, Point::new(thumb.x, thumb.y));
                        let page = vp * 0.9;
                        s.offset += if before { -page } else { page };
                        s.target = s.offset;
                        s.animating = false;
                        s.clamp();
                        s.drag = Some((main_of(axis, pos), s.offset));
                    }
                }
                layout::replace_subtree(&mut self.tree, id);
                self.damage_node(id);
                true
            }
            _ => false,
        }
    }

    /// Sigue un arrastre de contenedor. Devuelve `false` si `id` no es un contenedor que arrastra.
    fn drag_container(&mut self, id: NodeId, pos: Point) -> bool {
        let Some(n) = self.tree.get(id) else { return false };
        match &n.kind {
            Kind::Splitter(sp) => {
                let Some((p0, v0)) = sp.drag else { return true };
                let (axis, mode, min, max) = (sp.axis, sp.mode, sp.min, sp.max);
                let delta = main_of(axis, pos) - p0;
                match mode {
                    SplitMode::Size { target, sign } => {
                        let v = (v0 + sign * delta).clamp(min, max);
                        if let Some(p) = self.tree.props_mut(target) {
                            match axis {
                                Axis::Horizontal => p.width = Some(v),
                                Axis::Vertical => p.height = Some(v),
                            }
                        }
                    }
                    SplitMode::Ratio { first, second } => {
                        let total = [first, second]
                            .iter()
                            .filter_map(|k| self.tree.get(*k))
                            .map(|n| match axis {
                                Axis::Horizontal => n.bounds.w,
                                Axis::Vertical => n.bounds.h,
                            })
                            .sum::<f32>();
                        if total > 0.0 {
                            let r = ((v0 * total + delta) / total).clamp(min, max);
                            if let Some(p) = self.tree.props_mut(first) {
                                p.grow = r;
                            }
                            if let Some(p) = self.tree.props_mut(second) {
                                p.grow = 1.0 - r;
                            }
                        }
                    }
                }
                self.needs_layout = true;
                true
            }
            Kind::Scroll(s) => {
                let Some((p0, o0)) = s.drag else { return true };
                let Some((_, thumb)) = scrollbar(n.bounds, s) else { return true };
                let axis = s.axis;
                let len = match axis {
                    Axis::Horizontal => thumb.w,
                    Axis::Vertical => thumb.h,
                };
                let room = (s.viewport - len).max(1.0);
                let k = s.max_offset() / room;
                let delta = main_of(axis, pos) - p0;
                self.set_scroll(id, o0 + delta * k);
                true
            }
            _ => false,
        }
    }

    fn end_container_drag(&mut self, id: NodeId) -> bool {
        match self.tree.get_mut(id).map(|n| &mut n.kind) {
            Some(Kind::Splitter(sp)) => {
                sp.drag = None;
                self.damage_node(id);
                true
            }
            Some(Kind::Scroll(s)) => {
                s.drag = None;
                self.damage_node(id);
                true
            }
            _ => false,
        }
    }

    /// Pone el desplazamiento de un scroll (sin animar).
    pub fn set_scroll(&mut self, id: NodeId, offset: f32) {
        let changed = match self.tree.get_mut(id).map(|n| &mut n.kind) {
            Some(Kind::Scroll(s)) => {
                let old = s.offset;
                s.offset = offset;
                s.target = offset;
                s.animating = false;
                s.clamp();
                (s.offset - old).abs() > f32::EPSILON
            }
            _ => false,
        };
        if changed {
            layout::replace_subtree(&mut self.tree, id);
            self.damage_node(id);
        }
    }

    /// La rueda sobre un scroll. Devuelve `None` si no se movió (está en el borde: el evento
    /// puede seguir a otro), `Some(0)` si saltó, `Some(ms)` si empezó a animar.
    fn wheel(&mut self, id: NodeId, dx: f32, dy: f32, discrete_x: i32, discrete_y: i32, now: u32) -> Option<u32> {
        let Some(Kind::Scroll(s)) = self.tree.get_mut(id).map(|n| &mut n.kind) else { return None };
        let (d, discrete) = match s.axis {
            Axis::Vertical => (dy, discrete_y),
            Axis::Horizontal => (dx, discrete_x),
        };
        let m = s.max_offset();
        if m <= 0.0 {
            return None;
        }
        let mut wake = Some(0);
        if discrete != 0 {
            let delta = discrete as f32 / 120.0 * s.step;
            if s.smooth {
                let base = if s.animating { s.target } else { s.offset };
                let t = (base + delta).clamp(0.0, m);
                if (t - s.target).abs() < f32::EPSILON && !s.animating && (t - s.offset).abs() < f32::EPSILON {
                    return None;
                }
                s.target = t;
                if !s.animating {
                    s.animating = true;
                    s.last_ms = now;
                    wake = Some(FRAME_MS);
                }
                return wake;
            }
            s.offset = (s.offset + delta).clamp(0.0, m);
        } else {
            if d == 0.0 {
                return None;
            }
            s.offset = (s.offset + d).clamp(0.0, m);
        }
        s.target = s.offset;
        s.animating = false;
        layout::replace_subtree(&mut self.tree, id);
        self.damage_node(id);
        wake
    }

    /// Avanza las animaciones de scroll. Devuelve en cuántos ms volver a despertar, si sigue
    /// alguna animación.
    pub fn tick(&mut self, now: u32) -> Option<u32> {
        let ids: Vec<NodeId> = self.tree.ids().collect();
        let mut again = false;
        for id in ids {
            let moved = match self.tree.get_mut(id).map(|n| &mut n.kind) {
                Some(Kind::Scroll(s)) if s.animating => {
                    let dt = now.wrapping_sub(s.last_ms).clamp(1, 100) as f32;
                    s.last_ms = now;
                    // Se acerca exponencialmente: la mitad del camino cada 40 ms.
                    let k = 1.0 - 0.5f32.powf(dt / 40.0);
                    let diff = s.target - s.offset;
                    if diff.abs() < 0.5 {
                        s.offset = s.target;
                        s.animating = false;
                    } else {
                        s.offset += diff * k;
                        again = true;
                    }
                    true
                }
                Some(Kind::Leaf(w)) if w.animating() => {
                    again |= w.tick(now);
                    true
                }
                _ => false,
            };
            if moved {
                layout::replace_subtree(&mut self.tree, id);
                self.damage_node(id);
            }
        }
        again.then_some(FRAME_MS)
    }

    /// Pinta lo dañado. `overlay` pinta encima de todo (tooltips) y devuelve su rectángulo,
    /// para no saltarlo si cae fuera del daño.
    pub fn paint(
        &mut self,
        canvas: &mut Canvas,
        cx: &mut Cx,
        bg: Color,
        overlay: &mut dyn FnMut(&mut Canvas, &mut Cx),
    ) -> Vec<(i32, i32, i32, i32)> {
        let cs = canvas.size();
        if (cs.w - self.size.w).abs() > 0.5 || (cs.h - self.size.h).abs() > 0.5 {
            self.size = cs;
            self.needs_layout = true;
            self.full = true;
        }
        if (canvas.scale() - self.scale).abs() > f32::EPSILON {
            self.scale = canvas.scale();
            self.full = true;
        }
        self.ensure_layout(cx);
        let regions = if self.full { vec![self.full_rect()] } else { std::mem::take(&mut self.damage) };
        self.full = false;
        self.damage.clear();
        if regions.is_empty() {
            return vec![];
        }
        canvas.begin(&regions);
        for r in &regions {
            canvas.fill_rect(*r, bg);
        }
        let root = self.tree.root();
        paint::paint_node(&mut self.tree, root, canvas, cx, &regions);
        overlay(canvas, cx);
        canvas.finish()
    }
}
