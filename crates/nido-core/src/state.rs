//! El estado completo de la app. Es **puro**: no tiene hilos, ni E/S, ni Wayland. Se puede
//! clonar, comparar y armar a mano en tests y en fixtures de `nido shot`.
//!
//! Solo lo modifican dos cosas:
//! 1. las acciones ([`crate::action`]), en respuesta al usuario;
//! 2. [`State::apply`], en respuesta a eventos de los servicios y de la plataforma.
//!
//! Los widgets de `nido-ui` lo leen, **nunca** lo escriben: devuelven acciones.
//!
//! Rendimiento: los listados tienen un índice por ruta y por id ([`Listing`]); `apply` nunca
//! recorre el listado entero por cada elemento de un evento (presupuestos de PLAN.md §1 con
//! 100 000 entradas).

use crate::command::{Command, JobSpec};
use crate::config::{ColumnSpec, Config, Layout};
use crate::entry::{Entry, Mime};
use crate::error::FsError;
use crate::event::{Conflict, Event, JobResult, NoticeLevel};
use crate::geom::{Point, Size};
use crate::ids::*;
use crate::location::Location;
use crate::sort::{self, Sort};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub windows: Vec<Window>,
    /// Trabajos en curso (copiar, mover…). Se quitan al terminar.
    pub jobs: Vec<JobView>,
    /// Portapapeles de archivos. El binario lo sincroniza con el del sistema cuando cambia
    /// `serial` y `external` es `false`.
    pub clipboard: Clip,
    pub devices: Vec<Device>,
    /// Lo que se puede deshacer, el más reciente al final.
    pub undo: Vec<UndoEntry>,
    /// Configuración efectiva (la de usuario sobre los valores por defecto).
    pub config: Config,
    pub layout: Layout,
    /// Avisos no bloqueantes, del más viejo al más nuevo. La UI los muestra un rato.
    pub notices: Vec<Notice>,
    /// Color de los iconos de carpeta (`view.folder_color`): `"#rrggbb"`, `"accent"` (el del
    /// tema, y lo sigue si cambia) o `None` para dejarlos como vienen del tema de iconos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_color: Option<String>,
    /// Color propio de cada carpeta (`ops.folder_color`), por ruta absoluta: `"#rrggbb"`. Pesa
    /// más que `folder_color`. El binario lo guarda en `colores.toml` y lo mueve con la carpeta
    /// cuando nido la renombra o la mueve.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub folder_colors: std::collections::BTreeMap<String, String>,
    /// Bóvedas cifradas abiertas en esta sesión.
    #[serde(default)]
    pub vaults: Vec<VaultMount>,
}

/// Una bóveda abierta: la carpeta cifrada y dónde se ve descifrada.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VaultMount {
    pub cipher: PathBuf,
    pub mount: PathBuf,
}

/// Una carpeta es una bóveda de `gocryptfs` si tiene su `gocryptfs.conf`.
pub fn is_vault(dir: &std::path::Path) -> bool {
    std::fs::symlink_metadata(dir.join("gocryptfs.conf")).is_ok_and(|m| m.is_file())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub id: WindowId,
    pub tabs: Vec<Tab>,
    pub active_tab: usize,
    pub sidebar: SidebarState,
    /// Pila de diálogos: el último es el visible y recibe el teclado. Los de servicios
    /// (conflictos, contraseñas) se apilan sin pisar lo que el usuario tenía abierto.
    pub modals: Vec<Modal>,
    /// Menú contextual abierto.
    pub menu: Option<OpenMenu>,
    /// Paleta de comandos abierta, con lo escrito.
    pub palette: Option<String>,
    /// Si esta ventana es un diálogo de archivos (`--pick` o un pedido del portal). Cada pedido
    /// del portal abre su propia ventana.
    pub pick: Option<Pick>,
    pub focused: bool,
    /// Tamaño lógico.
    pub size: Size,
    pub scale: f32,
    /// Pestañas cerradas, para `tab.reopen` (la última al final).
    pub closed_tabs: Vec<Location>,
    /// La barra de ruta está en modo texto (`nav.edit_path`); `win.escape` o confirmar la
    /// apagan. `layout.pathbar` queda solo como configuración (RFC 0006).
    pub editing_path: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub id: TabId,
    pub panes: Panes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Left,
    Right,
}

// Una pestaña tiene uno o dos paneles; no vale la pena una indirección para el caso de uno.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Panes {
    Single(Pane),
    /// Vista dividida. `ratio` es el ancho de la izquierda (0.1…0.9).
    Split {
        left: Pane,
        right: Pane,
        focus: Side,
        ratio: f32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pane {
    pub id: PaneId,
    pub location: Location,
    pub listing: Listing,
    pub view: ViewMode,
    pub sort: Sort,
    pub filter: Filter,
    pub selection: Selection,
    /// La entrada con el foco del teclado.
    pub cursor: Option<EntryId>,
    pub history: History,
    /// Desplazamiento vertical en unidades lógicas.
    pub scroll: f32,
    /// Rutas a seleccionar en cuanto aparezcan en el listado (lo recién pegado o creado, o la
    /// selección que había antes de volver a listar). Se vacía al encontrarlas.
    pub pending_select: Vec<PathBuf>,
}

/// Un listado con índices por ruta y por id. **Modificar `entries` solo con los métodos de
/// aquí**, o llamar a [`Listing::reindex`] después.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Listing {
    /// Sube con cada `Command::List` del panel; las tandas de otra generación se descartan.
    pub generation: u64,
    pub entries: Vec<Entry>,
    pub status: ListStatus,
    /// La ubicación cambió por un montaje o el watcher pidió volver a listar.
    pub stale: bool,
    #[serde(skip)]
    by_path: PathIndex,
    #[serde(skip)]
    by_id: HashMap<EntryId, usize>,
    /// Sube con cada cambio (ver [`Listing::revision`]).
    #[serde(skip)]
    revision: u64,
    /// La revisión del último cambio que no fue agregar al final ni poner un MIME.
    #[serde(skip)]
    order_revision: u64,
    /// La revisión del último cambio que no fue agregar al final.
    #[serde(skip)]
    not_appended: u64,
}

/// Fuente de revisiones: única en todo el proceso, así dos listados distintos nunca comparten una.
static REVISIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Qué tipo de cambio fue, para las revisiones de [`Listing`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    Append,
    Mime,
    Other,
}

/// Índice ruta → posición en `entries` sin copiar las rutas: guarda el hash de cada una (con
/// semilla aleatoria) y compara contra `entries` al buscar. Con un millón de entradas, copiar
/// cada `PathBuf` como clave costaba ~90 MB. Las rutas distintas con el mismo hash (casi nunca)
/// van a `collisions`, con la ruta entera.
#[derive(Clone, Debug, Default)]
struct PathIndex {
    seed: std::hash::RandomState,
    by_hash: HashMap<u64, usize>,
    collisions: HashMap<PathBuf, usize>,
}

impl PathIndex {
    fn hash(&self, p: &Path) -> u64 {
        use std::hash::BuildHasher;
        self.seed.hash_one(p)
    }

    fn len(&self) -> usize {
        self.by_hash.len() + self.collisions.len()
    }

    fn get(&self, entries: &[Entry], p: &Path) -> Option<usize> {
        match self.by_hash.get(&self.hash(p)) {
            Some(&i) if entries.get(i).is_some_and(|e| e.path == p) => Some(i),
            _ => self.collisions.get(p).copied(),
        }
    }

    /// `entries[i]` todavía puede no existir (se agrega después).
    fn insert(&mut self, entries: &[Entry], p: &Path, i: usize) {
        let h = self.hash(p);
        match self.by_hash.get(&h) {
            Some(&j) if j != i && entries.get(j).is_some_and(|e| e.path != p) => {
                self.collisions.insert(p.to_path_buf(), i);
            }
            _ => {
                self.by_hash.insert(h, i);
            }
        }
    }

    fn remove(&mut self, entries: &[Entry], p: &Path) -> Option<usize> {
        let h = self.hash(p);
        match self.by_hash.get(&h) {
            Some(&i) if entries.get(i).is_some_and(|e| e.path == p) => self.by_hash.remove(&h),
            _ => self.collisions.remove(p),
        }
    }
}

