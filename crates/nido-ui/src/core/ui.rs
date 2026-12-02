//! La implementación de [`Ui`]: la ventana (esqueleto + tooltips + foco de panel) y sus
//! popups. Las firmas congeladas están en `lib.rs` y delegan aquí; la API nueva (enchufar
//! widgets, popups, `wake`) también vive aquí.

use super::focus;
use super::hit::{self, Hit};
use super::popup::Popup;
use super::skeleton::{self, Slot, Slots, pane_in_slot};
use super::surface::Surface;
use super::tooltip::Tooltip;
use super::tree::{NodeId, PaneSlot, Tree, Watch};
use crate::{Cx, PlatformRequest, Response, Ui, Widget};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::config::InputContext;
use nido_core::geom::{Point, Rect, Size};
use nido_core::ids::{PaneId, SurfaceId, WindowId};
use nido_core::input::{PointerKind, UiEvent};
use nido_core::state::{OpenMenu, Pane, Panes, State, ViewMode, Window};
use nido_px::Canvas;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};

/// Arma la vista de un panel según su `ViewMode` (lista o cuadrícula). La enchufa el binario.
pub type PaneFactory = dyn FnMut(&Pane, PaneSlot, &mut Cx) -> Box<dyn Widget>;
/// Arma el contenido del popup de un menú contextual abierto (`Window::menu`). `None` = no
/// mostrar nada.
pub type MenuFactory = dyn FnMut(&OpenMenu, &mut Cx) -> Option<Box<dyn Widget>>;

/// Hasta cuántas entradas se recorren para notar cambios que no alteran la cantidad (un
/// renombrado). Más allá, la vista avisa sola con su `Response` o el binario con
/// [`Ui::damage_pane`].
const FP_ENTRY_LIMIT: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewKind {
    List,
    Grid,
}

pub(crate) struct Inner {
    window: WindowId,
    main: Surface,
    slots: Slots,
    popups: BTreeMap<u32, Popup>,
    next_key: u32,
    /// Pedidos y acciones generados fuera de `event` (en `sync`, `popup_closed`…): salen con la
    /// próxima respuesta o con [`Ui::take_pending`].
    pending: Response,
    tooltip: Tooltip,
    prints: HashMap<Watch, u64>,
    toolbar: Vec<(ActionId, Option<String>)>,
    last_ratio: Option<f32>,
    last_sidebar_width: f32,
    /// Si el panel con foco estaba buscando (al entrar en una búsqueda vacía, ctrl+f, el campo
    /// de búsqueda de la cabecera toma el foco).
    was_searching: bool,
    panes: [Option<(PaneId, ViewKind)>; 2],
    pane_factory: Option<Box<PaneFactory>>,
    menu_factory: Option<Box<MenuFactory>>,
    menu_popup: Option<u32>,
    last_menu: Option<OpenMenu>,
    /// La hoja bajo un arrastre que viene de afuera.
    dnd_over: Option<NodeId>,
}

fn hash_of(f: impl FnOnce(&mut DefaultHasher)) -> u64 {
    let mut h = DefaultHasher::new();
    f(&mut h);
    h.finish()
}

