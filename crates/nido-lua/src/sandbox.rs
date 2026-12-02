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
//!
//! Lo que se cambia: `string.find`/`match`/`gmatch`/`gsub` (ver `patron`), porque los de
//! LuaJIT pueden tardar para siempre dentro de C; y las funciones de C cuyo trabajo crece con el
//! tamaño (`string.rep`, `table.concat`, `string.upper` de un texto grande…) miran el reloj antes
//! de empezar. El hook corre cada 1000 instrucciones y además del reloj mira cuánta pila nativa
//! lleva la llamada (la recursión que pasa por C no tiene tope en LuaJIT y mataría el proceso).

use mlua::chunk::ChunkMode;
use mlua::{HookTriggers, Lua, LuaOptions, StdLib, Value, VmState};
use nido_core::i18n::{fill, tr};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Cada cuántas instrucciones de la VM se mira el reloj. Mirar `Instant::now()` cuesta unos
/// 20 ns; cada 1000 instrucciones es menos del 2 % y corta a tiempo.
const HOOK_EVERY: u32 = 1000;

/// Memoria máxima por plugin.
pub(crate) const MEMORY_LIMIT: usize = 128 * 1024 * 1024;

/// Pila nativa máxima que puede usar una llamada. LuaJIT no limita la recursión que pasa por C
/// (`__tostring` que llama a `tostring`, `gsub` con una función que llama a `gsub`…): sin este
/// tope desborda la pila y el proceso entero muere con SIGSEGV. El hilo de la UI tiene 8 MiB.
const MAX_NATIVE_STACK: usize = 1024 * 1024;

/// El texto del error de pila agotada.
pub const STACK_MSG: &str = "nido: too much recursion through C functions";

/// El texto del error de tiempo agotado (se reconoce en [`Guard`]).
pub const TIMEOUT_MSG: &str = "nido: the call exceeded the time limit";

/// El reloj de una llamada. El hook de instrucciones lo consulta; si pasó el plazo, levanta un
/// error, y lo sigue levantando aunque el plugin lo atrape con `pcall` (ver el preludio).
pub struct Guard {
    epoch: Instant,
    /// Nanosegundos desde `epoch` en que vence la llamada en curso; 0 = no hay llamada.
    deadline: AtomicU64,
    expired: AtomicBool,
    /// Dirección aproximada del fondo de la pila nativa al empezar la llamada (0 = sin llamada).
    stack_base: AtomicUsize,
}

/// La dirección de una variable local: dónde está ahora la pila nativa (crece hacia abajo en
/// x86-64 y aarch64).
#[inline(never)]
fn stack_here() -> usize {
    let probe = 0u8;
    std::hint::black_box(&probe) as *const u8 as usize
}

impl Guard {
    pub(crate) fn new() -> Self {
        Guard {
            epoch: Instant::now(),
            deadline: AtomicU64::new(0),
            expired: AtomicBool::new(false),
            stack_base: AtomicUsize::new(0),
        }
    }

    /// Empieza una llamada. Devuelve `false` si ya había una en curso (llamada anidada: manda
    /// el plazo de la de afuera).
    pub fn enter(&self, timeout: Duration) -> bool {
        if self.deadline.load(Ordering::Relaxed) != 0 {
            return false;
        }
        let at = (self.epoch.elapsed() + timeout).as_nanos().max(1) as u64;
        self.expired.store(false, Ordering::Relaxed);
        self.stack_base.store(stack_here(), Ordering::Relaxed);
        self.deadline.store(at, Ordering::Relaxed);
        true
    }

    pub fn exit(&self) {
        self.deadline.store(0, Ordering::Relaxed);
        self.stack_base.store(0, Ordering::Relaxed);
    }

