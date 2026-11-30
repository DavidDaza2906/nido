//! La vista de cada panel: lista (`nido_ui::list`) o cuadrícula (`nido_ui::grid`), con la
//! selección con mouse (`nido_ui::select`) encima. Se enchufa con `Ui::set_pane_factory`.
//!
//! [`PaneView`] junta las tres piezas: la vista pinta y hace scroll; [`MouseSelect`] resuelve
//! clic, ctrl/shift+clic, rectángulo elástico y arrastre, preguntándole a la vista dónde está
//! cada entrada ([`SelectView`]). Además:
//! - `hit_args` aporta `entry` bajo el puntero (para `mouse:leftx2@entry`, `mouse:right@entry`);
//! - informa columnas y filas por página ([`ViewInfo`]) para que el binario complete `step` y
//!   `page` de `sel.next`/`sel.page_down`… en la cuadrícula (convención de `nido-actions`);
//! - en la cuadrícula manda `Command::ThumbsVisible` cuando cambia lo visible.

use crate::hooks::{Hx, Module};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::command::{Command, CommandSink};
use nido_core::config::InputContext;
use nido_core::geom::{Point, Rect, Size};
use nido_core::ids::{EntryId, PaneId};
use nido_core::image::SharedImage;
use nido_core::input::{HitTarget, PointerKind, UiEvent};
use nido_core::state::{Pane, State, ViewMode};
use nido_px::Canvas;
use nido_ui::grid::GridView;
use nido_ui::list::ListView;
use nido_ui::select::{MouseSelect, SelectView};
use nido_ui::{Constraints, Cx, PaneSlot, Response, Ui, Widget};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

/// Geometría que el binario necesita para completar acciones de teclado.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewInfo {
    pub grid: bool,
    /// Columnas (1 en la lista).
    pub cols: usize,
    /// Entradas por página.
    pub page: usize,
}

enum Kind {
    List(ListView),
    Grid(GridView),
}

/// La vista de un panel.
pub struct PaneView {
    pane: PaneId,
    kind: Kind,
    select: MouseSelect,
    bounds: Rect,
    /// La entrada bajo el puntero y dónde estaba el puntero (para `hit_args`).
    under: Option<(Point, EntryId)>,
    pointer: Option<Point>,
    info: Rc<RefCell<HashMap<PaneId, ViewInfo>>>,
    cmd: Option<CommandSink>,
    visible_sent: Vec<PathBuf>,
}

struct Adapter<'a> {
    kind: &'a Kind,
    bounds: Rect,
    state: &'a State,
    pane: Option<&'a Pane>,
    row_h: f32,
}

impl Adapter<'_> {
    fn to_window(&self, p: Point) -> Point {
        let s = self.scroll();
        Point::new(p.x - s.x + self.bounds.x, p.y - s.y + self.bounds.y)
    }
}