fn fingerprint(w: Watch, state: &State, win: &Window) -> u64 {
    match w {
        Watch::None => 0,
        Watch::Always => fastrand_seed(),
        Watch::Pane(slot) => hash_of(|h| {
            let Some(p) = pane_in_slot(win, slot) else { return 0u8.hash(h) };
            p.id.hash(h);
            p.location.hash(h);
            p.listing.generation.hash(h);
            p.listing.entries.len().hash(h);
            std::mem::discriminant(&p.listing.status).hash(h);
            p.listing.stale.hash(h);
            if p.listing.entries.len() <= FP_ENTRY_LIMIT {
                for e in &p.listing.entries {
                    (e.id, &e.name, e.size, e.mtime).hash(h);
                }
            }
            p.selection.ids.hash(h);
            p.selection.anchor.hash(h);
            p.cursor.hash(h);
            p.scroll.to_bits().hash(h);
            // Lo cortado se ve atenuado: un cambio del portapapeles redibuja el panel.
            state.clipboard.serial.hash(h);
            format!("{:?}{:?}{:?}", p.view, p.sort, p.filter).hash(h);
            (win.pane().id == p.id).hash(h);
        }),
        Watch::Focused => hash_of(|h| {
            let p = win.pane();
            p.id.hash(h);
            p.location.hash(h);
            p.listing.generation.hash(h);
            p.listing.entries.len().hash(h);
            p.selection.ids.hash(h);
            p.cursor.hash(h);
        }),
        Watch::Path => hash_of(|h| {
            let p = win.pane();
            p.location.hash(h);
            p.history.back.len().hash(h);
            p.history.forward.len().hash(h);
        }),
        Watch::Tabs => hash_of(|h| {
            win.active_tab.hash(h);
            for t in &win.tabs {
                t.id.hash(h);
                t.panes.focused().location.hash(h);
            }
        }),
        Watch::Sidebar => hash_of(|h| {
            format!("{:?}{:?}{:?}", win.sidebar, state.devices, state.config.places).hash(h);
            win.pane().location.hash(h);
        }),
        Watch::Status => hash_of(|h| {
            let p = win.pane();
            p.id.hash(h);
            p.listing.entries.len().hash(h);
            p.selection.ids.len().hash(h);
            std::mem::discriminant(&p.listing.status).hash(h);
            format!("{:?}", state.jobs).hash(h);
            state.notices.len().hash(h);
        }),
        Watch::Toolbar => hash_of(|h| {
            let p = win.pane();
            p.location.hash(h);
            p.history.back.len().hash(h);
            p.history.forward.len().hash(h);
            std::mem::discriminant(&p.view).hash(h);
            matches!(win.tab().panes, Panes::Split { .. }).hash(h);
            state.clipboard.serial.hash(h);
            p.selection.ids.len().hash(h);
        }),
    }
}

/// Un valor distinto en cada llamada (para que `Watch::Always` siempre "cambie").
fn fastrand_seed() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

fn view_kind(p: &Pane) -> ViewKind {
    match p.view {
        ViewMode::List { .. } => ViewKind::List,
        ViewMode::Grid { .. } => ViewKind::Grid,
    }
}

impl Inner {
    pub(crate) fn new(state: &State, window: WindowId, cx: &mut Cx) -> Self {
        let (size, scale) = state.window(window).map(|w| (w.size, w.scale)).unwrap_or((Size::new(1060.0, 680.0), 1.0));
        let (mut tree, slots) = skeleton::build(&state.layout, cx.theme);
        skeleton::fill_toolbar(&mut tree, slots.toolbar, &state.layout.toolbar, cx.actions);
        let main = Surface::new(tree, size, if scale > 0.0 { scale } else { 1.0 });
        let mut ui = Inner {
            window,
            main,
            slots,
            popups: BTreeMap::new(),
            next_key: 1,
            pending: Response::default(),
            tooltip: Tooltip::default(),
            prints: HashMap::new(),
            toolbar: skeleton::toolbar_key(&state.layout.toolbar),
            last_ratio: None,
            last_sidebar_width: f32::NAN,
            was_searching: false,
            panes: [None, None],
            pane_factory: None,
            menu_factory: None,
            menu_popup: None,
            last_menu: None,
            dnd_over: None,
        };
        ui.sync(state, cx);
        ui.main.full = true;
        ui
    }

    // ------------------------------------------------------------------ eventos

    pub(crate) fn event(&mut self, surface: SurfaceId, ev: &UiEvent, cx: &mut Cx) -> Response {
        let pending = std::mem::take(&mut self.pending);
        // El foco que se movió desde afuera (`Ui::focus`) se avisa antes de la tecla que sigue.
        let before = self.main.deliver_focus(cx);
        let r = match surface {
            SurfaceId::Window(_) => self.window_event(ev, cx),
            SurfaceId::Popup { key, .. } => self.popup_event(key, ev, cx),
        };
        let after = self.main.deliver_focus(cx);
        let consumed = r.consumed;
        let mut out = pending.merge(before).merge(r).merge(after);
        out.consumed = consumed;
        out
    }