impl PartialEq for Listing {
    fn eq(&self, o: &Self) -> bool {
        self.generation == o.generation && self.entries == o.entries && self.status == o.status && self.stale == o.stale
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ListStatus {
    Loading,
    Ready,
    Error(FsError),
}

/// El icono más chico y el más grande de la cuadrícula con zoom continuo.
pub const GRID_ICON_MIN: f32 = 24.0;
pub const GRID_ICON_MAX: f32 = 256.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ViewMode {
    /// Cuadrícula de iconos. `zoom` va de 0 (chico) a 4 (grande): el lado del icono es
    /// `theme.grid_icon(zoom)`. `icon` es un lado continuo en px (ctrl+rueda), entre
    /// [`GRID_ICON_MIN`] y [`GRID_ICON_MAX`]; si está, manda, y `zoom` es el nivel más grande
    /// que no lo pasa (para el tamaño de la letra).
    Grid {
        zoom: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<f32>,
    },
    /// Lista con columnas.
    List { columns: Vec<ColumnSpec> },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    pub show_hidden: bool,
    /// Filtro rápido al escribir: subcadena sin distinguir mayúsculas. Vacío = sin filtro.
    pub pattern: String,
    /// Solo en modo diálogo: patrones de `Pick::filters[current]`.
    pub globs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Selection {
    pub ids: BTreeSet<EntryId>,
    /// Punto fijo de la selección por rango (shift+clic).
    pub anchor: Option<EntryId>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct History {
    pub back: Vec<Location>,
    pub forward: Vec<Location>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SidebarState {
    pub visible: bool,
    pub width: f32,
    pub collapsed: Vec<SidebarSection>,
    /// Orden de los lugares: una permutación de los índices de `config.places` (RFC 0008).
    /// Vacía (o que no es una permutación válida, por ejemplo tras cambiar `config.places`)
    /// significa el orden natural. Lo escribe `sidebar.move_place`; ver [`SidebarState::order`].
    #[serde(default)]
    pub place_order: Vec<usize>,
}

impl SidebarState {
    /// El orden efectivo de `n` lugares: `place_order` si es una permutación de `0..n`, si no
    /// el natural.
    pub fn order(&self, n: usize) -> Vec<usize> {
        let mut seen = vec![false; n];
        let ok = self.place_order.len() == n
            && self.place_order.iter().all(|&i| i < n && !std::mem::replace(&mut seen[i], true));
        if ok { self.place_order.clone() } else { (0..n).collect() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SidebarSection {
    Places,
    Devices,
    Network,
    /// La papelera, aparte al final (como «Sistema» en la maqueta).
    System,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clip {
    pub paths: Vec<PathBuf>,
    pub mode: ClipMode,
    /// Texto (copiar ruta, `nido.clipboard.set_text`). Si es `Some`, se ofrece como texto
    /// además o en vez de los archivos.
    pub text: Option<String>,
    /// Vino del portapapeles del sistema (otra app); el binario no lo vuelve a publicar.
    pub external: bool,
    /// Sube con cada cambio. El binario publica en el sistema cuando cambia y `!external`.
    pub serial: u64,
    /// El `Move` lanzado al pegar un corte, mientras no termine. Lo cortado se conserva hasta
    /// que ese trabajo termina bien (`JobDone` con `Done`): si falla o se cancela sigue en el
    /// portapapeles para reintentar. Mientras tanto no se puede pegar otra vez. No se serializa:
    /// en un estado leído de nuevo ese trabajo ya no existe y su `JobDone` no llegaría nunca, así
    /// que pegar quedaría bloqueado.
    #[serde(skip)]
    pub moving: Option<JobId>,
    /// Una imagen copiada en otra app (bytes y extensión); pegar la guarda como archivo.
    #[serde(skip)]
    pub image: Option<(std::sync::Arc<[u8]>, String)>,
}

impl Clip {
    /// Cambio hecho por nido (lo publica el binario).
    pub fn set_files(&mut self, paths: Vec<PathBuf>, mode: ClipMode) {
        *self = Clip { paths, mode, text: None, external: false, serial: self.serial + 1, moving: None, image: None };
    }

    pub fn set_text(&mut self, text: String) {
        *self = Clip {
            paths: vec![],
            mode: ClipMode::Copy,
            text: Some(text),
            external: false,
            serial: self.serial + 1,
            moving: None,
            image: None,
        };
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipMode {
    #[default]
    Copy,
    Cut,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoEntry {
    pub job: JobId,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobKind {
    Copy,
    Move,
    Link,
    Trash,
    Restore,
    DeleteFromTrash,
    EmptyTrash,
    Delete,
    Rename,
    Mkdir,
    Touch,
    Extract,
    Compress,
    Chmod,
    Download,
    WriteData,
    Hide,
    Undo,
}

impl JobSpec {
    pub fn kind(&self) -> JobKind {
        match self {
            JobSpec::Copy { .. } => JobKind::Copy,
            JobSpec::Move { .. } => JobKind::Move,
            JobSpec::Link { .. } => JobKind::Link,
            JobSpec::Trash { .. } => JobKind::Trash,
            JobSpec::Restore { .. } => JobKind::Restore,
            JobSpec::DeleteFromTrash { .. } => JobKind::DeleteFromTrash,
            JobSpec::EmptyTrash => JobKind::EmptyTrash,
            JobSpec::Delete { .. } => JobKind::Delete,
            JobSpec::Rename { .. } | JobSpec::RenameMany { .. } => JobKind::Rename,
            JobSpec::Mkdir { .. } => JobKind::Mkdir,
            JobSpec::Touch { .. } => JobKind::Touch,
            JobSpec::Extract { .. } => JobKind::Extract,
            JobSpec::Compress { .. } => JobKind::Compress,
            JobSpec::Chmod { .. } => JobKind::Chmod,
            JobSpec::SetHidden { .. } => JobKind::Hide,
            JobSpec::Download { .. } => JobKind::Download,
            JobSpec::WriteData { .. } => JobKind::WriteData,
        }
    }
}

/// Cómo ve la UI un trabajo en curso.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobView {
    pub id: JobId,
    pub kind: JobKind,
    /// La ventana que lo pidió (`Command::Job::origin`); ahí van sus diálogos.
    pub origin: Option<WindowId>,
    pub done_bytes: u64,
    /// `None` mientras se cuenta lo que hay que hacer.
    pub total_bytes: Option<u64>,
    pub done_items: u64,
    pub total_items: Option<u64>,
    /// El archivo que se está procesando ahora.
    pub current: Option<PathBuf>,
    /// Bytes por segundo, promedio móvil.
    pub speed: Option<u64>,
    /// Esperando la respuesta a un conflicto.
    pub waiting: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceKind {
    Disk,
    Usb,
    Card,
    Optical,
    Phone,
    Camera,
    Network,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: DeviceId,
    pub label: String,
    pub kind: DeviceKind,
    /// Punto de montaje, si está montado.
    pub mount: Option<PathBuf>,
    pub encrypted: bool,
    /// Cifrado y todavía bloqueado.
    pub locked: bool,
    pub can_unmount: bool,
    pub can_eject: bool,
    pub size: Option<u64>,
    pub free: Option<u64>,
    pub icon: Option<String>,
    /// Dirección de red, para `DeviceKind::Network`.
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Notice {
    pub level: NoticeLevelSer,
    pub text: String,
}

/// Copia serializable de [`NoticeLevel`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeLevelSer {
    Info,
    Warning,
    Error,
}

impl From<NoticeLevel> for NoticeLevelSer {
    fn from(l: NoticeLevel) -> Self {
        match l {
            NoticeLevel::Info => NoticeLevelSer::Info,
            NoticeLevel::Warning => NoticeLevelSer::Warning,
            NoticeLevel::Error => NoticeLevelSer::Error,
        }
    }
}

/// Diálogos dentro de la ventana. Solo guardan **qué** se está preguntando; el texto que se va
/// escribiendo es estado de la UI. Los que esperan una respuesta de un servicio guardan su
/// `reply` para reconocerla.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Modal {
    Rename {
        pane: PaneId,
        entry: EntryId,
    },
    /// Renombrar varios a la vez.
    RenameMany {
        pane: PaneId,
        entries: Vec<EntryId>,
    },
    NewFolder {
        pane: PaneId,
    },
    NewFile {
        pane: PaneId,
    },
    /// Un trabajo encontró un destino que ya existe.
    Conflict {
        job: JobId,
        src: PathBuf,
        dst: PathBuf,
        both_dirs: bool,
    },
    ConfirmDelete {
        paths: Vec<PathBuf>,
    },
    ConfirmTrash {
        paths: Vec<PathBuf>,
    },
    ConfirmEmptyTrash,
    /// Modo diálogo "guardar": el archivo ya existe. `pick.accept` con `confirmed = true`.
    ConfirmOverwrite {
        paths: Vec<PathBuf>,
    },
    /// `reply` es el del `Command::DirSize` que calcula el tamaño.
    Properties {
        paths: Vec<PathBuf>,
        reply: ReplyId,
    },
    /// `reply` es el del `Command::QueryApps`.
    OpenWith {
        paths: Vec<PathBuf>,
        mime: String,
        reply: ReplyId,
    },
    ConnectServer,
    /// «Cambiar nombre» en la barra lateral: un lugar (`place`, índice de `config.places`) o un
    /// servidor (`url`, la dirección de su dispositivo de red).
    RenameSidebar {
        place: Option<usize>,
        url: Option<String>,
    },
    /// Contraseña de una bóveda cifrada; al abrirse, `pane` entra en ella.
    VaultPassword {
        cipher: PathBuf,
        pane: PaneId,
        error: Option<String>,
    },
    /// Crear una bóveda en `dir`. `cipher` se llena al pedirla (mientras `gocryptfs` trabaja).
    VaultNew {
        dir: PathBuf,
        pane: PaneId,
        cipher: Option<PathBuf>,
        error: Option<String>,
    },
    /// `error`: por qué falló el intento anterior ("contraseña incorrecta").
    Password {
        device: DeviceId,
        error: Option<String>,
    },
    /// Error que hay que leer y cerrar.
    Error {
        text: String,
    },
    /// Elegir nombre y formato del archivo comprimido; la UI vuelve a llamar
    /// `ops.compress { dest }` (RFC 0006).
    Compress {
        pane: PaneId,
        paths: Vec<PathBuf>,
    },
    /// ¿Mover, copiar o enlazar lo soltado? La UI responde con `ops.drop { action }` (RFC 0006).
    DropAsk {
        pane: PaneId,
        dest: PathBuf,
        paths: Vec<PathBuf>,
    },
    /// La ayuda de atajos (`win.help`).
    Help,
    /// La paleta de comandos: buscar una acción por su nombre y ejecutarla.
    Palette,
}

/// Dónde se abrió un menú contextual.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MenuContext {
    /// Sobre un archivo (o una selección que incluye archivos).
    File,
    /// Sobre una carpeta.
    Dir,
    /// Sobre el espacio vacío del listado.
    Empty,
    Sidebar,
    Tab,
    Trash,
    /// El encabezado de columnas de la vista de lista (RFC 0010).
    Header,
}

/// Sobre qué se abrió el menú, además del panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MenuTarget {
    /// Un lugar de `config.places` (índice).
    Place(usize),
    Device(DeviceId),
    Tab(TabId),
    Path(PathBuf),
    /// La columna del encabezado sobre la que se hizo clic (RFC 0010).
    Column(ColumnId),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenMenu {
    pub context: MenuContext,
    pub pane: Option<PaneId>,
    /// La entrada bajo el puntero al abrir; la selección ya se ajustó para incluirla.
    pub entry: Option<EntryId>,
    pub target: Option<MenuTarget>,
    /// Posición lógica dentro de la ventana.
    pub pos: Point,
    /// El `Command::QueryApps` para el submenú "abrir con", si el menú lo tiene.
    pub reply: Option<ReplyId>,
}

/// Modo diálogo de archivos.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    pub mode: PickMode,
    pub multiple: bool,
    pub title: String,
    /// Texto del botón de aceptar.
    pub accept: String,
    /// `(nombre, patrones)`; patrones `*.png` o MIME `image/*`.
    pub filters: Vec<(String, Vec<String>)>,
    pub current_filter: usize,
    /// Nombre sugerido (modo guardar). Lo escrito en el campo viaja en `pick.accept { name }`.
    pub name: String,
    /// `SaveFiles` del portal: los nombres de los archivos que se van a guardar en la carpeta
    /// elegida (modo `Dir`).
    pub files: Vec<String>,
    /// Resultado: `Some` cuando el usuario aceptó o canceló.
    pub done: Option<PickResult>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PickMode {
    Open,
    Save,
    Dir,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PickResult {
    Accepted { paths: Vec<PathBuf>, filter: usize },
    Cancelled,
}

/// Qué cambió al aplicar un evento, para que el binario sepa qué redibujar y qué pedir.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Applied {
    /// Paneles cuyo contenido cambió (hay que rehacer orden y layout).
    pub panes: Vec<PaneId>,
    /// Paneles que hay que volver a listar: mandar `pane.list_command()`. Su generación ya
    /// subió.
    pub relist: Vec<PaneId>,
    /// Cambió algo global: trabajos, dispositivos, avisos, diálogos, portapapeles.
    pub chrome: bool,
    /// Cambiaron las ubicaciones de algún panel: reconciliar `Watch`/`Unwatch` con
    /// [`State::watched`].
    pub locations: bool,
}

impl Listing {
    pub fn loading(generation: u64) -> Self {
        Listing {
            generation,
            entries: vec![],
            status: ListStatus::Loading,
            stale: false,
            by_path: PathIndex::default(),
            by_id: HashMap::new(),
            revision: 0,
            order_revision: 0,
            not_appended: 0,
        }
        .touched(Change::Other)
    }

    fn touched(mut self, c: Change) -> Self {
        self.touch(c);
        self
    }

    fn touch(&mut self, c: Change) {
        let r = REVISIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.revision = r;
        if c != Change::Mime {
            self.order_revision = r;
        }
        if c != Change::Append {
            self.not_appended = r;
        }
    }

    /// Cambia con cada modificación hecha con los métodos de aquí (y es distinta entre listados
    /// distintos). Las vistas la usan en vez de recorrer todas las entradas para saber si algo
    /// cambió: con un millón de entradas, recorrerlas en cada tanda del listado era cuadrático.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Como [`revision`](Self::revision) pero sin contar los MIME que llegan después.
    pub fn order_revision(&self) -> u64 {
        self.order_revision
    }

    /// Desde la revisión `r` solo se agregaron entradas al final (el listado progresivo).
    pub fn only_appended_since(&self, r: u64) -> bool {
        self.not_appended <= r
    }

    /// Pone el MIME de `p`. Devuelve si estaba.
    pub fn set_mime(&mut self, p: &Path, mime: Mime) -> bool {
        self.ensure_index();
        let Some(i) = self.by_path.get(&self.entries, p) else { return false };
        self.entries[i].mime = Some(mime);
        self.touch(Change::Mime);
        true
    }

    /// Reconstruye los índices. Necesario después de deserializar un fixture o de tocar
    /// `entries` a mano.
    pub fn reindex(&mut self) {
        let mut idx = PathIndex::default();
        for (i, e) in self.entries.iter().enumerate() {
            idx.insert(&self.entries, &e.path, i);
        }
        self.by_path = idx;
        self.touch(Change::Other);
        self.by_id = self.entries.iter().enumerate().map(|(i, e)| (e.id, i)).collect();
    }

    fn ensure_index(&mut self) {
        if self.by_path.len() != self.entries.len() || self.by_id.len() != self.entries.len() {
            self.reindex();
        }
    }

    pub fn by_path(&self, p: &Path) -> Option<&Entry> {
        if self.by_path.len() == self.entries.len() {
            self.by_path.get(&self.entries, p).map(|i| &self.entries[i])
        } else {
            self.entries.iter().find(|e| e.path == p)
        }
    }

    pub fn by_id(&self, id: EntryId) -> Option<&Entry> {
        if self.by_id.len() == self.entries.len() {
            self.by_id.get(&id).map(|&i| &self.entries[i])
        } else {
            self.entries.iter().find(|e| e.id == id)
        }
    }

    pub fn by_path_mut(&mut self, p: &Path) -> Option<&mut Entry> {
        self.ensure_index();
        let i = self.by_path.get(&self.entries, p)?;
        self.touch(Change::Other);
        Some(&mut self.entries[i])
    }

    /// Agrega o reemplaza (por ruta). Si reemplaza, conserva el id viejo. Devuelve el id.
    pub fn upsert(&mut self, e: Entry) -> EntryId {
        self.ensure_index();
        match self.by_path.get(&self.entries, &e.path) {
            Some(i) => {
                let id = self.entries[i].id;
                self.entries[i] = crate::event::keep_id(Some(id), e);
                self.touch(Change::Other);
                id
            }
            None => {
                self.touch(Change::Append);
                let id = e.id;
                self.by_path.insert(&self.entries, &e.path, self.entries.len());
                self.by_id.insert(id, self.entries.len());
                self.entries.push(e);
                id
            }
        }
    }

    /// Reemplaza la entrada que estaba en `from` por `to`, conservando el id.
    pub fn rename(&mut self, from: &Path, to: Entry) -> EntryId {
        self.ensure_index();
        match self.by_path.remove(&self.entries, from) {
            Some(i) => {
                let id = self.entries[i].id;
                self.by_path.insert(&self.entries, &to.path, i);
                self.entries[i] = crate::event::keep_id(Some(id), to);
                self.touch(Change::Other);
                id
            }
            None => self.upsert(to),
        }
    }

    /// Quita estas rutas en una sola pasada. Devuelve los ids quitados.
    pub fn remove_paths(&mut self, paths: &[PathBuf]) -> HashSet<EntryId> {
        if paths.is_empty() {
            return HashSet::new();
        }
        let set: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
        let mut gone = HashSet::new();
        self.entries.retain(|e| {
            let keep = !set.contains(e.path.as_path());
            if !keep {
                gone.insert(e.id);
            }
            keep
        });
        self.reindex();
        gone
    }
}

impl Pane {
    pub fn new(location: Location, config: &Config, layout: &Layout) -> Self {
        Pane {
            id: PaneId::fresh(),
            location,
            listing: Listing::loading(0),
            view: if config.general.default_view == crate::config::DefaultView::List {
                ViewMode::List { columns: layout.list_columns.clone() }
            } else {
                ViewMode::Grid { zoom: config.general.zoom, icon: None }
            },
            sort: config.general.sort.clone(),
            filter: Filter { show_hidden: config.general.show_hidden, ..Default::default() },
            selection: Selection::default(),
            cursor: None,
            history: History::default(),
            scroll: 0.0,
            pending_select: vec![],
        }
    }

    pub fn entry(&self, id: EntryId) -> Option<&Entry> {
        self.listing.by_id(id)
    }

    /// Las entradas seleccionadas, en el orden del listado.
    pub fn selected(&self) -> Vec<&Entry> {
        self.selection.ids.iter().filter_map(|&id| self.listing.by_id(id)).collect()
    }

    /// Lo seleccionado, o la entrada del cursor si no hay selección.
    pub fn targets(&self) -> Vec<&Entry> {
        let s = self.selected();
        if s.is_empty() { self.cursor.and_then(|c| self.entry(c)).into_iter().collect() } else { s }
    }

    /// Índices de `listing.entries` visibles (filtro aplicado), ya ordenados. Para ordenar por
    /// una columna de plugin, usar [`sort::sorted_with`] con los valores.
    pub fn visible_order(&self) -> Vec<usize> {
        sort::sorted(&self.listing.entries, self.visible_unsorted(), &self.sort)
    }

    /// Índices visibles (filtro aplicado) sin ordenar.
    pub fn visible_unsorted(&self) -> Vec<usize> {
        self.filter_pattern(self.visible_without_pattern())
    }

    /// Índices visibles con ocultos y globs aplicados pero **sin** el texto del filtro, sin
    /// ordenar. Las vistas ordenan esto una vez y en cada tecla del filtro solo filtran ese orden
    /// con [`filter_pattern`](Self::filter_pattern) (ordenar un millón de nombres tarda ~200 ms).
    pub fn visible_without_pattern(&self) -> Vec<usize> {
        self.listing
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| self.filter.show_hidden || !e.hidden)
            .filter(|(_, e)| {
                self.filter.globs.is_empty() || e.is_dir_like() || sort::matches_any_glob(e, &self.filter.globs)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// De `order` (índices de `listing.entries`), los que contienen el texto del filtro, en el
    /// mismo orden. Sin texto, `order` tal cual.
    pub fn filter_pattern<I: Copy + TryInto<usize>>(&self, order: Vec<I>) -> Vec<I> {
        let pat = sort::fold_str(&self.filter.pattern);
        if pat.is_empty() {
            return order;
        }
        let pat_ascii = pat.is_ascii();
        // Un solo búfer para plegar todos los nombres (sin una asignación por entrada).
        let mut buf = String::new();
        order
            .into_iter()
            .filter(|&i| {
                let Some(e) = i.try_into().ok().and_then(|i| self.listing.entries.get(i)) else { return false };
                let name = e.name.as_encoded_bytes();
                if pat_ascii && name.is_ascii() {
                    // Plegar ASCII es pasar a minúsculas: se compara sin copiar el nombre.
                    let p = pat.as_bytes();
                    return name.len() >= p.len() && name.windows(p.len()).any(|w| w.eq_ignore_ascii_case(p));
                }
                buf.clear();
                buf.extend(e.name_lossy().chars().map(sort::fold_char));
                buf.contains(&pat)
            })
            .collect()
    }

    /// Ir a otra ubicación guardando el historial. Devuelve la generación nueva para el
    /// `Command::List` que debe mandar quien llama.
    pub fn navigate(&mut self, to: Location) -> u64 {
        let from = std::mem::replace(&mut self.location, to);
        self.history.back.push(from);
        self.history.forward.clear();
        self.reset_listing()
    }

    /// Vacía el listado y sube la generación (cambio de carpeta: la selección se pierde).
    pub fn reset_listing(&mut self) -> u64 {
        let g = self.listing.generation + 1;
        self.listing = Listing::loading(g);
        self.selection = Selection::default();
        self.cursor = None;
        self.scroll = 0.0;
        self.pending_select.clear();
        g
    }

    /// Vuelve a listar la **misma** carpeta (F5, rescan del watcher) conservando la selección
    /// por ruta y el scroll.
    pub fn relist_keep_selection(&mut self) -> u64 {
        let keep: Vec<PathBuf> = self.selected().iter().map(|e| e.path.clone()).collect();
        let cursor = self.cursor.and_then(|c| self.entry(c)).map(|e| e.path.clone());
        let scroll = self.scroll;
        let g = self.reset_listing();
        self.pending_select = keep;
        if let Some(c) = cursor
            && !self.pending_select.contains(&c)
        {
            self.pending_select.push(c);
        }
        self.scroll = scroll;
        g
    }

    /// Selecciona lo de `pending_select` que ya esté en el listado.
    fn resolve_pending(&mut self) {
        if self.pending_select.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_select);
        for p in pending {
            match self.listing.by_path(&p).map(|e| e.id) {
                Some(id) => {
                    self.selection.ids.insert(id);
                    self.cursor = Some(id);
                }
                None => self.pending_select.push(p),
            }
        }
    }

    /// El `Command` de listado que corresponde al estado actual del panel. `None` para
    /// ubicaciones que primero hay que montar (`Device`, `Remote`: se manda `Mount`/`Connect`).
    pub fn list_command(&self) -> Option<Command> {
        match &self.location {
            Location::Search { root, query } => Some(Command::Search {
                pane: self.id,
                root: root.clone(),
                query: query.clone(),
                show_hidden: self.filter.show_hidden,
                generation: self.listing.generation,
            }),
            Location::Device(_) | Location::Remote(_) => None,
            loc => Some(Command::List {
                pane: self.id,
                loc: loc.clone(),
                show_hidden: self.filter.show_hidden,
                generation: self.listing.generation,
            }),
        }
    }
}

impl Panes {
    pub fn focused(&self) -> &Pane {
        match self {
            Panes::Single(p) => p,
            Panes::Split { left, right, focus, .. } => {
                if *focus == Side::Left {
                    left
                } else {
                    right
                }
            }
        }
    }

    pub fn focused_mut(&mut self) -> &mut Pane {
        match self {
            Panes::Single(p) => p,
            Panes::Split { left, right, focus, .. } => {
                if *focus == Side::Left {
                    left
                } else {
                    right
                }
            }
        }
    }

    /// El panel sin foco, si la vista está dividida.
    pub fn other(&self) -> Option<&Pane> {
        match self {
            Panes::Single(_) => None,
            Panes::Split { left, right, focus, .. } => Some(if *focus == Side::Left { right } else { left }),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Pane> {
        let (a, b) = match self {
            Panes::Single(p) => (p, None),
            Panes::Split { left, right, .. } => (left, Some(right)),
        };
        std::iter::once(a).chain(b)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Pane> {
        let (a, b) = match self {
            Panes::Single(p) => (p, None),
            Panes::Split { left, right, .. } => (left, Some(right)),
        };
        std::iter::once(a).chain(b)
    }

    /// Da el foco al panel `id` si está en esta pestaña. Devuelve si lo encontró.
    pub fn focus(&mut self, id: PaneId) -> bool {
        match self {
            Panes::Single(p) => p.id == id,
            Panes::Split { left, right, focus, .. } => {
                if left.id == id {
                    *focus = Side::Left;
                    true
                } else if right.id == id {
                    *focus = Side::Right;
                    true
                } else {
                    false
                }
            }
        }
    }
}

impl Window {
    pub fn new(first: Location, config: &Config, layout: &Layout) -> Self {
        Window {
            id: WindowId::fresh(),
            tabs: vec![Tab { id: TabId::fresh(), panes: Panes::Single(Pane::new(first, config, layout)) }],
            active_tab: 0,
            sidebar: SidebarState {
                visible: layout.sidebar,
                width: layout.sidebar_width,
                collapsed: vec![],
                place_order: vec![],
            },
            modals: vec![],
            menu: None,
            palette: None,
            pick: None,
            focused: true,
            size: Size::new(config.general.width, config.general.height),
            scale: 1.0,
            closed_tabs: vec![],
            editing_path: false,
        }
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active_tab.min(self.tabs.len().saturating_sub(1))]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        let i = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[i]
    }

    pub fn pane(&self) -> &Pane {
        self.tab().panes.focused()
    }

    pub fn pane_mut(&mut self) -> &mut Pane {
        self.tab_mut().panes.focused_mut()
    }

    /// El diálogo visible.
    pub fn modal(&self) -> Option<&Modal> {
        self.modals.last()
    }
}

impl State {
    /// El color propio de la carpeta `path`, si tiene uno.
    pub fn folder_color_of(&self, path: &Path) -> Option<&str> {
        self.folder_colors.get(path.to_str()?).map(String::as_str)
    }

    /// La carpeta `from` pasó a llamarse `to`: su color (y el de las de adentro) la sigue.
    /// Devuelve si cambió algo.
    pub fn folder_colors_moved(&mut self, from: &Path, to: &Path) -> bool {
        let (Some(f), Some(t)) = (from.to_str(), to.to_str()) else { return false };
        let f = f.trim_end_matches('/');
        let mudar: Vec<String> = self
            .folder_colors
            .keys()
            .filter(|k| k.as_str() == f || k.strip_prefix(f).is_some_and(|r| r.starts_with('/')))
            .cloned()
            .collect();
        for k in &mudar {
            if let Some(c) = self.folder_colors.remove(k) {
                let nueva = format!("{}{}", t.trim_end_matches('/'), &k[f.len()..]);
                self.folder_colors.insert(nueva, c);
            }
        }
        !mudar.is_empty()
    }

    /// Un estado con una ventana en `first`.
    pub fn new(first: Location, config: Config, layout: Layout) -> Self {
        let w = Window::new(first, &config, &layout);
        State {
            windows: vec![w],
            jobs: vec![],
            clipboard: Clip::default(),
            devices: vec![],
            undo: vec![],
            config,
            layout,
            notices: vec![],
            folder_color: None,
            folder_colors: Default::default(),
            vaults: vec![],
        }
    }

    /// Reconstruye los índices de todos los listados (después de cargar un fixture).
    pub fn reindex(&mut self) {
        for p in self.panes_mut() {
            p.listing.reindex();
        }
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.windows.iter_mut().find(|w| w.id == id)
    }

    /// Todos los paneles de todas las ventanas y pestañas.
    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        self.windows.iter().flat_map(|w| w.tabs.iter()).flat_map(|t| t.panes.iter())
    }

    pub fn panes_mut(&mut self) -> impl Iterator<Item = &mut Pane> {
        self.windows.iter_mut().flat_map(|w| w.tabs.iter_mut()).flat_map(|t| t.panes.iter_mut())
    }

    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.panes().find(|p| p.id == id)
    }

    pub fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.panes_mut().find(|p| p.id == id)
    }

    /// `origin` si existe, si no la ventana con el foco, si no la primera.
    fn target_window_mut(&mut self, origin: Option<WindowId>) -> Option<&mut Window> {
        let i = origin
            .and_then(|o| self.windows.iter().position(|w| w.id == o))
            .or_else(|| self.windows.iter().position(|w| w.focused))
            .unwrap_or(0);
        self.windows.get_mut(i)
    }

    /// Las ubicaciones que hay que vigilar: las de todos los paneles abiertos (locales y la
    /// papelera). El binario manda `Watch`/`Unwatch` por la diferencia con lo que ya vigila.
    pub fn watched(&self) -> BTreeSet<WatchKey> {
        self.panes()
            .filter_map(|p| match &p.location {
                Location::Local(path) => Some(WatchKey::Local(path.clone())),
                Location::Search { root, .. } => Some(WatchKey::Local(root.clone())),
                Location::Trash => Some(WatchKey::Trash),
                Location::Device(_) | Location::Remote(_) => None,
            })
            .collect()
    }

    pub fn notice(&mut self, level: NoticeLevel, text: impl Into<String>) {
        self.notices.push(Notice { level: level.into(), text: text.into() });
        // Solo se guardan los últimos; la UI decide cuánto tiempo mostrar cada uno.
        if self.notices.len() > 20 {
            self.notices.remove(0);
        }
    }

    /// Aplica un evento. Es la **única** forma en que los servicios y la plataforma cambian el
    /// estado. Los eventos que no tocan el estado (miniaturas, previews, respuestas con
    /// `ReplyId`) los consume la UI directamente y aquí no hacen nada.
    pub fn apply(&mut self, ev: &Event) -> Applied {
        let mut out = Applied::default();
        match ev {
            Event::ListChunk { pane, generation, entries, done, .. } => {
                if let Some(p) = self.pane_mut(*pane)
                    && p.listing.generation == *generation
                {
                    // Deduplica por ruta: el watcher pudo agregar algo que también viene aquí.
                    for e in entries {
                        p.listing.upsert(e.clone());
                    }
                    if *done {
                        p.listing.status = ListStatus::Ready;
                        p.listing.stale = false;
                    }
                    p.resolve_pending();
                    out.panes.push(*pane);
                }
            }
            Event::ListError { pane, loc, err } => {
                if let Some(p) = self.pane_mut(*pane)
                    && &p.location == loc
                {
                    p.listing.status = ListStatus::Error(err.clone());
                    out.panes.push(*pane);
                }
            }
            Event::Changed { loc, diff } => {
                for p in self.panes_mut().filter(|p| &p.location == loc) {
                    if diff.rescan {
                        p.relist_keep_selection();
                        out.relist.push(p.id);
                        continue;
                    }
                    let gone = p.listing.remove_paths(&diff.removed);
                    if !gone.is_empty() {
                        p.selection.ids.retain(|id| !gone.contains(id));
                        if p.cursor.is_some_and(|c| gone.contains(&c)) {
                            p.cursor = None;
                        }
                        if p.selection.anchor.is_some_and(|a| gone.contains(&a)) {
                            p.selection.anchor = None;
                        }
                    }
                    for m in diff.modified.iter().chain(diff.added.iter()) {
                        p.listing.upsert(m.clone());
                    }
                    for (from, to) in &diff.renamed {
                        p.listing.rename(from, to.clone());
                    }
                    p.resolve_pending();
                    out.panes.push(p.id);
                }
            }
            Event::WatchLost { loc, fallback } => {
                let Location::Local(lost) = loc else { return out };
                for p in self.panes_mut() {
                    let aqui = match &p.location {
                        Location::Local(d) => d == lost,
                        Location::Search { root, .. } => root == lost,
                        _ => false,
                    };
                    if !aqui {
                        continue;
                    }
                    if fallback == lost {
                        p.relist_keep_selection();
                    } else {
                        p.navigate(Location::Local(fallback.clone()));
                    }
                    out.relist.push(p.id);
                    out.panes.push(p.id);
                    out.locations = true;
                }
            }
            Event::JobStarted(v) | Event::JobProgress(v) => {
                match self.jobs.iter_mut().find(|j| j.id == v.id) {
                    Some(j) => *j = v.clone(),
                    None => self.jobs.push(v.clone()),
                }
                out.chrome = true;
            }
            Event::JobConflict { job, conflict: Conflict { src, dst, both_dirs, .. } } => {
                let origin = self.jobs.iter_mut().find(|j| j.id == *job).and_then(|j| {
                    j.waiting = true;
                    j.origin
                });
                if let Some(w) = self.target_window_mut(origin) {
                    // Se apila: no pisa un diálogo del usuario ni el conflicto de otro trabajo.
                    w.modals.push(Modal::Conflict {
                        job: *job,
                        src: src.clone(),
                        dst: dst.clone(),
                        both_dirs: *both_dirs,
                    });
                }
                out.chrome = true;
            }
            Event::JobDone { job, result, .. } => {
                self.jobs.retain(|j| j.id != *job);
                for w in &mut self.windows {
                    w.modals.retain(|m| !matches!(m, Modal::Conflict { job: j, .. } if j == job));
                }
                // El `Move` de un corte: solo si terminó bien se vacía el portapapeles (y se
                // publica el vaciado); si no, lo cortado se conserva para reintentar.
                // Si terminó a medias, solo queda lo que falló: lo que ya se movió no existe en su
                // origen y otro ctrl+v (o la app que pegue del portapapeles del sistema) daría
                // «no existe». Un fallo dentro de una carpeta cortada conserva la carpeta.
                // Cancelado no dice qué alcanzó a moverse: se conserva todo.
                if self.clipboard.moving == Some(*job) {
                    match result {
                        JobResult::Done { .. } => self.clipboard.set_files(vec![], ClipMode::Copy),
                        JobResult::Partial { failed, .. } if !failed.is_empty() => {
                            let quedan: Vec<PathBuf> = self
                                .clipboard
                                .paths
                                .iter()
                                .filter(|p| failed.iter().any(|(f, _)| f.starts_with(p)))
                                .cloned()
                                .collect();
                            if quedan.len() == self.clipboard.paths.len() {
                                self.clipboard.moving = None;
                            } else {
                                let mode = self.clipboard.mode;
                                self.clipboard.set_files(quedan, mode);
                            }
                        }
                        _ => self.clipboard.moving = None,
                    }
                    out.chrome = true;
                }
                let created = match result {
                    JobResult::Done { created } | JobResult::Partial { created, .. } => created.as_slice(),
                    _ => &[],
                };
                if !created.is_empty() {
                    for p in self.panes_mut() {
                        let Some(dir) = p.location.path() else { continue };
                        let mine: Vec<PathBuf> = created.iter().filter(|c| c.parent() == Some(dir)).cloned().collect();
                        if !mine.is_empty() {
                            p.selection = Selection::default();
                            p.pending_select = mine;
                            p.resolve_pending();
                            out.panes.push(p.id);
                        }
                    }
                }
                match result {
                    JobResult::Failed(e) => self.notice(NoticeLevel::Error, e.to_string()),
                    JobResult::Partial { failed, .. } => {
                        let first = failed.first().map(|(p, e)| format!("{}: {e}", p.display())).unwrap_or_default();
                        self.notice(
                            NoticeLevel::Warning,
                            crate::i18n::fill(
                                if failed.len() == 1 {
                                    crate::i18n::tr("1 item failed. {first}")
                                } else {
                                    crate::i18n::tr("{n} items failed. {first}")
                                },
                                &[("n", &failed.len().to_string()), ("first", &first)],
                            ),
                        );
                    }
                    JobResult::Done { .. } | JobResult::Cancelled => {}
                }
                out.chrome = true;
            }
            Event::UndoPushed { job, label } => {
                self.undo.retain(|u| u.job != *job);
                self.undo.push(UndoEntry { job: *job, label: label.clone() });
                out.chrome = true;
            }
            Event::UndoDropped { job } => {
                self.undo.retain(|u| u.job != *job);
                out.chrome = true;
            }
            Event::DevicesChanged(devs) => {
                self.devices = devs.clone();
                out.chrome = true;
            }
            Event::Mounted { device, url, at } => {
                for p in self.panes_mut() {
                    let hit = match &p.location {
                        Location::Device(d) => Some(*d) == *device,
                        Location::Remote(u) => Some(u) == url.as_ref(),
                        _ => false,
                    };
                    if hit {
                        p.location = Location::Local(at.clone());
                        p.reset_listing();
                        out.relist.push(p.id);
                        out.locations = true;
                    }
                }
                for w in &mut self.windows {
                    w.modals.retain(|m| !matches!(m, Modal::Password { device: d, .. } if Some(*d) == *device));
                }
                out.chrome = true;
            }
            Event::MountFailed { device, err, needs_password, .. } => {
                match (needs_password, device) {
                    (true, Some(d)) => {
                        let open = self.windows.iter_mut().find_map(|w| {
                            w.modals.iter_mut().find(|m| matches!(m, Modal::Password { device: x, .. } if x == d))
                        });
                        match open {
                            // Reintento fallido: se queda el diálogo y muestra por qué.
                            Some(Modal::Password { error, .. }) => *error = Some(err.clone()),
                            _ => {
                                if let Some(w) = self.target_window_mut(None) {
                                    w.modals.push(Modal::Password { device: *d, error: None });
                                }
                            }
                        }
                    }
                    _ => self.notice(NoticeLevel::Error, err.clone()),
                }
                out.chrome = true;
            }
            Event::VaultOpened { cipher, mount } => {
                if !self.vaults.iter().any(|v| v.mount == *mount) {
                    self.vaults.push(VaultMount { cipher: cipher.clone(), mount: mount.clone() });
                }
                let mut go = vec![];
                for w in &mut self.windows {
                    w.modals.retain(|m| match m {
                        Modal::VaultPassword { cipher: c, pane, .. }
                        | Modal::VaultNew { cipher: Some(c), pane, .. }
                            if c == cipher =>
                        {
                            go.push(*pane);
                            false
                        }
                        _ => true,
                    });
                }
                for id in go {
                    if let Some(p) = self.pane_mut(id) {
                        p.navigate(Location::Local(mount.clone()));
                        out.relist.push(id);
                        out.locations = true;
                    }
                }
                out.chrome = true;
            }
            Event::VaultFailed { cipher, err, wrong_password } => {
                let mut shown = false;
                for w in &mut self.windows {
                    for m in &mut w.modals {
                        match m {
                            Modal::VaultPassword { cipher: c, error, .. } if c == cipher => {
                                *error = Some(if *wrong_password {
                                    crate::i18n::tr("Wrong password").into()
                                } else {
                                    err.clone()
                                });
                                shown = true;
                            }
                            Modal::VaultNew { cipher: c @ Some(_), error, .. } if c.as_ref() == Some(cipher) => {
                                *c = None;
                                *error = Some(err.clone());
                                shown = true;
                            }
                            _ => {}
                        }
                    }
                }
                if !shown {
                    self.notice(NoticeLevel::Error, err.clone());
                }
                out.chrome = true;
            }
            Event::VaultClosed { mount } => {
                let cipher = self.vaults.iter().find(|v| v.mount == *mount).map(|v| v.cipher.clone());
                self.vaults.retain(|v| v.mount != *mount);
                // Quien estaba adentro vuelve a la carpeta donde está la bóveda.
                let back = cipher.as_deref().and_then(std::path::Path::parent).map(std::path::Path::to_path_buf);
                for p in self.panes_mut() {
                    let inside = matches!(&p.location, Location::Local(d) if d.starts_with(mount));
                    if inside && let Some(b) = &back {
                        p.navigate(Location::Local(b.clone()));
                        out.relist.push(p.id);
                        out.locations = true;
                    }
                }
                out.chrome = true;
            }
            Event::ClipboardExternal { paths, cut } => {
                self.clipboard = Clip {
                    paths: paths.clone(),
                    mode: if *cut { ClipMode::Cut } else { ClipMode::Copy },
                    text: None,
                    external: true,
                    serial: self.clipboard.serial + 1,
                    moving: None,
                    image: None,
                };
                out.chrome = true;
            }
            Event::ClipboardImage { bytes, ext } => {
                self.clipboard = Clip {
                    paths: vec![],
                    mode: ClipMode::Copy,
                    text: None,
                    external: true,
                    serial: self.clipboard.serial + 1,
                    moving: None,
                    image: Some((bytes.clone(), ext.clone())),
                };
                out.chrome = true;
            }
            Event::ConfigError { file, line, message } => {
                let at = line
                    .map(|l| crate::i18n::fill(crate::i18n::tr(", line {l}"), &[("l", &l.to_string())]))
                    .unwrap_or_default();
                self.notice(NoticeLevel::Error, format!("{file:?}{at}: {message}"));
                out.chrome = true;
            }
            Event::Notice { level, text } => {
                self.notice(*level, text.clone());
                out.chrome = true;
            }
            Event::MimeResolved { items } => {
                for p in self.panes_mut() {
                    let mut hit = false;
                    for (path, mime) in items {
                        hit |= p.listing.set_mime(path, mime.clone());
                    }
                    if hit {
                        out.panes.push(p.id);
                    }
                }
            }
            // Los consume la UI o el binario directamente.
            Event::DirSize { .. }
            | Event::ThumbReady { .. }
            | Event::ThumbFailed { .. }
            | Event::FolderImages { .. }
            | Event::Apps { .. }
            | Event::SpawnDone { .. }
            | Event::Preview { .. }
            | Event::ConfigReloaded { .. }
            | Event::Plugin { .. } => {}
        }
        out
    }
}

/// Lo que se vigila: una carpeta local o la papelera unificada.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WatchKey {
    Local(PathBuf),
    Trash,
}

impl WatchKey {
    pub fn location(&self) -> Location {
        match self {
            WatchKey::Local(p) => Location::Local(p.clone()),
            WatchKey::Trash => Location::Trash,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::EntryKind;
    use crate::event::Diff;

    pub(crate) fn entry(path: &str) -> Entry {
        let p = PathBuf::from(path);
        Entry {
            id: EntryId::fresh(),
            name: p.file_name().unwrap().to_owned(),
            hidden: p.file_name().unwrap().to_string_lossy().starts_with('.'),
            path: p,
            kind: EntryKind::File,
            size: Some(1),
            mtime: None,
            mode: 0o644,
            mime: None,
            trash: None,
        }
    }

    fn state() -> State {
        State::new(Location::local("/tmp/x"), Config::default(), Layout::default())
    }

    fn set_entries(p: &mut Pane, es: Vec<Entry>) {
        p.listing.entries = es;
        p.listing.reindex();
    }

    #[test]
    fn tandas_de_otra_generacion_se_descartan() {
        let mut s = state();
        let pane = s.windows[0].pane().id;
        let g = s.windows[0].pane_mut().reset_listing();
        let loc = Location::local("/tmp/x");
        s.apply(&Event::ListChunk {
            pane,
            loc: loc.clone(),
            generation: g - 1,
            entries: vec![entry("/tmp/x/viejo")],
            done: true,
        });
        assert!(s.windows[0].pane().listing.entries.is_empty());
        let a = s.apply(&Event::ListChunk { pane, loc, generation: g, entries: vec![entry("/tmp/x/a")], done: true });
        assert_eq!(a.panes, vec![pane]);
        assert_eq!(s.windows[0].pane().listing.status, ListStatus::Ready);
    }

    #[test]
    fn watcher_durante_el_listado_no_duplica() {
        let mut s = state();
        let pane = s.windows[0].pane().id;
        let loc = Location::local("/tmp/x");
        let g = s.windows[0].pane().listing.generation;
        s.apply(&Event::Changed {
            loc: loc.clone(),
            diff: Diff { added: vec![entry("/tmp/x/a")], ..Default::default() },
        });
        s.apply(&Event::ListChunk { pane, loc, generation: g, entries: vec![entry("/tmp/x/a")], done: true });
        assert_eq!(s.windows[0].pane().listing.entries.len(), 1);
    }

    #[test]
    fn diff_conserva_ids_y_limpia_seleccion() {
        let mut s = state();
        let a = entry("/tmp/x/a");
        let b = entry("/tmp/x/b");
        let (ida, idb) = (a.id, b.id);
        {
            let p = s.windows[0].pane_mut();
            set_entries(p, vec![a, b]);
            p.selection.ids = [ida, idb].into();
        }
        let diff = Diff {
            removed: vec!["/tmp/x/b".into()],
            renamed: vec![("/tmp/x/a".into(), entry("/tmp/x/a2"))],
            added: vec![entry("/tmp/x/c")],
            ..Default::default()
        };
        s.apply(&Event::Changed { loc: Location::local("/tmp/x"), diff });
        let p = s.windows[0].pane();
        assert_eq!(p.listing.entries.len(), 2);
        let a2 = p.listing.by_path(Path::new("/tmp/x/a2")).unwrap();
        assert_eq!(a2.id, ida);
        assert_eq!(p.entry(ida).unwrap().path, PathBuf::from("/tmp/x/a2"));
        assert!(p.selection.ids.contains(&ida));
        assert!(!p.selection.ids.contains(&idb));
    }

    #[test]
    fn muchos_cambios_son_rapidos() {
        let mut s = state();
        let n = 100_000;
        let es: Vec<Entry> = (0..n).map(|i| entry(&format!("/tmp/x/f{i}"))).collect();
        set_entries(s.windows[0].pane_mut(), es);
        let removed: Vec<PathBuf> = (0..5_000).map(|i| PathBuf::from(format!("/tmp/x/f{}", i * 7))).collect();
        let items: Vec<_> = (0..512)
            .map(|i| (PathBuf::from(format!("/tmp/x/f{}", i * 3 + 1)), crate::Mime("text/plain".into())))
            .collect();
        let t = std::time::Instant::now();
        s.apply(&Event::Changed { loc: Location::local("/tmp/x"), diff: Diff { removed, ..Default::default() } });
        s.apply(&Event::MimeResolved { items });
        let ms = t.elapsed().as_millis();
        assert_eq!(s.windows[0].pane().listing.entries.len(), n - 5_000);
        // En debug; en release es ~10 veces menos. Antes del índice esto tardaba ~12 s.
        assert!(ms < 1_500, "apply tardó {ms} ms con 100k entradas");
    }

    #[test]
    fn lo_creado_queda_seleccionado_aunque_llegue_despues() {
        let mut s = state();
        let job = JobId::fresh();
        s.apply(&Event::JobDone {
            job,
            kind: JobKind::Copy,
            result: JobResult::Done { created: vec!["/tmp/x/nuevo".into(), "/otra/cosa".into()] },
        });
        assert_eq!(s.windows[0].pane().pending_select, vec![PathBuf::from("/tmp/x/nuevo")]);
        let n = entry("/tmp/x/nuevo");
        let id = n.id;
        s.apply(&Event::Changed {
            loc: Location::local("/tmp/x"),
            diff: Diff { added: vec![n], ..Default::default() },
        });
        let p = s.windows[0].pane();
        assert!(p.selection.ids.contains(&id));
        assert!(p.pending_select.is_empty());
    }

    #[test]
    fn conflictos_se_apilan_en_su_ventana_y_se_cierran() {
        let mut s = state();
        let w2 = Window::new(Location::local("/"), &s.config, &s.layout);
        let w2id = w2.id;
        s.windows.push(w2);
        let pane = s.windows[0].pane().id;
        s.windows[0].modals.push(Modal::Rename { pane, entry: EntryId(1) });
        let job = JobId::fresh();
        s.apply(&Event::JobStarted(JobView {
            id: job,
            kind: JobKind::Copy,
            origin: Some(w2id),
            done_bytes: 0,
            total_bytes: None,
            done_items: 0,
            total_items: None,
            current: None,
            speed: None,
            waiting: false,
        }));
        let conflict =
            Conflict { src: "/a".into(), dst: "/b".into(), src_entry: None, dst_entry: None, both_dirs: false };
        s.apply(&Event::JobConflict { job, conflict });
        assert!(matches!(s.windows[0].modal(), Some(Modal::Rename { .. })), "no pisa el diálogo del usuario");
        assert!(matches!(s.windows[1].modal(), Some(Modal::Conflict { .. })), "va a la ventana del trabajo");
        s.apply(&Event::JobDone { job, kind: JobKind::Copy, result: JobResult::Cancelled });
        assert!(s.windows[1].modals.is_empty());
    }

    #[test]
    fn contrasena_incorrecta_y_montaje() {
        let mut s = state();
        let dev = DeviceId::fresh();
        let pid = s.windows[0].pane().id;
        s.windows[0].pane_mut().location = Location::Device(dev);
        assert!(s.windows[0].pane().list_command().is_none());
        let fail =
            |err: &str| Event::MountFailed { device: Some(dev), url: None, err: err.into(), needs_password: true };
        s.apply(&fail("cifrado"));
        s.apply(&fail("contraseña incorrecta"));
        assert_eq!(s.windows[0].modals.len(), 1);
        assert!(
            matches!(s.windows[0].modal(), Some(Modal::Password { error: Some(e), .. }) if e == "contraseña incorrecta")
        );
        let a = s.apply(&Event::Mounted { device: Some(dev), url: None, at: "/run/media/u/USB".into() });
        assert_eq!(a.relist, vec![pid]);
        assert!(a.locations);
        assert!(s.windows[0].modals.is_empty());
        assert_eq!(s.windows[0].pane().location, Location::local("/run/media/u/USB"));
        assert!(s.watched().contains(&WatchKey::Local("/run/media/u/USB".into())));
    }

    #[test]
    fn indice_por_ruta_con_colisiones_y_renombres() {
        let mut l = Listing::loading(1);
        for n in ["a", "b", "c"] {
            l.upsert(entry(&format!("/d/{n}")));
        }
        // Una colisión forzada: otra ruta con el hash de `a` apuntando a su propio índice.
        let h = l.by_path.hash(Path::new("/d/a"));
        l.entries.push(entry("/d/z"));
        let iz = l.entries.len() - 1;
        l.by_path.by_hash.insert(h, iz);
        l.by_path.insert(&l.entries, Path::new("/d/a"), 0);
        assert_eq!(l.by_path.get(&l.entries, Path::new("/d/a")), Some(0), "la colisión se resuelve por ruta");
        l.reindex();
        assert_eq!(l.by_path(Path::new("/d/z")).map(|e| e.path.clone()), Some("/d/z".into()));
        l.rename(Path::new("/d/b"), entry("/d/bb"));
        assert!(l.by_path(Path::new("/d/b")).is_none());
        assert!(l.by_path(Path::new("/d/bb")).is_some());
        l.remove_paths(&["/d/a".into()]);
        assert!(l.by_path(Path::new("/d/a")).is_none());
        assert!(l.by_path(Path::new("/d/c")).is_some());
    }

    #[test]
    fn revisiones_distinguen_agregar_mime_y_lo_demas() {
        let mut l = Listing::loading(1);
        l.upsert(entry("/d/a"));
        let r = l.revision();
        l.upsert(entry("/d/b"));
        assert!(l.only_appended_since(r), "agregar al final");
        assert!(l.set_mime(Path::new("/d/a"), Mime("text/plain".into())));
        assert_ne!(l.revision(), r);
        // Con orden por tipo, un MIME nuevo sí mueve entradas viejas: ya no es solo agregar.
        assert!(!l.only_appended_since(r));
        let ro2 = l.order_revision();
        assert!(l.set_mime(Path::new("/d/b"), Mime("text/plain".into())));
        assert_eq!(l.order_revision(), ro2, "un MIME no cambia el orden por nombre");
        let r2 = l.revision();
        l.upsert(entry("/d/a"));
        assert!(!l.only_appended_since(r2), "reemplazar no es agregar");
        assert_ne!(Listing::loading(1).revision(), Listing::loading(1).revision());
    }

    #[test]
    fn filtrar_texto_conserva_el_orden_dado() {
        let mut s = state();
        let p = s.windows[0].pane_mut();
        for n in ["Ábaco.txt", "zeta.txt", "abc", "xyz", "árbol"] {
            p.listing.upsert(entry(&format!("/tmp/x/{n}")));
        }
        let orden: Vec<usize> = vec![4, 3, 2, 1, 0];
        p.filter.pattern = "AB".into();
        // Las que contienen «ab» plegado (con acento o no), en el orden de entrada.
        assert_eq!(p.filter_pattern(orden.clone()), vec![2, 0]);
        p.filter.pattern = "ár".into();
        assert_eq!(p.filter_pattern(orden.clone()), vec![4]);
        p.filter.pattern.clear();
        assert_eq!(p.filter_pattern(orden.clone()), orden);
        p.filter.pattern = "t".into();
        let mut v = p.visible_unsorted();
        v.sort();
        assert_eq!(v, vec![0, 1]);
    }

    #[test]
    fn vigilancia_perdida_lleva_al_ancestro_o_relista() {
        let mut s = State::new(Location::local("/tmp/x/sub"), Config::default(), Layout::default());
        let r = s.apply(&Event::WatchLost { loc: Location::local("/tmp/x/sub"), fallback: "/tmp/x".into() });
        assert!(r.locations);
        assert_eq!(r.relist, vec![s.windows[0].pane().id]);
        assert_eq!(s.windows[0].pane().location, Location::local("/tmp/x"));
        assert_eq!(s.windows[0].pane().history.back, vec![Location::local("/tmp/x/sub")]);
        // Si la carpeta volvió a existir, se queda y vuelve a listar.
        let r = s.apply(&Event::WatchLost { loc: Location::local("/tmp/x"), fallback: "/tmp/x".into() });
        assert_eq!(r.relist.len(), 1);
        assert_eq!(s.windows[0].pane().location, Location::local("/tmp/x"));
        // Otra carpeta: no toca nada.
        let r = s.apply(&Event::WatchLost { loc: Location::local("/otra"), fallback: "/".into() });
        assert!(r.relist.is_empty() && !r.locations);
    }

    #[test]
    fn rescan_conserva_seleccion() {
        let mut s = state();
        let a = entry("/tmp/x/a");
        let id = a.id;
        {
            let p = s.windows[0].pane_mut();
            set_entries(p, vec![a]);
            p.selection.ids.insert(id);
        }
        let r = s.apply(&Event::Changed {
            loc: Location::local("/tmp/x"),
            diff: Diff { rescan: true, ..Default::default() },
        });
        let pane = r.relist[0];
        let g = s.windows[0].pane().listing.generation;
        let again = entry("/tmp/x/a");
        let new_id = again.id;
        s.apply(&Event::ListChunk {
            pane,
            loc: Location::local("/tmp/x"),
            generation: g,
            entries: vec![again],
            done: true,
        });
        assert!(s.windows[0].pane().selection.ids.contains(&new_id));
    }

    #[test]
    fn portapapeles_externo_no_se_republica() {
        let mut s = state();
        s.clipboard.set_files(vec!["/a".into()], ClipMode::Copy);
        assert!(!s.clipboard.external);
        let serial = s.clipboard.serial;
        s.apply(&Event::ClipboardExternal { paths: vec!["/b".into()], cut: true });
        assert!(s.clipboard.external);
        assert_eq!(s.clipboard.mode, ClipMode::Cut);
        assert!(s.clipboard.serial > serial);
    }

    #[test]
    fn orden_visible_respeta_ocultos_y_filtro() {
        let mut s = state();
        let p = s.windows[0].pane_mut();
        set_entries(p, vec![entry("/tmp/x/b10"), entry("/tmp/x/.oculto"), entry("/tmp/x/b2"), entry("/tmp/x/zeta")]);
        let names = |p: &Pane| {
            p.visible_order().iter().map(|&i| p.listing.entries[i].name_lossy().into_owned()).collect::<Vec<_>>()
        };
        assert_eq!(names(p), ["b2", "b10", "zeta"]);
        p.filter.pattern = "B".into();
        assert_eq!(names(p), ["b2", "b10"]);
        p.filter.pattern.clear();
        p.filter.show_hidden = true;
        assert_eq!(names(p), [".oculto", "b2", "b10", "zeta"]);
    }

    #[test]
    fn estado_se_serializa() {
        let mut s = state();
        set_entries(s.windows[0].pane_mut(), vec![entry("/tmp/x/a")]);
        let t = toml::to_string(&s).expect("el estado debe poder guardarse como fixture");
        let mut back: State = toml::from_str(&t).unwrap();
        back.reindex();
        assert_eq!(back.windows.len(), 1);
        assert!(back.windows[0].pane().listing.by_path(Path::new("/tmp/x/a")).is_some());
    }
}
