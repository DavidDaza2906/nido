//! El esqueleto de la ventana según `layout.toml`, con lugares ([`Slot`]) donde se enchufan
//! los widgets de verdad:
//!
//! ```text
//! columna
//! ├── cabecera (fila): [barra de herramientas] [barra de ruta ··············]
//! ├── ─────
//! ├── cuerpo (fila)
//! │   ├── barra lateral (scroll) │ separador
//! │   ├── centro (columna)
//! │   │   ├── pestañas
//! │   │   └── paneles (fila): [panel 1] │ [panel 2]      ← vista de lista / cuadrícula
//! │   └── separador │ vista previa
//! ├── ─────
//! └── barra de estado
//! ```
//!
//! Mientras el coordinador no enchufe los widgets de W2-2…W2-5 y de la ola 3, cada lugar tiene
//! un [`Placeholder`] que muestra qué va ahí y algo del estado (sirve para los snapshots).
//! Para enchufar: [`Ui::plug`](crate::Ui::plug) con el [`Slot`], o
//! [`Ui::set_pane_factory`](crate::Ui::set_pane_factory) para que la vista de cada panel se
//! elija según su `ViewMode`.

use super::paint::text_style;
use super::tree::{
    Align, Axis, Fill, Kind, NodeId, PaneSlot, Props, ScrollState, SplitMode, SplitterState, Tree, Watch,
};
use crate::{Constraints, Cx, Response, Widget};
use nido_core::action::{ActionArgs, ActionId, ActionQuery, Query};
use nido_core::config::{Layout, PathbarPosition, SidebarStyle, ToolbarItem};
use nido_core::geom::{Point, Rect, Size};
use nido_core::i18n::{fill, tr};
use nido_core::ids::EntryId;
use nido_core::input::{Button, HitTarget, PointerKind, UiEvent};
use nido_core::location::Location;
use nido_core::state::{ListStatus, Pane, Panes, State, ViewMode, Window};
use nido_px::{Align as TextAlign, Canvas, Filter, Weight};
use nido_theme::Theme;

/// Los lugares del esqueleto donde se enchufan widgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    /// La fila de botones (contenedor: [`Ui::plug`](crate::Ui::plug) la reemplaza entera).
    Toolbar,
    /// Barra de ruta (W2-5).
    PathBar,
    /// Barra de pestañas (W3-3).
    Tabs,
    /// Barra lateral (W3-2). Está dentro de un scroll vertical.
    Sidebar,
    /// La vista de un panel: lista (W2-2) o cuadrícula (W2-3), con la selección de W2-4.
    View(PaneSlot),
    /// Panel de vista previa (W3-8).
    Preview,
    /// Barra de estado.
    StatusBar,
}

/// Los nodos del esqueleto.
#[derive(Clone, Debug)]
pub struct Slots {
    pub header: NodeId,
    pub toolbar: NodeId,
    pub pathbar: NodeId,
    pub header_rule: NodeId,
    pub body: NodeId,
    pub sidebar_scroll: NodeId,
    /// Lo que se oculta con la barra lateral: el marco con el margen si es flotante, o el
    /// mismo `sidebar_scroll` si no.
    pub sidebar_frame: NodeId,
    pub sidebar: NodeId,
    pub sidebar_splitter: NodeId,
    pub center: NodeId,
    pub tabs: NodeId,
    pub panes: NodeId,
    /// El contenedor de cada panel (lleva `props.pane`).
    pub pane: [NodeId; 2],
    /// La hoja con la vista de cada panel.
    pub view: [NodeId; 2],
    pub pane_splitter: NodeId,
    pub preview_splitter: NodeId,
    pub preview: NodeId,
    pub status_rule: NodeId,
    /// La fila de abajo: la barra de estado y, con `pathbar_position = "bottom"`, la ruta.
    pub status_row: NodeId,
    pub statusbar: NodeId,
}

impl Slots {
    pub fn node(&self, s: Slot) -> NodeId {
        match s {
            Slot::Toolbar => self.toolbar,
            Slot::PathBar => self.pathbar,
            Slot::Tabs => self.tabs,
            Slot::Sidebar => self.sidebar,
            Slot::View(PaneSlot::First) => self.view[0],
            Slot::View(PaneSlot::Second) => self.view[1],
            Slot::Preview => self.preview,
            Slot::StatusBar => self.statusbar,
        }
    }
}

pub const HEADER_H: f32 = 52.0;
pub const TABS_H: f32 = 34.0;
pub const STATUS_H: f32 = 26.0;
/// Alto de la fila de abajo cuando también lleva la barra de ruta.
pub const STATUS_H_PATH: f32 = 42.0;
/// Alto de la barra de ruta.
const PATH_H: f32 = 36.0;
/// Ancho del texto de estado cuando comparte la fila con la ruta.
const STATUS_W: f32 = 260.0;
pub const SIDEBAR_MIN: f32 = 120.0;
/// Margen alrededor de la barra lateral flotante.
pub const SIDEBAR_MARGIN: f32 = 8.0;
pub const SIDEBAR_MAX: f32 = 480.0;
/// Margen interior de las tarjetas con marco ornamental (`effects.frame`): el ancho de la
/// moldura de oro.
pub const FRAME_PAD: f32 = 14.0;
pub const PREVIEW_MIN: f32 = 160.0;
pub const PREVIEW_MAX: f32 = 900.0;