    fn window_event(&mut self, ev: &UiEvent, cx: &mut Cx) -> Response {
        match ev {
            UiEvent::Resize(s) => {
                self.main.size = *s;
                self.main.needs_layout = true;
                self.main.full = true;
                self.tooltip.dismiss();
                Response { relayout: true, ..Default::default() }
            }
            UiEvent::Scale(s) => {
                if *s > 0.0 && s.is_finite() {
                    self.main.scale = *s;
                }
                self.main.needs_layout = true;
                self.main.full = true;
                Response::default()
            }
            // Lo genera la propia superficie al mover el foco; no llega de afuera.
            UiEvent::LeafFocus(_) => Response::default(),
            UiEvent::Focus(_) => {
                self.main.full = true;
                self.tooltip.dismiss();
                match self.main.focus {
                    Some(f) => self.main.send(f, ev, cx),
                    None => Response::default(),
                }
            }
            UiEvent::Key { .. } => {
                if let Some(d) = self.tooltip.dismiss() {
                    self.main.add_damage(d);
                }
                let fctx = self.main.focus_context();
                let win = cx.state.window(self.window);
                let ctx = match win {
                    Some(w) if w.modal().is_some() && fctx != InputContext::Text => InputContext::Dialog,
                    Some(w) if w.pick.is_some() && fctx == InputContext::List => InputContext::Pick,
                    _ => fctx,
                };
                self.main.key(ev, ctx, cx)
            }
            UiEvent::Pointer { kind, pos, mods, time_ms } => {
                let (mut r, hit) = self.main.pointer(*kind, *pos, *mods, *time_ms, ev, cx);
                match kind {
                    PointerKind::Enter | PointerKind::Move => {
                        if self.main.capture.is_some() {
                            if let Some(d) = self.tooltip.dismiss() {
                                self.main.add_damage(d);
                            }
                        } else {
                            let (node, text) = self.tooltip_at(*pos);
                            let (d, wake) = self.tooltip.hover(node, text.as_deref(), *pos, *time_ms);
                            if let Some(d) = d {
                                self.main.add_damage(d);
                            }
                            if let Some(ms) = wake {
                                r.platform.push(PlatformRequest::WakeIn { ms });
                            }
                        }
                    }
                    PointerKind::Down(_) => {
                        if let Some(d) = self.tooltip.dismiss() {
                            self.main.add_damage(d);
                        }
                        let focused = cx.state.window(self.window).map(|w| w.pane().id);
                        if let Some(p) = hit.as_ref().and_then(|h| h.pane)
                            && Some(p) != focused
                        {
                            let mut pre = Response::action(
                                ActionId::new("pane.focus"),
                                ActionArgs::new().with("pane", ActionArgs::id_value(p.0)),
                            );
                            pre.consumed = false;
                            r = pre.merge(r);
                        }
                    }
                    PointerKind::Leave | PointerKind::Scroll { .. } => {
                        if let Some(d) = self.tooltip.dismiss() {
                            self.main.add_damage(d);
                        }
                    }
                    PointerKind::Up(_) => {}
                }
                r
            }
            UiEvent::ImePreedit { .. } | UiEvent::ImeCommit(_) | UiEvent::Paste { .. } => match self.main.focus {
                Some(f) => self.main.send(f, ev, cx),
                None => Response::default(),
            },
            UiEvent::DndEnter { pos, .. } | UiEvent::DndMotion { pos, .. } | UiEvent::DndDrop { pos, .. } => {
                self.main.ensure_layout(cx);
                let leaf = hit::node_at(&self.main.tree, *pos)
                    .filter(|id| self.main.tree.get(*id).is_some_and(|n| n.is_leaf()));
                let mut out = Response::default();
                if leaf != self.dnd_over
                    && let Some(old) = self.dnd_over
                {
                    out = out.merge(self.main.send(old, &UiEvent::DndLeave, cx));
                }
                self.dnd_over = if matches!(ev, UiEvent::DndDrop { .. }) { None } else { leaf };
                if let Some(l) = leaf {
                    out = out.merge(self.main.send(l, ev, cx));
                }
                out
            }
            UiEvent::DndLeave => match self.dnd_over.take() {
                Some(old) => self.main.send(old, ev, cx),
                None => Response::default(),
            },
            UiEvent::DragFinished { .. } => {
                // Lo empezó alguna hoja; no sabemos cuál: le llega a todas.
                let mut out = Response::default();
                let leaves: Vec<NodeId> =
                    self.main.tree.ids().filter(|id| self.main.tree.get(*id).is_some_and(|n| n.is_leaf())).collect();
                for l in leaves {
                    out = out.merge(self.main.send(l, ev, cx));
                }
                out
            }
        }
    }

