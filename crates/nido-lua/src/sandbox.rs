//! El intérprete de cada plugin: un estado de LuaJIT propio, sin lo peligroso, y el reloj que
//! corta las llamadas que tardan demasiado.
//!
//! Cada plugin tiene **su propio `lua_State`**: así no ve las variables de otros plugins y
//! recargarlo es tirar el estado y crear otro.
//!
//! Lo que se quita: `os.execute`, `os.exit`, `os.remove`, `os.rename`, `os.tmpname`,
//! `io.popen`, `io.open` en escritura, `io.write`/`io.output`/`io.input`, `package`
//! (`loadlib`, `cpath`, módulos C), `debug`, `ffi`, `jit`, `dofile`, `loadfile`,
//! `getfenv`/`setfenv`, `newproxy` (finalizadores sin reloj), `string.dump` y cargar bytecode (`load` solo acepta texto, porque el
//! bytecode malicioso puede corromper la memoria de LuaJIT). `require` busca solo archivos
//! `.lua` dentro de la carpeta del plugin.

use mlua::chunk::ChunkMode;
use mlua::{HookTriggers, Lua, LuaOptions, StdLib, Value, VmState};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Cada cuántas instrucciones de la VM se mira el reloj. Mirar `Instant::now()` cuesta unos
/// 20 ns; cada 1000 instrucciones es menos del 2 % y corta a tiempo.
const HOOK_EVERY: u32 = 1000;

/// Memoria máxima por plugin.
const MEMORY_LIMIT: usize = 128 * 1024 * 1024;

/// El texto del error de tiempo agotado (se reconoce en [`Guard`]).
pub const TIMEOUT_MSG: &str = "nido: la llamada pasó el tiempo máximo";

/// El reloj de una llamada. El hook de instrucciones lo consulta; si pasó el plazo, levanta un
/// error, y lo sigue levantando aunque el plugin lo atrape con `pcall` (ver el preludio).
pub struct Guard {
    epoch: Instant,
    /// Nanosegundos desde `epoch` en que vence la llamada en curso; 0 = no hay llamada.
    deadline: AtomicU64,
    expired: AtomicBool,
}

impl Guard {
    pub(crate) fn new() -> Self {
        Guard { epoch: Instant::now(), deadline: AtomicU64::new(0), expired: AtomicBool::new(false) }
    }

    /// Empieza una llamada. Devuelve `false` si ya había una en curso (llamada anidada: manda
    /// el plazo de la de afuera).
    pub fn enter(&self, timeout: Duration) -> bool {
        if self.deadline.load(Ordering::Relaxed) != 0 {
            return false;
        }
        let at = (self.epoch.elapsed() + timeout).as_nanos().max(1) as u64;
        self.expired.store(false, Ordering::Relaxed);
        self.deadline.store(at, Ordering::Relaxed);
        true
    }

    pub fn exit(&self) {
        self.deadline.store(0, Ordering::Relaxed);
    }

