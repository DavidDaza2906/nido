//! Vigilancia con inotify, sin polling.
//!
//! Dos hilos que duermen hasta que pasa algo:
//! - el **lector** bloquea en `read_events_blocking` y traduce eventos a "cambió tal archivo";
//! - el **debouncer** espera (con `Condvar`) a que pasen [`DEBOUNCE`] sin cambios nuevos y recién
//!   entonces manda un único `Event::ConfigReloaded` por archivo.
//!
//! Los editores guardan de varias formas, y todas se detectan porque se vigila la **carpeta**
//! (no el archivo): escribir en el sitio (`CLOSE_WRITE`), escribir a un temporal y renombrar
//! encima (vim, nvim, helix: `MOVED_TO`), o enlazar (`stow`: `CREATE` de un symlink). Si el
//! archivo es un symlink, también se vigila la carpeta del destino real.

use crate::validate::{TOML_FILES, file_name};
use inotify::{EventMask, Inotify, WatchDescriptor, WatchMask, Watches};
use nido_core::event::{ConfigFile, Event, EventSink};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Tiempo sin cambios nuevos antes de avisar. Un guardado de editor son varios eventos en pocos
/// cientos de microsegundos; 20 ms los junta sin comerse el presupuesto de < 50 ms de recarga.
pub const DEBOUNCE: Duration = Duration::from_millis(20);

const MASK: WatchMask = WatchMask::CLOSE_WRITE
    .union(WatchMask::MOVED_TO)
    .union(WatchMask::MOVED_FROM)
    .union(WatchMask::CREATE)
    .union(WatchMask::DELETE);

#[derive(Default)]
struct Pending {
    files: Vec<ConfigFile>,
    last: Option<Instant>,
    stop: bool,
}

struct Shared {
    state: Mutex<Pending>,
    cv: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mark(&self, files: &[ConfigFile]) {
        let mut g = self.lock();
        for f in files {
            if !g.files.contains(f) {
                g.files.push(*f);
            }
        }
        g.last = Some(Instant::now());
        self.cv.notify_all();
    }
}

/// Para qué se vigila una carpeta.
enum Role {
    /// La carpeta de configuración (o la de destino de un symlink): nombre → archivo.
    Dir(HashMap<OsString, ConfigFile>),
    /// `plugins/`: aparecen y desaparecen carpetas de plugins.
    PluginsRoot,
    /// `plugins/<nombre>/`: interesa `init.lua`.
    PluginDir,
}

/// Vigila `dir` (y `dir/plugins/*/init.lua`) y manda `Event::ConfigReloaded` por `out` cuando
/// un archivo cambia. Se detiene al soltar el valor devuelto.
pub struct Watcher {
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    watches: Watches,
    main_wd: WatchDescriptor,
    reader: Option<JoinHandle<()>>,
    debouncer: Option<JoinHandle<()>>,
}

impl Watcher {
    /// Empieza a vigilar `dir` (se crea si no existe, para detectar el primer archivo) con el
    /// debounce por defecto ([`DEBOUNCE`]).
    pub fn start(dir: &Path, out: EventSink) -> std::io::Result<Watcher> {
        Watcher::start_with_debounce(dir, out, DEBOUNCE)
    }

