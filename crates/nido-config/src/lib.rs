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
//! Cada archivo se valida entero: con cualquier problema se rechaza completo (ver `validate`).

mod validate;
mod watcher;

use nido_core::config::{BindError, KeymapFile};
use nido_core::config::{Config, Keymap, Layout, Menus};
use nido_core::event::ConfigFile;
use nido_theme::Theme;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub use watcher::{DEBOUNCE, Watcher, on_replaced};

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
    pub fn from_files(user: &KeymapFile, defaults: &KeymapFile) -> (KeymapLayers, Vec<BindError>) {
        let (user_km, mut errs) = Keymap::resolve(user);
        let defaults_km = if user.inherit_defaults == Some(false) {
            Keymap::default()
        } else {
            let (km, e) = Keymap::resolve(defaults);
            errs.extend(e);
            km
        };
        (KeymapLayers { user: user_km, defaults: defaults_km, unbind: user.unbind.clone() }, errs)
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

impl Default for Loaded {
    /// Solo los defaults compilados.
    fn default() -> Self {
        Loaded {
            config: Config::default(),
            keymap: validate::layers_from(None),
            menus: Menus::default(),
            layout: Layout::default(),
            theme: Theme::default(),
        }
    }
}

/// La carpeta de configuración: `$XDG_CONFIG_HOME/nido` o `~/.config/nido`.
pub fn config_dir() -> PathBuf {
    config_dir_from(std::env::var_os("XDG_CONFIG_HOME"), std::env::var_os("HOME"))
}

/// Lo mismo que [`config_dir`] con las variables dadas (para probarlo sin tocar el entorno).
/// Una `XDG_CONFIG_HOME` vacía o relativa se ignora, como pide la especificación XDG.
pub fn config_dir_from(xdg_config_home: Option<OsString>, home: Option<OsString>) -> PathBuf {
    if let Some(x) = xdg_config_home.map(PathBuf::from)
        && x.is_absolute()
    {
        return x.join("nido");
    }
    match home {
        Some(h) if !h.is_empty() => PathBuf::from(h).join(".config").join("nido"),
        _ => PathBuf::from(".config").join("nido"),
    }
}

/// Lee y valida un archivo. `Ok(None)` = no existe (se usan los defaults).
fn load_one<T>(
    dir: &Path,
    kind: ConfigFile,
    check: impl FnOnce(&mut validate::Source) -> Result<T, Vec<ConfigProblem>>,
) -> Result<Option<T>, Vec<ConfigProblem>> {
    match validate::Source::read(dir, kind) {
        Ok(Some(mut src)) => check(&mut src).map(Some),
        Ok(None) => Ok(None),
        Err(p) => Err(vec![p]),
    }
}

/// Carga todo desde `dir`. Siempre devuelve algo usable: lo que falla queda en defaults y se
/// reporta en el vector de problemas.
pub fn load(dir: &Path) -> (Loaded, Vec<ConfigProblem>) {
    let mut cur = Loaded::default();
    let mut problems = vec![];
    for kind in validate::TOML_FILES {
        if let Err(mut p) = apply(dir, kind, &mut cur) {
            problems.append(&mut p);
        }
    }
    (cur, problems)
}

/// Carga un archivo y, si es válido, lo pone en `cur`. Si no, `cur` no cambia.
fn apply(dir: &Path, which: ConfigFile, cur: &mut Loaded) -> Result<(), Vec<ConfigProblem>> {
    match which {
        ConfigFile::Config => cur.config = load_one(dir, which, validate::config)?.unwrap_or_default(),
        ConfigFile::Keymap => {
            let f = load_one(dir, which, validate::keymap)?;
            cur.keymap = validate::layers_from(f.as_ref());
        }
        ConfigFile::Menus => cur.menus = load_one(dir, which, validate::menus)?.unwrap_or_default(),
        ConfigFile::Layout => cur.layout = load_one(dir, which, validate::layout)?.unwrap_or_default(),
        ConfigFile::Theme => {
            let mut t: nido_theme::Theme = load_one(dir, which, validate::theme)?.unwrap_or_default();
            // La imagen de fondo, relativa a la carpeta de la configuración (o con `~`).
            let fx = &mut t.effects;
            let rutas = [
                fx.background_image.as_mut(),
                fx.frame_corner.as_mut(),
                fx.folder_image.as_mut(),
                fx.page_image.as_mut(),
                fx.toolbar_image.as_mut(),
                fx.sidebar_image.as_mut(),
            ];
            for p in rutas.into_iter().flatten().chain(t.font.files.iter_mut()) {
                let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
                let path = match (p.strip_prefix("~/"), home) {
                    (Some(rest), Some(h)) => h.join(rest),
                    _ => dir.join(&*p),
                };
                *p = path.to_string_lossy().into_owned();
            }
            // Las fuentes de la carpeta `fonts/` del tema se cargan solas.
            if let Ok(rd) = std::fs::read_dir(dir.join("fonts")) {
                let mut extra: Vec<String> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| matches!(x.to_str(), Some("ttf" | "otf" | "ttc"))))
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                extra.sort();
                for f in extra {
                    if !t.font.files.contains(&f) {
                        t.font.files.push(f);
                    }
                }
            }
            cur.theme = t;
        }
        // Los plugins los recarga `nido-lua`.
        ConfigFile::Plugin => {}
    }
    Ok(())
}