    /// Si la llamada en curso ya pasó su plazo.
    pub fn expired(&self) -> bool {
        if self.expired.load(Ordering::Relaxed) {
            return true;
        }
        let d = self.deadline.load(Ordering::Relaxed);
        if d != 0 && self.epoch.elapsed().as_nanos() as u64 > d {
            self.expired.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    /// Si la última llamada terminó por tiempo.
    pub fn timed_out(&self) -> bool {
        self.expired.load(Ordering::Relaxed)
    }
}

/// Lo que corre antes que el plugin, con acceso a lo que después se esconde.
const PRELUDE: &str = r#"
local expired, find, loadtext, openable, TIMEOUT_MSG =
  __nido_expired, __nido_find, __nido_load, __nido_openable, TIMEOUT
__nido_expired, __nido_find, __nido_load, __nido_openable = nil, nil, nil, nil

-- Los finalizadores (__gc) corren con el hook apagado (LuaJIT lo desactiva durante el GC y al
-- cerrar el estado): un __gc con un bucle infinito colgaría la UI sin que el reloj lo corte.
-- Por eso no hay newproxy y la metatabla de los archivos no se puede tocar desde Lua.
getmetatable(io.stdin).__metatable = false

-- pcall, xpcall y coroutine.resume no pueden tragarse el corte por tiempo.
local raw_pcall, raw_xpcall, raw_resume, err = pcall, xpcall, coroutine.resume, error
local function check(...)
  if expired() then err(TIMEOUT_MSG, 0) end
  return ...
end
pcall = function(...) return check(raw_pcall(...)) end
xpcall = function(...) return check(raw_xpcall(...)) end
coroutine.resume = function(...) return check(raw_resume(...)) end

-- io.open solo para leer.
local raw_open, raw_lines = io.open, io.lines
io = {
  open = function(path, mode)
    mode = mode or "r"
    if mode ~= "r" and mode ~= "rb" then
      return nil, "nido: io.open solo se permite en lectura"
    end
    local ok, e = openable(path)
    if not ok then return nil, e end
    return raw_open(path, mode)
  end,
  lines = function(path, ...)
    -- Sin ruta, io.lines leería la entrada estándar de nido (y se quedaría esperando).
    if type(path) ~= "string" then err("nido: io.lines necesita una ruta", 2) end
    local ok, e = openable(path)
    if not ok then err(e, 2) end
    return raw_lines(path, ...)
  end,
  type = io.type,
}

-- require: solo archivos .lua de la carpeta del plugin.
local loaded = {}
require = function(name)
  if type(name) ~= "string" then err("require: el nombre debe ser texto", 2) end
  local v = loaded[name]
  if v ~= nil then return v end
  local src, chunk = find(name)
  if not src then err(chunk, 2) end
  local f, e = loadtext(src, chunk)
  if not f then err(e, 2) end
  v = f(name)
  if v == nil then v = true end
  loaded[name] = v
  return v
end
"#;

/// Busca `nombre` (con puntos como separador) dentro de `dir`: `nombre.lua` o
/// `nombre/init.lua`. No sale de la carpeta (ni con `..` ni con enlaces).
fn find_module(dir: &Path, name: &str) -> Result<(Vec<u8>, String), String> {
    let ok = !name.is_empty()
        && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.')
        && !name.starts_with('.')
        && !name.contains("..");
    if !ok {
        return Err(format!("require: nombre de módulo no válido: {name:?}"));
    }
    let rel = name.replace('.', "/");
    let root = std::fs::canonicalize(dir).map_err(|e| format!("require: {e}"))?;
    for cand in [root.join(format!("{rel}.lua")), root.join(&rel).join("init.lua")] {
        let Ok(real) = std::fs::canonicalize(&cand) else { continue };
        if !real.starts_with(&root) {
            return Err(format!("require: {name} está fuera de la carpeta del plugin"));
        }
        let src = std::fs::read(&real).map_err(|e| format!("require {name}: {e}"))?;
        return Ok((src, format!("@{}", cand.display())));
    }
    Err(format!("módulo no encontrado: {name} (solo archivos .lua dentro de la carpeta del plugin)"))
}

/// Si se puede abrir `path` para leer sin colgar el hilo: abrir un FIFO sin escritor (o
/// leer un socket) bloquea dentro de C, donde el reloj no corta. Los que no existen pasan (el
/// error lo da la apertura).
pub fn openable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt;
    match std::fs::metadata(path) {
        Ok(md) if md.file_type().is_fifo() || md.file_type().is_socket() => {
            Err(format!("{}: nido no abre FIFOs ni sockets desde plugins", path.display()))
        }
        _ => Ok(()),
    }
}

/// Carga texto Lua (nunca bytecode).
fn load_text(lua: &Lua, src: &[u8], name: &str, env: Option<mlua::Table>) -> mlua::Result<mlua::Function> {
    if src.first() == Some(&0x1b) {
        return Err(mlua::Error::runtime("nido: no se puede cargar bytecode"));
    }
    let mut chunk = lua.load(src).set_name(name).set_mode(ChunkMode::Text);
    if let Some(env) = env {
        chunk = chunk.set_environment(env);
    }
    chunk.into_function()
}

/// Crea el estado de un plugin, ya sin lo peligroso.
pub fn new_state(dir: &Path) -> mlua::Result<(Lua, Arc<Guard>)> {
    let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::BIT | StdLib::OS | StdLib::IO;
    let lua = Lua::new_with(libs, LuaOptions::default())?;
    // LuaJIT con el asignador de mlua: si no se puede poner el límite, se sigue sin él.
    if let Err(e) = lua.set_memory_limit(MEMORY_LIMIT) {
        log::debug!(target: "nido_lua", "sin límite de memoria: {e}");
    }

    let guard = Arc::new(Guard::new());
    let g = guard.clone();
    // Hook global (no por hilo): así también corta dentro de corrutinas.
    lua.set_global_hook(HookTriggers::new().every_nth_instruction(HOOK_EVERY), move |_, _| {
        if g.expired() { Err(mlua::Error::runtime(TIMEOUT_MSG)) } else { Ok(VmState::Continue) }
    })?;

    let globals = lua.globals();
    for k in ["dofile", "loadfile", "getfenv", "setfenv", "module", "newproxy", "package", "debug", "jit", "ffi"] {
        globals.raw_set(k, Value::Nil)?;
    }
    let os: mlua::Table = globals.get("os")?;
    let safe_os = lua.create_table()?;
    for k in ["clock", "date", "time", "difftime", "getenv"] {
        safe_os.raw_set(k, os.get::<Value>(k)?)?;
    }
    globals.raw_set("os", safe_os)?;
    let string: mlua::Table = globals.get("string")?;
    string.raw_set("dump", Value::Nil)?;

    // load / loadstring solo con texto.
    let load = lua.create_function(
        |lua, (chunk, name, _mode, env): (Value, Option<String>, Option<String>, Option<mlua::Table>)| {
            let Value::String(s) = chunk else {
                return Ok((Value::Nil, Some("nido: load solo acepta texto".to_string())));
            };
            match load_text(lua, &s.as_bytes(), name.as_deref().unwrap_or("=(load)"), env) {
                Ok(f) => Ok((Value::Function(f), None)),
                Err(e) => Ok((Value::Nil, Some(e.to_string()))),
            }
        },
    )?;
    globals.raw_set("load", load.clone())?;
    globals.raw_set("loadstring", load)?;
    globals.raw_set(
        "print",
        lua.create_function(|_, args: mlua::Variadic<Value>| {
            log::info!(target: "nido_lua", "{}", join_values(&args));
            Ok(())
        })?,
    )?;

    let g = guard.clone();
    globals.raw_set("__nido_expired", lua.create_function(move |_, ()| Ok(g.expired()))?)?;
    let root: PathBuf = dir.to_path_buf();
    globals.raw_set(
        "__nido_find",
        lua.create_function(move |lua, name: String| match find_module(&root, &name) {
            Ok((src, chunk)) => Ok((Value::String(lua.create_string(src)?), chunk)),
            Err(e) => Ok((Value::Nil, e)),
        })?,
    )?;
    globals.raw_set(
        "__nido_load",
        lua.create_function(|lua, (src, name): (mlua::LuaString, String)| {
            match load_text(lua, &src.as_bytes(), &name, None) {
                Ok(f) => Ok((Value::Function(f), None)),
                Err(e) => Ok((Value::Nil, Some(e.to_string()))),
            }
        })?,
    )?;
    globals.raw_set(
        "__nido_openable",
        lua.create_function(|_, path: mlua::LuaString| {
            let path = PathBuf::from(std::ffi::OsString::from_vec(path.as_bytes().to_vec()));
            Ok(match openable(&path) {
                Ok(()) => (true, None),
                Err(e) => (false, Some(e)),
            })
        })?,
    )?;
    globals.raw_set("TIMEOUT", TIMEOUT_MSG)?;
    lua.load(PRELUDE).set_name("=nido-preludio").set_mode(ChunkMode::Text).exec()?;
    globals.raw_set("TIMEOUT", Value::Nil)?;
    Ok((lua, guard))
}

/// Los argumentos de `print` / `nido.log` como una línea.
pub fn join_values(args: &[Value]) -> String {
    args.iter()
        .map(|v| match v {
            Value::String(s) => s.to_string_lossy(),
            v => v.to_string().unwrap_or_else(|_| format!("{v:?}")),
        })
        .collect::<Vec<_>>()
        .join("\t")
}