/// Arma el árbol de la ventana. Lo que depende del estado (qué se ve, qué panel es cuál) lo
/// ajusta después `Ui::sync`.
pub(crate) fn build(layout: &Layout, theme: &Theme) -> (Tree, Slots) {
    // Como Finder: la barra lateral va de arriba a abajo y la cabecera y el estado quedan
    // solo sobre los archivos.
    // Flotante (Finder de Tahoe): la barra lateral es un panel separado del borde y todo lo
    // demás lleva el fondo `bg`, sin tarjeta alrededor de los archivos.
    let floating = layout.sidebar_style == SidebarStyle::Floating;
    // Unificada (Finder de macOS 27): la barra lateral de vidrio llega a los bordes y solo ella
    // deja ver lo de atrás; cabecera, archivos y estado van sobre `bg`, sin tarjeta.
    let unified = layout.sidebar_style == SidebarStyle::Unified;
    let frame_fill = if floating || unified { Fill::Toolbar } else { Fill::Header };
    // Flotante: todo son tarjetas redondeadas con el mismo margen alrededor y entre ellas.
    let win_props = Props::named("ventana").fill(Fill::Backdrop);
    let mut t = Tree::new(Kind::Row, if floating { win_props.padding(SIDEBAR_MARGIN) } else { win_props });
    let win_root = t.root();
    // Con marco ornamental (`effects.frame`), las tarjetas dejan adentro el ancho de la
    // moldura para que el contenido no quede debajo del oro.
    let framed = floating && theme.effects.frame.is_some();
    let sidebar_frame = if framed {
        t.add(win_root, Kind::Column, Props::named("lateral-marco").fill(Fill::Sidebar).padding(FRAME_PAD).panel())
    } else if floating {
        t.add(win_root, Kind::Column, Props::named("lateral-marco"))
    } else {
        win_root
    };
    let mut scroll_props = Props::named("lateral-scroll")
        .width(layout.sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX))
        .min(SIDEBAR_MIN, 0.0)
        .max(SIDEBAR_MAX, f32::INFINITY)
        .fill(Fill::Sidebar)
        .zone(HitTarget::Sidebar);
    if framed {
        scroll_props = Props { fill: None, ..scroll_props }.grow(1.0).align(Align::Start);
    } else if floating {
        scroll_props = scroll_props.grow(1.0).align(Align::Start).panel();
    }
    let sidebar_scroll =
        t.add(sidebar_frame, Kind::Scroll(ScrollState::vertical(theme.metrics.sidebar_row_height * 3.0)), scroll_props);
    let sidebar_frame = if floating { sidebar_frame } else { sidebar_scroll };
    let sidebar = t.leaf(
        sidebar_scroll,
        Box::new(Placeholder::new(PlaceholderKind::Sidebar)),
        Props::named("lateral").watch(Watch::Sidebar),
    );
    let sidebar_splitter = t.add(
        win_root,
        Kind::Splitter({
            let mut sp = SplitterState::new(
                Axis::Horizontal,
                SplitMode::Size { target: sidebar_scroll, sign: 1.0 },
                SIDEBAR_MIN,
                SIDEBAR_MAX,
            );
            // Flotante: el separador es el espacio entre tarjetas, del mismo ancho que el margen.
            if floating {
                sp.thickness = SIDEBAR_MARGIN;
            }
            sp
        }),
        match layout.sidebar_style {
            SidebarStyle::Floating => Props::named("separador-lateral"),
            // Del color de los archivos: pintado como la barra lateral quedaba una franja de otro tono.
            SidebarStyle::Unified => Props::named("separador-lateral").fill(Fill::Seam),
            SidebarStyle::Inset => Props::named("separador-lateral"),
        },
    );
    let root_props = Props::named("principal").grow(1.0);
    // Flotante: la barra superior, los archivos y la de abajo van juntos en una sola tarjeta.
    let root_props = if framed { root_props.padding(FRAME_PAD) } else { root_props };
    let root = t.add(win_root, Kind::Column, if floating { root_props.fill(Fill::Bg).panel() } else { root_props });
    let header =
        t.add(root, Kind::Row, Props::named("cabecera").height(HEADER_H).padding(8.0).gap(6.0).fill(frame_fill));
    // Con la ruta abajo (como Finder), los botones y el título ocupan toda la cabecera.
    let bottom = layout.pathbar_position != PathbarPosition::Top;
    let toolbar = t.add(
        header,
        Kind::Row,
        Props::named("herramientas").gap(2.0).align(Align::Center).grow(if bottom { 1.0 } else { 0.0 }),
    );
    let path_props =
        Props::named("ruta").grow(1.0).height(PATH_H).align(Align::Center).zone(HitTarget::PathBar).watch(Watch::Path);
    let mut pathbar = if bottom {
        root
    } else {
        t.leaf(header, Box::new(Placeholder::new(PlaceholderKind::PathBar)), path_props.clone())
    };
    // Sin raya visible: del color de la cabecera (como la barra lateral, sin bordes).
    let header_rule = t.leaf(
        root,
        Box::new(Seam(frame_fill)),
        Props::named("raya-cabecera").height(if floating { 0.0 } else { 1.0 }),
    );
    let body_props = Props::named("cuerpo").grow(1.0);
    let body = t.add(
        root,
        Kind::Row,
        if floating {
            // El fondo ya lo pone la tarjeta.
            body_props
        } else if unified {
            body_props.fill(Fill::Bg)
        } else {
            body_props.round(Fill::Header, Fill::Header)
        },
    );
    let center = t.add(body, Kind::Column, Props::named("centro").grow(1.0));
    let tabs = t.leaf(
        center,
        Box::new(Placeholder::new(PlaceholderKind::Tabs)),
        Props::named("pestañas").height(TABS_H).fill(Fill::Surface).zone(HitTarget::Tab).watch(Watch::Tabs),
    );
    let panes = t.add(center, Kind::Row, Props::named("paneles").grow(1.0));
    let mut pane = [root; 2];
    let mut view = [root; 2];
    for (i, slot) in [PaneSlot::First, PaneSlot::Second].into_iter().enumerate() {
        pane[i] = t.add(panes, Kind::Column, Props::named(["panel-1", "panel-2"][i]).grow(1.0).zone(HitTarget::Empty));
        view[i] = t.leaf(
            pane[i],
            Box::new(Placeholder::new(PlaceholderKind::Pane(slot))),
            Props::named(["vista-1", "vista-2"][i]).grow(1.0).focusable().watch(Watch::Pane(slot)),
        );
    }
    // El separador de paneles se arma después, cuando ya existen los dos.
    let pane_splitter = insert_before(
        &mut t,
        panes,
        pane[1],
        Kind::Splitter(SplitterState::new(
            Axis::Horizontal,
            SplitMode::Ratio { first: pane[0], second: pane[1] },
            0.1,
            0.9,
        )),
        Props::named("separador-paneles"),
    );
    let preview = t.leaf(
        body,
        Box::new(Placeholder::new(PlaceholderKind::Preview)),
        Props::named("vista-previa")
            .width(layout.preview_width.clamp(PREVIEW_MIN, PREVIEW_MAX))
            .fill(Fill::Surface)
            .watch(Watch::Focused),
    );
    let preview_splitter = insert_before(
        &mut t,
        body,
        preview,
        Kind::Splitter(SplitterState::new(
            Axis::Horizontal,
            SplitMode::Size { target: preview, sign: -1.0 },
            PREVIEW_MIN,
            PREVIEW_MAX,
        )),
        Props::named("separador-previa"),
    );
    let status_rule =
        t.leaf(root, Box::new(Seam(frame_fill)), Props::named("raya-estado").height(if floating { 0.0 } else { 1.0 }));
    let status_row = t.add(
        root,
        Kind::Row,
        Props::named("estado-fila")
            .height(if bottom { STATUS_H_PATH } else { STATUS_H })
            .fill(frame_fill)
            .padding(if bottom { 3.0 } else { 0.0 })
            .gap(6.0),
    );
    if bottom {
        pathbar = t.leaf(status_row, Box::new(Placeholder::new(PlaceholderKind::PathBar)), path_props);
    }
    let status_props = Props::named("estado").watch(Watch::Status).align(Align::Center);
    let statusbar = t.leaf(
        status_row,
        Box::new(Placeholder::new(PlaceholderKind::Status)),
        if bottom { status_props.width(STATUS_W).height(PATH_H) } else { status_props.grow(1.0).height(STATUS_H) },
    );
    let slots = Slots {
        header,
        toolbar,
        pathbar,
        header_rule,
        body,
        sidebar_scroll,
        sidebar_frame,
        sidebar,
        sidebar_splitter,
        center,
        tabs,
        panes,
        pane,
        view,
        pane_splitter,
        preview_splitter,
        preview,
        status_rule,
        status_row,
        statusbar,
    };
    (t, slots)
}

