//! Comandos: lo que el núcleo pide a los servicios. Cada servicio responde con
//! [`Event`](crate::event::Event)s a través de un [`EventSink`](crate::event::EventSink).
//!
//! Los comandos son datos y no esperan respuesta: el que manda sigue de largo, y el resultado
//! llega después como evento. Ningún servicio bloquea el hilo de la UI.
//!
//! ## Quién atiende qué
//!
//! | Comandos | Lo atiende |
//! |---|---|
//! | `List`, `Search`, `Watch`, `Unwatch`, `DirSize` de ubicaciones locales | `nido-fs` |
//! | `List`, `Watch`, `Unwatch` de `Location::Trash`; `Job` con `spec.is_trash_job()` | `nido-trash` (va antes que `nido-fs` en el `Router`) |
//! | `Job` del resto | `nido-ops` |
//! | `JobAnswer`, `CancelJob`, `Undo` | el servicio que recibió ese `Job` (lo recuerda el [`Router`](crate::Router)) |
//! | `Thumb`, `ThumbsVisible`, `FolderImages` | `nido-thumbs` |
//! | `Open`, `QueryApps`, `SetDefaultApp`, `ResolveMime`, `OpenTerminal`, `Spawn` | `nido-open` |
//! | `RefreshDevices`, `Mount`, `Unlock`, `Unmount`, `Eject`, `Connect` | `nido-devices` |
//! | `Preview`, `Plugin` | **el binario**, antes del `Router`: integrados primero, después `nido-lua` |
//!
//! Los `activation_token` los llena el binario con `nido-wl` justo antes de enrutar; las
//! acciones los mandan en `None`.