impl SelectView for Adapter<'_> {
    fn entry_at(&self, p: Point) -> Option<EntryId> {
        let w = self.to_window(p);
        match self.kind {
            Kind::List(l) => l.entry_at(w, self.bounds),
            Kind::Grid(g) => g.entry_at(w, self.bounds, self.state),
        }
    }

    fn entries_in(&self, r: Rect) -> Vec<EntryId> {
        let o = self.to_window(Point::new(r.x, r.y));
        let w = Rect::new(o.x, o.y, r.w, r.h);
        match self.kind {
            Kind::List(l) => l.entries_in_rect(w, self.bounds),
            Kind::Grid(g) => g.entries_in(w, self.bounds, self.state),
        }
    }

    fn scroll(&self) -> Point {
        match self.kind {
            Kind::List(l) => Point::new(0.0, l.scroll()),
            Kind::Grid(g) => {
                let max = g.geometry().map_or(0.0, |geo| geo.max_scroll(self.bounds.h));
                Point::new(0.0, self.pane.map_or(0.0, |p| p.scroll.clamp(0.0, max.max(0.0))))
            }
        }
    }

    fn max_scroll(&self) -> Point {
        match self.kind {
            Kind::List(l) => {
                let body = (self.bounds.h - l.header_height()).max(0.0);
                Point::new(0.0, (l.order().len() as f32 * self.row_h - body).max(0.0))
            }
            Kind::Grid(g) => Point::new(0.0, g.geometry().map_or(0.0, |geo| geo.max_scroll(self.bounds.h).max(0.0))),
        }
    }

    fn is_selected(&self, id: EntryId) -> bool {
        self.pane.is_some_and(|p| p.selection.ids.contains(&id))
    }

    fn selected(&self) -> Vec<EntryId> {
        self.pane.map(|p| p.selection.ids.iter().copied().collect()).unwrap_or_default()
    }

    fn path_of(&self, id: EntryId) -> Option<PathBuf> {
        self.pane.and_then(|p| p.entry(id)).map(|e| e.path.clone())
    }

    /// Una mini versión de lo que se arrastra: la miniatura o el icono con que se ve en la vista
    /// (el de la entrada bajo el cursor primero), apilando hasta tres si son varios.
    fn drag_icon(&self) -> Option<SharedImage> {
        let pane = self.pane?;
        let mut ids: Vec<EntryId> = pane.cursor.filter(|c| pane.selection.ids.contains(c)).into_iter().collect();
        ids.extend(pane.selection.ids.iter().copied().filter(|i| Some(*i) != pane.cursor));
        let imgs: Vec<SharedImage> = ids
            .iter()
            .filter_map(|id| match self.kind {
                Kind::List(l) => l.image_of(*id),
                Kind::Grid(g) => g.image_of(*id),
            })
            .take(3)
            .collect();
        nido_ui::select::drag_icon_of(&imgs)
    }
}

impl PaneView {
    pub fn new(pane: &Pane, info: Rc<RefCell<HashMap<PaneId, ViewInfo>>>, cmd: Option<CommandSink>) -> Self {
        let kind = match pane.view {
            ViewMode::List { .. } => Kind::List(ListView::new(pane.id)),
            ViewMode::Grid { .. } => Kind::Grid(GridView::new(pane.id)),
        };
        PaneView {
            pane: pane.id,
            kind,
            select: MouseSelect::new(),
            bounds: Rect::default(),
            under: None,
            pointer: None,
            info,
            cmd,
            visible_sent: vec![],
        }
    }

    pub fn pane(&self) -> PaneId {
        self.pane
    }

    pub fn is_grid(&self) -> bool {
        matches!(self.kind, Kind::Grid(_))
    }

    fn adapter<'a>(&'a self, state: &'a State, row_h: f32) -> Adapter<'a> {
        Adapter { kind: &self.kind, bounds: self.bounds, state, pane: state.pane(self.pane), row_h }
    }

    fn publish_info(&self) {
        let info = match &self.kind {
            Kind::List(l) => ViewInfo { grid: false, cols: 1, page: l.visible_rows().max(1) },
            Kind::Grid(g) => {
                ViewInfo { grid: true, cols: g.columns().max(1), page: (g.rows_per_page() * g.columns()).max(1) }
            }
        };
        self.info.borrow_mut().insert(self.pane, info);
    }

    fn update_under(&mut self, state: &State) {
        self.under = self.pointer.and_then(|p| {
            let id = match &self.kind {
                Kind::List(l) => l.entry_at(p, self.bounds),
                Kind::Grid(g) => g.entry_at(p, self.bounds, state),
            }?;
            Some((p, id))
        });
    }

    /// Convierte el desplazamiento que pide la selección (autoscroll) en `view.scroll`.
    fn scroll_action(&self, dy: f32) -> (ActionId, ActionArgs) {
        (
            ActionId::new("view.scroll"),
            ActionArgs::new().with("dy", dy as f64).with("pane", ActionArgs::id_value(self.pane.0)),
        )
    }