/// Pone la barra de ruta arriba (en la cabecera) o abajo (con el estado) y ajusta lo que
/// cambia con eso. Devuelve si movió algo.
pub(crate) fn place_pathbar(t: &mut Tree, s: &Slots, bottom: bool) -> bool {
    let (parent, index) = if bottom { (s.status_row, 0) } else { (s.header, 1) };
    if t.get(s.pathbar).and_then(|n| n.parent()) == Some(parent) {
        return false;
    }
    t.move_to(s.pathbar, parent, index);
    if let Some(p) = t.props_mut(s.toolbar) {
        p.grow = if bottom { 1.0 } else { 0.0 };
    }
    if let Some(p) = t.props_mut(s.status_row) {
        p.height = Some(if bottom { STATUS_H_PATH } else { STATUS_H });
        p.padding = if bottom { 3.0 } else { 0.0 };
    }
    if let Some(p) = t.props_mut(s.statusbar) {
        p.width = bottom.then_some(STATUS_W);
        p.height = Some(if bottom { PATH_H } else { STATUS_H });
        p.grow = if bottom { 0.0 } else { 1.0 };
    }
    true
}

/// Agrega un nodo a `parent` justo antes de `before`.
fn insert_before(t: &mut Tree, parent: NodeId, before: NodeId, kind: Kind, props: Props) -> NodeId {
    let id = t.add(parent, kind, props);
    if let Some(p) = t.get_mut(parent) {
        p.children.retain(|c| *c != id);
        let i = p.children.iter().position(|c| *c == before).unwrap_or(p.children.len());
        p.children.insert(i, id);
    }
    id
}

/// Vuelve a llenar la barra de herramientas (al crear la ventana o si cambió `layout.toml`).
pub(crate) fn fill_toolbar(t: &mut Tree, toolbar: NodeId, items: &[ToolbarItem], actions: &dyn ActionQuery) {
    let old: Vec<NodeId> = t.get(toolbar).map(|n| n.children.clone()).unwrap_or_default();
    for c in old {
        t.remove(c);
    }
    for (i, it) in items.iter().enumerate() {
        match it.action.as_str() {
            "ui.title" => {
                t.leaf(toolbar, Box::new(Title), Props::named("titulo").grow(1.0).height(32.0).watch(Watch::Path));
                continue;
            }
            "ui.search" => {
                t.leaf(
                    toolbar,
                    Box::new(crate::controls::search::SearchField::new()),
                    Props::named("buscar")
                        .width(crate::controls::search::SEARCH_W)
                        .height(30.0)
                        .align(Align::Center)
                        .focusable()
                        .watch(Watch::Path),
                );
                continue;
            }
            "ui.view" => {
                t.leaf(
                    toolbar,
                    Box::new(ViewSwitch::default()),
                    Props::named("vista").width(VIEW_W).height(28.0).align(Align::Center).watch(Watch::Toolbar),
                );
                continue;
            }
            "ui.nav" => {
                t.leaf(
                    toolbar,
                    Box::new(NavCapsule::default()),
                    Props::named("navegar").width(NAV_W).height(30.0).align(Align::Center).watch(Watch::Toolbar),
                );
                continue;
            }
            "ui.spacer" => {
                t.leaf(toolbar, Box::new(Spacer), Props::named("hueco").grow(1.0));
                continue;
            }
            _ => {}
        }
        let title = actions
            .info(&it.action)
            .map(|a| a.title)
            .or_else(|| it.label.clone())
            .unwrap_or_else(|| it.action.to_string());
        t.leaf(
            toolbar,
            Box::new(ToolButton::new(it.clone())),
            Props { name: TOOL_NAMES.get(i).copied().unwrap_or("herramienta"), ..Props::default() }
                .width(32.0)
                .height(32.0)
                .align(Align::Center)
                .tooltip(title)
                .watch(Watch::Toolbar),
        );
    }
}

const TOOL_NAMES: &[&str] = &[
    "herramienta-0",
    "herramienta-1",
    "herramienta-2",
    "herramienta-3",
    "herramienta-4",
    "herramienta-5",
    "herramienta-6",
    "herramienta-7",
];

