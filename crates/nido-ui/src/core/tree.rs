//! El árbol retenido de la UI: un arena de nodos. Los contenedores (fila, columna, stack,
//! scroll, separador) son parte del núcleo; las hojas son [`Widget`]s.
//!
//! Cada superficie (la ventana y cada popup) tiene su propio [`Tree`]. Los nodos se crean una
//! vez y se reutilizan: cambiar lo que se ve se hace con [`Props::hidden`], con
//! [`Tree::set_widget`] o cambiando las propiedades, nunca rearmando el árbol entero.

use crate::Widget;
use nido_core::geom::{Rect, Size};
use nido_core::ids::PaneId;
use nido_core::input::HitTarget;

/// "Sin límite" en las restricciones (el contenido de un scroll, por ejemplo).
pub const INF: f32 = f32::INFINITY;

/// Un nodo del árbol. Es estable mientras el nodo exista.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub(crate) u32);

/// Alineación en el eje cruzado (fila/columna) o en los dos ejes (stack).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    /// Ocupa todo el espacio disponible.
    #[default]
    Stretch,
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}

/// Fondo que pinta el núcleo antes de los hijos, con un color del tema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    Bg,
    Surface,
    SurfaceAlt,
    /// La cabecera: un poco más clara que `Surface`.
    Header,
    /// La barra lateral: más clara todavía.
    Sidebar,
    /// Las barras de arriba y abajo con la barra lateral unificada o flotante: `toolbar` del
    /// tema, o `bg`.
    Toolbar,
    /// El separador de la barra lateral unificada: arriba del color de la barra superior y
    /// abajo del de los archivos, para que no se vea como una franja.
    Seam,
    /// La ventana entera: la imagen de fondo del tema (`effects.background_image`), si hay.
    Backdrop,
}

/// Qué parte del estado muestra un nodo. [`crate::Ui::sync`] compara una huella barata de esa
/// parte y solo daña los nodos cuya parte cambió (PLAN.md §1: solo regiones dañadas).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Watch {
    /// No depende del estado (o se daña solo con sus `Response`).
    #[default]
    None,
    /// Un panel de la pestaña activa.
    Pane(PaneSlot),
    /// El panel con foco, sea cual sea su lugar (vista previa): cuál es, su cursor, su
    /// selección y su listado.
    Focused,
    /// La ubicación del panel con foco (barra de ruta) y el historial.
    Path,
    /// Las pestañas.
    Tabs,
    /// Barra lateral: lugares, dispositivos, su estado.
    Sidebar,
    /// Barra de estado: cantidades, selección, trabajos, avisos.
    Status,
    /// Barra de herramientas: lo que cambia si un botón está habilitado.
    Toolbar,
    /// Se daña en cada `sync`.
    Always,
}

/// Cuál de los dos paneles de la pestaña activa.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaneSlot {
    /// El único panel, o el izquierdo de la vista dividida.
    First,
    /// El derecho de la vista dividida.
    Second,
}

/// Propiedades de layout y de comportamiento de un nodo.
#[derive(Clone, Debug)]
pub struct Props {
    /// Ancho fijo (lógico). Lo cambian los separadores.
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub min: Size,
    pub max: Size,
    /// Factor de crecimiento en el eje principal del padre (fila o columna). 0 = tamaño natural.
    pub grow: f32,
    /// Alineación en el eje cruzado del padre (o en los dos, dentro de un stack).
    pub align: Align,
    /// Margen interior (contenedores).
    pub padding: f32,
    /// Separación entre hijos (fila y columna).
    pub gap: f32,
    pub fill: Option<Fill>,
    /// Zona para `keymap.toml` (`mouse:right@sidebar`) si la hoja no dice nada con `hit`.
    pub zone: Option<HitTarget>,
    /// El panel que muestra este nodo y sus hijos (lo pone `Ui::sync`). Los eventos de mouse
    /// dentro agregan `pane` a los argumentos.
    pub pane: Option<PaneId>,
    /// Puede tener el foco del teclado.
    pub focusable: bool,
    /// Texto de ayuda que aparece al dejar quieto el puntero encima.
    pub tooltip: Option<String>,
    pub watch: Watch,
    /// Esquinas redondeadas para lo de adentro: radio y el color que asoma arriba y abajo.
    pub round: Option<(Fill, Fill)>,
    /// Panel flotante: el fondo se pinta redondeado (`radius` + 4), con borde fino y sombra,
    /// y lo de adentro se recorta con ese radio.
    pub panel: bool,
    /// Oculto: no ocupa lugar, no se pinta ni recibe eventos.
    pub hidden: bool,
    /// Nombre para depurar y para los tests.
    pub name: &'static str,
}

