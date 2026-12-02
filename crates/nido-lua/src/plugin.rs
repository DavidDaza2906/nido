//! Un plugin cargado: su intérprete, lo que registró y la tabla `nido` que ve.

use crate::convert::{self, entry_from_disk, entry_table, lua_path, preview_from_lua};
use crate::sandbox::{self, Guard};
use crate::{PluginColumn, PluginMenuItem};
use mlua::{Function, Lua, Table, Value};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::command::{Command, CommandSink};
use nido_core::config::{BindRaw, Config, InputContext, MenuItem, MenuWhen, OneOrMany};
use nido_core::event::{Event, EventSink, NoticeLevel, PreviewContent};
use nido_core::i18n::{fill, tr};
use nido_core::ids::{ColumnId, ReplyId, WindowId};
use nido_core::input::{KeyChord, MouseChord};
use nido_core::state::MenuContext;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// La acción interna con la que `nido.clipboard.*` cambia el portapapeles (por la cola, como
/// `nido.run`: Lua nunca toca el estado directamente).
pub const CLIPBOARD_ACTION: &str = "plugin:nido.clipboard";

/// `nido.fs.read` sin `max_bytes` lee hasta esto.
const READ_DEFAULT_MAX: u64 = 16 * 1024 * 1024;
/// `nido.fs.read` nunca lee más que esto, pida lo que pida (`max_bytes` = 2^40 cargaría el
/// archivo entero en memoria de Rust, fuera del límite del plugin).
const READ_HARD_MAX: u64 = 64 * 1024 * 1024;
/// `nido.fs.read` lee de a trozos y mira el reloj entre uno y otro (un disco lento).
const READ_CHUNK: u64 = 1024 * 1024;
/// Un aviso de `nido.notify` más largo que esto se corta (se muestra en la ventana).
const MAX_NOTICE_CHARS: usize = 2000;
/// Acciones encoladas con `nido.run` (o el portapapeles) como máximo, entre todos los plugins.
const MAX_QUEUE: usize = 1000;
/// Argumentos que un plugin no puede pasar: solo los pone el diálogo de confirmación, y con
/// ellos un plugin borraría (o pisaría un archivo) sin que el usuario lo confirme.
const ARGS_DEL_DIALOGO: &[&str] = &["confirmed"];

/// `lua_to_args` sin los argumentos que reserva el diálogo de confirmación.
fn args_de_plugin(v: &Value) -> mlua::Result<ActionArgs> {
    let mut a = convert::lua_to_args(v)?;
    for k in ARGS_DEL_DIALOGO {
        a.0.remove(*k);
    }
    Ok(a)
}

/// `nido.cmd.run` en curso como máximo por plugin.
const MAX_SPAWNS: usize = 64;
/// Archivos abiertos a la vez con `nido.fs.lines` por plugin: sin tope, un plugin agota los
/// descriptores de nido y ya no se puede abrir nada.
pub const MAX_ABIERTOS: usize = 64;

/// Un archivo abierto de `nido.fs.lines`: descuenta al cerrarse (fin de archivo o recolector).
struct Abierto(Arc<AtomicUsize>);

impl Abierto {
    fn nuevo(n: &Arc<AtomicUsize>) -> Abierto {
        n.fetch_add(1, Ordering::Relaxed);
        Abierto(n.clone())
    }
}