use crate::ids::{AppId, DeviceId, JobId, PaneId, PluginId, ReplyId, WindowId};
use crate::location::Location;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Command {
    // ---- nido-fs (y nido-trash para Location::Trash) ----
    /// Listar una ubicación. La respuesta llega en `Event::ListChunk` en tandas de unas 512
    /// entradas (la última con `done: true`) o en `Event::ListError`. Un `List` nuevo para el
    /// mismo panel cancela el anterior. `generation` se devuelve tal cual en cada tanda.
    ///
    /// Orden garantizado: el servicio empieza a vigilar la carpeta (si hay `Watch`) **antes**
    /// de leerla, así que un cambio durante el listado puede llegar duplicado pero nunca se
    /// pierde; `State::apply` deduplica por ruta.
    List {
        pane: PaneId,
        loc: Location,
        show_hidden: bool,
        generation: u64,
    },
    /// Vigilar cambios. Llega `Event::Changed`. **Sin conteo de referencias:** el binario
    /// calcula el conjunto de ubicaciones a vigilar con [`State::watched`](crate::State::watched)
    /// después de cada cambio y manda `Watch`/`Unwatch` solo por las diferencias.
    Watch {
        loc: Location,
    },
    Unwatch {
        loc: Location,
    },
    /// Calcular el tamaño total de unas carpetas (panel de propiedades). → `Event::DirSize`.
    DirSize {
        reply: ReplyId,
        paths: Vec<PathBuf>,
    },
    /// Buscar por nombre bajo una carpeta. → `Event::ListChunk` con el `pane` indicado.
    Search {
        pane: PaneId,
        root: PathBuf,
        query: String,
        show_hidden: bool,
        generation: u64,
    },

    // ---- trabajos: nido-ops / nido-trash ----
    /// Un trabajo en segundo plano. Llega `JobStarted`, luego `JobProgress`… y `JobDone`.
    /// `origin` es la ventana que lo pidió: ahí se abren sus diálogos de conflicto.
    Job {
        id: JobId,
        spec: JobSpec,
        origin: Option<WindowId>,
    },
    /// Responder a un `Event::JobConflict`.
    JobAnswer {
        job: JobId,
        answer: ConflictAnswer,
        apply_to_all: bool,
    },
    CancelJob(JobId),
    /// Deshacer un trabajo que avisó `Event::UndoPushed`. El deshacer corre como un trabajo
    /// nuevo (con su propio `JobStarted`/`JobDone`) del mismo servicio.
    Undo(JobId),

    // ---- nido-thumbs ----
    /// Pedir una miniatura de `size` píxeles físicos (lado mayor). → `Event::ThumbReady` o
    /// `Event::ThumbFailed`.
    Thumb {
        path: PathBuf,
        size: u32,
        mtime: Option<SystemTime>,
        /// La que se está mirando (la vista previa): pasa antes que todo y no se descarta
        /// aunque no esté en lo visible. Solo vale la última urgente.
        urgent: bool,
    },
    /// Lo que está visible ahora: se priorizan estas y se descartan las pendientes que ya no
    /// están en la lista.
    ThumbsVisible {
        paths: Vec<PathBuf>,
    },
    /// Las imágenes más recientes de una carpeta, para apilarlas en su icono. →
    /// `Event::FolderImages`.
    FolderImages {
        dir: PathBuf,
    },

    // ---- nido-open ----
    /// Abrir con la app por defecto o con una concreta.
    Open {
        paths: Vec<PathBuf>,
        with: Option<AppId>,
        activation_token: Option<String>,
    },
    /// Apps que abren un MIME, para "abrir con". `mime = "*"` = todas las apps instaladas
    /// ("Otra aplicación…"). → `Event::Apps`.
    QueryApps {
        reply: ReplyId,
        mime: String,
    },
    /// Fijar la app por defecto de un MIME (escribe `mimeapps.list`).
    SetDefaultApp {
        mime: String,
        app: AppId,
    },
    /// Completar el MIME de estas rutas. `deep = false`: solo por nombre (glob), sin abrir el
    /// archivo; el binario lo manda por cada `ListChunk`, empezando por las filas visibles.
    /// `deep = true`: por contenido (magic), para lo que el glob no resolvió o cuando se
    /// necesita seguro (abrir, previews). → `Event::MimeResolved`.
    ResolveMime {
        paths: Vec<PathBuf>,
        deep: bool,
    },
    /// Abrir una terminal en una carpeta (la terminal sale de `config.toml`).
    OpenTerminal {
        dir: PathBuf,
        activation_token: Option<String>,
    },
    /// Ejecutar un programa sin shell. Si `reply` es `Some`, al terminar llega
    /// `Event::SpawnDone` con la salida (así lo usan los plugins).
    Spawn {
        argv: Vec<String>,
        cwd: Option<PathBuf>,
        reply: Option<ReplyId>,
        activation_token: Option<String>,
    },

    // ---- nido-devices ----
    /// Volver a leer la lista. Llega `Event::DevicesChanged` (también llega sola al enchufar).
    RefreshDevices,
    Mount(DeviceId),
    /// Desbloquear un disco cifrado (LUKS) y montarlo.
    Unlock {
        device: DeviceId,
        passphrase: Secret,
    },
    Unmount(DeviceId),
    Eject(DeviceId),
    /// Conectar a una dirección de red (`smb://…`). → `Event::Mounted` o `Event::MountFailed`.
    /// Volver a leer toda la configuración (`win.reload_config`). Lo atiende el binario.
    ReloadConfig,
    Connect {
        url: String,
    },
    /// Crear una bóveda cifrada (`gocryptfs -init`) en la carpeta nueva `cipher` y abrirla.
    VaultCreate {
        cipher: PathBuf,
        passphrase: Secret,
    },
    /// Abrir (montar) la bóveda `cipher`. Llega `Event::VaultOpened` o `Event::VaultFailed`.
    VaultOpen {
        cipher: PathBuf,
        passphrase: Secret,
    },
    /// Cerrar (desmontar) una bóveda abierta en `mount`.
    VaultClose {
        mount: PathBuf,
    },

    // ---- los atiende el binario ----
    /// Pedir un preview para el panel de vista previa. → `Event::Preview` (puede llegar primero
    /// `PreviewContent::Pending` y después el contenido, con el mismo `reply`).
    Preview {
        reply: ReplyId,
        path: PathBuf,
        mime: Option<String>,
        width: u32,
        height: u32,
    },
    /// Mensaje para un plugin concreto (lo procesa `nido-lua`).
    Plugin {
        plugin: PluginId,
        name: String,
        payload: toml::Value,
    },
}

/// Texto secreto (contraseñas). No se imprime en `Debug` ni se serializa.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

impl Serialize for Secret {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str("")
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let _ = String::deserialize(d)?;
        Ok(Secret::default())
    }
}