impl Default for Props {
    fn default() -> Self {
        Props {
            width: None,
            height: None,
            min: Size::default(),
            max: Size::new(INF, INF),
            grow: 0.0,
            align: Align::Stretch,
            padding: 0.0,
            gap: 0.0,
            fill: None,
            zone: None,
            pane: None,
            focusable: false,
            tooltip: None,
            watch: Watch::None,
            round: None,
            panel: false,
            hidden: false,
            name: "",
        }
    }
}

impl Props {
    pub fn named(name: &'static str) -> Self {
        Props { name, ..Default::default() }
    }

    pub fn grow(mut self, g: f32) -> Self {
        self.grow = g;
        self
    }

    pub fn width(mut self, w: f32) -> Self {
        self.width = Some(w);
        self
    }

    pub fn height(mut self, h: f32) -> Self {
        self.height = Some(h);
        self
    }

    pub fn min(mut self, w: f32, h: f32) -> Self {
        self.min = Size::new(w, h);
        self
    }

    pub fn max(mut self, w: f32, h: f32) -> Self {
        self.max = Size::new(w, h);
        self
    }

    pub fn align(mut self, a: Align) -> Self {
        self.align = a;
        self
    }

    pub fn padding(mut self, p: f32) -> Self {
        self.padding = p;
        self
    }

    pub fn gap(mut self, g: f32) -> Self {
        self.gap = g;
        self
    }

    /// Recorta lo de adentro con el radio del tema (`inner_radius`).
    pub fn round(mut self, top: Fill, bottom: Fill) -> Self {
        self.round = Some((top, bottom));
        self
    }

    /// Ver [`Props::panel`].
    pub fn panel(mut self) -> Self {
        self.panel = true;
        self
    }

    pub fn fill(mut self, f: Fill) -> Self {
        self.fill = Some(f);
        self
    }

    pub fn zone(mut self, z: HitTarget) -> Self {
        self.zone = Some(z);
        self
    }

    pub fn focusable(mut self) -> Self {
        self.focusable = true;
        self
    }

    pub fn tooltip(mut self, t: impl Into<String>) -> Self {
        self.tooltip = Some(t.into());
        self
    }

    pub fn watch(mut self, w: Watch) -> Self {
        self.watch = w;
        self
    }

    pub fn hidden(mut self, h: bool) -> Self {
        self.hidden = h;
        self
    }
}

/// Estado de un contenedor con scroll. Un solo hijo (el contenido).
#[derive(Clone, Debug)]
pub struct ScrollState {
    pub axis: Axis,
    /// Desplazamiento actual (lógico).
    pub offset: f32,
    /// A dónde va la animación de la rueda suave.
    pub target: f32,
    /// Largo del contenido y de la parte visible (los calcula el layout).
    pub content: f32,
    pub viewport: f32,
    /// Cuánto avanza un paso de rueda (120 en `discrete`).
    pub step: f32,
    /// Rueda suave: los pasos se animan (con `WakeIn`, sin timers fijos). Si es `false`, salta.
    pub smooth: bool,
    pub(crate) animating: bool,
    pub(crate) last_ms: u32,
    /// Arrastre de la barra: (posición inicial del puntero, offset inicial).
    pub(crate) drag: Option<(f32, f32)>,
}

impl ScrollState {
    pub fn vertical(step: f32) -> Self {
        ScrollState {
            axis: Axis::Vertical,
            offset: 0.0,
            target: 0.0,
            content: 0.0,
            viewport: 0.0,
            step,
            smooth: true,
            animating: false,
            last_ms: 0,
            drag: None,
        }
    }

    pub fn horizontal(step: f32) -> Self {
        ScrollState { axis: Axis::Horizontal, ..ScrollState::vertical(step) }
    }

    /// El máximo desplazamiento posible.
    pub fn max_offset(&self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }

    pub(crate) fn clamp(&mut self) {
        let m = self.max_offset();
        self.offset = self.offset.clamp(0.0, m);
        self.target = self.target.clamp(0.0, m);
    }
}

/// Qué cambia un separador al arrastrarlo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SplitMode {
    /// El tamaño fijo de `target` (la barra lateral, el panel de preview). `sign` = +1 si
    /// arrastrar hacia la derecha/abajo lo agranda (está antes del separador), -1 si lo achica.
    Size { target: NodeId, sign: f32 },
    /// Reparte el espacio entre dos hermanos crecientes (la vista dividida): cambia sus `grow`.
    Ratio { first: NodeId, second: NodeId },
}

