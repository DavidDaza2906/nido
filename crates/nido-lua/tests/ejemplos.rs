//! Los plugins de `examples/plugins/`, cargados con `Host::load` contra un `Registry` real.

mod common;

use common::*;
use nido_core::action::{ActionArgs, ActionId, ActionQuery, Query};
use nido_core::command::Command;
use nido_core::entry::Mime;
use nido_core::event::{Event, NoticeLevel, PreviewContent};
use nido_core::ids::{ColumnId, ReplyId};
use nido_core::state::MenuContext;
use std::time::{Duration, Instant, SystemTime};

#[test]
fn los_ejemplos_cargan_sin_errores() {
    let t0 = Instant::now();
    let h = load(&examples_dir(), 200);
    eprintln!("Host::load de los ejemplos: {:?}", t0.elapsed());
    let infos = h.host.plugins();
    let names: Vec<&str> = infos.iter().map(|p| p.id.0.as_str()).collect();
    assert_eq!(names, ["carpetas-color", "copiar-nombre", "fondo", "lineas", "preview-md"]);
    for p in &infos {
        assert!(p.enabled, "{} quedó desactivado: {:?}", p.id.0, p.error);
        assert_eq!(p.error, None);
    }
    assert!(h.notices().is_empty());
}
#[test]
fn el_plugin_del_tema_macos_carga_sin_avisos() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/themes/macos/nido/plugins");
    let h = load(&dir, 200);
    let infos = h.host.plugins();
    assert_eq!(infos.len(), 1);
    assert!(infos[0].enabled, "{:?}", infos[0].error);
    assert!(h.notices().is_empty(), "{:?}", h.notices());
    // La columna de fechas escribe como Finder.
    let tmp = Tmp::new("finder");
    let a = tmp.path().join("a.txt");
    std::fs::write(&a, "x").unwrap();
    let mut h = h;
    let id = ColumnId("plugin:finder.modified".into());
    let v = h.host.column_value(&id, &entry(1, &a, None)).expect("valor de la columna");
    assert!(v.starts_with("Today at "), "{v}");
}

// ---------------------------------------------------------------- preview-md

#[test]
fn preview_md_limpia_el_markdown() {
    let tmp = Tmp::new("md");
    let md = tmp.path().join("LEEME.md");
    std::fs::write(
        &md,
        "# Título\n\nTexto con **negrita**, *cursiva* y `código`.\n\n## Lista\n\n- uno\n- [x] hecho\n\
         > cita\n\n```rust\nlet x = **y**;\n```\n\nUn [enlace](https://ejemplo.org).\n",
    )
    .unwrap();
    let mut h = load(&examples_dir(), 200);
    let c = h.host.preview(ReplyId(1), &md, "text/markdown", 400, 300).expect("preview-md responde");
    let PreviewContent::Text { text, language } = c else { panic!("se esperaba texto, llegó {c:?}") };
    assert_eq!(language.as_deref(), Some("markdown"));
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "Título");
    assert_eq!(lines[1], "══════", "subrayado del ancho del título (en caracteres)");
    assert!(text.contains("Texto con negrita, cursiva y código."), "{text}");
    assert!(text.contains("Lista\n─────"));
    assert!(text.contains("• uno"));
    assert!(text.contains("☑ hecho"));
    assert!(text.contains("▍ cita"));
    assert!(text.contains("│ let x = **y**;"), "el código queda tal cual: {text}");
    assert!(text.contains("Un enlace ‹https://ejemplo.org›."));
    assert!(h.notices().is_empty());
}

#[test]
fn preview_md_solo_para_markdown_y_corta_lo_grande() {
    let tmp = Tmp::new("md-grande");
    let md = tmp.path().join("grande.md");
    std::fs::write(&md, "línea de relleno\n".repeat(10_000)).unwrap();
    let mut h = load(&examples_dir(), 200);
    assert_eq!(h.host.preview(ReplyId(1), &md, "text/plain", 400, 300), None, "otro MIME → el integrado");
    assert_eq!(h.host.preview(ReplyId(2), &md, "image/png", 400, 300), None);
    let t0 = Instant::now();
    let c = h.host.preview(ReplyId(3), &md, "Text/Markdown", 400, 300);
    let dt = t0.elapsed();
    let Some(PreviewContent::Text { text, .. }) = c else { panic!("{c:?}") };
    assert!(text.ends_with("(showing the first 64 KiB)"));
    assert!(text.len() < 70 * 1024);
    eprintln!("preview-md de 64 KiB: {dt:?}");
    assert!(dt < Duration::from_millis(200), "cabe en el límite por llamada: {dt:?}");
}

