//! # nido-config
//!
//! Carga `~/.config/nido/{config,keymap,menus,layout,theme}.toml` sobre los valores por
//! defecto, los valida con **número de línea**, y los vuelve a cargar cuando cambian.
//!
//! Reglas:
//! - Un archivo con errores **nunca** tumba la app: [`reload`] devuelve el problema (archivo,
//!   línea, mensaje), `current` queda con la última versión válida, y **el binario** lo
//!   convierte en un único `Event::ConfigError`.
//! - Recarga en caliente: el [`Watcher`] usa inotify sobre la carpeta (los editores guardan con
//!   rename), con debounce de ~50 ms, y solo manda `Event::ConfigReloaded { file }` ("cambió en
//!   disco"); no parsea ni reporta errores él mismo.
//! - El keymap se guarda en capas ([`KeymapLayers`]): recargar `keymap.toml` cambia la capa del
//!   usuario y no toca la de plugins.
//! - `$XDG_CONFIG_HOME/nido`, o `~/.config/nido`.
//!
//! **Ola 0:** firmas congeladas. W1-8 implementa.

use nido_core::config::{BindError, KeymapFile};
use nido_core::config::{Config, Keymap, Layout, Menus};
use nido_core::event::{ConfigFile, EventSink};
use nido_theme::Theme;
use std::path::{Path, PathBuf};

/// Un problema en un archivo de configuración.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{}{}: {message}", file.display(), line.map(|l| format!(":{l}")).unwrap_or_default())]
pub struct ConfigProblem {
    pub file: PathBuf,
    pub kind: ConfigFile,
    pub line: Option<u32>,
    pub message: String,
}

/// Las capas del keymap que salen de archivos. La de plugins la aporta `nido-lua`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeymapLayers {
    pub user: Keymap,
    pub defaults: Keymap,
    pub unbind: Vec<String>,
}

impl KeymapLayers {
    /// Resuelve `keymap.toml` del usuario sobre los defaults compilados. Si el usuario puso
    /// `inherit_defaults = false`, la capa de defaults queda vacía.
    pub fn from_files(_user: &KeymapFile, _defaults: &KeymapFile) -> (KeymapLayers, Vec<BindError>) {
        todo!("W1-8")
    }

    /// El keymap efectivo con la capa de plugins en el medio.
    pub fn combined(&self, plugins: Keymap) -> Keymap {
        Keymap::layered(self.user.clone(), plugins, self.defaults.clone(), &self.unbind)
    }
}

/// Toda la configuración efectiva.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    pub config: Config,
    pub keymap: KeymapLayers,
    pub menus: Menus,
    pub layout: Layout,
    pub theme: Theme,
}

/// La carpeta de configuración.
pub fn config_dir() -> PathBuf {
    todo!("W1-8")
}

/// Carga todo desde `dir`. Siempre devuelve algo usable: lo que falla queda en defaults y se
/// reporta en el vector de problemas.
pub fn load(_dir: &Path) -> (Loaded, Vec<ConfigProblem>) {
    todo!("W1-8")
}

/// Vuelve a cargar un solo archivo. Si tiene errores, `current` queda igual.
pub fn reload(_dir: &Path, _which: ConfigFile, _current: &mut Loaded) -> Result<(), ConfigProblem> {
    todo!("W1-8")
}

/// Vigila `dir` (y `dir/plugins/*/init.lua`) y manda `Event::ConfigReloaded` por `out` cuando
/// un archivo cambia. Se detiene al soltar el valor devuelto.
pub struct Watcher {
    _private: (),
}

impl Watcher {
    pub fn start(_dir: &Path, _out: EventSink) -> std::io::Result<Watcher> {
        todo!("W1-8")
    }
}

/// Escribe en `dir` copias comentadas de los defaults que todavía no existan (`nido config init`).
pub fn write_examples(_dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    todo!("W1-8")
}
