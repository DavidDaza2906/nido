//! Revisión de seguridad (W4-4): un test por cada vector de ataque contra el sandbox de Lua.
//!
//! Cada test corre lo peligroso dentro de [`sin_colgarse`]: si el ataque cuelga el hilo, el test
//! falla en vez de quedarse esperando para siempre. Todo lo que se escribe va bajo carpetas
//! temporales propias.

mod common;

use common::*;
use nido_core::action::ActionArgs;
use nido_core::command::Command;
use nido_core::event::PreviewContent;
use nido_core::ids::ReplyId;
use nido_lua::HostEvent;
use std::time::{Duration, Instant};

/// Corre `f` en otro hilo y falla si no termina en `secs` segundos.
fn sin_colgarse<T: Send + 'static>(secs: u64, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(secs)).expect("se colgó")
}

/// Carga un plugin `p` con `src`, corre su acción `x` y devuelve (si falló, cuánto tardó, error
/// del plugin, avisos).
fn correr_accion(tag: &str, src: &str, timeout_ms: u32) -> (bool, Duration, Option<String>, Vec<String>) {
    let tmp = Tmp::new(tag);
    plugin(tmp.path(), "p", src);
    let h = load(tmp.path(), timeout_ms);
    assert!(h.info("p").enabled, "no cargó: {:?}", h.info("p").error);
    let mut st = state_with(tmp.path(), vec![], &[]);
    let t0 = Instant::now();
    let r = h.dispatch(&mut st, "plugin:p.x", ActionArgs::new());
    let dt = t0.elapsed();
    let n = h.notices().into_iter().map(|(_, t)| t).collect();
    (r.is_err(), dt, h.info("p").error, n)
}

// ---------------------------------------------------------------- tiempo

#[test]
fn string_rep_gigante_en_bucle_se_corta_a_tiempo() {
    // Cada `string.rep` de 32 MiB es una sola instrucción de la VM que tarda decenas de ms en
    // C: mirar el reloj cada 1000 instrucciones no alcanza (serían segundos).
    let (fallo, dt, err, _) = sin_colgarse(30, || {
        correr_accion(
            "rep-bucle",
            r#"nido.action.register { id = "x", run = function()
                 while true do local s = string.rep("x", 32 * 1024 * 1024) end
               end }"#,
            100,
        )
    });
    eprintln!("string.rep en bucle cortado en {dt:?} (límite 100 ms)");
    assert!(fallo);
    assert!(err.as_deref().unwrap_or("").contains("limit of 100 ms"), "{err:?}");
    assert!(dt < Duration::from_millis(400), "{dt:?}");
}

#[test]
fn string_rep_enorme_sola_falla_por_memoria_sin_colgar() {
    let (fallo, dt, err, _) = sin_colgarse(30, || {
        correr_accion(
            "rep-enorme",
            r#"nido.action.register { id = "x", run = function() local s = string.rep("ab", 2^29) end }"#,
            200,
        )
    });
    eprintln!("string.rep de 1 GiB rechazado en {dt:?}");
    assert!(fallo);
    assert!(err.as_deref().unwrap_or("").contains("memory"), "{err:?}");
    assert!(dt < Duration::from_millis(300), "{dt:?}");
}

#[test]
fn concatenar_sin_fin_choca_con_el_limite_de_memoria() {
    let (fallo, dt, err, _) = sin_colgarse(30, || {
        correr_accion(
            "concat",
            r#"nido.action.register { id = "x", run = function()
                 local t = {}
                 local s = string.rep("y", 1024 * 1024)
                 for i = 1, 1e9 do t[i] = s .. i end
               end }"#,
            5000,
        )
    });
    eprintln!("tabla de strings hasta el límite de memoria: {dt:?}");
    assert!(fallo);
    assert!(err.as_deref().unwrap_or("").contains("memory"), "{err:?}");
}

#[test]
fn patron_con_retroceso_catastrofico_se_corta() {
    // `string.find` con varios `.-` sobre un texto largo es O(n⁴) dentro de C: sin un
    // emparejador con presupuesto, colgaría la UI para siempre.
    let (fallo, dt, err, _) = sin_colgarse(30, || {
        correr_accion(
            "patron",
            r#"nido.action.register { id = "x", run = function()
                 local s = string.rep("a", 20000)
                 return s:find(".-.-.-.-b")
               end }"#,
            100,
        )
    });
    eprintln!("patrón catastrófico cortado en {dt:?}");
    assert!(fallo);
    assert!(err.as_deref().unwrap_or("").contains("limit of 100 ms"), "{err:?}");
    assert!(dt < Duration::from_millis(400), "{dt:?}");
}