    /// Como [`Watcher::start`], con otro debounce (para tests).
    pub fn start_with_debounce(dir: &Path, out: EventSink, debounce: Duration) -> std::io::Result<Watcher> {
        std::fs::create_dir_all(dir)?;
        let inotify = Inotify::init()?;
        let mut watches = inotify.watches();
        let mut roles: HashMap<WatchDescriptor, Role> = HashMap::new();

        let names: HashMap<OsString, ConfigFile> =
            TOML_FILES.iter().map(|k| (OsString::from(file_name(*k)), *k)).collect();
        let main_wd = watches.add(dir, MASK)?;
        roles.insert(main_wd.clone(), Role::Dir(names));
        // Si un archivo es un symlink (stow), la carpeta de su destino también.
        for k in TOML_FILES {
            let p = dir.join(file_name(k));
            if is_symlink(dir, p.file_name().unwrap_or_default()) {
                watch_target(&mut watches, &mut roles, &p, k);
            }
        }
        add_plugins(&mut watches, dir, &mut roles);

        let shared = Arc::new(Shared { state: Mutex::new(Pending::default()), cv: Condvar::new() });
        let stop = Arc::new(AtomicBool::new(false));

        let reader = {
            let (shared, stop, watches, dir) = (shared.clone(), stop.clone(), watches.clone(), dir.to_path_buf());
            let main_wd_r = main_wd.clone();
            std::thread::Builder::new()
                .name("nido-config-inotify".into())
                .spawn(move || read_loop(inotify, watches, roles, main_wd_r, dir, shared, stop))?
        };
        let debouncer = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("nido-config-debounce".into())
                .spawn(move || debounce_loop(shared, out, debounce))?
        };
        Ok(Watcher { shared, stop, watches, main_wd, reader: Some(reader), debouncer: Some(debouncer) })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.shared.lock().stop = true;
        self.shared.cv.notify_all();
        // Quitar la vigilancia genera IN_IGNORED, que despierta al lector bloqueado.
        let mut woke = self.watches.remove(self.main_wd.clone()).is_ok();
        if !woke {
            // La carpeta ya no existe (su vigilancia se fue sola): para despertar al lector se
            // pone y se quita una vigilancia cualquiera, que también genera IN_IGNORED.
            if let Ok(wd) = self.watches.add("/", WatchMask::DELETE_SELF | WatchMask::ONLYDIR) {
                woke = self.watches.remove(wd).is_ok();
            }
        }
        if let Some(h) = self.debouncer.take() {
            let _ = h.join();
        }
        if let Some(h) = self.reader.take()
            && woke
        {
            let _ = h.join();
        }
    }
}

/// Vigila la carpeta del destino real del symlink `link` y asocia ese nombre a `k`.
fn watch_target(watches: &mut Watches, roles: &mut HashMap<WatchDescriptor, Role>, link: &Path, k: ConfigFile) {
    let Ok(real) = link.canonicalize() else { return };
    let (Some(parent), Some(name)) = (real.parent(), real.file_name()) else { return };
    match watches.add(parent, MASK) {
        Ok(wd) => {
            if let Role::Dir(m) = roles.entry(wd).or_insert_with(|| Role::Dir(HashMap::new())) {
                m.insert(name.to_os_string(), k);
            }
        }
        Err(e) => log::warn!("no se pudo vigilar {}: {e}", parent.display()),
    }
}

/// Vigila `dir/plugins` y cada `dir/plugins/<x>` que ya exista.
fn add_plugins(watches: &mut Watches, dir: &Path, roles: &mut HashMap<WatchDescriptor, Role>) {
    let root = dir.join("plugins");
    if !root.is_dir() {
        return;
    }
    match watches.add(&root, MASK) {
        Ok(wd) => {
            roles.insert(wd, Role::PluginsRoot);
        }
        Err(e) => return log::warn!("no se pudo vigilar {}: {e}", root.display()),
    }
    if let Ok(rd) = std::fs::read_dir(&root) {
        for e in rd.flatten() {
            if e.path().is_dir()
                && let Ok(wd) = watches.add(e.path(), MASK)
            {
                roles.insert(wd, Role::PluginDir);
            }
        }
    }
}