#[test]
fn preview_md_archivo_que_no_existe_es_un_error_mostrable() {
    let mut h = load(&examples_dir(), 200);
    let c = h.host.preview(ReplyId(1), std::path::Path::new("/no/existe.md"), "text/markdown", 10, 10);
    assert!(matches!(c, Some(PreviewContent::Error(_))), "{c:?}");
    assert!(h.info("preview-md").enabled, "un error devuelto no desactiva el plugin");
}

// ---------------------------------------------------------------- fondo

#[test]
fn fondo_menu_solo_para_imagenes() {
    let tmp = Tmp::new("fondo-menu");
    let img = tmp.path().join("gato.png");
    let txt = tmp.path().join("notas.txt");
    std::fs::write(&img, b"\x89PNG").unwrap();
    std::fs::write(&txt, b"hola").unwrap();
    let h = load(&examples_dir(), 200);

    // La entrada de menú: contexto archivo, condición image/* y un solo elemento.
    let items: Vec<_> = h
        .host
        .menu_items()
        .into_iter()
        .filter(|m| m.item.action.as_ref().is_some_and(|a| a.as_str() == "plugin:fondo.poner"))
        .collect();
    assert_eq!(items.len(), 1);
    let it = &items[0];
    assert_eq!(it.context, MenuContext::File);
    assert_eq!(it.item.label.as_deref(), Some("Set as wallpaper"));
    let when = it.item.when.as_ref().expect("con condición");
    assert_eq!(when.mime, ["image/*"]);
    assert_eq!(when.count.as_deref(), Some("1"));
    // Evaluar la condición como lo hará el menú (W3-7): MIME de la selección.
    let applies = |mime: &str| when.mime.iter().any(|p| Mime(mime.into()).matches(p));
    assert!(applies("image/png") && applies("image/jpeg"));
    assert!(!applies("text/plain"));

    // La acción, registrada en el Registry real, con `enabled` según la selección.
    let id = ActionId::new("plugin:fondo.poner");
    assert_eq!(h.registry.info(&id).map(|i| i.title), Some("Set as wallpaper".into()));
    let args = ActionArgs::new();
    let st = state_with(tmp.path(), vec![entry(1, &img, Some("image/png")), entry(2, &txt, Some("text/plain"))], &[1]);
    assert!(h.registry.is_enabled(&id, &Query { state: &st, window: window(&st), args: &args }));
    let st2 = state_with(tmp.path(), vec![entry(1, &img, Some("image/png")), entry(2, &txt, Some("text/plain"))], &[2]);
    assert!(!h.registry.is_enabled(&id, &Query { state: &st2, window: window(&st2), args: &args }));
    let st3 = state_with(tmp.path(), vec![entry(1, &img, Some("image/png")), entry(2, &txt, None)], &[1, 2]);
    assert!(!h.registry.is_enabled(&id, &Query { state: &st3, window: window(&st3), args: &args }), "dos → no");
    // Sin MIME todavía: por extensión.
    let st4 = state_with(tmp.path(), vec![entry(1, &img, None)], &[1]);
    assert!(h.registry.is_enabled(&id, &Query { state: &st4, window: window(&st4), args: &args }));
    assert!(h.info("fondo").enabled);
}