/// El panel de la pestaña activa que va en `slot`.
pub fn pane_in_slot(win: &Window, slot: PaneSlot) -> Option<&Pane> {
    match (&win.tab().panes, slot) {
        (Panes::Single(p), PaneSlot::First) => Some(p),
        (Panes::Single(_), PaneSlot::Second) => None,
        (Panes::Split { left, .. }, PaneSlot::First) => Some(left),
        (Panes::Split { right, .. }, PaneSlot::Second) => Some(right),
    }
}

/// Cómo se muestra una ubicación (barra de ruta, pestañas).
pub fn location_label(l: &Location) -> String {
    match l {
        Location::Local(p) => p.to_string_lossy().into_owned(),
        Location::Trash => tr("Trash").into(),
        Location::Device(d) => fill(tr("Device {id}"), &[("id", &d.0.to_string())]),
        Location::Remote(u) => u.clone(),
        Location::Search { root, query } => {
            fill(tr("Search “{query}” in {dir}"), &[("query", query), ("dir", &root.to_string_lossy())])
        }
    }
}

fn short_label(l: &Location) -> String {
    match l {
        Location::Local(p) => {
            p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
        }
        other => location_label(other),
    }
}

// ------------------------------------------------------------------ widgets del esqueleto

/// Una raya de 1 px con el color de borde del tema.
pub struct Rule;

impl Widget for Rule {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::new(c.max.w.min(1e6), c.min.h.max(1.0)))
    }

    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        canvas.fill_rect(bounds, cx.theme.colors.border);
    }

    fn event(&mut self, _ev: &UiEvent, _bounds: Rect, _cx: &mut Cx) -> Response {
        Response::default()
    }
}

/// El nombre de la carpeta actual, en negrita (`ui.title` en la barra de herramientas).
pub struct Title;

impl Widget for Title {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::new(c.max.w.min(1e6), 32.0))
    }

    fn paint(&mut self, canvas: &mut Canvas, b: Rect, cx: &mut Cx) {
        let Some(win) = cx.state.window(cx.window) else { return };
        let txt = match &win.pane().location {
            Location::Search { root, query } => {
                let dir = root.file_name().map_or_else(|| root.to_string_lossy(), |n| n.to_string_lossy());
                fill(tr("“{query}” in {dir}"), &[("query", query), ("dir", &dir)])
            }
            l => short_label(l),
        };
        let st = text_style(cx.theme.font.size + 2.0, Weight::BOLD);
        let l = cx.text.layout(&txt, &st, Some((b.w - 20.0).max(1.0)), canvas.scale());
        canvas.text(&l, Point::new(b.x + 10.0, b.y + (b.h - l.size.h) / 2.0), cx.theme.colors.fg);
    }

    fn event(&mut self, _ev: &UiEvent, _bounds: Rect, _cx: &mut Cx) -> Response {
        Response::default()
    }
}

/// Ancho del selector de vista.
const VIEW_W: f32 = 68.0;

/// El selector de vista unido (`ui.view`): iconos | lista, con la mitad elegida resaltada.
#[derive(Default)]
pub struct ViewSwitch {
    hover: Option<usize>,
}

impl ViewSwitch {
    fn half(b: Rect, i: usize) -> Rect {
        let w = (b.w - 4.0) / 2.0;
        Rect::new(b.x + 2.0 + w * i as f32, b.y + 2.0, w, b.h - 4.0)
    }

    fn at(b: Rect, p: Point) -> Option<usize> {
        b.contains(p).then(|| if p.x < b.x + b.w / 2.0 { 0 } else { 1 })
    }
}

impl Widget for ViewSwitch {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::new(VIEW_W, 28.0))
    }

    fn paint(&mut self, canvas: &mut Canvas, b: Rect, cx: &mut Cx) {
        let Some(win) = cx.state.window(cx.window) else { return };
        let k = &cx.theme.colors;
        let r = cx.theme.metrics.radius;
        let on = match win.pane().view {
            ViewMode::Grid { .. } => 0,
            ViewMode::List { .. } => 1,
        };
        let ornate = crate::core::effects::ornate(canvas, b, r, crate::core::effects::Ornate::Well, cx.theme);
        if !ornate {
            canvas.fill_rounded(b, r, k.hover);
        }
        for (i, names) in [["view-grid", "view-list-icons"], ["view-list-details", "view-list"]].iter().enumerate() {
            let h = Self::half(b, i);
            if ornate && i == on {
                crate::core::effects::ornate(canvas, h, r - 2.0, crate::core::effects::Ornate::Lit, cx.theme);
            } else if i == on {
                canvas.fill_rounded(h.translate(0.0, 1.0), r - 2.0, k.shadow);
                canvas.fill_rounded(h, r - 2.0, k.bg);
                crate::core::effects::gloss(canvas, h, r - 2.0, cx.theme);
            } else if self.hover == Some(i) {
                canvas.fill_rounded(h, r - 2.0, k.hover);
            }
            let side = 16.0;
            let px = (side * canvas.scale()).round() as u32;
            let c = if i == on { k.accent } else { k.fg_dim };
            let img = names.iter().find_map(|n| cx.icons.get_mono(n, px, [c.r, c.g, c.b]));
            if let Some(img) = img {
                let hd = canvas.upload(&img);
                let ir = Rect::new(h.x + (h.w - side) / 2.0, h.y + (h.h - side) / 2.0, side, side);
                canvas.image(&hd, ir, Filter::Smooth, 1.0);
            }
        }
    }

    fn event(&mut self, ev: &UiEvent, b: Rect, _cx: &mut Cx) -> Response {
        let UiEvent::Pointer { kind, pos, .. } = ev else { return Response::default() };
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                let h = Self::at(b, *pos);
                if h == self.hover {
                    return Response::default();
                }
                self.hover = h;
                Response::repaint(b)
            }
            PointerKind::Leave => {
                self.hover = None;
                Response::repaint(b)
            }
            PointerKind::Up(Button::Left) => match Self::at(b, *pos) {
                Some(i) => Response::action(ActionId::new(["view.grid", "view.list"][i]), ActionArgs::new()),
                None => Response::default(),
            },
            PointerKind::Down(Button::Left) => Response::consumed(),
            _ => Response::default(),
        }
    }

    fn hit(&self, _p: Point, _bounds: Rect) -> Option<HitTarget> {
        None
    }
}

