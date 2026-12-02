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
//! **Ola 0:** firmas congeladas; W2-7 las implementó. Cada plugin tiene su propio `lua_State`
//! (ver `sandbox`), y lo que registró vive en `plugin::PluginData`.

mod convert;
mod patron;
mod plugin;
pub mod procesos;
mod sandbox;

use convert::{entry_table, focused_window, location_string, toml_table_to_lua};
use mlua::{Table, Value};
use nido_core::action::{ActionArgs, ActionError, ActionId, FnAction, Registry};
use nido_core::command::CommandSink;
use nido_core::config::{Config, Keymap, KeymapFile, MenuItem};
use nido_core::entry::{Entry, Mime};
use nido_core::event::{Event, EventSink, NoticeLevel, PreviewContent};
use nido_core::i18n::{fill, tr};
use nido_core::ids::{ColumnId, JobId, PluginId, ReplyId, WindowId};
use nido_core::location::Location;
use nido_core::state::{ClipMode, JobKind, MenuContext, State};
use plugin::{Env, Runtime, Shared, lock};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

pub use plugin::CLIPBOARD_ACTION;
pub use sandbox::TIMEOUT_MSG;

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

/// Nombre de plugin reservado (lo usan las acciones internas del host, como
/// [`CLIPBOARD_ACTION`]).
const RESERVED: &str = "nido";

/// Tope de la caché de columnas; al llenarse se vacía entera (es barata de rehacer).
const COLUMN_CACHE_MAX: usize = 100_000;

/// Tope de bytes de un valor de columna: lo que pase se recorta (en frontera de carácter).
pub const COLUMN_VALUE_MAX_BYTES: usize = 64 << 10;

/// Tope de bytes de toda la caché de columnas (los `String` viven en Rust, fuera del heap
/// Lua); al superarlo se vacía entera.
const COLUMN_CACHE_MAX_BYTES: usize = 32 << 20;

/// Previews pendientes que se recuerdan por plugin.
const MAX_PENDING_PREVIEWS: usize = 64;