impl Drop for Abierto {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Una línea de `nido.fs.lines` más larga que esto se parte.
const MAX_LINE: u64 = 1024 * 1024;

pub struct ActionSpec {
    pub id: String,
    pub title: String,
    pub icon: Option<String>,
    pub run: Function,
    pub enabled: Option<Function>,
}

pub struct PreviewSpec {
    pub mimes: Vec<String>,
    pub render: Function,
}

pub struct ColumnSpec {
    pub col: PluginColumn,
    pub value: Function,
}

/// Lo que el plugin registró. Lo comparten el host y las funciones de la tabla `nido`.
#[derive(Default)]
pub struct PluginData {
    /// `nido.*.register` y compañía solo valen mientras corre `init.lua`.
    pub loading: bool,
    pub actions: Vec<ActionSpec>,
    pub binds: Vec<BindRaw>,
    pub menus: Vec<PluginMenuItem>,
    pub previews: Vec<PreviewSpec>,
    pub columns: Vec<ColumnSpec>,
    pub handlers: Vec<(String, Function)>,
    /// `nido.cmd.run` en curso: su `on_done` y la ventana desde donde se pidió.
    pub spawns: HashMap<ReplyId, (Option<Function>, WindowId)>,
    /// Previews que respondieron `pending`: `nido.preview.update(path, …)` los completa.
    pub pending_previews: VecDeque<(PathBuf, ReplyId)>,
}

/// Lo que comparten todos los plugins de un host.
pub struct Shared {
    /// `nido.run` encolados, en orden.
    pub queue: Vec<(WindowId, ActionId, ActionArgs)>,
    /// La ventana de la llamada en curso (para `nido.run` y `nido.cmd.run`).
    pub window: WindowId,
}

impl Default for Shared {
    fn default() -> Self {
        // Hasta el primer `emit` no se sabe qué ventana hay; la 0 no existe y el binario la
        // trata como «la del foco».
        Shared { queue: vec![], window: WindowId(0) }
    }
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Lo que necesita un plugin para arrancar.
pub struct Env<'a> {
    pub timeout: Duration,
    pub shared: &'a Arc<Mutex<Shared>>,
    pub cmd: &'a CommandSink,
    pub out: &'a EventSink,
    pub config: &'a Config,
    /// Marca de los procesos de este plugin (ver [`crate::procesos`]).
    pub marca: String,
}

pub struct Runtime {
    pub name: String,
    pub dir: PathBuf,
    // `data` va antes que `lua`: sus `Function` se sueltan con el estado todavía vivo.
    pub data: Arc<Mutex<PluginData>>,
    lua: Lua,
    guard: Arc<Guard>,
    shared: Arc<Mutex<Shared>>,
    out: EventSink,
    timeout: Duration,
    enabled: Cell<bool>,
    error: RefCell<Option<String>>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // Soltar las funciones antes de cerrar el estado.
        *lock(&self.data) = PluginData::default();
    }
}

/// Un error de mlua en una línea legible (sin la traza).
pub fn describe(e: &mlua::Error) -> String {
    let s = match e {
        mlua::Error::CallbackError { cause, .. } => return describe(cause),
        mlua::Error::RuntimeError(s) => s.clone(),
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        mlua::Error::MemoryError(s) => fill(tr("out of memory: {s}"), &[("s", &s.to_string())]),
        e => e.to_string(),
    };
    let s = s.split("\nstack traceback").next().unwrap_or("").trim().to_string();
    if s.chars().count() > 300 { s.chars().take(300).collect::<String>() + "…" } else { s }
}