/// Un separador redimensionable entre dos hermanos.
#[derive(Clone, Debug)]
pub struct SplitterState {
    /// Eje del padre: `Horizontal` = separador vertical que se arrastra en x.
    pub axis: Axis,
    pub mode: SplitMode,
    /// Límites del tamaño (modo `Size`) o de la proporción (modo `Ratio`).
    pub min: f32,
    pub max: f32,
    /// Grosor de la zona que se puede agarrar (lógico).
    pub thickness: f32,
    pub(crate) drag: Option<(f32, f32)>,
    pub(crate) hover: bool,
}

impl SplitterState {
    pub fn new(axis: Axis, mode: SplitMode, min: f32, max: f32) -> Self {
        SplitterState { axis, mode, min, max, thickness: 5.0, drag: None, hover: false }
    }
}

pub enum Kind {
    Row,
    Column,
    /// Hijos superpuestos; el último queda arriba.
    Stack,
    Scroll(ScrollState),
    Splitter(SplitterState),
    Leaf(Box<dyn Widget>),
}

impl std::fmt::Debug for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Kind::Row => f.write_str("Row"),
            Kind::Column => f.write_str("Column"),
            Kind::Stack => f.write_str("Stack"),
            Kind::Scroll(s) => write!(f, "Scroll({s:?})"),
            Kind::Splitter(s) => write!(f, "Splitter({s:?})"),
            Kind::Leaf(_) => f.write_str("Leaf"),
        }
    }
}

#[derive(Debug)]
pub struct Node {
    pub kind: Kind,
    pub props: Props,
    pub(crate) children: Vec<NodeId>,
    pub(crate) parent: Option<NodeId>,
    /// Posición relativa al origen del padre y tamaño (lo calcula el layout).
    pub(crate) rel: Rect,
    /// Posición absoluta en la superficie (después del scroll).
    pub(crate) bounds: Rect,
    /// La parte visible de `bounds` (recortada por los scroll de arriba).
    pub(crate) clip: Rect,
}

impl Node {
    /// Dónde quedó, en coordenadas de la superficie.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// La parte visible.
    pub fn clip(&self) -> Rect {
        self.clip
    }

    pub fn children(&self) -> &[NodeId] {
        &self.children
    }

    pub fn parent(&self) -> Option<NodeId> {
        self.parent
    }

    pub fn widget(&self) -> Option<&dyn Widget> {
        match &self.kind {
            Kind::Leaf(w) => Some(w.as_ref()),
            _ => None,
        }
    }

    pub fn widget_mut(&mut self) -> Option<&mut (dyn Widget + 'static)> {
        match &mut self.kind {
            Kind::Leaf(w) => Some(w.as_mut()),
            _ => None,
        }
    }

    pub fn is_leaf(&self) -> bool {
        matches!(self.kind, Kind::Leaf(_))
    }
}

/// Un árbol de nodos con una raíz.
#[derive(Debug)]
pub struct Tree {
    nodes: Vec<Option<Node>>,
    root: NodeId,
}

impl Default for Tree {
    fn default() -> Self {
        Tree::new(Kind::Column, Props::named("raíz"))
    }
}

impl Tree {
    pub fn new(kind: Kind, props: Props) -> Self {
        let root = Node {
            kind,
            props,
            children: vec![],
            parent: None,
            rel: Rect::default(),
            bounds: Rect::default(),
            clip: Rect::default(),
        };
        Tree { nodes: vec![Some(root)], root: NodeId(0) }
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    /// Agrega un nodo al final de los hijos de `parent`. Si `parent` no existe, lo cuelga de
    /// la raíz.
    pub fn add(&mut self, parent: NodeId, kind: Kind, props: Props) -> NodeId {
        let parent = if self.get(parent).is_some() { parent } else { self.root };
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Some(Node {
            kind,
            props,
            children: vec![],
            parent: Some(parent),
            rel: Rect::default(),
            bounds: Rect::default(),
            clip: Rect::default(),
        }));
        if let Some(p) = self.get_mut(parent) {
            p.children.push(id);
        }
        id
    }

    /// Atajo para agregar una hoja.
    pub fn leaf(&mut self, parent: NodeId, w: Box<dyn Widget>, props: Props) -> NodeId {
        self.add(parent, Kind::Leaf(w), props)
    }