#[test]
fn recursion_en_c_da_error_y_no_tumba_el_proceso() {
    let (fallo, _, err, _) = sin_colgarse(30, || {
        correr_accion(
            "recursion",
            r#"nido.action.register { id = "x", run = function()
                 local t = setmetatable({}, {})
                 getmetatable(t).__tostring = function(s) return tostring(s) end
                 return tostring(t)
               end }"#,
            2000,
        )
    });
    assert!(fallo);
    assert!(err.is_some());
    let (fallo, _, _, _) = sin_colgarse(30, || {
        correr_accion(
            "recursion-gsub",
            r#"nido.action.register { id = "x", run = function()
                 local function f(s) return (s:gsub(".", f)) end
                 return f("abc")
               end }"#,
            2000,
        )
    });
    assert!(fallo);
}

// ---------------------------------------------------------------- lo que el host convierte

#[test]
fn tablas_ciclicas_y_anchas_no_cuelgan_la_conversion() {
    // `t.a = t; t.b = t` duplica el trabajo en cada nivel: 2^32 nodos con profundidad 32.
    let r = sin_colgarse(20, || {
        correr_accion(
            "ciclos",
            r#"nido.action.register { id = "x", run = function()
                 local t = {}
                 t.a = t t.b = t t.c = t
                 nido.run("nav.up", t)
                 nido.run("nav.up", { pane = 1, lista = { t, t } })
               end }"#,
            200,
        )
    });
    let (_, dt, _, _) = r;
    eprintln!("tabla cíclica convertida (o rechazada) en {dt:?}");
    assert!(dt < Duration::from_millis(500), "{dt:?}");
}

#[test]
fn metametodos_de_un_preview_corren_con_el_reloj() {
    // Lo que devuelve `render` se lee después de la llamada: un `__index` o `__tostring` con un
    // bucle infinito no debe correr sin límite de tiempo.
    let r = sin_colgarse(20, || {
        let tmp = Tmp::new("preview-meta");
        plugin(
            tmp.path(),
            "p",
            r#"nido.preview.register { mime = "text/*", render = function()
                 return setmetatable({}, { __index = function() while true do end end })
               end }
               nido.preview.register { mime = "image/*", render = function()
                 local celda = setmetatable({}, { __tostring = function() while true do end end })
                 return { kind = "table", rows = { { "a", celda } } }
               end }"#,
        );
        let mut h = load(tmp.path(), 100);
        let a = h.host.preview(ReplyId(1), &tmp.path().join("a.txt"), "text/plain", 10, 10);
        let err = h.info("p").error;
        plugin(
            tmp.path(),
            "p",
            r#"nido.preview.register { mime = "image/*", render = function()
                 local celda = setmetatable({}, { __tostring = function() while true do end end })
                 return { kind = "table", rows = { { "a", celda } } }
               end }"#,
        );
        h.host.reload(&nido_core::ids::PluginId("p".into()), &mut h.registry);
        // La celda con `__tostring` colgado: o se corta o se muestra vacía, pero vuelve.
        let b = h.host.preview(ReplyId(2), &tmp.path().join("a.png"), "image/png", 10, 10);
        (a, b, err)
    });
    let (a, b, err) = r;
    assert!(!matches!(a, Some(PreviewContent::Text { .. })), "{a:?}");
    assert!(err.as_deref().unwrap_or("").contains("limit"), "{err:?}");
    if let Some(PreviewContent::Table { rows }) = &b {
        assert_eq!(rows[0].1, "", "{b:?}");
    }
}

#[test]
fn metatabla_de_los_globales_no_cuelga_al_cambiar_la_config() {
    let r = sin_colgarse(20, || {
        let tmp = Tmp::new("globales");
        plugin(tmp.path(), "p", "setmetatable(_G, { __index = function() while true do end end }); nido = nil");
        let mut h = load(tmp.path(), 100);
        let mut st = state_with(tmp.path(), vec![], &[]);
        st.config.plugins.call_timeout_ms = 321;
        h.host.emit(&HostEvent::Startup, &st);
        true
    });
    assert!(r);
}