impl Runtime {
    /// Crea el intérprete y corre `init.lua`. Siempre devuelve un plugin; si algo falló queda
    /// desactivado con el error (y se avisa).
    pub fn start(name: &str, dir: &Path, env: &Env) -> Runtime {
        let data = Arc::new(Mutex::new(PluginData::default()));
        let (lua, guard) = match sandbox::new_state(dir) {
            Ok(x) => x,
            Err(e) => {
                // Sin intérprete no hay nada que correr; un estado vacío para cumplir el tipo.
                let rt = Runtime::empty(name, dir, env, data);
                rt.fail(fill(tr("could not create the interpreter: {e}"), &[("e", &describe(&e))]));
                return rt;
            }
        };
        let rt = Runtime {
            name: name.to_string(),
            dir: dir.to_path_buf(),
            data,
            lua,
            guard,
            shared: env.shared.clone(),
            out: env.out.clone(),
            timeout: env.timeout,
            enabled: Cell::new(true),
            error: RefCell::new(None),
        };
        if let Err(e) = install_api(&rt.lua, &rt, env) {
            rt.fail(fill(tr("could not set up the API: {e}"), &[("e", &describe(&e))]));
            return rt;
        }
        let init = dir.join("init.lua");
        // `init.lua` puede ser un enlace (dotfiles): sin O_NOFOLLOW, pero sí archivo regular.
        let src = match crate::sandbox::read_lua_source(&init, false) {
            Ok(s) => s,
            Err(e) => {
                rt.fail(fill(
                    tr("could not read {path}: {e}"),
                    &[("path", &init.display().to_string()), ("e", &e.to_string())],
                ));
                return rt;
            }
        };
        lock(&rt.data).loading = true;
        let chunk_name = format!("@{}", init.display());
        let ok = rt
            .guarded(tr("while loading"), |lua| {
                if src.first() == Some(&0x1b) {
                    return Err(mlua::Error::runtime(tr("init.lua cannot be bytecode")));
                }
                lua.load(&src[..]).set_name(chunk_name).set_mode(mlua::chunk::ChunkMode::Text).exec()
            })
            .is_some();
        let mut d = lock(&rt.data);
        d.loading = false;
        if !ok {
            // Un plugin que no cargó entero no deja nada registrado.
            *d = PluginData::default();
        }
        drop(d);
        rt
    }