    fn tooltip_at(&self, p: Point) -> (Option<NodeId>, Option<String>) {
        let Some(n) = hit::node_at(&self.main.tree, p) else { return (None, None) };
        for a in self.main.tree.ancestors(n) {
            if let Some(t) = self.main.tree.get(a).and_then(|n| n.props.tooltip.clone()) {
                return (Some(a), Some(t));
            }
        }
        (Some(n), None)
    }

    fn popup_event(&mut self, key: u32, ev: &UiEvent, cx: &mut Cx) -> Response {
        let Some(p) = self.popups.get_mut(&key) else { return Response::default() };
        let s = &mut p.surface;
        match ev {
            UiEvent::Key { .. } => {
                let ctx = if s.focus_context() == InputContext::Text { InputContext::Text } else { InputContext::Menu };
                s.key(ev, ctx, cx)
            }
            UiEvent::Pointer { kind, pos, mods, time_ms } => s.pointer(*kind, *pos, *mods, *time_ms, ev, cx).0,
            UiEvent::Resize(sz) => {
                s.size = *sz;
                s.needs_layout = true;
                s.full = true;
                Response::default()
            }
            UiEvent::Scale(sc) => {
                if *sc > 0.0 && sc.is_finite() {
                    s.scale = *sc;
                }
                s.full = true;
                Response::default()
            }
            _ => {
                let c = p.content;
                p.surface.send(c, ev, cx)
            }
        }
    }

    // ------------------------------------------------------------------ popups

    pub(crate) fn open_popup(
        &mut self,
        anchor: Rect,
        widget: Box<dyn Widget>,
        on_close: Option<(ActionId, ActionArgs)>,
        cx: &mut Cx,
    ) -> u32 {
        let key = self.next_key;
        self.next_key = self.next_key.wrapping_add(1).max(1);
        let p = Popup::new(widget, anchor, on_close, self.main.scale, cx);
        self.pending.platform.push(PlatformRequest::OpenPopup {
            key,
            parent: None,
            anchor,
            size: p.surface.size,
            placement: crate::PopupPlacement::Below,
        });
        self.popups.insert(key, p);
        key
    }

    pub(crate) fn close_popup(&mut self, key: u32) {
        if self.popups.remove(&key).is_some() {
            self.pending.platform.push(PlatformRequest::ClosePopup { key });
        }
        if self.menu_popup == Some(key) {
            self.menu_popup = None;
        }
    }

    pub(crate) fn popup_opened(&mut self, key: u32) {
        if let Some(p) = self.popups.get_mut(&key) {
            p.opened = true;
            p.surface.full = true;
        }
    }

    pub(crate) fn popup_closed(&mut self, key: u32) {
        if let Some(p) = self.popups.remove(&key)
            && let Some(a) = p.on_close
        {
            self.pending.actions.push(a);
        }
        if self.menu_popup == Some(key) {
            self.menu_popup = None;
        }
    }

    // ------------------------------------------------------------------ estado