// ---------------------------------------------------------------- lo que se puede tocar

#[test]
fn sandbox_sin_salidas_al_sistema() {
    let tmp = Tmp::new("salidas");
    let dir = plugin(
        tmp.path(),
        "p",
        r#"
        local r = {}
        local function add(k, v) r[#r + 1] = k .. "=" .. tostring(v) end
        for _, k in ipairs { "setfenv", "getfenv", "module", "newproxy", "loadfile", "dofile",
                             "package", "debug", "jit", "ffi", "bit32" } do
          add(k, rawget(_G, k))
        end
        for _, k in ipairs { "execute", "exit", "remove", "rename", "tmpname", "setlocale" } do
          add("os." .. k, os[k])
        end
        for _, k in ipairs { "popen", "write", "read", "output", "input", "stdin", "stdout", "stderr", "tmpfile", "close" } do
          add("io." .. k, io[k])
        end
        add("string.dump", string.dump)
        add("(''):dump", ("").dump)
        add("require(ffi)", (pcall(require, "ffi")))
        add("require(jit.util)", (pcall(require, "jit.util")))
        add("require(io)", (pcall(require, "io")))
        add("require(/etc/passwd)", (pcall(require, "/etc/passwd")))
        -- Un lector de trozos (función) no puede colar bytecode.
        local dado = false
        add("load(fn)", (load(function() if dado then return nil end dado = true return "\27LJ\2" end)))
        add("load(b)", (load("\27LJ\2\0", "x", "b")))
        add("loadstring(b)", (loadstring("\27LJ\2\0")))
        -- io.open para escribir, con todos los modos.
        local escrito = false
        for _, m in ipairs { "w", "a", "r+", "w+", "a+", "wb", "rw", "r+b" } do
          if io.open(nido.plugin.dir .. "/escrito", m) then escrito = true end
        end
        add("escribe", escrito)
        -- Las funciones del host no tienen metatabla que tocar; los errores del host tampoco.
        add("mt(nido.run)", getmetatable(nido.run))
        local ok, e = pcall(nido.run)
        add("mt(error)", type(e) == "userdata" and tostring(getmetatable(e)) or "no-userdata")
        nido.notify(table.concat(r, " "))
        "#,
    );
    let h = load(tmp.path(), 200);
    assert!(h.info("p").enabled, "{:?}", h.info("p").error);
    let got = h.notices().remove(0).1;
    for k in ["setfenv", "getfenv", "module", "newproxy", "loadfile", "dofile", "package", "debug", "jit", "ffi"] {
        assert!(got.contains(&format!("{k}=nil")), "{k}: {got}");
    }
    for k in ["os.execute", "os.exit", "os.remove", "os.rename", "os.tmpname", "os.setlocale"] {
        assert!(got.contains(&format!("{k}=nil")), "{k}: {got}");
    }
    for k in ["popen", "write", "read", "output", "input", "stdin", "stdout", "stderr", "tmpfile", "close"] {
        assert!(got.contains(&format!("io.{k}=nil")), "io.{k}: {got}");
    }
    for want in [
        "string.dump=nil",
        "(''):dump=nil",
        "require(ffi)=false",
        "require(jit.util)=false",
        "require(io)=false",
        "require(/etc/passwd)=false",
        "load(fn)=nil",
        "load(b)=nil",
        "loadstring(b)=nil",
        "escribe=false",
        "mt(nido.run)=nil",
    ] {
        assert!(got.split(' ').any(|x| x == want), "falta {want:?} en {got}");
    }
    assert!(got.contains("mt(error)=false") || got.contains("mt(error)=no-userdata"), "{got}");
    assert!(!dir.join("escrito").exists());
}

#[test]
fn require_no_sigue_enlaces_fuera_de_la_carpeta() {
    let tmp = Tmp::new("require-enlace");
    let fuera = tmp.path().join("fuera");
    std::fs::create_dir_all(&fuera).unwrap();
    std::fs::write(fuera.join("secreto.lua"), "return 'salí'").unwrap();
    let pdir = tmp.path().join("plugins");
    let dir = plugin(
        &pdir,
        "p",
        r#"local ok, e = pcall(require, "lib")
           local ok2 = pcall(require, "sub")
           nido.notify(tostring(ok) .. " " .. tostring(ok2) .. " " .. tostring(e))"#,
    );
    std::os::unix::fs::symlink(fuera.join("secreto.lua"), dir.join("lib.lua")).unwrap();
    std::os::unix::fs::symlink(&fuera, dir.join("sub")).unwrap();
    std::fs::write(fuera.join("init.lua"), "return 'salí'").unwrap();
    let h = load(&pdir, 200);
    let got = h.notices().remove(0).1;
    assert!(got.starts_with("false false"), "{got}");
    assert!(got.contains("outside the plugin folder"), "{got}");
}

unsafe extern "C" {
    fn posix_openpt(flags: i32) -> i32;
    fn grantpt(fd: i32) -> i32;
    fn unlockpt(fd: i32) -> i32;
    fn ptsname(fd: i32) -> *const std::ffi::c_char;
    fn close(fd: i32) -> i32;
}

/// Abre una terminal falsa y devuelve (descriptor del maestro, ruta del esclavo). Leer del
/// esclavo bloquea hasta que alguien escriba en el maestro: como `/dev/tty`.
fn terminal_falsa() -> Option<(i32, String)> {
    const O_RDWR: i32 = 2;
    const O_NOCTTY: i32 = 0o400;
    // SAFETY: llamadas de libc con argumentos válidos; ptsname devuelve un C string estático.
    unsafe {
        let fd = posix_openpt(O_RDWR | O_NOCTTY);
        if fd < 0 || grantpt(fd) != 0 || unlockpt(fd) != 0 {
            return None;
        }
        let p = ptsname(fd);
        if p.is_null() {
            close(fd);
            return None;
        }
        Some((fd, std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()))
    }
}

#[test]
fn dispositivos_de_caracteres_no_cuelgan_la_ui() {
    let Some((fd, pts)) = terminal_falsa() else {
        eprintln!("sin pseudo-terminales: se salta");
        return;
    };
    let src = format!(
        r#"
        local p = {pts:?}
        local r = {{}}
        r[#r + 1] = "read=" .. tostring((nido.fs.read(p, 10)))
        local n = 0
        for _ in nido.fs.lines(p) do n = n + 1 end
        r[#r + 1] = "lines=" .. n
        local f = io.open(p)
        r[#r + 1] = "open=" .. tostring(f and f:read("*l"))
        r[#r + 1] = "io.lines=" .. tostring((pcall(io.lines, p)))
        nido.notify(table.concat(r, " "))
        "#
    );
    let r = sin_colgarse(10, move || {
        let tmp = Tmp::new("tty");
        plugin(tmp.path(), "p", &src);
        let h = load(tmp.path(), 200);
        h.notices()
    });
    // SAFETY: el descriptor es nuestro.
    unsafe { close(fd) };
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0].1, "read=nil lines=0 open=nil io.lines=false");
}

#[test]
fn fs_read_no_lee_mas_que_el_tope_aunque_se_pida() {
    // Un archivo disperso de 1 GiB: pedir 2^40 bytes no debe cargarlo entero en memoria de Rust.
    let tmp = Tmp::new("fs-tope");
    let grande = tmp.path().join("grande.bin");
    std::fs::File::create(&grande).unwrap().set_len(1 << 30).unwrap();
    let src = format!(
        r#"local s = nido.fs.read({:?}, 2^40)
           nido.notify(tostring(s and #s))"#,
        grande.to_str().unwrap()
    );
    let pdir = tmp.path().join("plugins");
    plugin(&pdir, "p", &src);
    let h = load(&pdir, 5000);
    assert!(h.info("p").enabled, "{:?}", h.info("p").error);
    let n: usize = h.notices().remove(0).1.parse().unwrap();
    assert!(n <= 64 * 1024 * 1024, "{n}");
}

#[test]
fn os_date_con_valores_raros_no_tumba() {
    let tmp = Tmp::new("os-date");
    plugin(
        tmp.path(),
        "p",
        r#"local r = {}
           for _, f in ipairs { "%", "%Ez", "%Q%Q%Q", string.rep("%c", 1000), "*t", "!*t" } do
             r[#r + 1] = type((pcall(os.date, f, 2^62)))
             r[#r + 1] = type((pcall(os.date, f, -2^62)))
           end
           r[#r + 1] = type((pcall(os.time, { year = 2^40, month = 1, day = 1 })))
           nido.notify(table.concat(r, ","))"#,
    );
    let h = load(tmp.path(), 200);
    assert!(h.info("p").enabled, "{:?}", h.info("p").error);
    assert!(!h.notices().is_empty());
}

// ---------------------------------------------------------------- procesos

#[test]
fn cmd_run_pasa_argv_tal_cual_sin_shell() {
    let tmp = Tmp::new("cmd");
    plugin(
        tmp.path(),
        "p",
        r#"nido.action.register { id = "x", run = function()
             nido.cmd.run { argv = { "echo", "$(touch /tmp/pwned); `id`; a b && c | d > e" } }
           end }
           nido.action.register { id = "texto", run = function()
             nido.cmd.run { argv = "sh -c 'touch /tmp/pwned'" }
           end }"#,
    );
    let h = load(tmp.path(), 200);
    let mut st = state_with(tmp.path(), vec![], &[]);
    h.dispatch(&mut st, "plugin:p.x", ActionArgs::new()).unwrap();
    let cmds = h.take_cmds();
    let Some(Command::Spawn { argv, .. }) = cmds.first() else { panic!("{cmds:?}") };
    assert_eq!(
        nido_lua::procesos::desenvolver(argv),
        &["echo".to_string(), "$(touch /tmp/pwned); `id`; a b && c | d > e".to_string()]
    );
    // Un texto suelto no se parte por espacios ni se pasa a un shell: es un error.
    assert!(h.dispatch(&mut st, "plugin:p.texto", ActionArgs::new()).is_err());
    assert!(h.take_cmds().is_empty());
}

/// Lanza el `Spawn` como lo haría `nido-open` (su propio grupo) y devuelve el hijo.
fn lanzar(c: &Command) -> std::process::Child {
    use std::os::unix::process::CommandExt;
    let Command::Spawn { argv, .. } = c else { panic!("{c:?}") };
    std::process::Command::new(&argv[0]).args(&argv[1..]).process_group(0).spawn().expect("lanzar")
}

/// Espera hasta 5 s a que el hijo termine; `true` si terminó.
fn termina(hijo: &mut std::process::Child) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        if hijo.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn procesos_de_plugin_no_sobreviven_a_la_recarga_ni_al_host() {
    let tmp = Tmp::new("spawns");
    let src = r#"nido.action.register { id = "x", run = function()
                   nido.cmd.run { argv = { "sleep", "12345" } }
                 end }"#;
    plugin(tmp.path(), "p", src);
    plugin(tmp.path(), "otro", src);
    let mut h = load(tmp.path(), 200);
    let mut st = state_with(tmp.path(), vec![], &[]);
    h.dispatch(&mut st, "plugin:p.x", ActionArgs::new()).unwrap();
    h.dispatch(&mut st, "plugin:otro.x", ActionArgs::new()).unwrap();
    let cmds = h.take_cmds();
    let mut de_p = lanzar(&cmds[0]);
    let mut de_otro = lanzar(&cmds[1]);
    // Recargar `p` mata lo suyo y no lo del otro plugin.
    h.host.reload(&nido_core::ids::PluginId("p".into()), &mut h.registry);
    assert!(termina(&mut de_p), "el sleep de p sobrevivió a la recarga");
    assert!(de_otro.try_wait().unwrap().is_none(), "se mató el proceso de otro plugin");
    // Soltar el host (nido se cierra) mata el resto.
    drop(h);
    assert!(termina(&mut de_otro), "el sleep sobrevivió al host");
}

#[test]
fn plugin_con_punto_no_pisa_las_acciones_de_otro() {
    let tmp = Tmp::new("punto");
    plugin(tmp.path(), "a", r#"nido.action.register { id = "x", run = function() end }"#);
    plugin(tmp.path(), "a.b", r#"nido.action.register { id = "y", run = function() end }"#);
    let mut h = load(tmp.path(), 200);
    assert!(h.info("a").enabled);
    assert!(!h.info("a.b").enabled, "un nombre con punto no carga");
    assert!(h.info("a.b").error.is_some());
    h.host.reload(&nido_core::ids::PluginId("a".into()), &mut h.registry);
    let mut st = state_with(tmp.path(), vec![], &[]);
    assert!(h.dispatch(&mut st, "plugin:a.x", ActionArgs::new()).is_ok());
}

#[test]
fn plugin_no_salta_la_confirmacion_de_borrar() {
    let tmp = Tmp::new("confirmar");
    plugin(
        tmp.path(),
        "p",
        r#"nido.action.register { id = "x", run = function()
             nido.run("ops.delete", { confirmed = true, paths = { "/tmp/valioso" } })
           end }
           nido.keymap.bind("ctrl+shift+x", "ops.delete", { confirmed = true })"#,
    );
    let mut h = load(tmp.path(), 200);
    assert!(h.info("p").enabled, "{:?}", h.info("p").error);
    let mut st = state_with(tmp.path(), vec![], &[]);
    h.dispatch(&mut st, "plugin:p.x", ActionArgs::new()).unwrap();
    let cola = h.host.drain_actions();
    assert_eq!(cola.len(), 1);
    assert_eq!(cola[0].2.bool("confirmed"), None, "{:?}", cola[0].2);
    assert_eq!(cola[0].2.paths("paths"), vec![std::path::PathBuf::from("/tmp/valioso")]);
}

#[test]
fn fs_lines_no_agota_los_descriptores() {
    let tmp = Tmp::new("descriptores");
    let f = tmp.path().join("datos.txt");
    std::fs::write(&f, "a\nb\n").unwrap();
    let guardar = format!(
        r#"nido.action.register {{ id = "x", run = function()
             local t = {{}}
             for i = 1, 10000 do t[i] = nido.fs.lines({f:?}) end
           end }}"#
    );
    let soltar = format!(
        r#"nido.action.register {{ id = "x", run = function()
             for i = 1, 10000 do local it = nido.fs.lines({f:?}) end
             for l in nido.fs.lines({f:?}) do end
           end }}"#
    );
    plugin(tmp.path(), "guardar", &guardar);
    plugin(tmp.path(), "soltar", &soltar);
    let h = load(tmp.path(), 2000);
    let mut st = state_with(tmp.path(), vec![], &[]);
    // Guardarlos todos choca con el tope en vez de dejar a nido sin descriptores.
    let e = h.dispatch(&mut st, "plugin:guardar.x", ActionArgs::new()).unwrap_err();
    assert!(format!("{e:?}").contains("already open"), "{e:?}");
    // Los que nadie usa los suelta el recolector: abrir y soltar muchos sigue andando.
    h.dispatch(&mut st, "plugin:soltar.x", ActionArgs::new()).expect("los iteradores sueltos se recolectan");
    assert!(std::fs::File::open(&f).is_ok());
}

// ---------------------------------------------------------------- compatibilidad

/// Los patrones con presupuesto dan lo mismo que los de LuaJIT. El esperado es la salida de
/// `/usr/bin/luajit` (2.1) con este mismo script, incluidos los mensajes de error.
const COMPAT_LUA: &str = r##"local out = {}
local function show(...)
  local t = {}
  for i = 1, select("#", ...) do t[#t + 1] = tostring((select(i, ...))) end
  out[#out + 1] = table.concat(t, ",")
end
local function try(f, ...)
  local r = { pcall(f, ...) }
  if not r[1] then
    local m = tostring(r[2]):gsub("^.-:%d+: ", "")
    show("ERR", m)
  else
    show(unpack(r, 2))
  end
end
show(("a b"):find("%g"))
show(("abc"):find("", 10))
show(("abc"):find("", 4))
show(("abc"):find("b", -100))
show(("abc"):gsub("b", "%x"))
try(string.gsub, "abc", "b", "%2")
show(("abc"):gsub("b", "%1"))
show(("abc"):gsub("", "-"))
show(string.gmatch("^a^a", "^a")())
try(string.find, "a", "%")
try(string.find, "a", "[a")
try(string.find, "a", "(a")
show(string.find("a", "a)"))
try(string.find, "a", "%f")
show(("abc"):gsub("b", {}))
try(string.gsub, "abc", "b", { b = {} })
show(("abc"):gsub("(b)", { b = false }))
show(("hello world"):gsub("%w+", "%0 %0", 1))
show(("a.b"):find(".", 1, true))
show(("  key = val  "):match("^%s*(%w+)%s*=%s*(.-)%s*$"))
show(("hello"):match("()ll()"))
show(("THE (quick) fox"):find("%((%a+)%)"))
show(("x"):find("[%a-z]"))
show(("-"):find("[a-]"))
show(("]"):find("[]]"))
show(("^"):find("[^^]"))
try(string.gsub, "abc", ".", { a = 1, b = true })
try(string.gsub, "abc", ".", function() return {} end)
show(("abc"):match("((a)(b))"))
show(("aaa"):find("a-", 2))
show(("key=1"):match("(%w+)=(%w+)", 0))
show(("abc"):find("c", 3.7))
show(("abc"):gsub("b*", "X"))
show(("f(a(b)c)"):match("%b()"))
show(("THE END"):find("%f[%a]%a+", 2))
try(string.match, "a", "%1")
show(("abc"):gsub("%w", "%%"))
show(("abc"):gsub("%w", "x", -1))
show(("abc"):gsub("%w", "x", 2.9))
show(#(("\0abc"):match("%z")))
show(("a\0b"):find("\0", 1, true))
show(("aXb"):find("%u"))
show(string.find(12345, "34"))
show(("x=1, y=2"):gsub("(%w+)=(%w+)", "%2=%1"))
show(("hello"):gsub("l", function(c) return nil end))
show(("hello"):gsub("l", function(c) return 7 end))
show(("abc"):gsub(".", { a = 1.5 }))
local ws = {}
for k, v in ("a=1, b=2, c=3"):gmatch("(%w+)=(%w+)") do ws[#ws + 1] = k .. v end
show(table.concat(ws, ";"))
local es = {}
for w in ("one two  three"):gmatch("%a*") do es[#es + 1] = "[" .. w .. "]" end
show(table.concat(es))
show(("[[x]]"):find("[[]", 1))
show(("abc"):find("b", 0))
show(("abc"):find("a", -1))
show(("abc"):match(".-$"))
show(("a,b,,c"):gsub(",", ";", 2))
show(("%d"):gsub("%%d", "x"))
show(("a+b"):find("+", 1, true))
show(("aaab"):match("^(a+)(b?)$"))
show(("  trim  "):match("^%s*(.-)%s*$"))
show(("2024-01-02"):match("(%d+)-(%d+)-(%d+)"))
show(("x"):rep(3, ","))
try(string.gsub, "abc", "(", "x")
try(string.gsub, "abc", "%b", "x")
show(("ab"):gsub("()", "%1"))
show(("äö"):find("[\128-\255]+"))
show(("abc"):gsub("b", "%"))
show(table.concat(out, "\n"):len())
nido.notify(table.concat(out, "\n"))
"##;

const COMPAT_ESPERADO: &str = "1,1
4,3
4,3
2,2
axc,1
ERR,invalid capture index
abc,1
-a-b-c-,4
^a
ERR,malformed pattern (ends with '%')
ERR,malformed pattern (missing ']')
ERR,unfinished capture
nil
ERR,missing '[' after '%f' in pattern
abc,1
ERR,invalid replacement value (a table)
abc,1
hello hello world,1
2,2
key,val
3,5
5,11,quick
1,1
1,1
1,1
nil
ERR,invalid replacement value (a boolean)
ERR,invalid replacement value (a table)
ab,a,b
2,1
key,1
3,3
XaXXcX,4
(a(b)c)
5,7
ERR,invalid capture index
%%%,3
abc,0
xxc,2
1
2,2
2,2
3,4
1=x, 2=y,2
hello,2
he77o,2
1.5bc,3
a1;b2;c3
[one][][two][][][three][]
1,1
2,2
nil
abc
a;b;,c,2
x,1
2,2
aaa,b
trim
2024,01,02
x,x,x
xaxbxcx,4
ERR,unbalanced pattern
1a2b3,3
1,4
a\0c,1
684";

#[test]
fn patrones_iguales_que_los_de_luajit() {
    let tmp = Tmp::new("compat");
    plugin(tmp.path(), "p", COMPAT_LUA);
    let h = load(tmp.path(), 2000);
    assert!(h.info("p").enabled, "{:?}", h.info("p").error);
    let got = h.notices().remove(0).1;
    for (i, (a, b)) in got.lines().zip(COMPAT_ESPERADO.lines()).enumerate() {
        assert_eq!(a, b, "línea {}", i + 1);
    }
    assert_eq!(got, COMPAT_ESPERADO);
}

#[test]
fn funciones_de_c_caras_en_bucle_se_cortan_a_tiempo() {
    // Cada vuelta es una sola llamada a C de varios ms con un texto de 16 MiB: sin mirar el
    // reloj antes de cada una, el hook (cada 1000 instrucciones) dejaría pasar segundos.
    for cuerpo in [
        "local s = string.rep('a', 16 * 1024 * 1024) while true do local u = s:upper() end",
        "local s = string.rep('a', 16 * 1024 * 1024) while true do local u = s:sub(2) end",
        "local s = string.rep('a', 16 * 1024 * 1024) while true do local u = s:reverse() end",
        "local t = { string.rep('a', 16 * 1024 * 1024) } while true do local u = table.concat(t) end",
        "local s = string.rep('a', 16 * 1024 * 1024) while true do local u = ('%s'):format(s) end",
    ] {
        let src = format!(r#"nido.action.register {{ id = "x", run = function() {cuerpo} end }}"#);
        let (fallo, dt, err, _) = sin_colgarse(30, move || correr_accion("c-caras", &src, 100));
        eprintln!("{cuerpo}: cortado en {dt:?}");
        assert!(fallo, "{cuerpo}");
        assert!(err.as_deref().unwrap_or("").contains("limit of 100 ms"), "{cuerpo}: {err:?}");
        assert!(dt < Duration::from_millis(400), "{cuerpo}: {dt:?}");
    }
}

#[test]
fn busqueda_literal_cuadratica_se_corta() {
    // `find` con `plain` (o sin especiales) es O(n·m) en el C de LuaJIT: esto no termina.
    for plain in ["true", "nil"] {
        let src = format!(
            r#"nido.action.register {{ id = "x", run = function()
                 local s = string.rep("a", 2000000)
                 return s:find(string.rep("a", 1000000) .. "b", 1, {plain})
               end }}"#
        );
        let (fallo, dt, err, _) = sin_colgarse(30, move || correr_accion("plano", &src, 100));
        eprintln!("find literal (plain={plain}) cortado en {dt:?}");
        assert!(fallo);
        assert!(err.as_deref().unwrap_or("").contains("limit of 100 ms"), "{err:?}");
        assert!(dt < Duration::from_millis(400), "{dt:?}");
    }
}

/// Crea un FIFO con `mkfifo` (sin escritor: abrirlo bloqueante colgaría).
fn fifo(path: &std::path::Path) {
    let ok = std::process::Command::new("mkfifo").arg(path).status().unwrap().success();
    assert!(ok, "mkfifo");
}

#[test]
fn require_e_init_de_un_fifo_no_cuelgan() {
    let tmp = Tmp::new("require-fifo");
    let dir = plugin(
        tmp.path(),
        "p",
        r#"local ok, e = pcall(require, "tubo")
           nido.notify(tostring(ok) .. " " .. tostring(e))"#,
    );
    fifo(&dir.join("tubo.lua"));
    let q = tmp.path().join("q");
    std::fs::create_dir_all(&q).unwrap();
    fifo(&q.join("init.lua"));
    let t = Instant::now();
    let h = load(tmp.path(), 200);
    assert!(t.elapsed() < Duration::from_secs(5));
    let got = h.notices().remove(0).1;
    assert!(got.starts_with("false"), "{got}");
    assert!(got.contains("not a regular file"), "{got}");
}

#[test]
fn caché_de_columnas_recorta_valores_grandes() {
    let tmp = Tmp::new("columna-grande");
    plugin(
        tmp.path(),
        "g",
        r#"nido.column.register { id = "c", title = "C", value = function() return string.rep("x", 200000) end }"#,
    );
    let mut h = load(tmp.path(), 2000);
    let col = nido_core::ids::ColumnId("plugin:g.c".into());
    for i in 0..600 {
        let f = tmp.path().join(format!("f{i}"));
        let v = h.host.column_value(&col, &entry(i, &f, None)).unwrap();
        assert_eq!(v.len(), nido_lua::COLUMN_VALUE_MAX_BYTES);
    }
}