/// Recorta un valor de columna a [`COLUMN_VALUE_MAX_BYTES`] sin partir un carácter.
fn truncate_value(mut s: String) -> String {
    if s.len() > COLUMN_VALUE_MAX_BYTES {
        let mut end = COLUMN_VALUE_MAX_BYTES;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

/// Un plugin de la carpeta: cargado, desactivado por configuración o rechazado.
struct Slot {
    id: PluginId,
    path: PathBuf,
    /// `None`: está en `config.plugins.disabled` o no se pudo ni intentar (ver `note`).
    rt: Option<Rc<Runtime>>,
    note: Option<String>,
}

type CacheKey = (ColumnId, PathBuf, Option<SystemTime>);

pub struct Host {
    dir: PathBuf,
    disabled: Vec<String>,
    timeout: Duration,
    cmd: CommandSink,
    out: EventSink,
    shared: Arc<Mutex<Shared>>,
    slots: Vec<Slot>,
    /// La configuración que ven los plugins en `nido.config`. `load` no la recibe: empieza con
    /// los valores por defecto y se actualiza en [`Host::emit`] cuando cambia `state.config`.
    config: Config,
    column_cache: HashMap<CacheKey, Option<String>>,
    /// Bytes de texto guardados en `column_cache`.
    column_cache_bytes: usize,
    /// `nido.cmd.run` de plugins ya recargados: su `SpawnDone` es nuestro aunque nadie lo espere.
    orphans: HashSet<ReplyId>,
    /// Marca de los procesos de esta sesión (ver [`procesos`]).
    sesion: String,
}

impl Host {
    /// Crea el intérprete y carga los plugins de `dir` que no estén en `disabled`. Registra
    /// sus acciones en `registry`. `cmd` es para `nido.cmd.run` y lo demás que mande comandos;
    /// `out` para avisos y `Event::Preview` de previews que tardan.
    pub fn load(
        dir: &Path,
        disabled: &[String],
        timeout_ms: u32,
        registry: &mut Registry,
        cmd: CommandSink,
        out: EventSink,
    ) -> Host {
        let mut host = Host {
            dir: dir.to_path_buf(),
            disabled: disabled.to_vec(),
            timeout: Duration::from_millis(u64::from(timeout_ms.max(1))),
            cmd,
            out,
            shared: Arc::new(Mutex::new(Shared::default())),
            slots: vec![],
            config: Config::default(),
            column_cache: HashMap::new(),
            column_cache_bytes: 0,
            orphans: HashSet::new(),
            sesion: procesos::nueva_sesion(),
        };
        registry.replace(clipboard_action());
        for (name, path) in scan(dir, &host.out) {
            let slot = host.start(&name, &path, registry);
            host.slots.push(slot);
        }
        host
    }

    fn warn(&self, text: String) {
        self.out.send(Event::Notice { level: NoticeLevel::Warning, text });
    }

    /// Arranca un plugin y registra sus acciones.
    fn start(&self, name: &str, path: &Path, registry: &mut Registry) -> Slot {
        let id = PluginId(name.to_string());
        if name.contains('.') {
            // El punto separa el plugin de la acción (`plugin:a.b.x`): con él, los ids de dos
            // plugins (`a` y `a.b`) se pisarían y recargar uno borraría las acciones del otro.
            let note = tr("the name cannot contain “.”").to_string();
            self.warn(fill(tr("Plugin “{name}” was not loaded: {note}"), &[("name", name), ("note", &note)]));
            return Slot { id, path: path.to_path_buf(), rt: None, note: Some(note) };
        }
        if name == RESERVED {
            let note = fill(tr("the name “{name}” is reserved"), &[("name", RESERVED)]);
            self.warn(fill(tr("Plugin “{name}” was not loaded: {note}"), &[("name", name), ("note", &note)]));
            return Slot { id, path: path.to_path_buf(), rt: None, note: Some(note) };
        }
        if self.disabled.iter().any(|d| d == name) {
            return Slot { id, path: path.to_path_buf(), rt: None, note: None };
        }
        let env = Env {
            timeout: self.timeout,
            shared: &self.shared,
            cmd: &self.cmd,
            out: &self.out,
            config: &self.config,
            marca: procesos::marca(&self.sesion, name),
        };
        let rt = Rc::new(Runtime::start(name, path, &env));
        let specs = std::mem::take(&mut lock(&rt.data).actions);
        for spec in specs {
            let full = format!("plugin:{name}.{}", spec.id);
            if let Err(e) = registry.register(plugin_action(&rt, full, spec)) {
                self.warn(fill(tr("Plugin “{name}”: {e}"), &[("name", name), ("e", &e.to_string())]));
            }
        }
        Slot { id, path: path.to_path_buf(), rt: Some(rt), note: None }
    }

    fn runtimes(&self) -> impl Iterator<Item = &Rc<Runtime>> {
        self.slots.iter().filter_map(|s| s.rt.as_ref())
    }

    fn active(&self) -> impl Iterator<Item = &Rc<Runtime>> {
        self.runtimes().filter(|r| r.enabled())
    }

    pub fn plugins(&self) -> Vec<PluginInfo> {
        self.slots
            .iter()
            .map(|s| PluginInfo {
                id: s.id.clone(),
                path: s.path.clone(),
                enabled: s.rt.as_ref().is_some_and(|r| r.enabled()),
                error: s.rt.as_ref().and_then(|r| r.error()).or_else(|| s.note.clone()),
            })
            .collect()
    }

    /// Los atajos de todos los plugins (`nido.keymap.bind`), como una capa aparte. El binario
    /// la combina con `Keymap::layered(usuario, plugins, defaults, unbind)`.
    pub fn keybinds(&self) -> Keymap {
        let bind = self.active().flat_map(|r| lock(&r.data).binds.clone()).collect();
        Keymap::resolve(&KeymapFile { inherit_defaults: None, bind, unbind: vec![] }).0
    }

    /// Recarga un plugin (al guardar su `init.lua`). Después hay que volver a pedir
    /// `keybinds()`.
    pub fn reload(&mut self, id: &PluginId, registry: &mut Registry) {
        let prefix = format!("plugin:{}.", id.0);
        registry.remove_prefix(&prefix);
        self.column_cache.retain(|(c, _, _), _| !c.0.starts_with(&prefix));
        self.column_cache_bytes = self.column_cache.values().map(|v| v.as_ref().map_or(0, String::len)).sum();
        let pos = self.slots.iter().position(|s| &s.id == id);
        if let Some(rt) = pos.and_then(|i| self.slots[i].rt.take()) {
            self.orphans.extend(lock(&rt.data).spawns.keys().copied());
        }
        // Lo que lanzó la versión vieja no sigue corriendo a nombre de la nueva.
        procesos::matar(&procesos::marca(&self.sesion, &id.0), false);
        let path = self.dir.join(&id.0);
        if !path.join("init.lua").is_file() {
            // Ya no está: se quita de la lista.
            if let Some(i) = pos {
                self.slots.remove(i);
            }
            return;
        }
        let slot = self.start(&id.0, &path, registry);
        match pos {
            Some(i) => self.slots[i] = slot,
            None => {
                let i = self.slots.partition_point(|s| s.id < *id);
                self.slots.insert(i, slot);
            }
        }
    }

    /// Avisa a los plugins (`nido.on`).
    pub fn emit(&mut self, ev: &HostEvent, state: &State) {
        if state.config != self.config {
            self.config = state.config.clone();
            for rt in self.runtimes() {
                rt.set_config(&self.config);
            }
        }
        let (name, window) = match ev {
            HostEvent::Startup => ("startup", None),
            HostEvent::DirChanged { window, .. } => ("dir_changed", Some(*window)),
            HostEvent::SelectionChanged { window, .. } => ("selection_changed", Some(*window)),
            HostEvent::JobDone { .. } => ("job_done", None),
            HostEvent::ConfigReloaded { .. } => ("config_reloaded", None),
        };
        if let Some(w) = window.or_else(|| focused_window(state)) {
            lock(&self.shared).window = w;
        }
        for rt in self.active() {
            for f in rt.handlers(name) {
                rt.guarded(&format!("nido.on(\"{name}\")"), |lua| f.call::<()>(host_event_table(lua, ev)?));
            }
        }
    }

    /// Eventos que pueden ser para el host: `SpawnDone` de un `nido.cmd.run`, `Plugin`.
    /// Devuelve si era suyo.
    pub fn on_event(&mut self, ev: &Event) -> bool {
        match ev {
            Event::SpawnDone { reply, status, stdout, stderr } => {
                for rt in self.runtimes() {
                    let Some((cb, window)) = lock(&rt.data).spawns.remove(reply) else { continue };
                    if let Some(cb) = cb {
                        rt.set_window(window);
                        rt.guarded(tr("on_done of nido.cmd.run"), |lua| {
                            let t = lua.create_table()?;
                            t.set("status", *status)?;
                            t.set("stdout", lua.create_string(stdout)?)?;
                            t.set("stderr", lua.create_string(stderr)?)?;
                            cb.call::<()>(t)
                        });
                    }
                    return true;
                }
                self.orphans.remove(reply)
            }
            Event::Plugin { plugin, name, payload } => {
                let Some(slot) = self.slots.iter().find(|s| &s.id == plugin) else { return false };
                if let Some(rt) = slot.rt.as_ref() {
                    for f in rt.handlers(name) {
                        rt.guarded(&format!("nido.on(\"{name}\")"), |lua| {
                            f.call::<()>(convert::toml_to_lua(lua, payload)?)
                        });
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// Las acciones que los plugins pidieron con `nido.run`, en orden. El binario las
    /// despacha fuera de cualquier otra acción.
    pub fn drain_actions(&mut self) -> Vec<(WindowId, ActionId, ActionArgs)> {
        std::mem::take(&mut lock(&self.shared).queue)
    }

    pub fn columns(&self) -> Vec<PluginColumn> {
        self.active().flat_map(|r| lock(&r.data).columns.iter().map(|c| c.col.clone()).collect::<Vec<_>>()).collect()
    }

    /// El valor de una columna de plugin para una entrada. Se cachea por `(columna, path, mtime)`.
    pub fn column_value(&mut self, col: &ColumnId, e: &Entry) -> Option<String> {
        let key = (col.clone(), e.path.clone(), e.mtime);
        if let Some(v) = self.column_cache.get(&key) {
            return v.clone();
        }
        let (rt, f) = self.active().find_map(|r| {
            let f = lock(&r.data).columns.iter().find(|c| &c.col.id == col).map(|c| c.value.clone());
            f.map(|f| (r.clone(), f))
        })?;
        let v = rt.guarded(&fill(tr("column {id}"), &[("id", &col.0.to_string())]), |lua| {
            let v: Value = f.call(entry_table(lua, e)?)?;
            Ok(convert::column_text(&v))
        })?;
        let v = v.map(truncate_value);
        let len = v.as_ref().map_or(0, String::len);
        if self.column_cache.len() >= COLUMN_CACHE_MAX || self.column_cache_bytes + len > COLUMN_CACHE_MAX_BYTES {
            self.column_cache.clear();
            self.column_cache_bytes = 0;
        }
        self.column_cache_bytes += len;
        if let Some(old) = self.column_cache.insert(key, v.clone()) {
            self.column_cache_bytes -= old.map_or(0, |o| o.len());
        }
        v
    }

    pub fn menu_items(&self) -> Vec<PluginMenuItem> {
        self.active().flat_map(|r| lock(&r.data).menus.clone()).collect()
    }

    /// Un preview de plugin. `None` si ningún plugin lo registró para este MIME (el binario
    /// usa el integrado). Puede devolver `PreviewContent::Pending`: el contenido llega después
    /// por `out` como `Event::Preview { reply }`.
    pub fn preview(&mut self, reply: ReplyId, path: &Path, mime: &str, w: u32, h: u32) -> Option<PreviewContent> {
        let mime = Mime(mime.to_ascii_lowercase());
        let candidates: Vec<(Rc<Runtime>, mlua::Function)> = self
            .active()
            .flat_map(|r| {
                lock(&r.data)
                    .previews
                    .iter()
                    .filter(|p| p.mimes.iter().any(|m| mime.matches(m)))
                    .map(|p| (r.clone(), p.render.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (rt, render) in candidates {
            // Un plugin que falló en un preview anterior de esta misma vuelta ya no se llama. Lo
            // que devuelve se lee dentro de la llamada: sus `__index`/`__tostring` son código del
            // plugin y tienen que correr con el reloj.
            let Some(v) = rt.guarded("preview", |lua| {
                let v = render.call::<Value>((convert::path_str(lua, path)?, w, h))?;
                Ok(convert::preview_from_lua(&v))
            }) else {
                continue;
            };
            match v {
                Ok(None) => continue,
                Ok(Some(PreviewContent::Pending)) => {
                    let mut d = lock(&rt.data);
                    if d.pending_previews.len() >= MAX_PENDING_PREVIEWS {
                        d.pending_previews.pop_front();
                    }
                    d.pending_previews.push_back((path.to_path_buf(), reply));
                    return Some(PreviewContent::Pending);
                }
                Ok(Some(c)) => return Some(c),
                Err(msg) => {
                    return Some(PreviewContent::Error(fill(
                        tr("plugin “{name}”: {msg}"),
                        &[("name", &rt.name.to_string()), ("msg", &msg.to_string())],
                    )));
                }
            }
        }
        None
    }
}

impl Drop for Host {
    /// Al cerrar nido (o soltar el host) no quedan procesos de plugins corriendo.
    fn drop(&mut self) {
        procesos::matar(&format!("{}:", self.sesion), true);
    }
}

/// Las carpetas de plugins (con `init.lua`), ordenadas por nombre. Las ocultas se saltan.
fn scan(dir: &Path, out: &EventSink) -> Vec<(String, PathBuf)> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return vec![],
        Err(e) => {
            out.send(Event::Notice {
                level: NoticeLevel::Warning,
                text: fill(
                    tr("Could not read the plugins folder {path}: {e}"),
                    &[("path", &dir.display().to_string()), ("e", &e.to_string())],
                ),
            });
            return vec![];
        }
    };
    let mut v: Vec<(String, PathBuf)> = rd
        .filter_map(|d| d.ok())
        .filter_map(|d| {
            let name = d.file_name().into_string().ok()?;
            let path = d.path();
            (!name.starts_with('.') && path.join("init.lua").is_file()).then_some((name, path))
        })
        .collect();
    v.sort();
    v
}

/// La acción de un plugin, registrada en el `Registry`.
fn plugin_action(rt: &Rc<Runtime>, full: String, spec: plugin::ActionSpec) -> FnAction {
    let what = fill(tr("action {id}"), &[("id", &full.to_string())]);
    let run_rt = rt.clone();
    let run = spec.run;
    let run_what = what.clone();
    let mut a = FnAction::new(full, spec.title, move |ctx, args| {
        if !run_rt.enabled() {
            return Err(ActionError::Failed(fill(
                tr("the plugin “{name}” is disabled"),
                &[("name", &run_rt.name.to_string())],
            )));
        }
        run_rt.set_window(ctx.window);
        let q = ctx.query(args);
        let r = run_rt.guarded(&run_what, |lua| {
            lua.scope(|scope| {
                let c = convert::ctx_table(lua, scope, &q)?;
                run.call::<()>((c, toml_table_to_lua(lua, &args.0)?))
            })
        });
        r.ok_or_else(|| ActionError::Failed(run_rt.error().unwrap_or_else(|| tr("the plugin failed").into())))
    });
    let en_rt = rt.clone();
    let enabled = spec.enabled;
    a = a.enabled_when(move |q| {
        if !en_rt.enabled() {
            return false;
        }
        let Some(f) = enabled.as_ref() else { return true };
        en_rt.set_window(q.window);
        en_rt
            .guarded(&format!("{what} (enabled)"), |lua| {
                lua.scope(|scope| {
                    let c = convert::ctx_table(lua, scope, q)?;
                    f.call::<Value>((c, toml_table_to_lua(lua, &q.args.0)?))
                })
            })
            .is_some_and(|v| !matches!(v, Value::Nil | Value::Boolean(false)))
    });
    if let Some(icon) = spec.icon {
        a = a.icon(icon);
    }
    a
}

/// `nido.clipboard.*` llega aquí por la cola de acciones.
fn clipboard_action() -> FnAction {
    FnAction::new(CLIPBOARD_ACTION, tr("Clipboard (plugins)"), |ctx, args| {
        match args.str("text") {
            Some(t) => ctx.state.clipboard.set_text(t.to_string()),
            None => {
                let mode = if args.bool("cut").unwrap_or(false) { ClipMode::Cut } else { ClipMode::Copy };
                ctx.state.clipboard.set_files(args.paths("paths"), mode);
            }
        }
        Ok(())
    })
    .hidden_from_palette()
}

/// El argumento de `nido.on(...)` para cada evento.
fn host_event_table(lua: &mlua::Lua, ev: &HostEvent) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    match ev {
        HostEvent::Startup => {}
        HostEvent::DirChanged { window, location } => {
            t.set("window", window.0 as i64)?;
            t.set("location", lua.create_string(location_string(location))?)?;
        }
        HostEvent::SelectionChanged { window, count } => {
            t.set("window", window.0 as i64)?;
            t.set("count", *count)?;
        }
        HostEvent::JobDone { job, kind, ok, created } => {
            t.set("job", job.0 as i64)?;
            t.set("kind", convert::job_kind_name(*kind))?;
            t.set("ok", *ok)?;
            let c = lua.create_table()?;
            for (i, p) in created.iter().enumerate() {
                c.raw_set(i + 1, convert::path_str(lua, p)?)?;
            }
            t.set("created", c)?;
        }
        HostEvent::ConfigReloaded { file } => t.set("file", file.as_str())?,
    }
    Ok(t)
}