    pub(crate) fn sync(&mut self, state: &State, cx: &mut Cx) {
        let Some(win) = state.window(self.window) else { return };
        let lay = &state.layout;
        let s = self.slots.clone();
        let mut changed = false;
        {
            let t = &mut self.main.tree;
            use nido_core::config::PathbarPosition as Pos;
            // Oculta se arma como abajo (el título ocupa la cabecera) y no se muestra.
            changed |= skeleton::place_pathbar(t, &s, lay.pathbar_position != Pos::Top);
            let mut hide = |t: &mut Tree, id: NodeId, h: bool| {
                if let Some(p) = t.props_mut(id)
                    && p.hidden != h
                {
                    p.hidden = h;
                    changed = true;
                }
            };
            hide(t, s.sidebar_frame, !win.sidebar.visible);
            hide(t, s.sidebar_splitter, !win.sidebar.visible);
            let tabs_hidden = match lay.tabs {
                nido_core::config::TabsMode::Never => true,
                nido_core::config::TabsMode::Always => false,
                nido_core::config::TabsMode::Auto => win.tabs.len() <= 1,
            };
            hide(t, s.tabs, tabs_hidden);
            let split = matches!(win.tab().panes, Panes::Split { .. });
            hide(t, s.pane[1], !split);
            hide(t, s.pane_splitter, !split);
            hide(t, s.preview, !lay.preview_panel);
            hide(t, s.preview_splitter, !lay.preview_panel);
            // Con la ruta abajo, sin barra de estado queda la fila solo con la ruta.
            // Oculta, aparece abajo solo mientras se escribe una ruta (`ctrl+l`).
            let path_below =
                lay.pathbar_position == Pos::Bottom || (lay.pathbar_position == Pos::Hidden && win.editing_path);
            hide(t, s.pathbar, !path_below && lay.pathbar_position == Pos::Hidden);
            hide(t, s.status_row, !lay.statusbar && !path_below);
            hide(t, s.statusbar, !lay.statusbar);
            hide(t, s.status_rule, !lay.statusbar);
            hide(t, s.toolbar, lay.toolbar.is_empty());
        }
        let tk = skeleton::toolbar_key(&lay.toolbar);
        if tk != self.toolbar {
            skeleton::fill_toolbar(&mut self.main.tree, s.toolbar, &lay.toolbar, cx.actions);
            self.toolbar = tk;
            changed = true;
        }
        // El ancho de la barra lateral: el del estado manda cuando cambia; mientras tanto vale
        // lo que el usuario arrastró.
        let searching = crate::controls::search::current_query(state, self.window);
        if searching.as_deref() == Some("")
            && !self.was_searching
            && let Some(id) = self.main.tree.find("buscar")
        {
            self.main.set_focus(Some(id));
        }
        self.was_searching = searching.is_some();
        if win.sidebar.width != self.last_sidebar_width {
            self.last_sidebar_width = win.sidebar.width;
            if let Some(p) = self.main.tree.props_mut(s.sidebar_scroll) {
                p.width = Some(win.sidebar.width.clamp(skeleton::SIDEBAR_MIN, skeleton::SIDEBAR_MAX));
            }
            changed = true;
        }
        if let Panes::Split { ratio, .. } = win.tab().panes
            && self.last_ratio != Some(ratio)
        {
            self.last_ratio = Some(ratio);
            let r = ratio.clamp(0.1, 0.9);
            if let Some(p) = self.main.tree.props_mut(s.pane[0]) {
                p.grow = r;
            }
            if let Some(p) = self.main.tree.props_mut(s.pane[1]) {
                p.grow = 1.0 - r;
            }
            changed = true;
        }
        // Qué panel va en cada lugar, y su vista.
        for (i, slot) in [PaneSlot::First, PaneSlot::Second].into_iter().enumerate() {
            let pane = pane_in_slot(win, slot);
            let now = pane.map(|p| (p.id, view_kind(p)));
            if let Some(p) = self.main.tree.props_mut(s.pane[i]) {
                p.pane = now.map(|(id, _)| id);
            }
            if now != self.panes[i] {
                self.panes[i] = now;
                if let (Some(p), Some(f)) = (pane, self.pane_factory.as_mut()) {
                    let w = f(p, slot, cx);
                    self.main.tree.set_widget(s.view[i], w);
                }
                changed = true;
            }
        }
        if changed {
            self.main.needs_layout = true;
        }
        self.main.check_focus();

        // El foco sigue al panel con foco del estado (si estaba en un panel o en ningún lado).
        let fp = win.pane().id;
        let cur = self.main.focus.and_then(|f| self.main.tree.pane_of(f));
        if self.main.focus.is_none() || cur.is_some_and(|c| c != fp) {
            let target = (0..2).find(|i| self.panes[*i].map(|(id, _)| id) == Some(fp)).map(|i| s.view[i]);
            self.main.set_focus(target);
        }

        // Cada hoja invalida sus cachés. Si alguna empezó a animar, se pide un cuadro.
        let ids: Vec<NodeId> = self.main.tree.ids().collect();
        let mut animating = false;
        for id in ids {
            if let Some(w) = self.main.tree.widget_mut(id) {
                if w.sync(state, cx) {
                    self.main.needs_layout = true;
                }
                animating |= w.animating();
            }
        }
        if animating && !self.pending.platform.iter().any(|p| matches!(p, PlatformRequest::WakeIn { .. })) {
            self.pending.platform.push(PlatformRequest::WakeIn { ms: crate::core::surface::FRAME_MS });
        }
        for p in self.popups.values_mut() {
            let ids: Vec<NodeId> = p.surface.tree.ids().collect();
            for id in ids {
                if let Some(w) = p.surface.tree.widget_mut(id)
                    && w.sync(state, cx)
                {
                    p.surface.needs_layout = true;
                }
                // El contenido de un popup suele depender del estado (atenuar entradas).
                p.surface.damage_node(id);
            }
        }

        // Daño por huella: solo los nodos cuya parte del estado cambió.
        let mut dirty: Vec<Watch> = vec![];
        for w in [
            Watch::Pane(PaneSlot::First),
            Watch::Pane(PaneSlot::Second),
            Watch::Focused,
            Watch::Path,
            Watch::Tabs,
            Watch::Sidebar,
            Watch::Status,
            Watch::Toolbar,
            Watch::Always,
        ] {
            let f = fingerprint(w, state, win);
            if self.prints.insert(w, f) != Some(f) {
                dirty.push(w);
            }
        }
        if !dirty.is_empty() {
            let ids: Vec<NodeId> = self.main.tree.ids().collect();
            for id in ids {
                if self.main.tree.get(id).is_some_and(|n| dirty.contains(&n.props.watch)) {
                    self.main.damage_node(id);
                }
            }
        }

        // Menú contextual: se abre y se cierra según `Window::menu`.
        if win.menu != self.last_menu {
            self.last_menu = win.menu.clone();
            if let Some(k) = self.menu_popup.take() {
                self.close_popup(k);
            }
            if let Some(m) = &win.menu
                && let Some(f) = self.menu_factory.as_mut()
                && let Some(w) = f(m, cx)
            {
                let anchor = Rect::new(m.pos.x, m.pos.y, 1.0, 1.0);
                let k = self.open_popup(anchor, w, Some((ActionId::new("win.escape"), ActionArgs::new())), cx);
                self.menu_popup = Some(k);
            }
        }
    }