    /// Si la llamada en curso ya usó más pila nativa de la que se le permite.
    pub fn stack_exhausted(&self) -> bool {
        let base = self.stack_base.load(Ordering::Relaxed);
        base != 0 && base.saturating_sub(stack_here()) > MAX_NATIVE_STACK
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
const PRELUDE: &str = r##"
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

-- Las funciones de C que hacen trabajo proporcional al tamaño de lo que reciben o devuelven
-- (`string.rep` de 32 MiB son milisegundos en pocas instrucciones de la VM): miran el reloj
-- antes de empezar, si no un bucle de ellas pasaría el límite muchas veces entre dos vueltas
-- del hook de instrucciones.
do
  local type = type
  local function always(f) return function(...) check() return f(...) end end
  local function big(f)
    return function(s, ...)
      if type(s) == "string" and #s > 65536 then check() end
      return f(s, ...)
    end
  end
  string.rep, table.concat, table.sort = always(string.rep), always(table.concat), always(table.sort)
  string.format = always(string.format)
  for _, k in ipairs { "sub", "upper", "lower", "reverse", "byte" } do string[k] = big(string[k]) end
end

-- Los patrones de LuaJIT corren enteros en C, sin reloj (`("a"):rep(2e4):find(".-.-.-b")`
-- no termina nunca). Aquí se arman en Lua sobre `__nido_pm` (patron.rs), que empareja mirando
-- el reloj: lo demás (argumentos, reemplazos, la función de gsub) corre en Lua, con el hook.
do
  local PM, ERR = __nido_pm, __nido_perr
  __nido_pm, __nido_perr = nil, nil
  local nfind, sub, byte, fmt, concat = string.find, string.sub, string.byte, string.format, table.concat
  local type, tostring, tonumber, select, unpack, floor, ceil =
    type, tostring, tonumber, select, unpack, math.floor, math.ceil
  string.gfind = nil

  local function got(v) if v == nil then return "no value" end return type(v) end
  -- Un argumento de texto (los números se convierten, como en Lua).
  local function S(v, n, f)
    local t = type(v)
    if t == "string" then return v end
    if t == "number" then return tostring(v) end
    err(fmt("bad argument #%d to '%s' (string expected, got %s)", n, f, got(v)), 3)
  end
  -- Un entero opcional (los decimales se truncan, como en LuaJIT).
  local function I(v, d, n, f)
    if v == nil then return d end
    local x = tonumber(v)
    if not x then err(fmt("bad argument #%d to '%s' (number expected, got %s)", n, f, got(v)), 3) end
    if x ~= x then return 0 end
    if x >= 0 then return floor(x) end
    return ceil(x)
  end
  -- La posición inicial (base 1, negativa desde el final) como índice base 0 en [0, len].
  local function start(i, len)
    if i < 0 then i = len + i + 1 end
    i = i - 1
    if i < 0 then return 0 end
    if i > len then return len end
    return i
  end

  local function F(a, ...)
    if a == ERR then err((...), 2) end
    if a == nil then return nil end
    return a + 1, ...
  end
  string.find = function(s, p, init, plain)
    s, p = S(s, 1, "find"), S(p, 2, "find")
    local i = start(I(init, 1, 3, "find"), #s)
    if plain or not nfind(p, "[%^%$%*%+%?%.%(%[%%%-]") then return F(PM(s, p, i, 3, 0)) end
    return F(PM(s, p, i, 0, 32))
  end

  local function M(s, a, b, ...)
    if a == ERR then err(b, 2) end
    if a == nil then return nil end
    if select("#", ...) == 0 then return sub(s, a + 1, b) end
    return ...
  end
  string.match = function(s, p, init)
    s, p = S(s, 1, "match"), S(p, 2, "match")
    return M(s, PM(s, p, start(I(init, 1, 3, "match"), #s), 0, 32))
  end

  string.gmatch = function(s, p)
    s, p = S(s, 1, "gmatch"), S(p, 2, "gmatch")
    -- gmatch no toma el `^` como ancla (Lua 5.1): modo 2, buscar sin ancla.
    local pos, len = 0, #s
    local function step(a, b, ...)
      if a == ERR then err(b, 2) end
      if a == nil then pos = len + 1 return nil end
      if b == a then pos = b + 1 else pos = b end
      if select("#", ...) == 0 then return sub(s, a + 1, b) end
      return ...
    end
    return function()
      if pos > len then return nil end
      return step(PM(s, p, pos, 2, 32))
    end
  end
  -- El reemplazo de texto: `%0`–`%9` y `%x` → `x`; un `%` al final agrega un NUL, como LuaJIT.
  local function expand(repl, s, r)
    local o, n, j = {}, 0, 1
    while true do
      local k = nfind(repl, "%", j, true)
      n = n + 1
      if not k then o[n] = sub(repl, j) break end
      o[n] = sub(repl, j, k - 1)
      local d = byte(repl, k + 1)
      n = n + 1
      if d == nil then o[n] = "\0" break end
      if d < 48 or d > 57 then
        o[n] = sub(repl, k + 1, k + 1)
      elseif d == 48 or (d == 49 and r[3] == nil) then
        o[n] = sub(s, r[1] + 1, r[2])
      else
        local c = r[d - 46]
        if c == nil then err("invalid capture index", 3) end
        o[n] = tostring(c)
      end
      j = k + 2
    end
    return concat(o)
  end
  string.gsub = function(s, p, repl, max)
    s, p = S(s, 1, "gsub"), S(p, 2, "gsub")
    local tr = type(repl)
    if tr == "number" then repl, tr = tostring(repl), "string" end
    if tr ~= "string" and tr ~= "table" and tr ~= "function" then
      err(fmt("bad argument #3 to 'gsub' (string/function/table expected, got %s)", got(repl)), 2)
    end
    local len = #s
    max = I(max, len + 1, 4, "gsub")
    local mode = 2
    if byte(p, 1) == 94 then p, mode = sub(p, 2), 1 end
    -- Con un texto sin `%` no hacen falta las capturas.
    local plain = tr == "string" and not nfind(repl, "%", 1, true)
    local want = plain and 0 or 32
    local buf, nb, i, n = {}, 0, 0, 0
    while n < max do
      local r = { PM(s, p, i, mode, want) }
      local a, b = r[1], r[2]
      if a == ERR then err(b, 2) end
      if a == nil then break end
      if a > i then nb = nb + 1 buf[nb] = sub(s, i + 1, a) end
      n = n + 1
      local v
      if plain then
        v = repl
      elseif tr == "string" then
        v = expand(repl, s, r)
      else
        if tr == "table" then
          if r[3] == nil then v = repl[sub(s, a + 1, b)] else v = repl[r[3]] end
        elseif r[3] == nil then
          v = repl(sub(s, a + 1, b))
        else
          v = repl(unpack(r, 3))
        end
        local tv = type(v)
        if v == nil or v == false then
          v = sub(s, a + 1, b)
        elseif tv == "number" then
          v = tostring(v)
        elseif tv ~= "string" then
          err("invalid replacement value (a " .. tv .. ")", 2)
        end
      end
      nb = nb + 1 buf[nb] = v
      if b > a then
        i = b
      else
        if a < len then nb = nb + 1 buf[nb] = sub(s, a + 1, a + 1) end
        i = a + 1
      end
      if mode == 1 or i > len then break end
    end
    if i < len then nb = nb + 1 buf[nb] = sub(s, i + 1) end
    return concat(buf), n
  end
end


-- io.open solo para leer.
local raw_open, raw_lines = io.open, io.lines
io = {
  open = function(path, mode)
    mode = mode or "r"
    if mode ~= "r" and mode ~= "rb" then
      return nil, "nido: io.open is only allowed for reading"
    end
    local ok, e = openable(path)
    if not ok then return nil, e end
    return raw_open(path, mode)
  end,
  lines = function(path, ...)
    -- Sin ruta, io.lines leería la entrada estándar de nido (y se quedaría esperando).
    if type(path) ~= "string" then err("nido: io.lines needs a path", 2) end
    local ok, e = openable(path)
    if not ok then err(e, 2) end
    return raw_lines(path, ...)
  end,
  type = io.type,
}

-- require: solo archivos .lua de la carpeta del plugin.
local loaded = {}
require = function(name)
  if type(name) ~= "string" then err("require: the name must be a string", 2) end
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
"##;

/// Busca `nombre` (con puntos como separador) dentro de `dir`: `nombre.lua` o
/// `nombre/init.lua`. No sale de la carpeta (ni con `..` ni con enlaces).
fn find_module(dir: &Path, name: &str) -> Result<(Vec<u8>, String), String> {
    let ok = !name.is_empty()
        && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.')
        && !name.starts_with('.')
        && !name.contains("..");
    if !ok {
        return Err(fill(tr("require: invalid module name: {name}"), &[("name", &format!("{name:?}"))]));
    }
    let rel = name.replace('.', "/");
    let root = std::fs::canonicalize(dir).map_err(|e| format!("require: {e}"))?;
    for cand in [root.join(format!("{rel}.lua")), root.join(&rel).join("init.lua")] {
        let Ok(real) = std::fs::canonicalize(&cand) else { continue };
        if !real.starts_with(&root) {
            return Err(fill(tr("require: {name} is outside the plugin folder"), &[("name", name)]));
        }
        let src = read_lua_source(&real, true).map_err(|e| format!("require {name}: {e}"))?;
        return Ok((src, format!("@{}", cand.display())));
    }
    Err(fill(tr("module not found: {name} (only .lua files inside the plugin folder)"), &[("name", name)]))
}

/// Tope de tamaño de un archivo Lua (`init.lua` o un módulo de `require`).
const LUA_SOURCE_MAX: u64 = 4 << 20;

/// Lee un archivo Lua sin colgar el hilo: abre con `O_NONBLOCK` (un FIFO sin escritor no duerme
/// en `open`), comprueba con `fstat` sobre el mismo descriptor que es un archivo regular (sin
/// carrera con la ruta), pone un tope de tamaño y lee de ese descriptor. Con `nofollow` la ruta
/// final no puede ser un enlace (para rutas ya resueltas con `canonicalize`).
pub(crate) fn read_lua_source(path: &Path, nofollow: bool) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let mut flags = libc::O_NONBLOCK;
    if nofollow {
        flags |= libc::O_NOFOLLOW;
    }
    let f = std::fs::OpenOptions::new().read(true).custom_flags(flags).open(path)?;
    let m = f.metadata()?;
    if !m.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, tr("not a regular file")));
    }
    if m.len() > LUA_SOURCE_MAX {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, tr("file too large")));
    }
    let mut out = Vec::new();
    f.take(LUA_SOURCE_MAX + 1).read_to_end(&mut out)?;
    if out.len() as u64 > LUA_SOURCE_MAX {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, tr("file too large")));
    }
    Ok(out)
}