/// Ancho de la cápsula de navegación.
const NAV_W: f32 = 64.0;

/// Atrás y adelante juntos en una cápsula de vidrio (`ui.nav`), como la barra de Finder de
/// macOS 27: fondo `bg` translúcido, borde fino y sombra suave; cada mitad se atenúa si no hay
/// a dónde ir.
#[derive(Default)]
pub struct NavCapsule {
    hover: Option<usize>,
}

impl NavCapsule {
    const ACTIONS: [&'static str; 2] = ["nav.back", "nav.forward"];

    fn half(b: Rect, i: usize) -> Rect {
        let w = b.w / 2.0;
        Rect::new(b.x + w * i as f32, b.y, w, b.h)
    }

    fn at(b: Rect, p: Point) -> Option<usize> {
        b.contains(p).then(|| if p.x < b.x + b.w / 2.0 { 0 } else { 1 })
    }

    fn enabled(cx: &Cx, i: usize) -> bool {
        let id = ActionId::new(Self::ACTIONS[i]);
        cx.actions.info(&id).is_none()
            || cx.actions.is_enabled(&id, &Query { state: cx.state, window: cx.window, args: &ActionArgs::new() })
    }
}

impl Widget for NavCapsule {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::new(NAV_W, 30.0))
    }

    fn paint(&mut self, canvas: &mut Canvas, b: Rect, cx: &mut Cx) {
        let k = &cx.theme.colors;
        // Píldora, salvo en un tema sin esquinas redondas (radius = 0).
        let r = if cx.theme.metrics.radius > 0.0 { b.h / 2.0 } else { 0.0 };
        if !crate::core::effects::ornate(canvas, b, r, crate::core::effects::Ornate::Plate, cx.theme) {
            canvas.fill_rounded(b.translate(0.0, 1.0), r, k.shadow.with_alpha(k.shadow.a / 3));
            canvas.fill_rounded(b, r, k.border);
            canvas.fill_rounded(b.inset(1.0), (r - 1.0).max(0.0), k.bg);
            crate::core::effects::gloss(canvas, b, r, cx.theme);
        }
        let k = &cx.theme.colors;
        let mid = b.x + b.w / 2.0;
        canvas.fill_rect(Rect::new(mid - 0.5, b.y + 7.0, 1.0, b.h - 14.0), k.border);
        for (i, names) in [["go-previous", "pan-start"], ["go-next", "pan-end"]].iter().enumerate() {
            let h = Self::half(b, i);
            let on = Self::enabled(cx, i);
            if on && self.hover == Some(i) {
                canvas.fill_rounded(h.inset(3.0), r - 3.0, k.hover);
            }
            let side = 16.0;
            let px = (side * canvas.scale()).round() as u32;
            let c = if on { k.fg } else { k.fg_dim.with_alpha(110) };
            let img = names.iter().find_map(|n| cx.icons.get_mono(n, px, [c.r, c.g, c.b]));
            if let Some(img) = img {
                let hd = canvas.upload(&img);
                let ir = Rect::new(h.x + (h.w - side) / 2.0, h.y + (h.h - side) / 2.0, side, side);
                canvas.image(&hd, ir, Filter::Smooth, if on { 1.0 } else { 0.5 });
            }
        }
    }

    fn event(&mut self, ev: &UiEvent, b: Rect, cx: &mut Cx) -> Response {
        let UiEvent::Pointer { kind, pos, .. } = ev else { return Response::default() };
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                let h = Self::at(b, *pos);
                if h == self.hover {
                    return Response::default();
                }
                self.hover = h;
                Response::repaint(b)
            }
            PointerKind::Leave => {
                self.hover = None;
                Response::repaint(b)
            }
            PointerKind::Up(Button::Left) => match Self::at(b, *pos) {
                Some(i) if Self::enabled(cx, i) => Response::action(ActionId::new(Self::ACTIONS[i]), ActionArgs::new()),
                _ => Response::consumed(),
            },
            PointerKind::Down(Button::Left) => Response::consumed(),
            _ => Response::default(),
        }
    }

    fn hit(&self, _p: Point, _bounds: Rect) -> Option<HitTarget> {
        None
    }
}

/// Un hueco que ocupa lo que sobra (`ui.spacer`).
pub struct Spacer;

impl Widget for Spacer {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::new(c.max.w.min(1e6), 1.0))
    }

    fn paint(&mut self, _canvas: &mut Canvas, _bounds: Rect, _cx: &mut Cx) {}

    fn event(&mut self, _ev: &UiEvent, _bounds: Rect, _cx: &mut Cx) -> Response {
        Response::default()
    }
}

/// Un hueco de 1 px del color de la cabecera y del estado: separa sin dibujar una raya.
pub struct Seam(pub Fill);

impl Widget for Seam {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::new(c.max.w.min(1e6), c.min.h.max(1.0)))
    }

    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        canvas.fill_rect(bounds, super::paint::fill_color(self.0, cx.theme));
    }

    fn event(&mut self, _ev: &UiEvent, _bounds: Rect, _cx: &mut Cx) -> Response {
        Response::default()
    }
}

/// Un botón de la barra de herramientas: icono, hover y la acción al soltar el clic.
pub struct ToolButton {
    item: ToolbarItem,
    hover: bool,
    pressed: bool,
}

impl ToolButton {
    pub fn new(item: ToolbarItem) -> Self {
        ToolButton { item, hover: false, pressed: false }
    }

    fn enabled(&self, cx: &Cx) -> bool {
        // Una acción que el registro no conoce no se atenúa (todavía no se registró).
        cx.actions.info(&self.item.action).is_none()
            || cx
                .actions
                .is_enabled(&self.item.action, &Query { state: cx.state, window: cx.window, args: &self.item.args })
    }
}

