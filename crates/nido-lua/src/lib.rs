//! # nido-lua
//!
//! Host de plugins Lua (LuaJIT, con `mlua`). La API v1 está en `docs/lua-api.md`; es un
//! contrato con los usuarios y no cambia sin RFC.
//!
//! Reglas:
//! - Cada plugin es `~/.config/nido/plugins/<nombre>/init.lua`, en su propio entorno: no ve las
//!   variables de otros plugins.
//! - Sin `os.execute`, `io.popen`, `loadlib` ni `require` de C: los procesos se lanzan con
//!   `nido.cmd.run` (sin shell, asíncrono: un `Command::Spawn` cuyo `SpawnDone` vuelve por
//!   [`Host::on_event`]) y se lee con `nido.fs.*` (solo lectura).
//! - Todo corre en el hilo de la UI. Una llamada que pasa `config.plugins.call_timeout_ms` se
//!   corta con un error (hook de instrucciones de LuaJIT). Un plugin que falla se desactiva con
//!   un aviso; **la app sigue**.
//! - Los plugins no dibujan píxeles: devuelven datos (`PreviewContent`, valores de columna) y
//!   `nido-ui` los pinta.
//! - `nido.run(acción)` no ejecuta en el momento (el `Registry` puede estar en medio de otra
//!   acción): encola, y el binario despacha la cola con [`Host::drain_actions`] después.
//!
//! **Ola 0:** firmas congeladas. W2-7 implementa.

use nido_core::action::{ActionArgs, ActionId, Registry};
use nido_core::command::CommandSink;
use nido_core::config::{Keymap, MenuItem};
use nido_core::entry::Entry;
use nido_core::event::{Event, EventSink, PreviewContent};
use nido_core::ids::{ColumnId, JobId, PluginId, ReplyId, WindowId};
use nido_core::location::Location;
use nido_core::state::{JobKind, MenuContext, State};
use std::path::{Path, PathBuf};

/// Un plugin cargado, para la lista de `nido plugins` y la ventana de ajustes.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginInfo {
    pub id: PluginId,
    pub path: PathBuf,
    pub enabled: bool,
    pub error: Option<String>,
}

/// Una columna registrada por un plugin.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginColumn {
    pub id: ColumnId,
    pub title: String,
    pub width: f32,
}

/// Lo que un plugin agregó a los menús.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginMenuItem {
    pub context: MenuContext,
    pub item: MenuItem,
}

/// Lo que se les avisa a los plugins con `nido.on(...)`. Los calcula el binario comparando el
/// estado antes y después de cada acción o evento (cosas como "cambió de carpeta" las causan
/// acciones, no eventos de servicios).
#[derive(Clone, Debug, PartialEq)]
pub enum HostEvent {
    Startup,
    DirChanged { window: WindowId, location: Location },
    SelectionChanged { window: WindowId, count: usize },
    JobDone { job: JobId, kind: JobKind, ok: bool, created: Vec<PathBuf> },
    ConfigReloaded { file: String },
}

pub struct Host {
    _private: (),
}

impl Host {
    /// Crea el intérprete y carga los plugins de `dir` que no estén en `disabled`. Registra
    /// sus acciones en `registry`. `cmd` es para `nido.cmd.run` y lo demás que mande comandos;
    /// `out` para avisos y `Event::Preview` de previews que tardan.
    pub fn load(
        _dir: &Path,
        _disabled: &[String],
        _timeout_ms: u32,
        _registry: &mut Registry,
        _cmd: CommandSink,
        _out: EventSink,
    ) -> Host {
        todo!("W2-7")
    }

    pub fn plugins(&self) -> Vec<PluginInfo> {
        todo!("W2-7")
    }

    /// Los atajos de todos los plugins (`nido.keymap.bind`), como una capa aparte. El binario
    /// la combina con `Keymap::layered(usuario, plugins, defaults, unbind)`.
    pub fn keybinds(&self) -> Keymap {
        todo!("W2-7")
    }

    /// Recarga un plugin (al guardar su `init.lua`). Después hay que volver a pedir
    /// `keybinds()`.
    pub fn reload(&mut self, _id: &PluginId, _registry: &mut Registry) {
        todo!("W2-7")
    }

    /// Avisa a los plugins (`nido.on`).
    pub fn emit(&mut self, _ev: &HostEvent, _state: &State) {
        todo!("W2-7")
    }

    /// Eventos que pueden ser para el host: `SpawnDone` de un `nido.cmd.run`, `Plugin`.
    /// Devuelve si era suyo.
    pub fn on_event(&mut self, _ev: &Event) -> bool {
        todo!("W2-7")
    }

    /// Las acciones que los plugins pidieron con `nido.run`, en orden. El binario las
    /// despacha fuera de cualquier otra acción.
    pub fn drain_actions(&mut self) -> Vec<(WindowId, ActionId, ActionArgs)> {
        todo!("W2-7")
    }

    pub fn columns(&self) -> Vec<PluginColumn> {
        todo!("W2-7")
    }

    /// El valor de una columna de plugin para una entrada. Se cachea por `(columna, path, mtime)`.
    pub fn column_value(&mut self, _col: &ColumnId, _e: &Entry) -> Option<String> {
        todo!("W2-7")
    }

    pub fn menu_items(&self) -> Vec<PluginMenuItem> {
        todo!("W2-7")
    }

    /// Un preview de plugin. `None` si ningún plugin lo registró para este MIME (el binario
    /// usa el integrado). Puede devolver `PreviewContent::Pending`: el contenido llega después
    /// por `out` como `Event::Preview { reply }`.
    pub fn preview(&mut self, _reply: ReplyId, _path: &Path, _mime: &str, _w: u32, _h: u32) -> Option<PreviewContent> {
        todo!("W2-7")
    }
}