/// Vuelve a cargar un solo archivo. Si tiene errores, `current` queda igual.
/// Si el archivo desapareció, vuelve a los defaults de ese archivo. `ConfigFile::Plugin` no
/// hace nada aquí (es de `nido-lua`).
pub fn reload(dir: &Path, which: ConfigFile, current: &mut Loaded) -> Result<(), ConfigProblem> {
    let mut next = current.clone();
    apply(dir, which, &mut next).map_err(|mut p| p.remove(0))?;
    *current = next;
    Ok(())
}

/// Un comentario por línea para que el archivo de ejemplo sea inerte: se descomenta lo que
/// se quiera cambiar. Las líneas que ya eran comentario se dejan como están.
fn commented(name: &str, text: &str) -> String {
    let mut out = nido_core::i18n::fill(
        nido_core::i18n::tr(
            "# {name}: copy of the defaults, all commented out (created by `nido config init`).\n\
             # Uncomment and change only what you want; everything else keeps its default.\n\n",
        ),
        &[("name", name)],
    );
    for line in text.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            out.push_str(line);
        } else {
            out.push_str("# ");
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// Escribe en `dir` copias comentadas de los defaults que todavía no existan (`nido config init`).
/// Nunca pisa un archivo existente. Devuelve los archivos escritos.
pub fn write_examples(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let sources = [
        (ConfigFile::Config, nido_core::config::DEFAULT_CONFIG),
        (ConfigFile::Keymap, nido_core::config::DEFAULT_KEYMAP),
        (ConfigFile::Menus, nido_core::config::DEFAULT_MENUS),
        (ConfigFile::Layout, nido_core::config::DEFAULT_LAYOUT),
        (ConfigFile::Theme, nido_theme::DEFAULT_THEME),
    ];
    let mut written = vec![];
    for (kind, text) in sources {
        let name = validate::file_name(kind);
        let path = dir.join(name);
        // `create_new` falla si existe (también si es un symlink, roto o no): no se pisa nada.
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                f.write_all(commented(name, text).as_bytes())?;
                written.push(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nido_core::event::{Event, EventSink};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// Directorio temporal propio que se borra al soltarlo.
    struct Tmp(PathBuf);
    impl Tmp {
        fn new(tag: &str) -> Tmp {
            let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let p = std::env::temp_dir().join(format!("nido-config-{tag}-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&p).expect("crear directorio temporal");
            Tmp(p)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn esperar(v: &Arc<Mutex<Vec<Event>>>, file: ConfigFile, max: Duration) -> bool {
        let t = Instant::now();
        while t.elapsed() < max {
            let hit = v
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|e| matches!(e, Event::ConfigReloaded { file: f } if *f == file));
            if hit {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }

    #[test]
    fn dir_vacio_da_defaults_sin_problemas() {
        let t = Tmp::new("vacio");
        let (l, p) = load(&t.0);
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(l, Loaded::default());
    }

    /// Un FIFO con el nombre de `config.toml` no congela el arranque: se reporta y se usan los
    /// valores por defecto.
    #[test]
    fn fifo_en_lugar_de_config_no_cuelga() {
        let t = Tmp::new("fifo");
        let p = std::ffi::CString::new(t.0.join("config.toml").into_os_string().into_encoded_bytes()).unwrap();
        // SAFETY: crea un FIFO en una carpeta temporal propia.
        assert_eq!(unsafe { libc::mkfifo(p.as_ptr(), 0o600) }, 0);
        let (_, problems) = load(&t.0);
        assert!(problems.iter().any(|e| e.kind == ConfigFile::Config), "{problems:?}");
    }

    #[test]
    fn archivo_invalido_no_tumba_y_reporta_linea() {
        let t = Tmp::new("invalido");
        std::fs::write(t.0.join("config.toml"), "[general]\nzoom = 1\nshow_hidden = = true\n").unwrap();
        std::fs::write(t.0.join("layout.toml"), "sidebar = false\n").unwrap();
        let (l, p) = load(&t.0);
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!(p[0].line, Some(3));
        assert_eq!(p[0].kind, ConfigFile::Config);
        assert_eq!(l.config, Config::default());
        assert!(!l.layout.sidebar, "los archivos buenos sí se aplican");
    }

    #[test]
    fn reload_fallido_deja_current_intacto() {
        let t = Tmp::new("reload");
        std::fs::write(t.0.join("layout.toml"), "sidebar = false\n").unwrap();
        let (mut cur, _) = load(&t.0);
        let antes = cur.clone();
        std::fs::write(t.0.join("layout.toml"), "sidebar = false\n\nsidebar_widht = 3\n").unwrap();
        let e = reload(&t.0, ConfigFile::Layout, &mut cur).unwrap_err();
        assert_eq!(e.line, Some(3));
        assert_eq!(cur, antes);
        std::fs::write(t.0.join("layout.toml"), "sidebar = true\n").unwrap();
        reload(&t.0, ConfigFile::Layout, &mut cur).unwrap();
        assert!(cur.layout.sidebar);
        // Si desaparece, vuelve al default.
        std::fs::remove_file(t.0.join("layout.toml")).unwrap();
        reload(&t.0, ConfigFile::Layout, &mut cur).unwrap();
        assert_eq!(cur.layout, Layout::default());
        reload(&t.0, ConfigFile::Plugin, &mut cur).unwrap();
    }

    #[test]
    fn keymap_usuario_sobre_defaults() {
        let t = Tmp::new("keymap");
        std::fs::write(t.0.join("keymap.toml"), "[[bind]]\nkeys = \"ctrl+k\"\naction = \"nav.up\"\n").unwrap();
        let (l, p) = load(&t.0);
        assert!(p.is_empty(), "{p:?}");
        assert_ne!(l.keymap.user, Keymap::default());
        assert_ne!(l.keymap.defaults, Keymap::default());
        let (l2, _) = load(&Tmp::new("keymap2").0);
        assert_eq!(l2.keymap.user, Keymap::default());
    }

    #[test]
    fn write_examples_no_pisa_y_el_ejemplo_es_inerte() {
        let t = Tmp::new("ejemplos");
        std::fs::write(t.0.join("config.toml"), "# mío\n").unwrap();
        let escritos = write_examples(&t.0).unwrap();
        assert_eq!(escritos.len(), 4);
        assert_eq!(std::fs::read_to_string(t.0.join("config.toml")).unwrap(), "# mío\n");
        assert!(write_examples(&t.0).unwrap().is_empty());
        // Todo comentado: carga sin problemas y da exactamente los defaults.
        let (l, p) = load(&t.0);
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(l, Loaded::default());
    }

    #[test]
    fn defaults_del_repo_son_validos() {
        let (l, p) = load(Path::new("/nonexistent-nido"));
        assert!(p.is_empty());
        assert!(!l.menus.tab.is_empty() || !l.layout.toolbar.is_empty());
    }

    #[test]
    fn watcher_guardar_en_sitio_y_rename_y_latencia() {
        let t = Tmp::new("watcher");
        let (sink, v) = EventSink::collecting();
        let _w = Watcher::start(&t.0, sink).unwrap();
        let (mut cur, _) = load(&t.0);

        // Guardar en el sitio.
        let t0 = Instant::now();
        std::fs::write(t.0.join("layout.toml"), "sidebar = false\n").unwrap();
        assert!(esperar(&v, ConfigFile::Layout, Duration::from_secs(2)), "no llegó ConfigReloaded");
        reload(&t.0, ConfigFile::Layout, &mut cur).unwrap();
        let ms = t0.elapsed();
        eprintln!("latencia guardar->aplicado (en sitio): {ms:?}");
        assert!(!cur.layout.sidebar);
        assert!(ms < Duration::from_millis(50), "{ms:?}");

        // Guardar con rename, como vim.
        v.lock().unwrap().clear();
        let t0 = Instant::now();
        std::fs::write(t.0.join(".keymap.toml.swp"), "[[bind]]\nkeys = \"ctrl+k\"\naction = \"nav.up\"\n").unwrap();
        std::fs::rename(t.0.join(".keymap.toml.swp"), t.0.join("keymap.toml")).unwrap();
        assert!(esperar(&v, ConfigFile::Keymap, Duration::from_secs(2)), "rename no detectado");
        reload(&t.0, ConfigFile::Keymap, &mut cur).unwrap();
        eprintln!("latencia guardar->aplicado (rename): {:?}", t0.elapsed());
        assert!(t0.elapsed() < Duration::from_millis(50), "{:?}", t0.elapsed());
        // Un archivo que no es de configuración no genera eventos.
        v.lock().unwrap().clear();
        std::fs::write(t.0.join("otra-cosa.txt"), "x").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(v.lock().unwrap().is_empty());
    }

    #[test]
    fn watcher_plugins_y_soltar_termina() {
        let t = Tmp::new("plugins");
        std::fs::create_dir_all(t.0.join("plugins/uno")).unwrap();
        let (sink, v) = EventSink::collecting();
        let w = Watcher::start(&t.0, sink).unwrap();
        std::fs::write(t.0.join("plugins/uno/init.lua"), "-- x\n").unwrap();
        assert!(esperar(&v, ConfigFile::Plugin, Duration::from_secs(2)));
        // Plugin nuevo creado después.
        v.lock().unwrap().clear();
        std::fs::create_dir_all(t.0.join("plugins/dos")).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        v.lock().unwrap().clear();
        std::fs::write(t.0.join("plugins/dos/init.lua"), "-- y\n").unwrap();
        assert!(esperar(&v, ConfigFile::Plugin, Duration::from_secs(2)));
        let t0 = Instant::now();
        drop(w);
        assert!(t0.elapsed() < Duration::from_secs(1));
    }

    /// Soltar en otro hilo y esperar como mucho `max` (si se cuelga, el test falla en vez de
    /// colgarse).
    fn soltar_a_tiempo(w: Watcher, max: Duration) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(w);
            let _ = tx.send(());
        });
        rx.recv_timeout(max).is_ok()
    }

    #[test]
    fn watcher_soltar_tras_borrar_la_carpeta_no_se_cuelga() {
        let t = Tmp::new("borrada");
        let (sink, _v) = EventSink::collecting();
        let w = Watcher::start(&t.0, sink).unwrap();
        std::fs::remove_dir_all(&t.0).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(soltar_a_tiempo(w, Duration::from_secs(2)), "drop se colgó con la carpeta borrada");
    }

    #[test]
    fn watcher_symlink_tipo_stow_creado_despues() {
        let t = Tmp::new("stow");
        let cfg = t.0.join("cfg");
        let repo = t.0.join("repo");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("layout.toml"), "sidebar = true\n").unwrap();
        let (sink, v) = EventSink::collecting();
        let w = Watcher::start(&cfg, sink).unwrap();
        // `stow` crea el enlace con nido ya abierto.
        std::os::unix::fs::symlink(repo.join("layout.toml"), cfg.join("layout.toml")).unwrap();
        assert!(esperar(&v, ConfigFile::Layout, Duration::from_secs(2)), "no se detectó el enlace");
        std::thread::sleep(Duration::from_millis(50));
        v.lock().unwrap().clear();
        // Editar el destino en el sitio (vim con backupcopy en un symlink): el evento cae en la
        // carpeta del repo, no en la de configuración.
        std::fs::write(repo.join("layout.toml"), "sidebar = false\n").unwrap();
        assert!(esperar(&v, ConfigFile::Layout, Duration::from_secs(2)), "no se detectó el cambio en el destino");
        let (l, p) = load(&cfg);
        assert!(p.is_empty(), "{p:?}");
        assert!(!l.layout.sidebar);
        assert!(soltar_a_tiempo(w, Duration::from_secs(2)));
    }

    #[test]
    fn watcher_symlink_existente_al_empezar() {
        let t = Tmp::new("stow0");
        let cfg = t.0.join("cfg");
        let repo = t.0.join("repo");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("theme.toml"), "").unwrap();
        std::os::unix::fs::symlink(repo.join("theme.toml"), cfg.join("theme.toml")).unwrap();
        let (sink, v) = EventSink::collecting();
        let w = Watcher::start(&cfg, sink).unwrap();
        std::fs::write(repo.join("theme.toml"), "\n").unwrap();
        assert!(esperar(&v, ConfigFile::Theme, Duration::from_secs(2)));
        assert!(soltar_a_tiempo(w, Duration::from_secs(2)));
    }
}
