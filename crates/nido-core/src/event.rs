//! Eventos: lo que los servicios devuelven. El binario los aplica al estado con
//! [`State::apply`](crate::state::State::apply) en el hilo de la UI.

use crate::entry::{Entry, Mime};
use crate::error::FsError;
use crate::ids::{AppId, DeviceId, EntryId, JobId, PaneId, PluginId, ReplyId};
use crate::image::SharedImage;
use crate::location::Location;
use crate::state::{Device, JobKind, JobView};
use std::path::PathBuf;
use std::sync::Arc;

// Los eventos se mueven una vez por un canal; el tamaño no importa.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    // ---- nido-fs ----
    /// Una tanda del listado. Las tandas llegan en orden; `done` marca la última. `generation`
    /// identifica al `Command::List` que la produjo: el estado descarta tandas de listados
    /// viejos.
    ListChunk {
        pane: PaneId,
        loc: Location,
        generation: u64,
        entries: Vec<Entry>,
        done: bool,
    },
    ListError {
        pane: PaneId,
        loc: Location,
        err: FsError,
    },
    /// Cambios en una ubicación vigilada.
    Changed {
        loc: Location,
        diff: Diff,
    },
    /// El kernel dejó de vigilar `loc` (se renombró, se borró o se desmontó). `fallback` es la
    /// carpeta existente más cercana: `loc` mismo si volvió a existir, si no su ancestro. Los
    /// paneles ahí vuelven a listar `fallback`, y quien lleva la cuenta de lo vigilado debe
    /// olvidar `loc` para pedir otra vez su `Watch`.
    WatchLost {
        loc: Location,
        fallback: PathBuf,
    },
    DirSize {
        reply: ReplyId,
        bytes: u64,
        files: u64,
        dirs: u64,
        done: bool,
    },

    // ---- trabajos ----
    JobStarted(JobView),
    JobProgress(JobView),
    JobConflict {
        job: JobId,
        conflict: Conflict,
    },
    /// `kind` viaja aquí porque `State::apply` quita el `JobView` al recibir este evento.
    JobDone {
        job: JobId,
        kind: JobKind,
        result: JobResult,
    },
    /// Un trabajo terminado se puede deshacer con `Command::Undo(job)`. `label` es lo que
    /// muestra el menú ("Deshacer: mover 3 elementos").
    UndoPushed {
        job: JobId,
        label: String,
    },
    /// Ya no se puede deshacer (el servicio descartó su diario, p. ej. por límite).
    UndoDropped {
        job: JobId,
    },

    // ---- nido-thumbs ----
    ThumbReady {
        path: PathBuf,
        size: u32,
        image: SharedImage,
    },
    ThumbFailed {
        path: PathBuf,
    },
    /// Las imágenes más recientes de `dir` (la más nueva primero; vacío si no tiene).
    FolderImages {
        dir: PathBuf,
        images: Vec<PathBuf>,
    },

    // ---- nido-open ----
    Apps {
        reply: ReplyId,
        apps: Vec<AppInfo>,
        default: Option<AppId>,
    },
    MimeResolved {
        items: Vec<(PathBuf, Mime)>,
    },

    // ---- nido-devices ----
    DevicesChanged(Vec<Device>),
    /// Algo se montó: un dispositivo o una dirección de red. `at` es el punto de montaje.
    Mounted {
        device: Option<DeviceId>,
        url: Option<String>,
        at: PathBuf,
    },
    /// `needs_password`: es un disco cifrado y falta (o era incorrecta) la contraseña.
    MountFailed {
        device: Option<DeviceId>,
        url: Option<String>,
        err: String,
        needs_password: bool,
    },

    /// La bóveda `cipher` quedó abierta (descifrada) en `mount`.
    VaultOpened {
        cipher: PathBuf,
        mount: PathBuf,
    },
    /// No se pudo crear o abrir. `wrong_password`: la contraseña no era.
    VaultFailed {
        cipher: PathBuf,
        err: String,
        wrong_password: bool,
    },
    VaultClosed {
        mount: PathBuf,
    },

    // ---- plataforma (los genera el binario a partir de nido-wl) ----
    /// Otra app puso archivos en el portapapeles del sistema (o lo vació: `paths` vacío).
    ClipboardExternal {
        paths: Vec<PathBuf>,
        cut: bool,
    },
    /// Otra app copió una imagen (no un archivo, p. ej. «Copiar imagen» del navegador):
    /// pegar la guarda como archivo nuevo con extensión `ext`.
    ClipboardImage {
        bytes: Arc<[u8]>,
        ext: String,
    },

    // ---- general ----
    SpawnDone {
        reply: ReplyId,
        status: Option<i32>,
        stdout: String,
        stderr: String,
    },
    Preview {
        reply: ReplyId,
        content: PreviewContent,
    },
    /// Un archivo de configuración cambió en disco. Lo manda el `Watcher` de `nido-config`; el
    /// binario recarga y, si falla, manda él mismo `ConfigError` (un solo aviso por error).
    ConfigReloaded {
        file: ConfigFile,
    },
    /// Un archivo de configuración tiene un error; se sigue usando el último válido.
    ConfigError {
        file: ConfigFile,
        line: Option<u32>,
        message: String,
    },
    /// Algo que el usuario debe ver como aviso (no bloqueante).
    Notice {
        level: NoticeLevel,
        text: String,
    },
    Plugin {
        plugin: PluginId,
        name: String,
        payload: toml::Value,
    },
}