/// Si se puede abrir `path` para leer sin colgar el hilo: abrir un FIFO sin escritor, leer un
/// socket o una terminal (`/dev/tty`, `/dev/pts/N`, `/dev/stdin`) bloquea dentro de C, donde el
/// reloj no corta; `/dev/zero` o `/dev/urandom` no terminan nunca. Solo se abren archivos
/// normales y carpetas. Los que no existen pasan (el error lo da la apertura).
pub fn openable(path: &Path) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(md) if !(md.is_file() || md.is_dir()) => Err(fill(
            tr("{path}: nido does not open FIFOs, sockets or devices from plugins"),
            &[("path", &path.display().to_string())],
        )),
        _ => Ok(()),
    }
}

/// Carga texto Lua (nunca bytecode).
fn load_text(lua: &Lua, src: &[u8], name: &str, env: Option<mlua::Table>) -> mlua::Result<mlua::Function> {
    if src.first() == Some(&0x1b) {
        return Err(mlua::Error::runtime(tr("nido: bytecode cannot be loaded")));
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
    // Hook global (no por hilo): así también corta dentro de corrutinas. No corre en cada
    // llamada (encarecería todo el código de los plugins): lo caro que corre en C mira el reloj
    // por su cuenta (ver el preludio y `patron`).
    let triggers = HookTriggers::new().every_nth_instruction(HOOK_EVERY);
    lua.set_global_hook(triggers, move |_, _| {
        if g.expired() {
            Err(mlua::Error::runtime(TIMEOUT_MSG))
        } else if g.stack_exhausted() {
            Err(mlua::Error::runtime(STACK_MSG))
        } else {
            Ok(VmState::Continue)
        }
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
    // Los patrones de LuaJIT corren sin reloj dentro de C: se cambian por unos con presupuesto.
    crate::patron::install(&lua, &guard)?;

    // load / loadstring solo con texto.
    let load = lua.create_function(
        |lua, (chunk, name, _mode, env): (Value, Option<String>, Option<String>, Option<mlua::Table>)| {
            let Value::String(s) = chunk else {
                return Ok((Value::Nil, Some(tr("nido: load only accepts text").to_string())));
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