#[test]
fn fondo_lanza_el_comando_sin_shell_y_avisa_al_terminar() {
    let tmp = Tmp::new("fondo-run");
    let img = tmp.path().join("paisaje con espacios.jpg");
    std::fs::write(&img, b"\xff\xd8").unwrap();
    let mut h = load(&examples_dir(), 200);
    let mut st = state_with(tmp.path(), vec![entry(1, &img, Some("image/jpeg"))], &[1]);

    h.dispatch(&mut st, "plugin:fondo.poner", ActionArgs::new()).expect("la acción corre");
    let cmds = h.take_cmds();
    assert_eq!(cmds.len(), 1, "{cmds:?}");
    let Command::Spawn { argv, cwd, reply, .. } = &cmds[0] else { panic!("{cmds:?}") };
    assert_eq!(
        nido_lua::procesos::desenvolver(argv),
        &["awww".to_string(), "img".into(), img.to_string_lossy().into_owned()]
    );
    assert_eq!(cwd.as_deref(), Some(tmp.path()));
    let reply = reply.expect("con ReplyId para el on_done");
    assert!(h.notices().is_empty(), "todavía no terminó");

    // Termina bien.
    let done = Event::SpawnDone { reply, status: Some(0), stdout: String::new(), stderr: String::new() };
    assert!(h.host.on_event(&done), "el SpawnDone es del host");
    let n = h.notices();
    assert_eq!(n, [(NoticeLevel::Info, "Wallpaper changed: paisaje con espacios.jpg".to_string())]);
    assert!(!h.host.on_event(&done), "ya se consumió");

    // Termina mal.
    h.dispatch(&mut st, "plugin:fondo.poner", ActionArgs::new()).unwrap();
    let Command::Spawn { reply: Some(reply), .. } = h.take_cmds().remove(0) else { panic!() };
    h.host.on_event(&Event::SpawnDone { reply, status: Some(1), stdout: String::new(), stderr: "sin demonio".into() });
    assert_eq!(h.notices(), [(NoticeLevel::Error, "Could not change the wallpaper: sin demonio".to_string())]);
    assert!(h.info("fondo").enabled);
}

// ---------------------------------------------------------------- lineas

#[test]
fn lineas_cuenta_y_usa_la_cache() {
    let tmp = Tmp::new("lineas");
    let a = tmp.path().join("a.txt");
    let sin_fin = tmp.path().join("b.rs");
    let bin = tmp.path().join("c.bin");
    let vacio = tmp.path().join("vacio.txt");
    std::fs::write(&a, "uno\ndos\ntres\n").unwrap();
    std::fs::write(&sin_fin, "fn main() {}\n// sin salto final").unwrap();
    std::fs::write(&bin, b"\x00\x01\x02\n\n").unwrap();
    std::fs::write(&vacio, b"").unwrap();
    let mut h = load(&examples_dir(), 200);

    let cols = h.host.columns();
    let col = cols.iter().find(|c| c.id.0 == "plugin:lineas.lineas").expect("columna registrada");
    assert_eq!(col.title, "Lines");
    assert_eq!(col.width, 70.0);
    let id = ColumnId("plugin:lineas.lineas".into());

    let ea = entry(1, &a, Some("text/plain"));
    assert_eq!(h.host.column_value(&id, &ea).as_deref(), Some("3"));
    assert_eq!(h.host.column_value(&id, &entry(2, &sin_fin, None)).as_deref(), Some("2"));
    assert_eq!(h.host.column_value(&id, &entry(3, &bin, None)), None, "binario");
    assert_eq!(h.host.column_value(&id, &entry(4, &vacio, Some("text/plain"))).as_deref(), Some("0"));
    assert_eq!(h.host.column_value(&id, &entry(5, tmp.path(), None)), None, "carpeta");
    let foto = tmp.path().join("foto.png");
    std::fs::write(&foto, "parece texto\n").unwrap();
    assert_eq!(h.host.column_value(&id, &entry(6, &foto, Some("image/png"))), None, "por MIME no es texto");
    assert_eq!(h.host.column_value(&ColumnId("plugin:lineas.otra".into()), &ea), None, "columna desconocida");

    // Caché por (columna, path, mtime): con el mismo mtime no se vuelve a leer…
    std::fs::write(&a, "1\n2\n3\n4\n5\n").unwrap();
    assert_eq!(h.host.column_value(&id, &ea).as_deref(), Some("3"));
    // …y con otro mtime sí.
    let mut nueva = ea.clone();
    nueva.mtime = Some(SystemTime::now() + Duration::from_secs(5));
    assert_eq!(h.host.column_value(&id, &nueva).as_deref(), Some("5"));
    assert!(h.info("lineas").enabled);
    assert!(h.notices().is_empty());
}