/// Cambios del watcher. `modified` y `renamed` conservan el id de la entrada que reemplazan
/// (se busca por `path`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Diff {
    pub added: Vec<Entry>,
    pub removed: Vec<PathBuf>,
    pub modified: Vec<Entry>,
    /// `(de, a)`: se conserva la selección y el id.
    pub renamed: Vec<(PathBuf, Entry)>,
    /// Hubo tantos cambios que conviene volver a listar entero.
    pub rescan: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub src_entry: Option<Entry>,
    pub dst_entry: Option<Entry>,
    /// Si los dos son carpetas (se puede ofrecer "fusionar").
    pub both_dirs: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobResult {
    /// Terminó. `created` son las rutas nuevas: se seleccionan en los paneles que muestran su
    /// carpeta (`Pane::pending_select`).
    Done {
        created: Vec<PathBuf>,
    },
    Cancelled,
    /// Terminó con errores en algunos elementos.
    Partial {
        created: Vec<PathBuf>,
        failed: Vec<(PathBuf, FsError)>,
    },
    Failed(FsError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppInfo {
    pub id: AppId,
    pub name: String,
    pub icon: Option<String>,
    /// La línea `Exec=` sin expandir.
    pub exec: String,
}

/// Lo que puede mostrar el panel de vista previa. Los plugins devuelven esto; **nunca**
/// dibujan píxeles ellos mismos.
#[derive(Clone, Debug, PartialEq)]
pub enum PreviewContent {
    Empty,
    /// Se está preparando; llegará otro `Event::Preview` con el mismo `reply`.
    Pending,
    Text {
        text: Arc<str>,
        language: Option<String>,
    },
    Image(SharedImage),
    /// Una imagen en disco; la carga el binario (con la caché de `nido-thumbs`).
    ImagePath(PathBuf),
    /// Filas `clave: valor` (metadatos, EXIF, contenido de un archivo comprimido).
    Table {
        rows: Vec<(String, String)>,
    },
    /// Lista de entradas (preview de una carpeta).
    Entries(Vec<Entry>),
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigFile {
    Config,
    Keymap,
    Menus,
    Layout,
    Theme,
    Plugin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

/// A dónde mandan eventos los servicios. Lo crea el binario (normalmente sobre un
/// `calloop::channel::Sender`, que despierta al bucle principal).
#[derive(Clone)]
pub struct EventSink(Arc<dyn Fn(Event) + Send + Sync>);

impl EventSink {
    pub fn new(f: impl Fn(Event) + Send + Sync + 'static) -> Self {
        EventSink(Arc::new(f))
    }

    pub fn send(&self, e: Event) {
        (self.0)(e)
    }

    /// Un sumidero que guarda todo en un vector compartido. Para tests.
    pub fn collecting() -> (Self, Arc<std::sync::Mutex<Vec<Event>>>) {
        let v = Arc::new(std::sync::Mutex::new(Vec::new()));
        let w = v.clone();
        (EventSink::new(move |e| w.lock().unwrap_or_else(|e| e.into_inner()).push(e)), v)
    }
}

impl std::fmt::Debug for EventSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EventSink")
    }
}

/// Para que una entrada vieja (por path) conserve su id en un `Diff`.
pub fn keep_id(old: Option<EntryId>, mut new: Entry) -> Entry {
    if let Some(id) = old {
        new.id = id;
    }
    new
}