    fn empty(name: &str, dir: &Path, env: &Env, data: Arc<Mutex<PluginData>>) -> Runtime {
        let lua = Lua::new_with(mlua::StdLib::NONE, mlua::LuaOptions::default()).unwrap_or_else(|_| Lua::new());
        Runtime {
            name: name.to_string(),
            dir: dir.to_path_buf(),
            data,
            lua,
            guard: Arc::new(Guard::new()),
            shared: env.shared.clone(),
            out: env.out.clone(),
            timeout: env.timeout,
            enabled: Cell::new(true),
            error: RefCell::new(None),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled.get()
    }

    pub fn error(&self) -> Option<String> {
        self.error.borrow().clone()
    }

    /// Desactiva el plugin con un aviso. La app sigue.
    pub fn fail(&self, msg: String) {
        log::warn!(target: "nido_lua", "plugin {}: {msg}", self.name);
        self.enabled.set(false);
        self.out.send(Event::Notice {
            level: NoticeLevel::Warning,
            text: fill(
                tr("Plugin “{name}” disabled: {msg}"),
                &[("name", &self.name.to_string()), ("msg", &msg.to_string())],
            ),
        });
        *self.error.borrow_mut() = Some(msg);
    }

    pub fn set_window(&self, w: WindowId) {
        lock(&self.shared).window = w;
    }

    /// Corre `f` dentro del intérprete con el límite de tiempo. Si falla o se pasa, desactiva
    /// el plugin y devuelve `None`.
    pub fn guarded<R>(&self, what: &str, f: impl FnOnce(&Lua) -> mlua::Result<R>) -> Option<R> {
        if !self.enabled.get() {
            return None;
        }
        let owner = self.guard.enter(self.timeout);
        let r = f(&self.lua);
        let timed_out = self.guard.timed_out();
        if owner {
            self.guard.exit();
        }
        match r {
            Ok(v) if !timed_out => Some(v),
            // Pasó el tiempo aunque el error no llegó hasta aquí (lo convirtió en texto el host,
            // p. ej. al leer un preview): igual se desactiva.
            Ok(_) => {
                self.fail(fill(
                    tr("{what}: exceeded the limit of {ms} ms per call"),
                    &[("what", what), ("ms", &self.timeout.as_millis().to_string())],
                ));
                None
            }
            Err(e) => {
                let msg = if timed_out {
                    fill(
                        tr("{what}: exceeded the limit of {ms} ms per call"),
                        &[("what", what), ("ms", &self.timeout.as_millis().to_string())],
                    )
                } else {
                    format!("{what}: {}", describe(&e))
                };
                self.fail(msg);
                None
            }
        }
    }

    /// Reemplaza `nido.config` (cuando cambia `config.toml`).
    pub fn set_config(&self, config: &Config) {
        if !self.enabled.get() {
            return;
        }
        // Sin metamétodos (`raw_get`): esto corre fuera de cualquier llamada con reloj, y un
        // `setmetatable(_G, { __index = … })` del plugin colgaría la UI.
        let r = (|| -> mlua::Result<()> {
            let Value::Table(nido) = self.lua.globals().raw_get::<Value>("nido")? else { return Ok(()) };
            nido.raw_set("config", config_table(&self.lua, config)?)
        })();
        if let Err(e) = r {
            log::warn!(target: "nido_lua", "plugin {}: no se pudo actualizar nido.config: {e}", self.name);
        }
    }

    pub fn handlers(&self, event: &str) -> Vec<Function> {
        lock(&self.data).handlers.iter().filter(|(n, _)| n == event).map(|(_, f)| f.clone()).collect()
    }
}

fn config_table(lua: &Lua, config: &Config) -> mlua::Result<Value> {
    match toml::Value::try_from(config) {
        Ok(v) => convert::toml_to_lua(lua, &v),
        Err(e) => Err(mlua::Error::runtime(e.to_string())),
    }
}

fn strings(v: &Value) -> mlua::Result<Vec<String>> {
    Ok(match v {
        Value::Nil => vec![],
        Value::String(s) => vec![s.to_str()?.to_string()],
        Value::Table(t) => t.sequence_values::<String>().collect::<mlua::Result<_>>()?,
        _ => return Err(mlua::Error::runtime(tr("expected a string or a list of strings"))),
    })
}

fn menu_context(s: &str) -> mlua::Result<MenuContext> {
    Ok(match s {
        "file" => MenuContext::File,
        "dir" => MenuContext::Dir,
        "empty" => MenuContext::Empty,
        "sidebar" => MenuContext::Sidebar,
        "tab" => MenuContext::Tab,
        "trash" => MenuContext::Trash,
        "header" => MenuContext::Header,
        _ => return Err(mlua::Error::runtime(fill(tr("unknown menu context: {s}"), &[("s", &format!("{s:?}"))]))),
    })
}

fn input_context(s: &str) -> mlua::Result<InputContext> {
    Ok(match s {
        "list" => InputContext::List,
        "text" => InputContext::Text,
        "dialog" => InputContext::Dialog,
        "menu" => InputContext::Menu,
        "pick" => InputContext::Pick,
        _ => return Err(mlua::Error::runtime(fill(tr("unknown shortcut context: {s}"), &[("s", &format!("{s:?}"))]))),
    })
}

fn notice_level(s: Option<&str>) -> NoticeLevel {
    match s {
        Some("warning") | Some("warn") => NoticeLevel::Warning,
        Some("error") => NoticeLevel::Error,
        _ => NoticeLevel::Info,
    }
}

fn require_loading(data: &Mutex<PluginData>, what: &str) -> mlua::Result<()> {
    if lock(data).loading {
        Ok(())
    } else {
        Err(mlua::Error::runtime(fill(tr("{what} can only be called while init.lua is loading"), &[("what", what)])))
    }
}

/// Arma la tabla `nido` del plugin.
fn install_api(lua: &Lua, rt: &Runtime, env: &Env) -> mlua::Result<()> {
    let nido = lua.create_table()?;
    let name = rt.name.clone();
    nido.raw_set("api_version", 1)?;
    let plugin = lua.create_table()?;
    plugin.raw_set("name", name.as_str())?;
    plugin.raw_set("dir", convert::path_str(lua, &rt.dir)?)?;
    nido.raw_set("plugin", plugin)?;
    nido.raw_set("config", config_table(lua, env.config)?)?;

    let n = name.clone();
    nido.raw_set(
        "log",
        lua.create_function(move |_, args: mlua::Variadic<Value>| {
            log::info!(target: "nido_lua", "[{n}] {}", sandbox::join_values(&args));
            Ok(())
        })?,
    )?;

    let out = env.out.clone();
    nido.raw_set(
        "notify",
        lua.create_function(move |_, (text, level): (mlua::LuaString, Option<String>)| {
            let mut text = text.to_string_lossy();
            if let Some((i, _)) = text.char_indices().nth(MAX_NOTICE_CHARS) {
                text.truncate(i);
                text.push('…');
            }
            out.send(Event::Notice { level: notice_level(level.as_deref()), text });
            Ok(())
        })?,
    )?;

    let shared = env.shared.clone();
    nido.raw_set(
        "run",
        lua.create_function(move |_, (id, args): (String, Value)| {
            let args = args_de_plugin(&args)?;
            let mut s = lock(&shared);
            check_queue(&s)?;
            let w = s.window;
            s.queue.push((w, ActionId::owned(id), args));
            Ok(())
        })?,
    )?;

    // ---- nido.action
    let action = lua.create_table()?;
    let data = rt.data.clone();
    action.raw_set(
        "register",
        lua.create_function(move |_, spec: Table| {
            require_loading(&data, "nido.action.register")?;
            let id: String = spec.get("id")?;
            if id.is_empty() || id.contains(char::is_whitespace) {
                return Err(mlua::Error::runtime(fill(tr("invalid action id: {id}"), &[("id", &format!("{id:?}"))])));
            }
            let title: Option<String> = spec.get("title")?;
            let a = ActionSpec {
                title: title.unwrap_or_else(|| id.clone()),
                id,
                icon: spec.get("icon")?,
                run: spec.get("run")?,
                enabled: spec.get("enabled")?,
            };
            lock(&data).actions.push(a);
            Ok(())
        })?,
    )?;
    nido.raw_set("action", action)?;

    // ---- nido.keymap
    let keymap = lua.create_table()?;
    let data = rt.data.clone();
    let out = env.out.clone();
    let n = name.clone();
    keymap.raw_set(
        "bind",
        lua.create_function(move |_, (keys, action, args, when): (String, String, Value, Option<String>)| {
            require_loading(&data, "nido.keymap.bind")?;
            let args = args_de_plugin(&args)?;
            let when = when.as_deref().map(input_context).transpose()?;
            // Un atajo mal escrito no tumba el plugin: se avisa y se ignora.
            let valid = if keys.contains("mouse:") {
                MouseChord::parse(&keys).map(|_| ()).map_err(|e| e.to_string())
            } else {
                KeyChord::parse(&keys).map(|_| ()).map_err(|e| e.to_string())
            };
            if let Err(e) = valid {
                out.send(Event::Notice {
                    level: NoticeLevel::Warning,
                    text: fill(
                        tr("Plugin “{n}”: invalid shortcut {keys}: {e}"),
                        &[("n", &n.to_string()), ("keys", &format!("{keys:?}")), ("e", &e.to_string())],
                    ),
                });
                return Ok(false);
            }
            lock(&data).binds.push(BindRaw { keys: OneOrMany::One(keys), action: ActionId::owned(action), args, when });
            Ok(true)
        })?,
    )?;
    nido.raw_set("keymap", keymap)?;

    // ---- nido.menu
    let menu = lua.create_table()?;
    let data = rt.data.clone();
    menu.raw_set(
        "add",
        lua.create_function(move |_, spec: Table| {
            require_loading(&data, "nido.menu.add")?;
            let context = menu_context(&spec.get::<String>("context")?)?;
            let action: String = spec.get("action")?;
            let when = match spec.get::<Option<Table>>("when")? {
                None => None,
                Some(w) => {
                    let count = match w.get::<Value>("count")? {
                        Value::Nil => None,
                        Value::String(s) => Some(s.to_str()?.to_string()),
                        v => convert::column_text(&v),
                    };
                    Some(MenuWhen {
                        mime: strings(&w.get::<Value>("mime")?)?,
                        count,
                        clipboard: w.get("clipboard")?,
                        writable: w.get("writable")?,
                        enabled: w.get("enabled")?,
                    })
                }
            };
            let item = MenuItem {
                action: Some(ActionId::owned(action)),
                args: args_de_plugin(&spec.get::<Value>("args")?)?,
                label: spec.get("label")?,
                icon: spec.get("icon")?,
                when,
                ..Default::default()
            };
            lock(&data).menus.push(PluginMenuItem { context, item });
            Ok(())
        })?,
    )?;
    nido.raw_set("menu", menu)?;

    // ---- nido.preview
    let preview = lua.create_table()?;
    let data = rt.data.clone();
    preview.raw_set(
        "register",
        lua.create_function(move |_, spec: Table| {
            require_loading(&data, "nido.preview.register")?;
            let mimes = strings(&spec.get::<Value>("mime")?)?;
            if mimes.is_empty() {
                return Err(mlua::Error::runtime(tr("nido.preview.register needs `mime`")));
            }
            lock(&data).previews.push(PreviewSpec { mimes, render: spec.get("render")? });
            Ok(())
        })?,
    )?;
    let data = rt.data.clone();
    let out = env.out.clone();
    preview.raw_set(
        "update",
        lua.create_function(move |_, (path, content): (mlua::LuaString, Value)| {
            let path = lua_path(&path);
            let content = preview_from_lua(&content).map_err(mlua::Error::runtime)?.unwrap_or(PreviewContent::Empty);
            let replies: Vec<ReplyId> = {
                let mut d = lock(&data);
                let (hit, keep): (Vec<_>, Vec<_>) = d.pending_previews.drain(..).partition(|(p, _)| *p == path);
                d.pending_previews = keep.into();
                hit.into_iter().map(|(_, r)| r).collect()
            };
            for reply in &replies {
                out.send(Event::Preview { reply: *reply, content: content.clone() });
            }
            Ok(!replies.is_empty())
        })?,
    )?;
    nido.raw_set("preview", preview)?;

    // ---- nido.column
    let column = lua.create_table()?;
    let data = rt.data.clone();
    let n = name.clone();
    column.raw_set(
        "register",
        lua.create_function(move |_, spec: Table| {
            require_loading(&data, "nido.column.register")?;
            let id: String = spec.get("id")?;
            let title: Option<String> = spec.get("title")?;
            let width: Option<f32> = spec.get("width")?;
            let col = PluginColumn {
                id: ColumnId(format!("plugin:{n}.{id}")),
                title: title.unwrap_or_else(|| id.clone()),
                width: width.unwrap_or(80.0),
            };
            lock(&data).columns.push(ColumnSpec { col, value: spec.get("value")? });
            Ok(())
        })?,
    )?;
    nido.raw_set("column", column)?;

    // ---- nido.on
    let data = rt.data.clone();
    nido.raw_set(
        "on",
        lua.create_function(move |_, (event, f): (String, Function)| {
            lock(&data).handlers.push((event, f));
            Ok(())
        })?,
    )?;

    // ---- nido.cmd
    let cmdt = lua.create_table()?;
    let data = rt.data.clone();
    let shared = env.shared.clone();
    let cmd = env.cmd.clone();
    let marca = env.marca.clone();
    cmdt.raw_set(
        "run",
        lua.create_function(move |_, spec: Table| {
            let argv: Vec<String> = match spec.get::<Option<Table>>("argv")? {
                Some(t) => t
                    .sequence_values::<mlua::LuaString>()
                    .map(|s| s.map(|s| s.to_string_lossy()))
                    .collect::<mlua::Result<_>>()?,
                None => vec![],
            };
            if argv.is_empty() {
                return Err(mlua::Error::runtime(tr("nido.cmd.run needs `argv` with at least the program")));
            }
            let cwd = spec.get::<Option<mlua::LuaString>>("cwd")?.map(|s| lua_path(&s));
            let on_done: Option<Function> = spec.get("on_done")?;
            if lock(&data).spawns.len() >= MAX_SPAWNS {
                return Err(mlua::Error::runtime(fill(
                    tr("nido.cmd.run: {n} processes are already running"),
                    &[("n", &MAX_SPAWNS.to_string())],
                )));
            }
            let reply = ReplyId::fresh();
            let window = lock(&shared).window;
            lock(&data).spawns.insert(reply, (on_done, window));
            let argv = crate::procesos::envolver(&marca, argv)?;
            // Sin candados tomados: el sumidero puede ser síncrono.
            cmd.send(Command::Spawn { argv, cwd, reply: Some(reply), activation_token: None });
            Ok(reply.0 as i64)
        })?,
    )?;
    nido.raw_set("cmd", cmdt)?;

    // ---- nido.fs (solo lectura)
    nido.raw_set("fs", fs_table(lua, &rt.guard)?)?;

    // ---- nido.clipboard
    let clip = lua.create_table()?;
    let shared = env.shared.clone();
    clip.raw_set(
        "set_text",
        lua.create_function(move |_, text: mlua::LuaString| {
            let mut s = lock(&shared);
            check_queue(&s)?;
            let w = s.window;
            let args = ActionArgs::new().with("text", text.to_string_lossy());
            s.queue.push((w, ActionId::new(CLIPBOARD_ACTION), args));
            Ok(())
        })?,
    )?;
    let shared = env.shared.clone();
    clip.raw_set(
        "set_files",
        lua.create_function(move |_, (paths, cut): (Table, Option<bool>)| {
            let paths: Vec<PathBuf> = paths
                .sequence_values::<mlua::LuaString>()
                .map(|s| s.map(|s| lua_path(&s)))
                .collect::<mlua::Result<_>>()?;
            let mut s = lock(&shared);
            check_queue(&s)?;
            let w = s.window;
            let args = ActionArgs::new().set_paths("paths", &paths).with("cut", cut.unwrap_or(false));
            s.queue.push((w, ActionId::new(CLIPBOARD_ACTION), args));
            Ok(())
        })?,
    )?;
    nido.raw_set("clipboard", clip)?;

    lua.globals().raw_set("nido", nido)?;
    Ok(())
}

/// Si la cola de `nido.run` ya está llena.
fn check_queue(s: &Shared) -> mlua::Result<()> {
    if s.queue.len() >= MAX_QUEUE {
        return Err(mlua::Error::runtime(fill(
            tr("nido.run: {n} actions are already queued"),
            &[("n", &MAX_QUEUE.to_string())],
        )));
    }
    Ok(())
}

/// El error de tiempo agotado, para cortar trabajo de Rust que corre dentro de una llamada.
fn timeout_err() -> mlua::Error {
    mlua::Error::runtime(sandbox::TIMEOUT_MSG)
}

/// Lee hasta `max` bytes de `path` de a trozos, cortando si se pasa el tiempo de la llamada.
fn read_capped(path: &Path, max: u64, guard: &Guard) -> mlua::Result<Result<Vec<u8>, String>> {
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return Ok(Err(format!("{}: {e}", path.display()))),
    };
    let mut buf = Vec::new();
    while (buf.len() as u64) < max {
        let want = (max - buf.len() as u64).min(READ_CHUNK);
        match f.by_ref().take(want).read_to_end(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => return Ok(Err(format!("{}: {e}", path.display()))),
        }
        if guard.expired() {
            return Err(timeout_err());
        }
    }
    Ok(Ok(buf))
}