    // ------------------------------------------------------------------ pintar

    pub(crate) fn paint(&mut self, surface: SurfaceId, canvas: &mut Canvas, cx: &mut Cx) -> Vec<(i32, i32, i32, i32)> {
        match surface {
            SurfaceId::Window(_) => {
                // Sin fondo de base: cada zona pinta el suyo, y la barra lateral puede ser
                // translúcida (el compositor desenfoca lo de atrás).
                let bg = cx.theme.colors.bg.with_alpha(0);
                let tip = &self.tooltip;
                self.main.paint(canvas, cx, bg, &mut |c, cx| tip.paint(c, cx))
            }
            SurfaceId::Popup { key, .. } => match self.popups.get_mut(&key) {
                Some(p) if p.opened => {
                    let bg = cx.theme.colors.surface;
                    p.surface.paint(canvas, cx, bg, &mut |_, _| {})
                }
                _ => vec![],
            },
        }
    }

    pub(crate) fn needs_paint(&self, surface: SurfaceId) -> bool {
        match surface {
            SurfaceId::Window(_) => self.main.needs_paint(),
            SurfaceId::Popup { key, .. } => self.popups.get(&key).is_some_and(|p| p.opened && p.surface.needs_paint()),
        }
    }

    pub(crate) fn wake(&mut self, cx: &mut Cx) -> Response {
        let mut r = std::mem::take(&mut self.pending);
        let now = cx.now_ms;
        let mut next: Option<u32> = self.main.tick(now);
        for p in self.popups.values_mut() {
            if let Some(ms) = p.surface.tick(now) {
                next = Some(next.map_or(ms, |n| n.min(ms)));
            }
        }
        let (size, scale) = (self.main.size, self.main.scale);
        let (d, w) = self.tooltip.wake(now, size, scale, cx);
        if let Some(d) = d {
            self.main.add_damage(d);
        }
        if let Some(ms) = w {
            next = Some(next.map_or(ms, |n| n.min(ms)));
        }
        if let Some(ms) = next {
            r.platform.push(PlatformRequest::WakeIn { ms });
        }
        r
    }
}