impl Widget for ToolButton {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::new(32.0, 32.0))
    }

    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        let k = &cx.theme.colors;
        let enabled = self.enabled(cx);
        if cx.theme.effects.frame.is_some() {
            use crate::core::effects::{Ornate, ornate};
            let kind = if self.pressed && enabled { Ornate::Lit } else { Ornate::Plate };
            ornate(canvas, bounds.inset(2.0), cx.theme.metrics.radius_small + 2.0, kind, cx.theme);
            if enabled && self.hover && !self.pressed {
                canvas.fill_rounded(bounds.inset(4.0), cx.theme.metrics.radius_small, k.hover);
            }
        } else if enabled && (self.hover || self.pressed) {
            let c = if self.pressed { k.selection } else { k.hover };
            canvas.fill_rounded(bounds, cx.theme.metrics.radius_small, c);
        }
        let opacity = if enabled { 1.0 } else { 0.4 };
        let side = 18.0;
        let px = (side * canvas.scale()).round() as u32;
        let c = if self.hover { k.fg } else { k.fg_dim };
        let icon = self.item.icon.as_deref().and_then(|n| cx.icons.get_mono(n, px, [c.r, c.g, c.b]));
        if let Some(img) = icon {
            let h = canvas.upload(&img);
            let r = Rect::new(bounds.x + (bounds.w - side) / 2.0, bounds.y + (bounds.h - side) / 2.0, side, side);
            canvas.image(&h, r, Filter::Smooth, opacity);
        } else {
            let label = self.item.label.clone().unwrap_or_else(|| {
                self.item.action.as_str().rsplit('.').next().unwrap_or("?").chars().take(2).collect()
            });
            let mut st = text_style(cx.theme.font.size_small, Weight::MEDIUM);
            st.align = TextAlign::Center;
            let l = cx.text.layout(&label, &st, Some(bounds.w), canvas.scale());
            let c = if enabled { k.fg } else { k.fg_dim };
            canvas.text(
                &l,
                Point::new(bounds.x + (bounds.w - l.size.w) / 2.0, bounds.y + (bounds.h - l.size.h) / 2.0),
                c,
            );
        }
    }

    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        let UiEvent::Pointer { kind, pos, .. } = ev else { return Response::default() };
        match kind {
            PointerKind::Enter | PointerKind::Move if !self.hover => {
                self.hover = true;
                Response { damage: Some(bounds), ..Default::default() }
            }
            PointerKind::Leave => {
                self.hover = false;
                self.pressed = false;
                Response { damage: Some(bounds), ..Default::default() }
            }
            PointerKind::Down(Button::Left) => {
                self.pressed = true;
                Response::repaint(bounds)
            }
            PointerKind::Up(Button::Left) => {
                let was = std::mem::replace(&mut self.pressed, false);
                let mut r = Response::repaint(bounds);
                if was && bounds.contains(*pos) && self.enabled(cx) {
                    r.actions.push((self.item.action.clone(), self.item.args.clone()));
                }
                r
            }
            _ => Response::default(),
        }
    }

    fn hit(&self, _p: Point, _bounds: Rect) -> Option<HitTarget> {
        None
    }
}

/// Qué muestra un [`Placeholder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceholderKind {
    PathBar,
    Tabs,
    Sidebar,
    Pane(PaneSlot),
    Preview,
    Status,
}

/// Lo que ocupa un lugar del esqueleto hasta que se enchufa el widget de verdad. Pinta algo
/// razonable a partir del estado (para los snapshots) y responde al hit-test de su zona.
///
/// El de panel muestra las primeras entradas en filas simples y su hit-test devuelve `Entry`
/// con el `entry` bajo el puntero, así el despacho por keymap funciona de punta a punta antes
/// de que llegue la vista de lista.
pub struct Placeholder {
    kind: PlaceholderKind,
    /// Panel: los ids visibles, en orden (los primeros, los que entran).
    rows: Vec<EntryId>,
    /// Pestañas: sus ids.
    tabs: Vec<u64>,
    /// Alto de fila del tema (el hit-test no recibe `cx`; se actualiza en `layout` y `sync`).
    row_h: f32,
    /// Barra lateral: cuántos lugares había (si cambia, cambia la altura).
    places: usize,
}

const PANE_HEADER: f32 = 30.0;
const MAX_ROWS: usize = 400;

impl Placeholder {
    pub fn new(kind: PlaceholderKind) -> Self {
        Placeholder { kind, rows: vec![], tabs: vec![], row_h: 28.0, places: 0 }
    }

    fn label(&self) -> &'static str {
        match self.kind {
            PlaceholderKind::PathBar => tr("path bar · W2-5"),
            PlaceholderKind::Tabs => tr("tabs · W3-3"),
            PlaceholderKind::Sidebar => tr("sidebar · W3-2"),
            PlaceholderKind::Pane(_) => tr("list view (W2-2) / grid (W2-3)"),
            PlaceholderKind::Preview => tr("preview · W3-8"),
            PlaceholderKind::Status => "",
        }
    }
}

impl Widget for Placeholder {
    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size {
        self.row_h = cx.theme.metrics.row_height;
        let h = match self.kind {
            PlaceholderKind::Sidebar => {
                let n = cx.state.config.places.iter().filter(|p| !p.hidden).count() as f32;
                28.0 + n * cx.theme.metrics.sidebar_row_height + 8.0
            }
            _ => c.min.h,
        };
        c.clamp(Size::new(c.max.w.min(1e6), h))
    }