fn fs_table(lua: &Lua, guard: &Arc<Guard>) -> mlua::Result<Table> {
    let fs = lua.create_table()?;
    let g = guard.clone();
    fs.raw_set(
        "read",
        lua.create_function(move |lua, (path, max): (mlua::LuaString, Option<u64>)| {
            let path = lua_path(&path);
            let max = max.unwrap_or(READ_DEFAULT_MAX).min(READ_HARD_MAX);
            if let Err(e) = sandbox::openable(&path) {
                return Ok((Value::Nil, Some(e)));
            }
            match read_capped(&path, max, &g)? {
                Ok(buf) => Ok((Value::String(lua.create_string(&buf)?), None)),
                Err(e) => Ok((Value::Nil, Some(e))),
            }
        })?,
    )?;
    let abiertos = Arc::new(AtomicUsize::new(0));
    fs.raw_set(
        "lines",
        lua.create_function(move |lua, path: mlua::LuaString| {
            let path = lua_path(&path);
            if abiertos.load(Ordering::Relaxed) >= MAX_ABIERTOS {
                // Iteradores sin terminar que ya nadie usa: el recolector los suelta.
                lua.gc_collect()?;
                lua.gc_collect()?;
                if abiertos.load(Ordering::Relaxed) >= MAX_ABIERTOS {
                    return Err(mlua::Error::runtime(fill(
                        tr("nido.fs.lines: {n} files are already open"),
                        &[("n", &MAX_ABIERTOS.to_string())],
                    )));
                }
            }
            let reader =
                match sandbox::openable(&path).and_then(|()| std::fs::File::open(&path).map_err(|e| e.to_string())) {
                    Ok(f) => Some((BufReader::new(f), Abierto::nuevo(&abiertos))),
                    Err(e) => {
                        log::debug!(target: "nido_lua", "nido.fs.lines {}: {e}", path.display());
                        None
                    }
                };
            let reader = Mutex::new(reader);
            lua.create_function(move |lua, ()| {
                let mut g = lock(&reader);
                let Some((r, _)) = g.as_mut() else { return Ok(Value::Nil) };
                let mut line = Vec::new();
                match r.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => {
                        *g = None;
                        Ok(Value::Nil)
                    }
                    Ok(_) => {
                        if line.last() == Some(&b'\n') {
                            line.pop();
                            if line.last() == Some(&b'\r') {
                                line.pop();
                            }
                        }
                        Ok(Value::String(lua.create_string(&line)?))
                    }
                }
            })
        })?,
    )?;
    fs.raw_set(
        "stat",
        lua.create_function(|lua, path: mlua::LuaString| match entry_from_disk(&lua_path(&path)) {
            Some(e) => Ok(Value::Table(entry_table(lua, &e)?)),
            None => Ok(Value::Nil),
        })?,
    )?;
    let g = guard.clone();
    fs.raw_set(
        "list",
        lua.create_function(move |lua, dir: mlua::LuaString| {
            let dir = lua_path(&dir);
            let rd = match std::fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(e) => return Ok((Value::Nil, Some(format!("{}: {e}", dir.display())))),
            };
            // Una carpeta enorme (o en un disco lento) corre en Rust: se mira el reloj.
            let mut paths: Vec<PathBuf> = Vec::new();
            for d in rd.flatten() {
                paths.push(d.path());
                if paths.len().is_multiple_of(256) && g.expired() {
                    return Err(timeout_err());
                }
            }
            paths.sort();
            let t = lua.create_table()?;
            for (i, e) in paths.iter().filter_map(|p| entry_from_disk(p)).enumerate() {
                if i % 256 == 255 && g.expired() {
                    return Err(timeout_err());
                }
                t.raw_set(i + 1, entry_table(lua, &e)?)?;
            }
            Ok((Value::Table(t), None))
        })?,
    )?;
    fs.raw_set(
        "exists",
        lua.create_function(|_, path: mlua::LuaString| Ok(std::fs::symlink_metadata(lua_path(&path)).is_ok()))?,
    )?;
    Ok(fs)
}