    /// Venció un `WakeIn`: avanza el autoscroll del rectángulo elástico.
    pub fn tick(&mut self, cx: &mut Cx) -> Response {
        if !self.select.is_pressed() {
            return Response::default();
        }
        let row_h = cx.theme.metrics.row_height.max(1.0);
        let out = {
            let mut sel = std::mem::take(&mut self.select);
            let a = self.adapter(cx.state, row_h);
            let o = sel.tick(cx.now_ms, self.pane, self.bounds, &a);
            self.select = sel;
            o
        };
        let mut r = out.response;
        if let Some(d) = out.scroll_by
            && d.y.abs() > 0.01
        {
            r.actions.push(self.scroll_action(d.y));
            r.damage = Some(self.bounds);
        }
        r
    }

    /// El `view.scroll` que pide la cuadrícula para seguir al cursor, si hace falta.
    pub fn follow_action(&self, state: &State) -> Option<(ActionId, ActionArgs)> {
        match &self.kind {
            Kind::Grid(g) => g.follow_action(state),
            Kind::List(_) => None,
        }
    }
}

impl Widget for PaneView {
    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size {
        let s = match &mut self.kind {
            Kind::List(l) => l.layout(c, cx),
            Kind::Grid(g) => g.layout(c, cx),
        };
        self.publish_info();
        s
    }

    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        self.bounds = bounds;
        match &mut self.kind {
            Kind::List(l) => l.paint(canvas, bounds, cx),
            Kind::Grid(g) => g.paint(canvas, bounds, cx),
        }
        let row_h = cx.theme.metrics.row_height.max(1.0);
        let scroll = self.adapter(cx.state, row_h).scroll();
        self.select.paint(canvas, bounds, scroll, cx.theme);
        self.publish_info();
        self.update_under(cx.state);
        if let (Kind::Grid(g), Some(cmd)) = (&self.kind, &self.cmd) {
            let vis = g.visible_paths(cx.state, bounds);
            if vis != self.visible_sent {
                self.visible_sent = vis.clone();
                cmd.send(Command::ThumbsVisible { paths: vis });
            }
        }
    }

    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        self.bounds = bounds;
        let mut r = match &mut self.kind {
            Kind::List(l) => l.event(ev, bounds, cx),
            Kind::Grid(g) => g.event(ev, bounds, cx),
        };
        let wants = match ev {
            UiEvent::Pointer { kind, pos, .. } => {
                self.pointer = match kind {
                    PointerKind::Leave => None,
                    _ => Some(*pos),
                };
                true
            }
            UiEvent::Focus(_) => true,
            UiEvent::Key { key, .. } => key.0 == "escape" && self.select.is_pressed(),
            _ => false,
        };
        if wants && !r.consumed {
            let row_h = cx.theme.metrics.row_height.max(1.0);
            let out = {
                let mut sel = std::mem::take(&mut self.select);
                let a = self.adapter(cx.state, row_h);
                let o = sel.event(ev, self.pane, bounds, &a);
                self.select = sel;
                o
            };
            r = r.merge(out.response);
            if let Some(d) = out.scroll_by
                && d.y.abs() > 0.01
            {
                r.actions.push(self.scroll_action(d.y));
                r.damage = Some(bounds);
            }
        }
        self.update_under(cx.state);
        r
    }

    fn hit(&self, p: Point, bounds: Rect) -> Option<HitTarget> {
        match &self.kind {
            Kind::List(l) => l.hit(p, bounds),
            Kind::Grid(g) => g.hit(p, bounds),
        }
    }

    fn hit_args(&self, p: Point, bounds: Rect) -> ActionArgs {
        match self.under {
            Some((at, id)) if (at.x - p.x).abs() < 0.5 && (at.y - p.y).abs() < 0.5 => {
                ActionArgs::new().with("entry", ActionArgs::id_value(id.0))
            }
            // Sobre el encabezado de la lista: la columna (`column`, RFC 0010).
            _ => match &self.kind {
                Kind::List(l) => l.hit_args(p, bounds),
                Kind::Grid(_) => ActionArgs::new(),
            },
        }
    }

    fn input_context(&self) -> InputContext {
        InputContext::List
    }

    fn animating(&self) -> bool {
        match &self.kind {
            Kind::Grid(g) => g.animating(),
            Kind::List(_) => false,
        }
    }

    fn tick(&mut self, now: u32) -> bool {
        match &mut self.kind {
            Kind::Grid(g) => g.tick(now),
            Kind::List(_) => false,
        }
    }

    fn sync(&mut self, state: &State, cx: &mut Cx) -> bool {
        let r = match &mut self.kind {
            Kind::List(l) => l.sync(state, cx),
            Kind::Grid(g) => g.sync(state, cx),
        };
        if state.pane(self.pane).is_none() {
            self.info.borrow_mut().remove(&self.pane);
        }
        r
    }
}