    fn paint(&mut self, canvas: &mut Canvas, b: Rect, cx: &mut Cx) {
        let theme = cx.theme;
        let k = &theme.colors;
        let s = canvas.scale();
        let Some(win) = cx.state.window(cx.window) else { return };
        let small = text_style(theme.font.size_small, Weight::REGULAR);
        let normal = text_style(theme.font.size, Weight::REGULAR);
        match self.kind {
            PlaceholderKind::PathBar => {
                canvas.fill_rounded(b, theme.metrics.radius_small, k.bg);
                canvas.stroke_rounded(b, theme.metrics.radius_small, 1.0, k.border);
                let txt = location_label(&win.pane().location);
                let l = cx.text.layout(&txt, &normal, Some(b.w - 20.0), s);
                canvas.text(&l, Point::new(b.x + 10.0, b.y + (b.h - l.size.h) / 2.0), k.fg);
                let tag = cx.text.layout(self.label(), &small, Some(200.0), s);
                canvas.text(&tag, Point::new(b.right() - tag.size.w - 10.0, b.y + (b.h - tag.size.h) / 2.0), k.fg_dim);
            }
            PlaceholderKind::Tabs => {
                let n = win.tabs.len().max(1);
                let w = (b.w / n as f32).min(220.0);
                for (i, tab) in win.tabs.iter().enumerate() {
                    let r = Rect::new(b.x + i as f32 * w, b.y, w, b.h);
                    let active = i == win.active_tab;
                    let cell = Rect::new(r.x + 4.0, r.y + 4.0, r.w - 8.0, r.h - 4.0);
                    if active {
                        canvas.fill_rounded(cell, theme.metrics.radius_small, k.bg);
                    }
                    let title = short_label(&tab.panes.focused().location);
                    let l = cx.text.layout(&title, &small, Some(cell.w - 16.0), s);
                    canvas.text(
                        &l,
                        Point::new(cell.x + 8.0, cell.y + (cell.h - l.size.h) / 2.0),
                        if active { k.fg } else { k.fg_dim },
                    );
                }
                canvas.fill_rect(Rect::new(b.x, b.bottom() - 1.0, b.w, 1.0), k.border);
            }
            PlaceholderKind::Sidebar => {
                let title = text_style(theme.font.size_small, Weight::BOLD);
                let l = cx.text.layout(tr("Places"), &title, Some(b.w - 24.0), s);
                canvas.text(&l, Point::new(b.x + 12.0, b.y + 8.0), k.fg_dim);
                let rh = theme.metrics.sidebar_row_height;
                let here = win.pane().location.path().map(|p| p.to_path_buf());
                let places: Vec<_> = cx.state.config.places.iter().filter(|p| !p.hidden).cloned().collect();
                for (i, p) in places.iter().enumerate() {
                    let r = Rect::new(b.x + 6.0, b.y + 28.0 + i as f32 * rh, b.w - 12.0, rh);
                    let path = nido_core::config::expand_home(&p.path);
                    let selected = here.as_deref() == Some(path.as_path());
                    if selected {
                        canvas.fill_rounded(r, theme.metrics.radius_small, k.selection);
                    }
                    let side = 16.0;
                    let icon = p.icon.as_deref().unwrap_or("folder");
                    if let Some(img) = cx.icons.get(icon, (side * s).round() as u32) {
                        let h = canvas.upload(&img);
                        canvas.image(
                            &h,
                            Rect::new(r.x + 8.0, r.y + (rh - side) / 2.0, side, side),
                            Filter::Smooth,
                            1.0,
                        );
                    }
                    let l = cx.text.layout(&p.label, &normal, Some(r.w - 40.0), s);
                    let c = if selected { k.selection_fg } else { k.fg };
                    canvas.text(&l, Point::new(r.x + 32.0, r.y + (rh - l.size.h) / 2.0), c);
                }
            }
            PlaceholderKind::Pane(slot) => {
                let Some(pane) = pane_in_slot(win, slot) else { return };
                let split = matches!(win.tab().panes, Panes::Split { .. });
                let focused = win.pane().id == pane.id;
                // Encabezado: qué vista va aquí y cuántas entradas hay.
                let mode = match pane.view {
                    ViewMode::List { .. } => tr("list"),
                    ViewMode::Grid { .. } => tr("grid"),
                };
                let status = match &pane.listing.status {
                    ListStatus::Loading => tr("loading…").to_string(),
                    ListStatus::Ready => fill(tr("{n} entries"), &[("n", &pane.listing.entries.len().to_string())]),
                    ListStatus::Error(e) => format!("error: {e}"),
                };
                let head = format!("{} · {mode} · {status}", self.label());
                let l = cx.text.layout(&head, &small, Some(b.w - 24.0), s);
                canvas.text(&l, Point::new(b.x + 12.0, b.y + (PANE_HEADER - l.size.h) / 2.0), k.fg_dim);
                canvas.fill_rect(Rect::new(b.x, b.y + PANE_HEADER - 1.0, b.w, 1.0), k.border);
                let rh = self.row_h;
                let top = b.y + PANE_HEADER;
                for (i, id) in self.rows.iter().enumerate() {
                    let y = top + i as f32 * rh;
                    if y > b.bottom() {
                        break;
                    }
                    let Some(e) = pane.listing.by_id(*id) else { continue };
                    let r = Rect::new(b.x + 4.0, y, b.w - 8.0, rh);
                    let sel = pane.selection.ids.contains(id);
                    if sel {
                        canvas.fill_rounded(r, theme.metrics.radius_small, k.selection);
                    } else if i % 2 == 1 {
                        canvas.fill_rect(r, k.hover.with_alpha(k.hover.a / 2));
                    }
                    let side = theme.metrics.list_icon;
                    let icon_name =
                        if e.kind == nido_core::entry::EntryKind::Dir { "folder" } else { "text-x-generic" };
                    if let Some(img) = cx.icons.get(icon_name, (side * s).round() as u32) {
                        let h = canvas.upload(&img);
                        canvas.image(&h, Rect::new(r.x + 6.0, y + (rh - side) / 2.0, side, side), Filter::Smooth, 1.0);
                    }
                    let name = e.name.to_string_lossy();
                    let l = cx.text.layout(&name, &normal, Some(r.w - side - 24.0), s);
                    canvas.text(
                        &l,
                        Point::new(r.x + side + 14.0, y + (rh - l.size.h) / 2.0),
                        if sel { k.selection_fg } else { k.fg },
                    );
                }
                if self.rows.is_empty() {
                    let msg = tr("empty folder");
                    let l = cx.text.layout(msg, &normal, Some(b.w), s);
                    canvas.text(&l, Point::new(b.x + (b.w - l.size.w) / 2.0, b.y + b.h / 2.0), k.fg_dim);
                }
                if split && focused {
                    canvas.stroke_rounded(b.inset(1.0), 0.0, 2.0, k.accent);
                }
            }
            PlaceholderKind::Preview => {
                let l = cx.text.layout(self.label(), &small, Some(b.w - 24.0), s);
                canvas.text(&l, Point::new(b.x + (b.w - l.size.w) / 2.0, b.y + b.h / 2.0), k.fg_dim);
            }
            PlaceholderKind::Status => {
                let p = win.pane();
                let n = p.listing.entries.len();
                let sel = p.selection.ids.len();
                let mut txt = crate::dialogs::names::count_label(n);
                if sel > 0 {
                    txt.push_str(&format!(" · {}", fill(tr("{n} selected"), &[("n", &sel.to_string())])));
                }
                // Como la maqueta: el espacio libre del disco donde está la carpeta.
                if let Location::Local(here) = &p.location
                    && let Some(free) = cx
                        .state
                        .devices
                        .iter()
                        .filter(|d| d.mount.as_ref().is_some_and(|m| here.starts_with(m)))
                        .max_by_key(|d| d.mount.as_ref().map_or(0, |m| m.as_os_str().len()))
                        .and_then(|d| d.free)
                {
                    txt.push_str(&format!(
                        " · {}",
                        fill(tr("{size} free"), &[("size", &crate::list::format::size(free))])
                    ));
                }
                let jobs = cx.state.jobs.len();
                if cx.state.layout.pathbar_position == PathbarPosition::Bottom {
                    // Comparte la fila con la ruta: todo junto, pegado a la derecha.
                    if jobs > 0 {
                        let j = if jobs == 1 {
                            tr("1 job").to_string()
                        } else {
                            fill(tr("{n} jobs"), &[("n", &jobs.to_string())])
                        };
                        txt.push_str(&format!(" · {j}"));
                    }
                    let l = cx.text.layout(&txt, &small, Some(b.w - 12.0), s);
                    let c = if jobs > 0 { k.accent } else { k.fg_dim };
                    canvas.text(&l, Point::new(b.right() - l.size.w - 8.0, b.y + (b.h - l.size.h) / 2.0), c);
                    return;
                }
                let l = cx.text.layout(&txt, &small, Some(b.w - 24.0), s);
                canvas.text(&l, Point::new(b.x + 12.0, b.y + (b.h - l.size.h) / 2.0), k.fg_dim);
                if jobs > 0 {
                    let t = if jobs == 1 {
                        tr("1 job running").to_string()
                    } else {
                        fill(tr("{n} jobs running"), &[("n", &jobs.to_string())])
                    };
                    let l = cx.text.layout(&t, &small, Some(200.0), s);
                    canvas.text(&l, Point::new(b.right() - l.size.w - 12.0, b.y + (b.h - l.size.h) / 2.0), k.accent);
                }
            }
        }
    }