fn read_loop(
    mut inotify: Inotify,
    mut watches: Watches,
    mut roles: HashMap<WatchDescriptor, Role>,
    main_wd: WatchDescriptor,
    dir: PathBuf,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
) {
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        let events = match inotify.read_events_blocking(&mut buf) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return log::warn!("inotify de la configuración se detuvo: {e}"),
        };
        let mut changed: Vec<ConfigFile> = vec![];
        let mut new_plugins_root = false;
        let mut new_links: Vec<ConfigFile> = vec![];
        for ev in events {
            if ev.mask.contains(EventMask::Q_OVERFLOW) {
                // Se perdieron eventos: avisar de todo.
                changed.extend(TOML_FILES);
                changed.push(ConfigFile::Plugin);
                continue;
            }
            if ev.mask.contains(EventMask::IGNORED) {
                roles.remove(&ev.wd);
                continue;
            }
            let Some(name) = ev.name else { continue };
            let is_dir = ev.mask.contains(EventMask::ISDIR);
            let is_create = ev.mask.contains(EventMask::CREATE);
            let Some(role) = roles.get(&ev.wd) else { continue };
            match role {
                Role::Dir(names) => {
                    if let Some(k) = names.get(name) {
                        // Un archivo recién creado normal se anuncia al cerrarse; solo un
                        // symlink (stow) se anuncia al crearse.
                        let link = is_symlink(&dir, name);
                        if !(is_create && !link) {
                            changed.push(*k);
                        }
                        // Un enlace nuevo o cambiado en la carpeta de configuración: vigilar
                        // también su destino, donde caen las ediciones en el sitio.
                        if link && ev.wd == main_wd {
                            new_links.push(*k);
                        }
                    } else if name == OsStr::new("plugins") && !is_dir_event_other(ev.mask) {
                        new_plugins_root = true;
                    }
                }
                Role::PluginsRoot => {
                    changed.push(ConfigFile::Plugin);
                    if is_dir && (is_create || ev.mask.contains(EventMask::MOVED_TO)) {
                        let p = dir.join("plugins").join(name);
                        if let Ok(wd) = watches.add(&p, MASK) {
                            roles.insert(wd, Role::PluginDir);
                        }
                    }
                }
                Role::PluginDir => {
                    if name == OsStr::new("init.lua") {
                        changed.push(ConfigFile::Plugin);
                    }
                }
            }
        }
        for k in new_links {
            watch_target(&mut watches, &mut roles, &dir.join(file_name(k)), k);
        }
        if new_plugins_root {
            add_plugins(&mut watches, &dir, &mut roles);
            changed.push(ConfigFile::Plugin);
        }
        if !changed.is_empty() {
            shared.mark(&changed);
        }
    }
}

/// `plugins` solo importa si se crea o se mueve (no al borrarse).
fn is_dir_event_other(m: EventMask) -> bool {
    m.intersects(EventMask::DELETE | EventMask::MOVED_FROM)
}

fn is_symlink(dir: &Path, name: &OsStr) -> bool {
    dir.join(name).symlink_metadata().is_ok_and(|m| m.file_type().is_symlink())
}

fn debounce_loop(shared: Arc<Shared>, out: EventSink, debounce: Duration) {
    let mut g = shared.lock();
    loop {
        if g.stop {
            return;
        }
        match g.last {
            None => g = shared.cv.wait(g).unwrap_or_else(|e| e.into_inner()),
            Some(t) => {
                let elapsed = t.elapsed();
                if elapsed >= debounce {
                    let files = std::mem::take(&mut g.files);
                    g.last = None;
                    drop(g);
                    for file in files {
                        out.send(Event::ConfigReloaded { file });
                    }
                    g = shared.lock();
                } else {
                    g = shared.cv.wait_timeout(g, debounce - elapsed).unwrap_or_else(|e| e.into_inner()).0;
                }
            }
        }
    }
}

/// Llama a `f` (una vez, desde un hilo propio) cuando se termina de escribir o se mueve un
/// archivo en el lugar de `path`, p. ej. al instalar otro binario encima del que corre. El
/// hilo duerme en inotify: sin despertares si nada cambia en esa carpeta.
pub fn on_replaced(path: &Path, f: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent().map(Path::to_path_buf), path.file_name().map(|n| n.to_owned())) else {
        return Err(std::io::Error::other("ruta sin carpeta o sin nombre"));
    };
    let mut ino = Inotify::init()?;
    ino.watches().add(&dir, WatchMask::CLOSE_WRITE | WatchMask::MOVED_TO)?;
    std::thread::Builder::new().name("nido-reemplazo".into()).spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            let Ok(evs) = ino.read_events_blocking(&mut buf) else { return };
            if evs.into_iter().any(|e| e.name == Some(name.as_os_str())) {
                f();
                return;
            }
        }
    })?;
    Ok(())
}