/// El módulo de las vistas: el factory, los despertares del autoscroll, el seguimiento del
/// cursor en la cuadrícula y la geometría para el teclado.
pub struct Views {
    live: Rc<RefCell<Vec<Weak<RefCell<PaneView>>>>>,
    info: Rc<RefCell<HashMap<PaneId, ViewInfo>>>,
    cmd: Option<CommandSink>,
}

impl Views {
    /// `cmd`: para `Command::ThumbsVisible` (`None` en `nido shot`).
    pub fn new(cmd: Option<CommandSink>) -> Self {
        Views { live: Rc::default(), info: Rc::default(), cmd }
    }

    pub fn info(&self, pane: PaneId) -> Option<ViewInfo> {
        self.info.borrow().get(&pane).copied()
    }

    fn each(&self, mut f: impl FnMut(&mut PaneView)) {
        let mut live = self.live.borrow_mut();
        live.retain(|w| w.strong_count() > 0);
        for w in live.iter() {
            if let Some(v) = w.upgrade() {
                // Si la `Ui` la tiene prestada (no debería pasar fuera de sus llamadas), se salta.
                if let Ok(mut v) = v.try_borrow_mut() {
                    f(&mut v);
                }
            }
        }
    }

    /// Completa `step` y `page` de las acciones de teclado según la geometría de la vista
    /// (convención de `nido-actions`), sin pisar lo que ya traen.
    pub fn complete(&self, id: &ActionId, args: ActionArgs, focused: Option<PaneId>) -> ActionArgs {
        let pane = args.pane().or(focused);
        let Some(info) = pane.and_then(|p| self.info(p)) else { return args };
        match id.as_str() {
            "sel.next" | "sel.prev" | "sel.extend_next" | "sel.extend_prev" if info.grid => {
                args.with_default("step", info.cols as i64)
            }
            "sel.page_down" | "sel.page_up" => args.with_default("page", info.page as i64),
            _ => args,
        }
    }
}

impl Module for Views {
    fn name(&self) -> &'static str {
        "views"
    }

    fn setup(&mut self, ui: &mut Ui, _hx: &mut Hx) {
        let live = self.live.clone();
        let info = self.info.clone();
        let cmd = self.cmd.clone();
        ui.set_pane_factory(Box::new(move |p: &Pane, _slot: PaneSlot, _cx: &mut Cx| {
            let v = Rc::new(RefCell::new(PaneView::new(p, info.clone(), cmd.clone())));
            live.borrow_mut().push(Rc::downgrade(&v));
            Box::new(crate::widgets::Shared(v)) as Box<dyn Widget>
        }));
    }

    fn sync(&mut self, _ui: &mut Ui, hx: &mut Hx) -> Response {
        let mut r = Response::default();
        let Some(win) = hx.state.window(hx.window) else { return r };
        let mine: Vec<PaneId> = win.tab().panes.iter().map(|p| p.id).collect();
        let state = hx.state;
        self.each(|v| {
            if mine.contains(&v.pane())
                && let Some(a) = v.follow_action(state)
            {
                r.actions.push(a);
            }
        });
        r
    }

    fn wake(&mut self, _ui: &mut Ui, hx: &mut Hx) -> Response {
        let mut r = Response::default();
        let mut cx = hx.cx();
        self.each(|v| r = std::mem::take(&mut r).merge(v.tick(&mut cx)));
        r
    }
}