#[test]
fn lineas_medida_con_y_sin_cache() {
    let tmp = Tmp::new("lineas-medida");
    let mut entries = vec![];
    for i in 0..500 {
        let p = tmp.path().join(format!("f{i}.txt"));
        std::fs::write(&p, "una línea de texto de prueba\n".repeat(200)).unwrap();
        entries.push(entry(i, &p, Some("text/plain")));
    }
    let mut h = load(&examples_dir(), 200);
    let id = ColumnId("plugin:lineas.lineas".into());
    let t0 = Instant::now();
    for e in &entries {
        assert_eq!(h.host.column_value(&id, e).as_deref(), Some("200"));
    }
    let frio = t0.elapsed();
    let t1 = Instant::now();
    for e in &entries {
        assert_eq!(h.host.column_value(&id, e).as_deref(), Some("200"));
    }
    let caliente = t1.elapsed();
    eprintln!(
        "columna lineas, 500 archivos de 6 KB: sin caché {:?} ({:?}/archivo), con caché {:?} ({:?}/archivo)",
        frio,
        frio / 500,
        caliente,
        caliente / 500
    );
    assert!(caliente < frio);
}

// ---------------------------------------------------------------- carpetas-color

#[test]
fn carpetas_color_pide_el_acento_al_arrancar() {
    let mut h = load(&examples_dir(), 200);
    let state =
        nido_core::State::new(nido_core::location::Location::local("/"), Default::default(), Default::default());
    h.host.emit(&nido_lua::HostEvent::Startup, &state);
    let q = h.host.drain_actions();
    let pedido = q.iter().find(|(_, id, _)| id.as_str() == "view.folder_color").expect("pidió el color");
    assert_eq!(pedido.2.str("color"), Some("accent"));
}

#[test]
fn el_plugin_del_tema_catppuccin_carga_sin_avisos() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/themes/catppuccin/nido/plugins");
    let mut h = load(&dir, 200);
    let infos = h.host.plugins();
    assert!(infos[0].enabled, "{:?}", infos[0].error);
    assert!(h.notices().is_empty(), "{:?}", h.notices());
    let tmp = Tmp::new("catppuccin");
    let a = tmp.path().join("a.txt");
    std::fs::write(&a, "x").unwrap();
    let id = ColumnId("plugin:catppuccin.age".into());
    let v = h.host.column_value(&id, &entry(1, &a, None)).expect("valor de la columna");
    assert_eq!(v, "now");
}

#[test]
fn el_plugin_del_tema_gruvbox_escribe_permisos_como_ls() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/themes/gruvbox/nido/plugins");
    let mut h = load(&dir, 200);
    assert!(h.host.plugins()[0].enabled, "{:?}", h.host.plugins()[0].error);
    assert!(h.notices().is_empty(), "{:?}", h.notices());
    let tmp = Tmp::new("gruvbox");
    let a = tmp.path().join("a.txt");
    std::fs::write(&a, "x").unwrap();
    let mut e = entry(1, &a, None);
    e.mode = 0o644;
    let v = h.host.column_value(&ColumnId("plugin:gruvbox.perms".into()), &e).expect("permisos");
    assert_eq!(v, "-rw-r--r--");
}

#[test]
fn el_plugin_del_tema_aero_escribe_fechas_como_windows() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/themes/aero/nido/plugins");
    let mut h = load(&dir, 200);
    assert!(h.host.plugins()[0].enabled, "{:?}", h.host.plugins()[0].error);
    assert!(h.notices().is_empty(), "{:?}", h.notices());
    let tmp = Tmp::new("aero");
    let a = tmp.path().join("a.txt");
    std::fs::write(&a, "x").unwrap();
    let v = h.host.column_value(&ColumnId("plugin:aero.modified".into()), &entry(1, &a, None)).expect("fecha");
    assert!(v.ends_with(" AM") || v.ends_with(" PM"), "{v}");
}

#[test]
fn el_plugin_del_tema_grimorio_pone_runas() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/themes/grimorio/nido/plugins");
    let mut h = load(&dir, 200);
    assert!(h.host.plugins()[0].enabled, "{:?}", h.host.plugins()[0].error);
    assert!(h.notices().is_empty(), "{:?}", h.notices());
    let tmp = Tmp::new("grimorio");
    let a = tmp.path().join("cronica.pdf");
    std::fs::write(&a, "x").unwrap();
    let v = h.host.column_value(&ColumnId("plugin:grimorio.sigil".into()), &entry(1, &a, None)).expect("runa");
    assert_eq!(v, "ᚱ  Chronicle");
    let v = h.host.column_value(&ColumnId("plugin:grimorio.age".into()), &entry(1, &a, None)).expect("edad");
    assert_eq!(v, "within the hour");
}