    fn event(&mut self, _ev: &UiEvent, _bounds: Rect, _cx: &mut Cx) -> Response {
        Response::default()
    }

    fn hit(&self, p: Point, b: Rect) -> Option<HitTarget> {
        match self.kind {
            PlaceholderKind::Pane(_) => {
                Some(if self.row_at(p, b).is_some() { HitTarget::Entry } else { HitTarget::Empty })
            }
            PlaceholderKind::Tabs => Some(HitTarget::Tab),
            PlaceholderKind::Sidebar => Some(HitTarget::Sidebar),
            PlaceholderKind::PathBar => Some(HitTarget::PathBar),
            _ => None,
        }
    }

    fn hit_args(&self, p: Point, b: Rect) -> ActionArgs {
        match self.kind {
            PlaceholderKind::Pane(_) => match self.row_at(p, b) {
                Some(id) => ActionArgs::new().with("entry", ActionArgs::id_value(id.0)),
                None => ActionArgs::new(),
            },
            PlaceholderKind::Tabs if !self.tabs.is_empty() => {
                let w = (b.w / self.tabs.len() as f32).min(220.0);
                let i = ((p.x - b.x) / w).floor();
                if i >= 0.0 && (i as usize) < self.tabs.len() {
                    ActionArgs::new().with("tab", ActionArgs::id_value(self.tabs[i as usize]))
                } else {
                    ActionArgs::new()
                }
            }
            _ => ActionArgs::new(),
        }
    }

    fn sync(&mut self, state: &State, cx: &mut Cx) -> bool {
        self.row_h = cx.theme.metrics.row_height;
        let Some(win) = state.window(cx.window) else { return false };
        match self.kind {
            PlaceholderKind::Pane(slot) => {
                let rows: Vec<EntryId> = pane_in_slot(win, slot)
                    .map(|p| p.visible_order().into_iter().take(MAX_ROWS).map(|i| p.listing.entries[i].id).collect())
                    .unwrap_or_default();
                self.rows = rows;
            }
            PlaceholderKind::Tabs => self.tabs = win.tabs.iter().map(|t| t.id.0).collect(),
            PlaceholderKind::Sidebar => {
                // La altura de la barra lateral depende de cuántos lugares hay.
                let n = state.config.places.iter().filter(|p| !p.hidden).count();
                return std::mem::replace(&mut self.places, n) != n;
            }
            _ => {}
        }
        false
    }
}

impl Placeholder {
    /// La entrada bajo `p` (panel). Usa el alto de fila por defecto del tema (no hay `cx` en
    /// el hit-test); la vista de verdad (W2-2) hace lo suyo.
    fn row_at(&self, p: Point, b: Rect) -> Option<EntryId> {
        let rh = self.row_h;
        let y = p.y - b.y - PANE_HEADER;
        if y < 0.0 || rh <= 0.0 {
            return None;
        }
        self.rows.get((y / rh) as usize).copied()
    }
}

/// Lo que se usa para decidir si hay que rehacer la barra de herramientas.
pub(crate) fn toolbar_key(items: &[ToolbarItem]) -> Vec<(ActionId, Option<String>)> {
    items.iter().map(|i| (i.action.clone(), i.icon.clone())).collect()
}
