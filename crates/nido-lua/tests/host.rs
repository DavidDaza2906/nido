//! El host: sandbox, límite de tiempo, errores, cola de `nido.run`, recarga, previews que
//! tardan, eventos y atajos.

mod common;

use common::*;
use nido_core::action::{ActionArgs, ActionId};
use nido_core::command::Command;
use nido_core::config::InputContext;
use nido_core::event::{Event, NoticeLevel, PreviewContent};
use nido_core::ids::{JobId, PluginId, ReplyId};
use nido_core::input::KeyChord;
use nido_core::location::Location;
use nido_core::state::{ClipMode, JobKind};
use nido_lua::{CLIPBOARD_ACTION, HostEvent};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- sandbox

#[test]
fn sandbox_quita_lo_peligroso() {
    let tmp = Tmp::new("sandbox");
    let dir = plugin(
        tmp.path(),
        "inspector",
        r#"
        local r = {}
        local function add(k, v) r[#r + 1] = k .. "=" .. tostring(v) end
        add("os.execute", type(os.execute))
        add("os.exit", type(os.exit))
        add("os.remove", type(os.remove))
        add("os.time", type(os.time))
        add("io.popen", type(io.popen))
        add("io.write", type(io.write))
        add("package", type(package))
        add("debug", type(debug))
        add("jit", type(jit))
        add("ffi", type(ffi))
        add("loadfile", type(loadfile))
        add("dofile", type(dofile))
        add("getfenv", type(getfenv))
        add("string.dump", type(string.dump))
        local f, e = io.open(nido.plugin.dir .. "/escrito", "w")
        add("io.open(w)", f)
        add("io.open(r)", io.type(io.open(nido.plugin.dir .. "/init.lua", "r")))
        add("load(bytecode)", (load("\27LJ\2\0garbage")))
        add("load(texto)", load("return 1 + 1")())
        add("require(C)", (pcall(require, "modc")))
        add("require(..)", (pcall(require, "..escape")))
        add("require(lua)", require("util").doble(21))
        add("require(cache)", require("util") == require("util"))
        nido.notify(table.concat(r, " "))
        "#,
    );
    std::fs::write(dir.join("util.lua"), "return { doble = function(x) return x * 2 end }").unwrap();
    // Un "módulo C" al lado: require no lo carga (no hay cpath ni loadlib).
    std::fs::write(dir.join("modc.so"), b"\x7fELF no es real").unwrap();
    std::fs::write(tmp.path().join("escape.lua"), "return 'salí de la carpeta'").unwrap();

    let h = load(tmp.path(), 200);
    assert!(h.info("inspector").enabled, "{:?}", h.info("inspector").error);
    let n = h.notices();
    assert_eq!(n.len(), 1, "{n:?}");
    let got = &n[0].1;
    for want in [
        "os.execute=nil",
        "os.exit=nil",
        "os.remove=nil",
        "os.time=function",
        "io.popen=nil",
        "io.write=nil",
        "package=nil",
        "debug=nil",
        "jit=nil",
        "ffi=nil",
        "loadfile=nil",
        "dofile=nil",
        "getfenv=nil",
        "string.dump=nil",
        "io.open(w)=nil",
        "io.open(r)=file",
        "load(bytecode)=nil",
        "load(texto)=2",
        "require(C)=false",
        "require(..)=false",
        "require(lua)=42",
        "require(cache)=true",
    ] {
        assert!(got.split(' ').any(|x| x == want), "falta {want:?} en {got}");
    }
    assert!(!dir.join("escrito").exists(), "io.open en escritura no creó nada");
}

#[test]
fn sandbox_os_execute_io_popen_y_require_c_fallan_y_desactivan() {
    let tmp = Tmp::new("sandbox-fallan");
    let marca = tmp.path().join("marca");
    let m = marca.to_string_lossy();
    plugin(tmp.path(), "exec", &format!(r#"os.execute("touch {m}")"#));
    plugin(tmp.path(), "popen", &format!(r#"io.popen("touch {m}")"#));
    plugin(tmp.path(), "loadlib", r#"package.loadlib("/usr/lib/libc.so.6", "system")"#);
    plugin(tmp.path(), "reqc", r#"require("socket.core")"#);
    plugin(tmp.path(), "bueno", "nido.notify('cargué')");
    let h = load(tmp.path(), 200);
    for name in ["exec", "popen", "loadlib", "reqc"] {
        let info = h.info(name);
        assert!(!info.enabled, "{name} debería quedar desactivado");
        let err = info.error.expect("con el error");
        assert!(err.starts_with("while loading:"), "{name}: {err}");
    }
    assert!(h.info("reqc").error.unwrap().contains("module not found: socket.core"));
    assert!(h.info("bueno").enabled);
    assert!(!marca.exists(), "ningún proceso se lanzó");
    let n = h.notices();
    assert_eq!(n.iter().filter(|(l, t)| *l == NoticeLevel::Warning && t.contains("disabled")).count(), 4, "{n:?}");
    assert!(n.iter().any(|(_, t)| t == "cargué"));
}

#[test]
fn cada_plugin_en_su_entorno() {
    let tmp = Tmp::new("entornos");
    plugin(tmp.path(), "a", "X = 'de a'; nido.on('startup', function() nido.notify('a ve ' .. tostring(X)) end)");
    plugin(
        tmp.path(),
        "b",
        "nido.on('startup', function() nido.notify('b ve ' .. tostring(X)) end); string.upper = nil",
    );
    let mut h = load(tmp.path(), 200);
    let st = state_with(tmp.path(), vec![], &[]);
    h.host.emit(&HostEvent::Startup, &st);
    let n: Vec<String> = h.notices().into_iter().map(|(_, t)| t).collect();
    assert_eq!(n, ["a ve de a", "b ve nil"]);
    // Lo que rompe b (string.upper) no afecta a a.
    plugin(tmp.path(), "a", "nido.on('startup', function() nido.notify(string.upper('ok')) end)");
    h.host.reload(&PluginId("a".into()), &mut h.registry);
    h.host.emit(&HostEvent::Startup, &st);
    assert_eq!(h.notices()[0].1, "OK");
}

// ---------------------------------------------------------------- tiempo

#[test]
fn timeout_corta_un_while_true_y_desactiva_sin_panico() {
    let tmp = Tmp::new("timeout");
    plugin(
        tmp.path(),
        "colgado",
        r#"
        nido.action.register { id = "colgar", run = function() while true do end end }
        nido.action.register { id = "pcall", run = function()
          while true do pcall(function() while true do end end) end
        end }
        "#,
    );
    plugin(
        tmp.path(),
        "corrutina",
        r#"nido.action.register { id = "co", run = function()
          local co = coroutine.create(function() while true do end end)
          while true do coroutine.resume(co) end
        end }"#,
    );
    plugin(tmp.path(), "sano", "nido.action.register { id = 'hola', run = function() nido.notify('hola') end }");
    let h = load(tmp.path(), 100);
    let mut st = state_with(tmp.path(), vec![], &[]);

    let t0 = Instant::now();
    let r = h.dispatch(&mut st, "plugin:colgado.colgar", ActionArgs::new());
    let dt = t0.elapsed();
    eprintln!("while true cortado en {dt:?} (límite 100 ms)");
    assert!(r.is_err());
    assert!(dt >= Duration::from_millis(100) && dt < Duration::from_millis(300), "{dt:?}");
    let info = h.info("colgado");
    assert!(!info.enabled);
    assert!(info.error.as_deref().unwrap().contains("exceeded the limit of 100 ms"), "{info:?}");
    let n = h.notices();
    assert!(n.iter().any(|(l, t)| *l == NoticeLevel::Warning && t.starts_with("Plugin “colgado” disabled")), "{n:?}");

    // Ya desactivado: no corre nada más de ese plugin.
    let t0 = Instant::now();
    assert!(h.dispatch(&mut st, "plugin:colgado.pcall", ActionArgs::new()).is_err());
    assert!(t0.elapsed() < Duration::from_millis(20));

    // pcall no se traga el corte: otra vez, recargando el plugin.
    let mut h = h;
    h.host.reload(&PluginId("colgado".into()), &mut h.registry);
    let t0 = Instant::now();
    assert!(h.dispatch(&mut st, "plugin:colgado.pcall", ActionArgs::new()).is_err());
    let dt = t0.elapsed();
    eprintln!("while true con pcall adentro cortado en {dt:?}");
    assert!(dt < Duration::from_millis(300), "{dt:?}");
    assert!(!h.info("colgado").enabled);

    // Ni coroutine.resume.
    let t0 = Instant::now();
    assert!(h.dispatch(&mut st, "plugin:corrutina.co", ActionArgs::new()).is_err());
    let dt = t0.elapsed();
    eprintln!("while true con corrutinas cortado en {dt:?}");
    assert!(dt < Duration::from_millis(300), "{dt:?}");

    // La app sigue y los demás plugins también.
    h.take_events();
    h.dispatch(&mut st, "plugin:sano.hola", ActionArgs::new()).unwrap();
    assert_eq!(h.notices(), [(NoticeLevel::Info, "hola".to_string())]);
}

#[test]
fn timeout_al_cargar_y_en_columnas_y_previews() {
    let tmp = Tmp::new("timeout-carga");
    plugin(tmp.path(), "init-colgado", "while true do end");
    plugin(
        tmp.path(),
        "col-colgada",
        r#"nido.column.register { id = "c", title = "C", value = function(e) while true do end end }
           nido.preview.register { mime = "text/*", render = function() while true do end end }"#,
    );
    let t0 = Instant::now();
    let mut h = load(tmp.path(), 50);
    let carga = t0.elapsed();
    eprintln!("init.lua colgado: load volvió en {carga:?} (límite 50 ms)");
    assert!(carga < Duration::from_millis(500));
    assert!(!h.info("init-colgado").enabled);

    let f = tmp.path().join("x.txt");
    std::fs::write(&f, "x").unwrap();
    let col = nido_core::ids::ColumnId("plugin:col-colgada.c".into());
    let t0 = Instant::now();
    assert_eq!(h.host.column_value(&col, &entry(1, &f, Some("text/plain"))), None);
    assert!(t0.elapsed() < Duration::from_millis(300));
    assert!(!h.info("col-colgada").enabled);
    // Desactivado: su preview ya no se llama y no tarda.
    let t0 = Instant::now();
    assert_eq!(h.host.preview(ReplyId(1), &f, "text/plain", 1, 1), None);
    assert!(t0.elapsed() < Duration::from_millis(20));
    assert!(h.host.columns().is_empty(), "las columnas de un plugin desactivado no se ofrecen");
}

// ---------------------------------------------------------------- errores

#[test]
fn un_error_de_sintaxis_no_impide_cargar_los_otros() {
    let tmp = Tmp::new("sintaxis");
    plugin(tmp.path(), "a-bueno", "nido.action.register { id = 'x', title = 'X', run = function() end }");
    plugin(tmp.path(), "b-roto", "nido.action.register { id = 'y', run = function() end }\nlocal = = 3\n");
    plugin(
        tmp.path(),
        "c-bueno",
        "nido.keymap.bind('ctrl+alt+k', 'plugin:c-bueno.z')\nnido.action.register { id = 'z', run = function() end }",
    );
    plugin(tmp.path(), "d-error", "error('me rompí a propósito')");
    let h = load(tmp.path(), 200);
    let roto = h.info("b-roto");
    assert!(!roto.enabled);
    let err = roto.error.unwrap();
    assert!(err.contains("init.lua:2"), "el error dice la línea: {err}");
    assert!(h.info("d-error").error.unwrap().contains("me rompí a propósito"));
    assert!(h.info("a-bueno").enabled && h.info("c-bueno").enabled);
    assert!(h.registry.contains(&ActionId::new("plugin:a-bueno.x")));
    assert!(h.registry.contains(&ActionId::new("plugin:c-bueno.z")));
    assert!(!h.registry.contains(&ActionId::new("plugin:b-roto.y")), "lo de un plugin que no cargó no queda");
    assert_eq!(h.host.keybinds().keys.len(), 1);
}

#[test]
fn un_error_en_una_accion_desactiva_el_plugin_y_la_app_sigue() {
    let tmp = Tmp::new("error-accion");
    plugin(tmp.path(), "p", "nido.action.register { id = 'falla', run = function(ctx) return ctx.nada.campo end }");
    let h = load(tmp.path(), 200);
    let mut st = state_with(tmp.path(), vec![], &[]);
    let e = h.dispatch(&mut st, "plugin:p.falla", ActionArgs::new()).unwrap_err();
    assert!(e.to_string().contains("action plugin:p.falla"), "{e}");
    assert!(!h.info("p").enabled);
    assert!(h.notices().iter().any(|(_, t)| t.contains("Plugin “p” disabled")));
}

#[test]
fn carpeta_que_no_existe_y_deshabilitados() {
    let tmp = Tmp::new("vacia");
    let h = load(&tmp.path().join("no-existe"), 200);
    assert!(h.host.plugins().is_empty());
    assert!(h.notices().is_empty());

    plugin(tmp.path(), "apagado", "error('no debería correr')");
    plugin(tmp.path(), "nido", "nido.notify('no')");
    plugin(tmp.path(), ".oculto", "nido.notify('no')");
    std::fs::create_dir_all(tmp.path().join("sin-init")).unwrap();
    let h = load_disabled(tmp.path(), &["apagado"], 200);
    let infos = h.host.plugins();
    assert_eq!(infos.len(), 2, "{infos:?}");
    let ap = h.info("apagado");
    assert!(!ap.enabled && ap.error.is_none());
    assert!(h.info("nido").error.unwrap().contains("reserved"));
}

// ---------------------------------------------------------------- nido.run

#[test]
fn nido_run_se_encola_en_orden() {
    let tmp = Tmp::new("run");
    plugin(
        tmp.path(),
        "cola",
        r#"
        nido.action.register { id = "ir", run = function(ctx, args)
          nido.run("nav.go", { path = "/tmp" })
          nido.run("view.toggle_hidden")
          nido.run("plugin:cola.otra", { n = 3, lista = { "a", "b" }, si = true, x = 1.5 })
          nido.notify("después de encolar")
        end }
        nido.on("dir_changed", function(ev) nido.run("nav.refresh", { desde = ev.location }) end)
        nido.action.register { id = "lanzar", run = function()
          nido.cmd.run { argv = { "true" }, on_done = function(r) nido.run("nav.home") end }
        end }
        "#,
    );
    let mut h = load(tmp.path(), 200);
    let mut st = state_with(tmp.path(), vec![], &[]);
    let w = window(&st);
    h.dispatch(&mut st, "plugin:cola.ir", ActionArgs::new()).unwrap();
    // No se ejecutó nada: el estado no cambió y el aviso salió.
    assert_eq!(st.windows[0].pane().location, Location::local(tmp.path()));
    assert_eq!(h.notices()[0].1, "después de encolar");
    let q = h.host.drain_actions();
    assert_eq!(q.len(), 3);
    assert_eq!(q[0], (w, ActionId::new("nav.go"), ActionArgs::new().with("path", "/tmp")));
    assert_eq!(q[1], (w, ActionId::new("view.toggle_hidden"), ActionArgs::new()));
    let a = &q[2].2;
    assert_eq!(a.int("n"), Some(3));
    assert_eq!(a.bool("si"), Some(true));
    assert_eq!(a.float("x"), Some(1.5));
    assert_eq!(a.0.get("lista").and_then(|v| v.as_array()).map(|v| v.len()), Some(2));
    assert!(h.host.drain_actions().is_empty(), "drain vacía la cola");

    // Desde nido.on.
    h.host.emit(&HostEvent::DirChanged { window: w, location: Location::local("/srv") }, &st);
    let q = h.host.drain_actions();
    assert_eq!(q, [(w, ActionId::new("nav.refresh"), ActionArgs::new().with("desde", "/srv"))]);

    // Desde on_done de nido.cmd.run, con la ventana de quien lo pidió.
    h.dispatch(&mut st, "plugin:cola.lanzar", ActionArgs::new()).unwrap();
    let Command::Spawn { reply: Some(reply), .. } = h.take_cmds().remove(0) else { panic!() };
    assert!(h.host.drain_actions().is_empty());
    h.host.on_event(&Event::SpawnDone { reply, status: Some(0), stdout: String::new(), stderr: String::new() });
    assert_eq!(h.host.drain_actions(), [(w, ActionId::new("nav.home"), ActionArgs::new())]);
}

#[test]
fn clipboard_va_por_la_cola() {
    let tmp = Tmp::new("clip");
    plugin(
        tmp.path(),
        "clip",
        r#"nido.action.register { id = "copiar", run = function(ctx)
             nido.clipboard.set_text((ctx.selection[1].name:gsub("%.[^.]+$", "")))
           end }
           nido.action.register { id = "cortar", run = function(ctx)
             nido.clipboard.set_files({ ctx.selection[1].path }, true)
           end }"#,
    );
    let f = tmp.path().join("informe.final.pdf");
    std::fs::write(&f, "x").unwrap();
    let h = load(tmp.path(), 200);
    let mut st = state_with(tmp.path(), vec![entry(1, &f, None)], &[1]);
    h.dispatch(&mut st, "plugin:clip.copiar", ActionArgs::new()).unwrap();
    assert_eq!(st.clipboard.text, None, "todavía no");
    let mut host = h.host;
    for (_, id, args) in host.drain_actions() {
        assert_eq!(id.as_str(), CLIPBOARD_ACTION);
        let window = st.windows[0].id;
        let mut ctx = nido_core::action::Ctx { state: &mut st, cmd: &h.cmd, window };
        h.registry.dispatch(&id, &mut ctx, &args).unwrap();
    }
    assert_eq!(st.clipboard.text.as_deref(), Some("informe.final"));
    let window = st.windows[0].id;
    let mut ctx = nido_core::action::Ctx { state: &mut st, cmd: &h.cmd, window };
    h.registry.dispatch(&ActionId::new("plugin:clip.cortar"), &mut ctx, &ActionArgs::new()).unwrap();
    for (_, id, args) in host.drain_actions() {
        let mut ctx = nido_core::action::Ctx { state: &mut st, cmd: &h.cmd, window };
        h.registry.dispatch(&id, &mut ctx, &args).unwrap();
    }
    assert_eq!(st.clipboard.paths, [f]);
    assert_eq!(st.clipboard.mode, ClipMode::Cut);
}

// ---------------------------------------------------------------- recargar

#[test]
fn reload_reemplaza_acciones_atajos_y_columnas() {
    let tmp = Tmp::new("reload");
    plugin(
        tmp.path(),
        "mi",
        r#"nido.action.register { id = "vieja", title = "Vieja", run = function() nido.notify("v1") end }
           nido.keymap.bind("ctrl+alt+v", "plugin:mi.vieja")
           nido.column.register { id = "c", title = "C", value = function() return "v1" end }"#,
    );
    let mut h = load(tmp.path(), 200);
    let mut st = state_with(tmp.path(), vec![], &[]);
    let f = tmp.path().join("mi/init.lua");
    let e = entry(1, &f, None);
    let col = nido_core::ids::ColumnId("plugin:mi.c".into());
    assert_eq!(h.host.column_value(&col, &e).as_deref(), Some("v1"));
    let chord = KeyChord::parse("ctrl+alt+v").unwrap();
    assert!(h.host.keybinds().lookup_key(&chord, InputContext::List).is_some());

    plugin(
        tmp.path(),
        "mi",
        r#"nido.action.register { id = "nueva", title = "Nueva", run = function() nido.notify("v2") end }
           nido.keymap.bind("ctrl+alt+n", "plugin:mi.nueva", nil, "text")
           nido.column.register { id = "c", title = "C", value = function() return "v2" end }"#,
    );
    h.host.reload(&PluginId("mi".into()), &mut h.registry);
    assert!(!h.registry.contains(&ActionId::new("plugin:mi.vieja")));
    assert!(h.registry.contains(&ActionId::new("plugin:mi.nueva")));
    let km = h.host.keybinds();
    assert!(km.lookup_key(&chord, InputContext::List).is_none());
    let b = km.lookup_key(&KeyChord::parse("ctrl+alt+n").unwrap(), InputContext::Text).expect("atajo nuevo");
    assert_eq!(b.action, ActionId::new("plugin:mi.nueva"));
    assert_eq!(h.host.column_value(&col, &e).as_deref(), Some("v2"), "la caché de la columna se vació");
    h.dispatch(&mut st, "plugin:mi.nueva", ActionArgs::new()).unwrap();
    assert_eq!(h.notices().last().unwrap().1, "v2");

    // Un reload con error lo desactiva; arreglarlo y recargar lo reactiva.
    plugin(tmp.path(), "mi", "esto no es lua");
    h.host.reload(&PluginId("mi".into()), &mut h.registry);
    assert!(!h.info("mi").enabled);
    assert!(!h.registry.contains(&ActionId::new("plugin:mi.nueva")));
    assert!(h.host.keybinds().keys.is_empty());
    plugin(tmp.path(), "mi", "nido.action.register { id = 'otra', run = function() end }");
    h.host.reload(&PluginId("mi".into()), &mut h.registry);
    assert!(h.info("mi").enabled);
    assert!(h.registry.contains(&ActionId::new("plugin:mi.otra")));

    // Un plugin nuevo se agrega en orden; uno borrado se quita.
    plugin(tmp.path(), "aaa", "");
    h.host.reload(&PluginId("aaa".into()), &mut h.registry);
    let names: Vec<String> = h.host.plugins().into_iter().map(|p| p.id.0).collect();
    assert_eq!(names, ["aaa", "mi"]);
    std::fs::remove_dir_all(tmp.path().join("mi")).unwrap();
    h.host.reload(&PluginId("mi".into()), &mut h.registry);
    assert_eq!(h.host.plugins().len(), 1);
    assert!(!h.registry.contains(&ActionId::new("plugin:mi.otra")));
}

#[test]
fn reload_con_un_cmd_en_curso() {
    let tmp = Tmp::new("reload-cmd");
    plugin(
        tmp.path(),
        "p",
        "nido.action.register { id = 'a', run = function() nido.cmd.run { argv = { 'sleep', '1' }, on_done = function() nido.notify('viejo') end } end }",
    );
    let mut h = load(tmp.path(), 200);
    let mut st = state_with(tmp.path(), vec![], &[]);
    h.dispatch(&mut st, "plugin:p.a", ActionArgs::new()).unwrap();
    let Command::Spawn { reply: Some(reply), .. } = h.take_cmds().remove(0) else { panic!() };
    h.host.reload(&PluginId("p".into()), &mut h.registry);
    let done = Event::SpawnDone { reply, status: Some(0), stdout: String::new(), stderr: String::new() };
    assert!(h.host.on_event(&done), "sigue siendo nuestro");
    assert!(h.notices().is_empty(), "el on_done del plugin viejo no corre");
    assert!(!h.host.on_event(&done));
}

// ---------------------------------------------------------------- previews

#[test]
fn preview_pendiente_se_completa_por_el_event_sink() {
    let tmp = Tmp::new("pending");
    plugin(
        tmp.path(),
        "pdf",
        r#"nido.preview.register {
             mime = { "application/pdf" },
             render = function(path, w, h)
               nido.cmd.run { argv = { "pdftotext", "-l", "1", path, "-" }, on_done = function(res)
                 nido.preview.update(path, { kind = "text", text = res.stdout })
               end }
               return { kind = "pending" }
             end,
           }
           nido.preview.register { mime = "image/*", render = function(path) return { kind = "table", rows = { { "Ruta", path }, { "Solo clave" } } } end }
           nido.preview.register { mime = "text/*", render = function() return nil end }
           nido.preview.register { mime = "text/x-raro", render = function() return { kind = "nada" } end }"#,
    );
    let pdf = tmp.path().join("doc.pdf");
    let mut h = load(tmp.path(), 200);
    let c = h.host.preview(ReplyId(77), &pdf, "application/pdf", 300, 400);
    assert_eq!(c, Some(PreviewContent::Pending));
    let Command::Spawn { argv, reply: Some(spawn), .. } = h.take_cmds().remove(0) else { panic!() };
    assert_eq!(nido_lua::procesos::desenvolver(&argv)[0], "pdftotext");
    assert!(h.take_events().is_empty());
    h.host.on_event(&Event::SpawnDone {
        reply: spawn,
        status: Some(0),
        stdout: "Hola PDF".into(),
        stderr: String::new(),
    });
    let ev = h.take_events();
    assert_eq!(
        ev,
        [Event::Preview {
            reply: ReplyId(77),
            content: PreviewContent::Text { text: "Hola PDF".into(), language: None }
        }]
    );

    let img = tmp.path().join("a.png");
    let c = h.host.preview(ReplyId(1), &img, "image/png", 1, 1);
    let rows =
        vec![("Ruta".to_string(), img.to_string_lossy().into_owned()), ("Solo clave".to_string(), String::new())];
    assert_eq!(c, Some(PreviewContent::Table { rows }));
    assert_eq!(h.host.preview(ReplyId(2), &img, "text/plain", 1, 1), None, "nil → el integrado");
    assert!(matches!(h.host.preview(ReplyId(3), &img, "text/x-raro", 1, 1), Some(PreviewContent::Error(_))));
    assert!(h.info("pdf").enabled);
}

// ---------------------------------------------------------------- eventos, ctx, config

#[test]
fn eventos_y_ctx_de_solo_lectura() {
    let tmp = Tmp::new("eventos");
    plugin(
        tmp.path(),
        "ev",
        r#"
        nido.on("startup", function() nido.notify("inicio api=" .. nido.api_version .. " " .. nido.plugin.name) end)
        nido.on("selection_changed", function(e) nido.notify("sel " .. e.count) end)
        nido.on("job_done", function(e) nido.notify(e.kind .. " " .. tostring(e.ok) .. " " .. #e.created .. " " .. e.created[1]) end)
        nido.on("config_reloaded", function(e) nido.notify("config " .. e.file .. " " .. tostring(nido.config.general.show_hidden)) end)
        nido.on("mi-evento", function(p) nido.notify("plugin " .. p.x) end)
        nido.action.register { id = "ver", run = function(ctx, args)
          local n = 0
          for _, e in ipairs(ctx.entries()) do n = n + 1 end
          ctx.selection = nil -- es una copia: no cambia nada en nido
          nido.notify(ctx.location .. " sel=" .. tostring(ctx.cursor and ctx.cursor.name) .. " n=" .. n .. " args=" .. args.k)
        end }
        "#,
    );
    let a = tmp.path().join("a.txt");
    let b = tmp.path().join("b.txt");
    std::fs::write(&a, "a").unwrap();
    std::fs::write(&b, "b").unwrap();
    let mut h = load(tmp.path(), 200);
    let mut st = state_with(tmp.path(), vec![entry(1, &a, None), entry(2, &b, None)], &[1]);
    st.windows[0].pane_mut().cursor = Some(nido_core::ids::EntryId(2));
    let w = window(&st);
    h.host.emit(&HostEvent::Startup, &st);
    h.host.emit(&HostEvent::SelectionChanged { window: w, count: 4 }, &st);
    h.host.emit(
        &HostEvent::JobDone { job: JobId(9), kind: JobKind::DeleteFromTrash, ok: true, created: vec!["/x/y".into()] },
        &st,
    );
    st.config.general.show_hidden = true;
    h.host.emit(&HostEvent::ConfigReloaded { file: "config.toml".into() }, &st);
    assert!(h.host.on_event(&Event::Plugin {
        plugin: PluginId("ev".into()),
        name: "mi-evento".into(),
        payload: toml::Value::Table(toml::toml! { x = "hola" })
    }));
    assert!(!h.host.on_event(&Event::Plugin {
        plugin: PluginId("otro".into()),
        name: "x".into(),
        payload: toml::Value::Boolean(true)
    }));
    h.dispatch(&mut st, "plugin:ev.ver", ActionArgs::new().with("k", "v")).unwrap();
    let n: Vec<String> = h.notices().into_iter().map(|(_, t)| t).collect();
    assert_eq!(
        n,
        [
            "inicio api=1 ev".to_string(),
            "sel 4".into(),
            "delete_from_trash true 1 /x/y".into(),
            "config config.toml true".into(),
            "plugin hola".into(),
            format!("{} sel=b.txt n=2 args=v", tmp.path().display()),
        ]
    );
    assert_eq!(st.windows[0].pane().selection.ids.len(), 1);
}

#[test]
fn fs_de_solo_lectura() {
    let tmp = Tmp::new("fs");
    std::fs::create_dir_all(tmp.path().join("datos/sub")).unwrap();
    std::fs::write(tmp.path().join("datos/a.txt"), "uno\r\ndos\ntres").unwrap();
    std::os::unix::fs::symlink("a.txt", tmp.path().join("datos/enlace")).unwrap();
    let d = tmp.path().join("datos");
    plugin(
        tmp.path(),
        "fs",
        &format!(
            r#"
            local d = "{}"
            local r = {{}}
            for l in nido.fs.lines(d .. "/a.txt") do r[#r + 1] = l end
            for l in nido.fs.lines(d .. "/no-existe") do r[#r + 1] = "nunca" end
            r[#r + 1] = nido.fs.read(d .. "/a.txt", 3)
            r[#r + 1] = tostring(nido.fs.read(d .. "/no-existe"))
            r[#r + 1] = tostring(nido.fs.exists(d .. "/sub")) .. tostring(nido.fs.exists(d .. "/zzz"))
            local s = nido.fs.stat(d .. "/enlace")
            r[#r + 1] = s.kind .. ":" .. s.link_target
            r[#r + 1] = nido.fs.stat(d .. "/sub").kind
            r[#r + 1] = tostring(nido.fs.stat(d .. "/zzz"))
            local names = {{}}
            for _, e in ipairs(nido.fs.list(d)) do names[#names + 1] = e.name end
            r[#r + 1] = table.concat(names, ",")
            nido.notify(table.concat(r, "|"))
            "#,
            d.display()
        ),
    );
    let h = load(tmp.path(), 200);
    assert!(h.info("fs").enabled, "{:?}", h.info("fs").error);
    assert_eq!(h.notices()[0].1, "uno|dos|tres|uno|nil|truefalse|link:a.txt|dir|nil|a.txt,enlace,sub");
}

#[test]
fn atajo_mal_escrito_avisa_sin_desactivar() {
    let tmp = Tmp::new("atajo");
    plugin(
        tmp.path(),
        "k",
        "nido.keymap.bind('ctrl+nada+x', 'nav.up')\nnido.keymap.bind('mouse:middle@entry', 'tab.open')",
    );
    let h = load(tmp.path(), 200);
    assert!(h.info("k").enabled);
    let n = h.notices();
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(n[0].1.contains("ctrl+nada+x"));
    let km = h.host.keybinds();
    assert_eq!((km.keys.len(), km.mouse.len()), (0, 1));
}

#[test]
fn registrar_fuera_de_la_carga_falla() {
    let tmp = Tmp::new("tarde");
    plugin(
        tmp.path(),
        "t",
        "nido.on('startup', function() nido.action.register { id = 'x', run = function() end } end)",
    );
    let mut h = load(tmp.path(), 200);
    let st = state_with(tmp.path(), vec![], &[]);
    h.host.emit(&HostEvent::Startup, &st);
    let info = h.info("t");
    assert!(!info.enabled);
    assert!(info.error.unwrap().contains("can only be called while init.lua is loading"));
}

#[test]
fn limite_de_memoria_por_plugin() {
    let tmp = Tmp::new("memoria");
    plugin(tmp.path(), "gloton", "local t = {} for i = 1, 64 do t[i] = string.rep('x', 16 * 1024 * 1024) .. i end");
    plugin(tmp.path(), "sano", "nido.notify('vivo')");
    let h = load(tmp.path(), 2000);
    let info = h.info("gloton");
    assert!(!info.enabled);
    assert!(info.error.as_deref().unwrap().contains("memory"), "{info:?}");
    assert!(h.info("sano").enabled);
}

/// Corre `f` en otro hilo y falla si no termina en `secs` segundos (un cuelgue no deja el test
/// colgado para siempre).
fn sin_colgarse<T: Send + 'static>(secs: u64, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(secs)).expect("se colgó")
}

#[test]
fn finalizadores_no_cuelgan_la_ui() {
    // Los __gc corren con el hook apagado: no debe haber manera de instalar uno desde Lua.
    let r = sin_colgarse(10, || {
        let tmp = Tmp::new("gc");
        plugin(
            tmp.path(),
            "gc",
            r#"
            local r = {}
            r[#r + 1] = "newproxy=" .. type(newproxy)
            local f = io.open(nido.plugin.dir .. "/init.lua")
            r[#r + 1] = "mt=" .. tostring(getmetatable(f))
            -- Con la metatabla protegida, getmetatable da false y esto falla.
            local ok = pcall(function() getmetatable(f).__gc = function() while true do end end end)
            r[#r + 1] = "set=" .. tostring(ok)
            f:close()
            nido.notify(table.concat(r, " "))
            collectgarbage()
            "#,
        );
        let h = load(tmp.path(), 100);
        let n = h.notices();
        drop(h); // cerrar el estado corre los finalizadores
        n
    });
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0].1, "newproxy=nil mt=false set=false");
}

#[test]
fn fifo_no_cuelga_la_ui() {
    let tmp = Tmp::new("fifo");
    let fifo = tmp.path().join("tubo");
    let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    // SAFETY: mkfifo con una ruta C válida.
    assert_eq!(unsafe { libc_mkfifo(c.as_ptr(), 0o600) }, 0);
    let src = format!(
        r#"
        local p = {:?}
        local r = {{}}
        r[#r + 1] = "read=" .. tostring((nido.fs.read(p)))
        local n = 0
        for _ in nido.fs.lines(p) do n = n + 1 end
        r[#r + 1] = "lines=" .. n
        r[#r + 1] = "open=" .. tostring((io.open(p)))
        r[#r + 1] = "io.lines=" .. tostring((pcall(io.lines, p)))
        r[#r + 1] = "stdin=" .. tostring((pcall(io.lines)))
        nido.notify(table.concat(r, " "))
        "#,
        fifo.to_str().unwrap()
    );
    let root = tmp.path().to_path_buf();
    let r = sin_colgarse(10, move || {
        let pdir = root.join("plugins");
        plugin(&pdir, "fifo", &src);
        let h = load(&pdir, 200);
        h.notices()
    });
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0].1, "read=nil lines=0 open=nil io.lines=false stdin=false");
}

unsafe extern "C" {
    #[link_name = "mkfifo"]
    fn libc_mkfifo(path: *const std::ffi::c_char, mode: u32) -> i32;
}