// ---------------------------------------------------------------------- API nueva de Ui

impl Ui {
    /// La plataforma despertó a la UI porque se pidió `PlatformRequest::WakeIn`. Avanza las
    /// animaciones (rueda suave) y muestra el tooltip si ya pasó el retardo. `cx.now_ms` es la
    /// hora actual. Devuelve otro `WakeIn` si todavía falta algo; si no, nada: en reposo no hay
    /// timers (PLAN.md §1).
    pub fn wake(&mut self, cx: &mut Cx) -> Response {
        self.inner.wake(cx)
    }

    /// Lo que la UI generó fuera de `event` (por ejemplo en `sync` al abrirse un menú, o una
    /// acción de cierre en `popup_closed`). También sale solo con la próxima respuesta de
    /// `event` o `wake`; esto es para no esperar.
    pub fn take_pending(&mut self) -> Response {
        std::mem::take(&mut self.inner.pending)
    }

    /// Abre un popup con `widget` anclado a `anchor` (lógico, en la ventana). Mide el contenido
    /// y deja pendiente `PlatformRequest::OpenPopup`. `on_close` se despacha si el compositor lo
    /// cierra por su cuenta. Devuelve la `key` de su `SurfaceId::Popup`.
    pub fn open_popup(
        &mut self,
        anchor: Rect,
        widget: Box<dyn Widget>,
        on_close: Option<(ActionId, ActionArgs)>,
        cx: &mut Cx,
    ) -> u32 {
        self.inner.open_popup(anchor, widget, on_close, cx)
    }

    /// Cierra un popup desde la UI (deja pendiente `PlatformRequest::ClosePopup`).
    pub fn close_popup(&mut self, key: u32) {
        self.inner.close_popup(key)
    }

    /// Los popups abiertos (o pedidos): `(key, ancla, tamaño lógico, ya se mostró)`.
    pub fn popups(&self) -> Vec<(u32, Rect, Size, bool)> {
        self.inner.popups.iter().map(|(k, p)| (*k, p.anchor, p.surface.size, p.opened)).collect()
    }

    /// Enchufa un widget en un lugar del esqueleto (reemplaza el placeholder). Devuelve el que
    /// había. Es el punto de integración de W2-2…W2-5 y de la ola 3.
    pub fn plug(&mut self, slot: Slot, w: Box<dyn Widget>) -> Option<Box<dyn Widget>> {
        let id = self.inner.slots.node(slot);
        let old = self.inner.main.tree.set_widget(id, w);
        self.inner.main.needs_layout = true;
        self.inner.main.damage_node(id);
        old
    }

    /// El nodo de un lugar del esqueleto.
    pub fn slot(&self, slot: Slot) -> NodeId {
        self.inner.slots.node(slot)
    }

    /// Todos los nodos del esqueleto.
    pub fn slots(&self) -> &Slots {
        &self.inner.slots
    }