/// Qué hacer en un trabajo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobSpec {
    /// Copiar `sources` dentro de la carpeta `dest`.
    Copy {
        sources: Vec<PathBuf>,
        dest: PathBuf,
    },
    /// Mover `sources` dentro de `dest`. En el mismo sistema de archivos es un `rename`.
    Move {
        sources: Vec<PathBuf>,
        dest: PathBuf,
    },
    /// Crear enlaces simbólicos a `sources` dentro de `dest`.
    Link {
        sources: Vec<PathBuf>,
        dest: PathBuf,
    },
    /// A la papelera (`nido-trash`).
    Trash {
        paths: Vec<PathBuf>,
    },
    /// Restaurar de la papelera a su lugar original. `items` son rutas dentro de
    /// `…/Trash/files/` (las que trae `Entry::path` en `Location::Trash`).
    Restore {
        items: Vec<PathBuf>,
    },
    /// Borrar para siempre elementos de la papelera (con su `.trashinfo`).
    DeleteFromTrash {
        items: Vec<PathBuf>,
    },
    EmptyTrash,
    /// Borrar para siempre. Para lo que está en la papelera se usa `DeleteFromTrash`.
    Delete {
        paths: Vec<PathBuf>,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    /// Renombrar varios a la vez (renombrado en lote).
    RenameMany {
        pairs: Vec<(PathBuf, PathBuf)>,
    },
    Mkdir {
        path: PathBuf,
    },
    /// Crear un archivo vacío (o copiar una plantilla de `~/Plantillas`).
    Touch {
        path: PathBuf,
        template: Option<PathBuf>,
    },
    /// Extraer con `bsdtar` dentro de `dest`.
    Extract {
        archive: PathBuf,
        dest: PathBuf,
    },
    /// Comprimir con `bsdtar`; el formato sale de la extensión de `dest`.
    Compress {
        sources: Vec<PathBuf>,
        dest: PathBuf,
    },
    /// Cambiar permisos (panel de propiedades).
    Chmod {
        paths: Vec<PathBuf>,
        mode: u32,
        recursive: bool,
    },
    /// Descargar una URL (algo soltado desde un navegador) dentro de `dest`. El nombre sale de
    /// la URL o de `Content-Disposition`. Lo hace `nido-ops` con `curl` (sin shell).
    Download {
        url: String,
        dest: PathBuf,
    },
    /// Ocultar (`hide`) o volver a mostrar `paths` anotándolos en el `.hidden` de su carpeta,
    /// como Nautilus y Dolphin. No renombra nada.
    SetHidden {
        paths: Vec<PathBuf>,
        hide: bool,
    },
    /// Escribir bytes soltados (una imagen arrastrada desde otra app) como `dest/name`.
    WriteData {
        bytes: Arc<[u8]>,
        name: String,
        dest: PathBuf,
    },
}

impl JobSpec {
    /// Qué servicio lo procesa: los de papelera van a `nido-trash`, el resto a `nido-ops`.
    pub fn is_trash_job(&self) -> bool {
        matches!(
            self,
            JobSpec::Trash { .. } | JobSpec::Restore { .. } | JobSpec::DeleteFromTrash { .. } | JobSpec::EmptyTrash
        )
    }
}

/// Respuesta a un conflicto (el destino ya existe).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConflictAnswer {
    Replace,
    Skip,
    /// Usar este nombre en vez del original.
    RenameTo(String),
    /// Elegir un nombre libre automáticamente: `foto (2).jpg`.
    KeepBoth,
    /// Fusionar carpetas (solo cuando los dos son carpetas).
    Merge,
    /// Cancelar el trabajo entero.
    Cancel,
}

/// Algo a donde mandar comandos. Lo crea el binario (normalmente sobre un `calloop::channel`)
/// y se pasa a las acciones por [`Ctx`](crate::action::Ctx). Clonarlo es barato.
#[derive(Clone)]
pub struct CommandSink(Arc<dyn Fn(Command) + Send + Sync>);

impl CommandSink {
    pub fn new(f: impl Fn(Command) + Send + Sync + 'static) -> Self {
        CommandSink(Arc::new(f))
    }

    pub fn send(&self, c: Command) {
        (self.0)(c)
    }

    /// Un sumidero que guarda todo en un vector compartido. Para tests.
    pub fn collecting() -> (Self, Arc<std::sync::Mutex<Vec<Command>>>) {
        let v = Arc::new(std::sync::Mutex::new(Vec::new()));
        let w = v.clone();
        (CommandSink::new(move |c| w.lock().unwrap_or_else(|e| e.into_inner()).push(c)), v)
    }
}

impl std::fmt::Debug for CommandSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CommandSink")
    }
}