    /// Cuelga `id` (con todo lo suyo) de `parent`, en la posición `index` entre sus hijos.
    pub fn move_to(&mut self, id: NodeId, parent: NodeId, index: usize) {
        if id == self.root || self.get(parent).is_none() {
            return;
        }
        let Some(old) = self.get(id).map(|n| n.parent) else { return };
        if let Some(p) = old.and_then(|p| self.get_mut(p)) {
            p.children.retain(|c| *c != id);
        }
        if let Some(n) = self.get_mut(id) {
            n.parent = Some(parent);
        }
        if let Some(p) = self.get_mut(parent) {
            let i = index.min(p.children.len());
            p.children.insert(i, id);
        }
    }

    /// Quita un nodo y todo lo que cuelga de él. La raíz no se puede quitar.
    pub fn remove(&mut self, id: NodeId) {
        if id == self.root {
            return;
        }
        let Some(node) = self.nodes.get_mut(id.0 as usize).and_then(Option::take) else { return };
        if let Some(p) = node.parent.and_then(|p| self.get_mut(p)) {
            p.children.retain(|c| *c != id);
        }
        for c in node.children {
            self.remove_detached(c);
        }
    }

    fn remove_detached(&mut self, id: NodeId) {
        if let Some(node) = self.nodes.get_mut(id.0 as usize).and_then(Option::take) {
            for c in node.children {
                self.remove_detached(c);
            }
        }
    }

    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.0 as usize).and_then(Option::as_ref)
    }

    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id.0 as usize).and_then(Option::as_mut)
    }

    pub fn props_mut(&mut self, id: NodeId) -> Option<&mut Props> {
        self.get_mut(id).map(|n| &mut n.props)
    }

    pub fn widget_mut(&mut self, id: NodeId) -> Option<&mut (dyn Widget + 'static)> {
        self.get_mut(id).and_then(Node::widget_mut)
    }

    /// Cambia el widget de una hoja. Devuelve el anterior. Si el nodo no es hoja, lo vuelve
    /// hoja (sus hijos se quitan).
    pub fn set_widget(&mut self, id: NodeId, w: Box<dyn Widget>) -> Option<Box<dyn Widget>> {
        let children = self.get(id).map(|n| n.children.clone()).unwrap_or_default();
        for c in children {
            self.remove(c);
        }
        let n = self.get_mut(id)?;
        match std::mem::replace(&mut n.kind, Kind::Leaf(w)) {
            Kind::Leaf(old) => Some(old),
            _ => None,
        }
    }

    pub fn bounds(&self, id: NodeId) -> Option<Rect> {
        self.get(id).map(|n| n.bounds)
    }

    /// `id` y sus ancestros, de abajo hacia arriba.
    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut cur = self.get(id).map(|_| id);
        std::iter::from_fn(move || {
            let c = cur?;
            cur = self.get(c).and_then(|n| n.parent);
            Some(c)
        })
    }

    /// Si `id` o alguno de sus ancestros está oculto.
    pub fn is_hidden(&self, id: NodeId) -> bool {
        self.ancestors(id).any(|a| self.get(a).is_some_and(|n| n.props.hidden))
    }

    /// Recorrido en preorden desde `from`, sin entrar en lo oculto.
    pub fn visible_preorder(&self, from: NodeId) -> Vec<NodeId> {
        let mut out = vec![];
        let mut stack = vec![from];
        while let Some(id) = stack.pop() {
            let Some(n) = self.get(id) else { continue };
            if n.props.hidden {
                continue;
            }
            out.push(id);
            stack.extend(n.children.iter().rev());
        }
        out
    }

    /// Todos los nodos vivos (sin orden garantizado).
    pub fn ids(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.nodes.iter().enumerate().filter(|(_, n)| n.is_some()).map(|(i, _)| NodeId(i as u32))
    }

    /// El primer nodo con ese nombre (para tests y depuración).
    pub fn find(&self, name: &str) -> Option<NodeId> {
        self.ids().find(|id| self.get(*id).is_some_and(|n| n.props.name == name))
    }

    /// El panel de `id`: el `props.pane` más cercano hacia arriba.
    pub fn pane_of(&self, id: NodeId) -> Option<PaneId> {
        self.ancestors(id).find_map(|a| self.get(a).and_then(|n| n.props.pane))
    }

    /// La zona de `id`: la `props.zone` más cercana hacia arriba.
    pub fn zone_of(&self, id: NodeId) -> Option<HitTarget> {
        self.ancestors(id).find_map(|a| self.get(a).and_then(|n| n.props.zone))
    }

    /// El contenedor con scroll más cercano hacia arriba (sin contar `id`).
    pub fn scroll_ancestor(&self, id: NodeId) -> Option<NodeId> {
        self.ancestors(id).find(|a| self.get(*a).is_some_and(|n| matches!(n.kind, Kind::Scroll(_))))
    }
}