    /// Cómo se arma la vista de cada panel (lista o cuadrícula según su `ViewMode`). Se llama
    /// al crear el panel y cada vez que cambia su modo de vista. Sin esto, queda el placeholder.
    pub fn set_pane_factory(&mut self, f: Box<PaneFactory>) {
        self.inner.pane_factory = Some(f);
        // Que el próximo `sync` arme las vistas.
        self.inner.panes = [None, None];
    }

    /// Cómo se arma el contenido de un menú contextual (W2-5 / W3-7). Cuando `Window::menu`
    /// aparece, `sync` abre un popup con lo que devuelve; cuando desaparece, lo cierra.
    pub fn set_menu_factory(&mut self, f: Box<MenuFactory>) {
        self.inner.menu_factory = Some(f);
    }

    /// El árbol de la ventana.
    pub fn tree(&self) -> &Tree {
        &self.inner.main.tree
    }

    /// El árbol de la ventana, para agregar o cambiar nodos. Llamar a [`Ui::relayout`] después
    /// si cambió algo de layout.
    pub fn tree_mut(&mut self) -> &mut Tree {
        &mut self.inner.main.tree
    }

    /// El árbol de un popup.
    pub fn popup_tree(&self, key: u32) -> Option<&Tree> {
        self.inner.popups.get(&key).map(|p| &p.surface.tree)
    }

    /// Pide rehacer el layout de la ventana en el próximo cuadro.
    pub fn relayout(&mut self) {
        self.inner.main.needs_layout = true;
    }

    /// Qué hay bajo un punto de la ventana (rehace el layout si hacía falta).
    pub fn hit(&mut self, p: Point, cx: &mut Cx) -> Option<Hit> {
        self.inner.main.ensure_layout(cx);
        self.inner.main.hit(p)
    }

    /// Dónde quedó un nodo (rehace el layout si hacía falta).
    pub fn bounds(&mut self, id: NodeId, cx: &mut Cx) -> Option<Rect> {
        self.inner.main.ensure_layout(cx);
        self.inner.main.tree.bounds(id)
    }

    /// La hoja con el foco del teclado.
    pub fn focused(&self) -> Option<NodeId> {
        self.inner.main.focus
    }

    /// Da el foco a un nodo (si puede tenerlo). Devuelve si cambió.
    pub fn focus(&mut self, id: NodeId) -> bool {
        self.inner.main.set_focus(Some(id))
    }

    /// Mueve el foco al siguiente (o anterior) que puede tenerlo.
    pub fn focus_next(&mut self, back: bool) -> Option<NodeId> {
        let n = focus::next(&self.inner.main.tree, self.inner.main.focus, back);
        self.inner.main.set_focus(n);
        self.inner.main.focus
    }

    /// Marca una región de la ventana para repintar.
    pub fn damage(&mut self, r: Rect) {
        self.inner.main.add_damage(r);
    }

    /// Repintar toda la ventana en el próximo cuadro.
    pub fn damage_all(&mut self) {
        self.inner.main.full = true;
    }

    /// Repintar lo que muestra un panel (el binario lo llama con `Applied::panes`).
    pub fn damage_pane(&mut self, pane: PaneId) {
        let ids: Vec<NodeId> = self.inner.main.tree.ids().collect();
        for id in ids {
            if self.inner.main.tree.get(id).is_some_and(|n| n.props.pane == Some(pane)) {
                self.inner.main.damage_node(id);
            }
        }
    }

    /// El daño pendiente de la ventana (para tests y depuración).
    pub fn pending_damage(&self) -> Vec<Rect> {
        if self.inner.main.full { vec![self.inner.main.full_rect()] } else { self.inner.main.damage.clone() }
    }

    /// Si hay un tooltip visible, dónde.
    pub fn tooltip(&self) -> Option<Rect> {
        self.inner.tooltip.visible()
    }

    /// El desplazamiento de un nodo con scroll.
    pub fn scroll_offset(&self, id: NodeId) -> Option<f32> {
        match self.inner.main.tree.get(id).map(|n| &n.kind) {
            Some(super::tree::Kind::Scroll(s)) => Some(s.offset),
            _ => None,
        }
    }

    /// La ventana de esta UI.
    pub fn window(&self) -> WindowId {
        self.inner.window
    }
}
