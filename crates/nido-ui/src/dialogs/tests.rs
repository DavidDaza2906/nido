//! Tests de los diálogos: nombres, qué se preselecciona, teclado, acciones y las capturas de
//! `docs/shots/ola-3/W3-6-*.png`. Solo escriben en esa carpeta.

use super::build::{DirSizeInfo, Extras, build};
use super::dialog::{Dialog, Values};
use super::jobs::{JobsPanel, fraction, stats, title};
use super::names::{expand, name_problem, stem_len, unique_name};
use crate::controls::testkit::*;
use crate::{Constraints, Cx, Widget};
use nido_core::action::{ActionArgs, ActionId, ActionInfo, ActionQuery, Query};
use nido_core::entry::{Entry, EntryKind, Mime};
use nido_core::event::AppInfo;
use nido_core::geom::{Rect, Size};
use nido_core::ids::{AppId, DeviceId, EntryId, JobId, PaneId, ReplyId, WindowId};
use nido_core::state::{Device, DeviceKind, JobKind, JobView, Modal};
use nido_px::{Backend, Canvas};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

// ---------------------------------------------------------------- utilidades

fn entry(id: u64, dir: &str, name: &str, kind: EntryKind) -> Entry {
    Entry {
        id: EntryId(id),
        name: name.into(),
        path: Path::new(dir).join(name),
        kind,
        size: Some(12_400),
        mtime: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
        mode: 0o100_644,
        hidden: name.starts_with('.'),
        mime: Some(Mime("text/plain".into())),
        trash: None,
    }
}

/// Un `Kit` con una carpeta `/p` que tiene estos archivos; devuelve también el panel.
fn kit_with(files: &[&str]) -> (Kit, PaneId) {
    let mut kit = Kit::at("/p");
    let pane = kit.pane_id();
    for (i, f) in files.iter().enumerate() {
        let kind = if f.ends_with('/') { EntryKind::Dir } else { EntryKind::File };
        let e = entry(100 + i as u64, "/p", f.trim_end_matches('/'), kind);
        kit.state.windows[0].pane_mut().listing.upsert(e);
    }
    (kit, pane)
}

fn eid(kit: &Kit, name: &str) -> EntryId {
    kit.state.windows[0].pane().listing.entries.iter().find(|e| e.name == name).map(|e| e.id).expect("existe")
}

fn size_of(d: &mut Dialog, kit: &mut Kit) -> Size {
    d.layout(Constraints::loose(Size::new(900.0, 900.0)), &mut kit.cx())
}

fn full(d: &mut Dialog, kit: &mut Kit) -> Rect {
    let s = size_of(d, kit);
    Rect::new(0.0, 0.0, s.w, s.h)
}

fn send(d: &mut Dialog, kit: &mut Kit, ev: nido_core::input::UiEvent) -> crate::Response {
    let b = full(d, kit);
    d.event(&ev, b, &mut kit.cx())
}

fn shots() -> PathBuf {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots/ola-3");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Pinta el diálogo sobre un fondo de ventana y lo guarda.
fn snapshot(d: &mut Dialog, kit: &mut Kit, name: &str) {
    let s = size_of(d, kit);
    let (w, h) = (s.w + 48.0, s.h + 48.0);
    let mut c = Canvas::new(Backend::Vello, (w * 2.0) as u32, (h * 2.0) as u32, 2.0);
    c.begin(&[]);
    c.fill_rect(Rect::new(0.0, 0.0, w, h), kit.theme.colors.bg);
    c.shadow(Rect::new(24.0, 24.0, s.w, s.h), 6.0, 24.0, kit.theme.colors.shadow);
    c.fill_rect(Rect::new(24.0, 24.0, s.w, s.h), kit.theme.colors.surface);
    d.paint(&mut c, Rect::new(24.0, 24.0, s.w, s.h), &mut kit.cx());
    c.finish();
    c.save_png(&shots().join(format!("W3-6-{name}.png"))).expect("guardar png");
}

fn first_action(r: &crate::Response) -> (&str, &ActionArgs) {
    let (id, args) = r.actions.first().expect("hay una acción");
    (id.as_str(), args)
}

fn dialog_for(kit: &mut Kit, m: &Modal) -> Dialog {
    build(m, &mut kit.cx(), &Extras::default())
}

// ---------------------------------------------------------------- nombres

#[test]
fn stem_sin_extension() {
    assert_eq!(&"foto.png"[..stem_len("foto.png", false)], "foto");
    assert_eq!(&"informe.final.pdf"[..stem_len("informe.final.pdf", false)], "informe.final");
    assert_eq!(&"copia.tar.gz"[..stem_len("copia.tar.gz", false)], "copia");
    assert_eq!(&"copia.TAR.XZ"[..stem_len("copia.TAR.XZ", false)], "copia");
    assert_eq!(&"v1.tar.zst"[..stem_len("v1.tar.zst", false)], "v1");
    // Oculto sin extensión: todo.
    assert_eq!(stem_len(".bashrc", false), ".bashrc".len());
    assert_eq!(&".bashrc.bak"[..stem_len(".bashrc.bak", false)], ".bashrc");
    // Oculto con extensión doble.
    assert_eq!(&".config.tar.gz"[..stem_len(".config.tar.gz", false)], ".config");
    // `.tar.gz` solo: no queda un nombre vacío.
    assert_eq!(&".tar.gz"[..stem_len(".tar.gz", false)], ".tar");
    // Sin punto, punto al final, espacios: todo.
    assert_eq!(stem_len("Makefile", false), 8);
    assert_eq!(stem_len("nota.", false), 5);
    assert_eq!(stem_len("Dr. Strange", false), 11);
    // Las carpetas se seleccionan enteras.
    assert_eq!(stem_len("v1.2", true), 4);
    // UTF-8 de varios bytes.
    assert_eq!(&"canción.mp3"[..stem_len("canción.mp3", false)], "canción");
    assert_eq!(&"日本.tar.gz"[..stem_len("日本.tar.gz", false)], "日本");
}

#[test]
fn nombres_validos_y_libres() {
    assert!(name_problem("").is_some());
    assert!(name_problem("..").is_some());
    assert!(name_problem("a/b").is_some());
    assert!(name_problem(&"x".repeat(256)).is_some());
    assert!(name_problem("bien.txt").is_none());
    let taken = |n: &str| matches!(n, "foto.png" | "foto (2).png");
    assert_eq!(unique_name("foto.png", false, taken), "foto (3).png");
    assert_eq!(unique_name("otra.png", false, taken), "otra.png");
    assert_eq!(unique_name("a.tar.gz", false, |n| n == "a.tar.gz"), "a (2).tar.gz");
}

#[test]
fn patron_de_renombrar_varios() {
    assert_eq!(expand("{name}{ext}", "foto.png", false, 1), "foto.png");
    assert_eq!(expand("viaje-{n:3}{ext}", "foto.png", false, 7), "viaje-007.png");
    assert_eq!(expand("{n}_{N}", "a.tar.gz", false, 2), "2_a.tar.gz");
    assert_eq!(expand("{name}-copia{ext}", "a.tar.gz", false, 1), "a-copia.tar.gz");
    // Marcas desconocidas o sin cerrar se copian tal cual.
    assert_eq!(expand("{foo}-{name", "x.txt", false, 1), "{foo}-{name");
    assert_eq!(expand("sin marcas", "x.txt", false, 1), "sin marcas");
}

// ---------------------------------------------------------------- renombrar

fn rename_dialog(files: &[&str], name: &str) -> (Kit, Dialog, PaneId, EntryId) {
    let (mut kit, pane) = kit_with(files);
    let entry = eid(&kit, name.trim_end_matches('/'));
    let d = dialog_for(&mut kit, &Modal::Rename { pane, entry });
    (kit, d, pane, entry)
}

#[test]
fn rename_preselecciona_el_nombre_sin_la_extension() {
    let (mut kit, mut d, ..) = rename_dialog(&["foto.png", "copia.tar.gz", ".bashrc", "v1.2/"], "foto.png");
    assert_eq!(d.field_ref(0).unwrap().text(), "foto.png");
    assert_eq!(d.field_ref(0).unwrap().selected_text(), Some("foto"));
    snapshot(&mut d, &mut kit, "rename");
    let (_, d, ..) = rename_dialog(&["foto.png", "copia.tar.gz", ".bashrc", "v1.2/"], "copia.tar.gz");
    assert_eq!(d.field_ref(0).unwrap().selected_text(), Some("copia"), "con .tar.gz");
    let (_, d, ..) = rename_dialog(&["foto.png", "copia.tar.gz", ".bashrc", "v1.2/"], ".bashrc");
    assert_eq!(d.field_ref(0).unwrap().selected_text(), Some(".bashrc"), "un oculto se selecciona entero");
    let (_, d, ..) = rename_dialog(&["foto.png", "copia.tar.gz", ".bashrc", "v1.2/"], "v1.2/");
    assert_eq!(d.field_ref(0).unwrap().selected_text(), Some("v1.2"), "una carpeta también");
}

#[test]
fn rename_escribir_reemplaza_solo_el_nombre() {
    let (mut kit, mut d, pane, entry) = rename_dialog(&["foto.png"], "foto.png");
    for c in ["v", "i", "a", "j", "e"] {
        send(&mut d, &mut kit, typed(c));
    }
    assert_eq!(d.field_ref(0).unwrap().text(), "viaje.png");
    // Intro: renombra con lo escrito, a la entrada y el panel del diálogo.
    let r = send(&mut d, &mut kit, plain("return"));
    let (id, args) = first_action(&r);
    assert_eq!(id, "ops.rename");
    assert_eq!(args.str("name"), Some("viaje.png"));
    assert_eq!(args.entry("entry"), Some(entry));
    assert_eq!(args.int("pane"), Some(pane.0 as i64));
    assert!(r.consumed);
}

#[test]
fn rename_escape_cierra_y_no_renombra() {
    let (mut kit, mut d, ..) = rename_dialog(&["foto.png"], "foto.png");
    let r = send(&mut d, &mut kit, plain("escape"));
    assert_eq!(r.actions.len(), 1);
    assert_eq!(first_action(&r).0, "win.escape");
    // Soltar la tecla no hace nada pero se consume (el diálogo es modal).
    let up = nido_core::input::UiEvent::Key {
        key: nido_core::input::KeyName("return".into()),
        mods: nido_core::input::Mods::NONE,
        text: None,
        pressed: false,
        repeat: false,
    };
    let r = send(&mut d, &mut kit, up);
    assert!(r.actions.is_empty() && r.consumed);
}

#[test]
fn rename_no_acepta_nombres_malos_ni_repetidos() {
    let (mut kit, mut d, ..) = rename_dialog(&["foto.png", "otra.png"], "foto.png");
    let sel_all = key("a", nido_core::input::Mods::CTRL, None);
    send(&mut d, &mut kit, sel_all);
    send(&mut d, &mut kit, plain("backspace"));
    let r = send(&mut d, &mut kit, plain("return"));
    assert!(r.actions.is_empty(), "vacío no se acepta");
    assert!(d.live_state().error.is_some());
    for c in ["o", "t", "r", "a", ".", "p", "n", "g"] {
        send(&mut d, &mut kit, typed(c));
    }
    assert!(d.live_state().error.as_deref().unwrap().contains("Ya existe"));
    assert!(send(&mut d, &mut kit, plain("return")).actions.is_empty());
    send(&mut d, &mut kit, typed("/"));
    assert!(d.live_state().error.as_deref().unwrap().contains('/'));
}

#[test]
fn tab_recorre_campo_y_botones() {
    let (mut kit, mut d, ..) = rename_dialog(&["foto.png"], "foto.png");
    // Tab → Renombrar; espacio lo pulsa.
    send(&mut d, &mut kit, plain("tab"));
    let r = send(&mut d, &mut kit, plain("space"));
    assert_eq!(first_action(&r).0, "ops.rename");
    // Tab otra vez → Cancelar.
    send(&mut d, &mut kit, plain("tab"));
    let r = send(&mut d, &mut kit, plain("return"));
    assert_eq!(first_action(&r).0, "win.escape");
    // Mayús+Tab vuelve atrás.
    send(&mut d, &mut kit, key("tab", nido_core::input::Mods::SHIFT, None));
    let r = send(&mut d, &mut kit, plain("return"));
    assert_eq!(first_action(&r).0, "ops.rename");
}

#[test]
fn un_clic_en_un_boton_lo_pulsa() {
    let (mut kit, mut d, ..) = rename_dialog(&["foto.png"], "foto.png");
    let b = full(&mut d, &mut kit);
    // El primer botón es "Renombrar": cerca de la esquina de abajo a la derecha, no la última.
    let (x, y) = (b.w - 140.0, b.h - 36.0);
    let _ = send(&mut d, &mut kit, moved(x, y, 10));
    let _ = send(&mut d, &mut kit, down(x, y, 20));
    let r = send(&mut d, &mut kit, up(x, y, 40));
    assert_eq!(first_action(&r).0, "ops.rename", "{:?}", r.actions);
}

// ---------------------------------------------------------------- renombrar varios, crear

#[test]
fn rename_many_con_patron_y_vista_previa() {
    let (mut kit, pane) = kit_with(&["a.jpg", "b.jpg", "c.png"]);
    let entries: Vec<EntryId> = ["a.jpg", "b.jpg", "c.png"].iter().map(|n| eid(&kit, n)).collect();
    let mut d = dialog_for(&mut kit, &Modal::RenameMany { pane, entries: entries.clone() });
    size_of(&mut d, &mut kit);
    // Vacío: no se puede aceptar todavía.
    assert!(d.live_state().error.is_some());
    // Un nombre simple: se numeran solos y conservan su extensión.
    for c in "viaje".chars() {
        send(&mut d, &mut kit, typed(&c.to_string()));
    }
    assert_eq!(d.live_state().preview[2], ("c.png".into(), "viaje 3.png".into()));
    // Con marcas, avanzado.
    send(&mut d, &mut kit, key("a", nido_core::input::Mods::CTRL, None));
    for c in "viaje-{n:2}{ext}".chars() {
        send(&mut d, &mut kit, typed(&c.to_string()));
    }
    assert_eq!(d.live_state().preview[1], ("b.jpg".into(), "viaje-02.jpg".into()));
    assert_eq!(d.live_state().preview[2].1, "viaje-03.png");
    let r = send(&mut d, &mut kit, plain("return"));
    let (id, args) = first_action(&r);
    assert_eq!(id, "ops.rename_many");
    let names: Vec<&str> = args.0["names"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
    assert_eq!(names, ["viaje-01.jpg", "viaje-02.jpg", "viaje-03.png"]);
    assert_eq!(args.entries("entries"), entries);
    snapshot(&mut d, &mut kit, "rename-many");
}

#[test]
fn rename_many_rechaza_repetidos() {
    let (mut kit, pane) = kit_with(&["a.jpg", "b.jpg"]);
    let entries = vec![eid(&kit, "a.jpg"), eid(&kit, "b.jpg")];
    let mut d = dialog_for(&mut kit, &Modal::RenameMany { pane, entries });
    send(&mut d, &mut kit, key("a", nido_core::input::Mods::CTRL, None));
    for c in "igual{ext}".chars() {
        send(&mut d, &mut kit, typed(&c.to_string()));
    }
    assert!(d.live_state().error.as_deref().unwrap().contains("repetido"));
    assert!(send(&mut d, &mut kit, plain("return")).actions.is_empty());
}

#[test]
fn carpeta_y_archivo_nuevos_buscan_un_nombre_libre() {
    let (mut kit, pane) = kit_with(&["Carpeta nueva/", "Archivo nuevo.txt"]);
    let mut d = dialog_for(&mut kit, &Modal::NewFolder { pane });
    assert_eq!(d.field_ref(0).unwrap().text(), "Carpeta nueva (2)");
    let r = send(&mut d, &mut kit, plain("return"));
    let (id, args) = first_action(&r);
    assert_eq!((id, args.str("name")), ("ops.mkdir", Some("Carpeta nueva (2)")));
    let d = dialog_for(&mut kit, &Modal::NewFile { pane });
    assert_eq!(d.field_ref(0).unwrap().text(), "Archivo nuevo (2).txt");
    assert_eq!(d.field_ref(0).unwrap().selected_text(), Some("Archivo nuevo (2)"));
}

// ---------------------------------------------------------------- conflicto

fn conflict_dialog(kit: &mut Kit, both_dirs: bool) -> Dialog {
    dialog_for(
        kit,
        &Modal::Conflict { job: JobId(9), src: "/orig/foto.png".into(), dst: "/p/foto.png".into(), both_dirs },
    )
}

fn button_index(d: &Dialog, label: &str) -> usize {
    d.button_labels().iter().position(|l| *l == label).unwrap_or_else(|| panic!("no hay «{label}»"))
}

#[test]
fn conflicto_responde_cada_opcion() {
    let (mut kit, _) = kit_with(&["foto.png"]);
    for (label, answer) in [("Reemplazar", "replace"), ("Saltar", "skip"), ("Mantener ambos", "keep_both")] {
        let mut d = conflict_dialog(&mut kit, false);
        let i = button_index(&d, label);
        let r = d.press(i);
        let (id, args) = first_action(&r);
        assert_eq!(id, "ops.answer_conflict");
        assert_eq!(args.str("answer"), Some(answer));
        assert_eq!(args.int("job"), Some(9));
        assert_eq!(args.bool("all"), Some(false));
    }
    // Intro: lo que no destruye nada.
    let mut d = conflict_dialog(&mut kit, false);
    let r = send(&mut d, &mut kit, key("return", nido_core::input::Mods::CTRL, None));
    assert_eq!(first_action(&r).1.str("answer"), Some("keep_both"));
    // Si escribió otro nombre, Intro en el campo lo usa.
    let mut d = conflict_dialog(&mut kit, false);
    send(&mut d, &mut kit, typed("x"));
    let r = send(&mut d, &mut kit, plain("return"));
    let a = first_action(&r).1;
    assert_eq!(a.str("answer"), Some("rename"));
    assert!(a.str("name").is_some_and(|n| n.contains('x')));
}

#[test]
fn conflicto_aplicar_a_todos_viaja_con_la_respuesta() {
    let (mut kit, _) = kit_with(&["foto.png"]);
    let mut d = conflict_dialog(&mut kit, false);
    // Campo → casilla; espacio la marca.
    send(&mut d, &mut kit, plain("tab"));
    send(&mut d, &mut kit, plain("space"));
    assert_eq!(d.values().checks, vec![true]);
    let i = button_index(&d, "Reemplazar");
    let r = d.press(i);
    let args = first_action(&r).1;
    assert_eq!((args.str("answer"), args.bool("all")), (Some("replace"), Some(true)));
    // Desmarcada otra vez.
    send(&mut d, &mut kit, plain("space"));
    let r = d.press(button_index(&d, "Saltar"));
    assert_eq!(first_action(&r).1.bool("all"), Some(false));
}

#[test]
fn conflicto_renombrar_usa_el_nombre_del_campo() {
    let (mut kit, _) = kit_with(&["foto.png"]);
    let mut d = conflict_dialog(&mut kit, false);
    assert_eq!(d.field_ref(0).unwrap().text(), "foto (2).png", "sugiere un nombre libre");
    let r = d.press(button_index(&d, "Renombrar"));
    let args = first_action(&r).1;
    assert_eq!((args.str("answer"), args.str("name")), (Some("rename"), Some("foto (2).png")));
    // El mismo nombre que ya existe no vale: el botón queda sin efecto.
    send(&mut d, &mut kit, key("a", nido_core::input::Mods::CTRL, None));
    for c in "foto.png".chars() {
        send(&mut d, &mut kit, typed(&c.to_string()));
    }
    assert!(d.live_state().error.is_some());
    assert!(d.press(button_index(&d, "Renombrar")).actions.is_empty());
}

#[test]
fn conflicto_de_carpetas_ofrece_fusionar_y_escape_cancela() {
    let (mut kit, _) = kit_with(&[]);
    let d = conflict_dialog(&mut kit, false);
    assert!(!d.button_labels().contains(&"Fusionar"));
    let mut d = conflict_dialog(&mut kit, true);
    let r = d.press(button_index(&d, "Fusionar"));
    assert_eq!(first_action(&r).1.str("answer"), Some("merge"));
    // Escape es `win.escape`, que responde Cancel al servicio.
    let r = send(&mut d, &mut kit, plain("escape"));
    assert_eq!(first_action(&r).0, "win.escape");
    snapshot(&mut d, &mut kit, "conflict");
}

// ---------------------------------------------------------------- el resto de los diálogos

#[test]
fn confirmaciones_repiten_las_rutas_con_confirmed() {
    let (mut kit, _) = kit_with(&[]);
    let paths: Vec<PathBuf> = vec!["/p/a".into(), "/p/b".into()];
    for (modal, id) in [
        (Modal::ConfirmDelete { paths: paths.clone() }, "ops.delete"),
        (Modal::ConfirmTrash { paths: paths.clone() }, "ops.trash"),
    ] {
        let mut d = dialog_for(&mut kit, &modal);
        let r = send(&mut d, &mut kit, plain("return"));
        let (aid, args) = first_action(&r);
        assert_eq!(aid, id);
        assert_eq!(args.bool("confirmed"), Some(true));
        assert_eq!(args.paths("paths"), paths);
    }
    let mut d = dialog_for(&mut kit, &Modal::ConfirmEmptyTrash);
    let r = send(&mut d, &mut kit, plain("return"));
    assert_eq!(first_action(&r).0, "ops.empty_trash");
    let mut d = dialog_for(&mut kit, &Modal::ConfirmOverwrite { paths: vec!["/x/y.txt".into()] });
    let r = send(&mut d, &mut kit, plain("return"));
    let (id, args) = first_action(&r);
    assert_eq!((id, args.str("name"), args.bool("confirmed")), ("pick.accept", Some("/x/y.txt"), Some(true)));
}

#[test]
fn drop_ask_mover_copiar_enlazar_cancelar() {
    let (mut kit, pane) = kit_with(&[]);
    let paths: Vec<PathBuf> = vec!["/x/a".into(), "/x/b".into()];
    let m = Modal::DropAsk { pane, dest: "/p/d".into(), paths: paths.clone() };
    for (label, action) in [("Mover", "move"), ("Copiar", "copy"), ("Enlazar", "link")] {
        let mut d = dialog_for(&mut kit, &m);
        let r = d.press(button_index(&d, label));
        let (id, args) = first_action(&r);
        assert_eq!(id, "ops.drop");
        assert_eq!(args.str("action"), Some(action));
        assert_eq!(args.path("dest"), Some("/p/d".into()));
        assert_eq!(args.paths("paths"), paths);
    }
    let mut d = dialog_for(&mut kit, &m);
    assert_eq!(d.button_labels(), ["Mover", "Copiar", "Enlazar", "Cancelar"]);
    let r = send(&mut d, &mut kit, plain("escape"));
    assert_eq!(first_action(&r).0, "win.escape");
    snapshot(&mut d, &mut kit, "dropask");
}

#[test]
fn comprimir_arma_dest_con_nombre_y_formato() {
    let (mut kit, pane) = kit_with(&["informe.docx", "datos.csv"]);
    let m = Modal::Compress { pane, paths: vec!["/p/informe.docx".into()] };
    let mut d = dialog_for(&mut kit, &m);
    assert_eq!(d.field_ref(0).unwrap().text(), "informe");
    // Por defecto zip.
    let r = send(&mut d, &mut kit, plain("return"));
    let (id, args) = first_action(&r);
    assert_eq!(id, "ops.compress");
    assert_eq!(args.path("dest"), Some("/p/informe.zip".into()));
    assert_eq!(args.paths("paths"), vec![PathBuf::from("/p/informe.docx")]);
    // Elegir .tar.gz: Tab a las opciones, derecha dos veces.
    send(&mut d, &mut kit, plain("tab"));
    send(&mut d, &mut kit, plain("right"));
    send(&mut d, &mut kit, plain("right"));
    assert_eq!(d.values().choice, 2);
    assert_eq!(d.live_state().note.as_deref(), Some("Se creará «informe.tar.gz»"));
    let r = send(&mut d, &mut kit, plain("return"));
    assert_eq!(first_action(&r).1.path("dest"), Some("/p/informe.tar.gz".into()));
    // Un nombre que ya existe no se acepta.
    let (mut kit, pane) = kit_with(&["informe.docx", "informe.zip"]);
    let mut d = dialog_for(&mut kit, &Modal::Compress { pane, paths: vec!["/p/informe.docx".into()] });
    assert!(d.live_state().error.is_none(), "se calcula al medir");
    size_of(&mut d, &mut kit);
    assert!(d.live_state().error.as_deref().unwrap().contains("Ya existe"));
    assert!(send(&mut d, &mut kit, plain("return")).actions.is_empty());
    snapshot(&mut d, &mut kit, "compress");
}

#[test]
fn conectar_valida_la_direccion() {
    let (mut kit, _) = kit_with(&[]);
    let mut d = dialog_for(&mut kit, &Modal::ConnectServer);
    assert!(send(&mut d, &mut kit, plain("return")).actions.is_empty(), "vacío no conecta");
    for c in "smb://srv/datos".chars() {
        send(&mut d, &mut kit, typed(&c.to_string()));
    }
    let r = send(&mut d, &mut kit, plain("return"));
    let (id, args) = first_action(&r);
    assert_eq!((id, args.str("url")), ("dev.connect", Some("smb://srv/datos")));
    let mut d = dialog_for(&mut kit, &Modal::ConnectServer);
    for c in "servidor".chars() {
        send(&mut d, &mut kit, typed(&c.to_string()));
    }
    assert!(d.live_state().error.as_deref().unwrap().contains("esquema"));
    snapshot(&mut d, &mut kit, "connect");
}

#[test]
fn contrasena_oculta_con_su_error() {
    let (mut kit, _) = kit_with(&[]);
    kit.state.devices.push(Device {
        id: DeviceId(3),
        label: "Respaldo".into(),
        kind: DeviceKind::Usb,
        mount: None,
        encrypted: true,
        locked: true,
        can_unmount: false,
        can_eject: true,
        size: None,
        free: None,
        icon: None,
        url: None,
    });
    let m = Modal::Password { device: DeviceId(3), error: Some("contraseña incorrecta".into()) };
    let mut d = dialog_for(&mut kit, &m);
    assert!(send(&mut d, &mut kit, plain("return")).actions.is_empty(), "sin contraseña no se envía");
    for c in "secreta".chars() {
        send(&mut d, &mut kit, typed(&c.to_string()));
    }
    // Nada de lo escrito sale en el texto del campo ni en el `Debug` de los valores.
    assert!(d.field_ref(0).is_none(), "el campo oculto no es un TextField");
    snapshot(&mut d, &mut kit, "password");
    let r = send(&mut d, &mut kit, plain("return"));
    let (id, args) = first_action(&r);
    assert_eq!(id, "dev.unlock");
    assert_eq!(args.str("passphrase"), Some("secreta"));
    assert_eq!(args.device(), Some(DeviceId(3)));
    // Retroceso borra de a uno.
    let mut d = dialog_for(&mut kit, &m);
    for c in ["a", "b"] {
        send(&mut d, &mut kit, typed(c));
    }
    send(&mut d, &mut kit, plain("backspace"));
    assert_eq!(d.values().fields, vec!["a".to_string()]);
    // Pegar llega como `Paste`.
    send(&mut d, &mut kit, nido_core::input::UiEvent::Paste { text: "xyz".into(), primary: false });
    assert_eq!(d.values().fields, vec!["axyz".to_string()]);
}

#[test]
fn error_se_cierra_con_intro() {
    let (mut kit, _) = kit_with(&[]);
    let mut d = dialog_for(&mut kit, &Modal::Error { text: "No se pudo copiar: permiso denegado".into() });
    let r = send(&mut d, &mut kit, plain("return"));
    assert_eq!(first_action(&r).0, "win.escape");
    snapshot(&mut d, &mut kit, "error");
}

#[test]
fn propiedades_de_un_archivo_y_de_una_carpeta() {
    let (mut kit, _) = kit_with(&["foto.png", "docs/"]);
    let m = Modal::Properties { paths: vec!["/p/foto.png".into()], reply: ReplyId(1) };
    let mut d = dialog_for(&mut kit, &m);
    size_of(&mut d, &mut kit);
    assert_eq!(d.button_labels(), ["Abrir con…", "Cerrar"]);
    snapshot(&mut d, &mut kit, "properties");
    // Una carpeta: primero "Calculando…", después el tamaño de `Event::DirSize`.
    let m = Modal::Properties { paths: vec!["/p/docs".into()], reply: ReplyId(2) };
    let mut d = dialog_for(&mut kit, &m);
    size_of(&mut d, &mut kit);
    snapshot(&mut d, &mut kit, "properties-calculando");
    let ex = Extras {
        dir_size: Some(DirSizeInfo { bytes: 3_100_000, files: 12, dirs: 2, done: true }),
        ..Default::default()
    };
    let mut d = build(&m, &mut kit.cx(), &ex);
    snapshot(&mut d, &mut kit, "properties-carpeta");
    // "Abrir con…" cierra este y abre el de abrir con.
    let r = d.press(0);
    assert_eq!(r.actions.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["win.escape", "open.with_dialog"]);
    // Varios elementos.
    let m = Modal::Properties { paths: vec!["/p/foto.png".into(), "/p/docs".into()], reply: ReplyId(3) };
    let mut d = dialog_for(&mut kit, &m);
    snapshot(&mut d, &mut kit, "properties-varios");
}

#[test]
fn abrir_con_lista_las_apps() {
    let (mut kit, _) = kit_with(&["foto.png"]);
    let m = Modal::OpenWith { paths: vec!["/p/foto.png".into()], mime: "image/png".into(), reply: ReplyId(5) };
    // Mientras busca no se puede abrir.
    let mut d = dialog_for(&mut kit, &m);
    size_of(&mut d, &mut kit);
    assert!(d.press(0).actions.is_empty());
    let app = |id: &str, name: &str| AppInfo {
        id: AppId(id.into()),
        name: name.into(),
        icon: None,
        exec: format!("{id} %f"),
    };
    let ex = Extras {
        apps: Some(vec![app("gimp", "GIMP"), app("krita", "Krita"), app("imv", "imv")]),
        default_app: Some(AppId("krita".into())),
        ..Default::default()
    };
    let mut d = build(&m, &mut kit.cx(), &ex);
    size_of(&mut d, &mut kit);
    assert_eq!(d.values().item, 1, "arranca en la predeterminada");
    send(&mut d, &mut kit, plain("down"));
    assert_eq!(d.values().item, 2);
    let r = send(&mut d, &mut kit, plain("return"));
    let (id, args) = first_action(&r);
    assert_eq!((id, args.str("app"), args.bool("set_default")), ("open.with", Some("imv"), Some(false)));
    snapshot(&mut d, &mut kit, "openwith");
    // Con la casilla marcada la deja como predeterminada.
    let mut d = build(&m, &mut kit.cx(), &ex);
    size_of(&mut d, &mut kit);
    send(&mut d, &mut kit, plain("tab")); // lista → casilla
    send(&mut d, &mut kit, plain("space"));
    let r = d.press(0);
    assert_eq!(first_action(&r).1.bool("set_default"), Some(true));
    // Sin apps: avisa y no abre.
    let none = Extras { apps: Some(vec![]), ..Default::default() };
    let mut d = build(&m, &mut kit.cx(), &none);
    size_of(&mut d, &mut kit);
    assert!(d.press(0).actions.is_empty());
}

/// Acciones de mentira con título y lista, para la ayuda.
struct Acts;

impl ActionQuery for Acts {
    fn info(&self, id: &ActionId) -> Option<ActionInfo> {
        self.list().into_iter().find(|i| &i.id == id)
    }
    fn is_enabled(&self, _: &ActionId, _: &Query) -> bool {
        true
    }
    fn list(&self) -> Vec<ActionInfo> {
        [
            ("nav.up", "Subir una carpeta"),
            ("nav.back", "Atrás"),
            ("ops.copy", "Copiar"),
            ("ops.rename", "Renombrar"),
            ("view.toggle_hidden", "Mostrar archivos ocultos"),
            ("win.help", "Ayuda de atajos"),
            ("ops.sin_atajo", "Sin atajo"),
        ]
        .map(|(id, title)| ActionInfo { id: ActionId::owned(id), title: title.into(), icon: None, in_palette: true })
        .into()
    }
}

#[test]
fn ayuda_agrupa_los_atajos_del_keymap() {
    let mut kit = Kit::new();
    for (c, a) in [
        ("alt+up", "nav.up"),
        ("backspace", "nav.up"),
        ("alt+left", "nav.back"),
        ("ctrl+c", "ops.copy"),
        ("f2", "ops.rename"),
        ("ctrl+h", "view.toggle_hidden"),
        ("f1", "win.help"),
    ] {
        kit.bind(c, a);
    }
    let acts = Acts;
    let mut cx = Cx {
        state: &kit.state,
        window: kit.state.windows[0].id,
        theme: &kit.theme,
        layout: &kit.layout,
        menus: &kit.menus,
        keymap: &kit.keymap,
        text: &mut kit.text,
        icons: &mut kit.icons,
        actions: &acts,
        thumbs: &NoThumbs,
        previews: &NoPreviews,
        plugins: &mut kit.plugins,
        now_ms: 0,
    };
    let mut d = build(&Modal::Help, &mut cx, &Extras::default());
    let s = d.layout(Constraints::loose(Size::new(900.0, 900.0)), &mut cx);
    assert!(s.h > 200.0 && s.h < 700.0, "la ayuda tiene scroll: {s:?}");
    let blocks = format!("{:?}", d.button_labels());
    assert!(blocks.contains("Cerrar"));
    let (w, h) = (s.w + 48.0, s.h + 48.0);
    let mut c = Canvas::new(Backend::Vello, (w * 2.0) as u32, (h * 2.0) as u32, 2.0);
    c.begin(&[]);
    c.fill_rect(Rect::new(0.0, 0.0, w, h), cx.theme.colors.surface);
    d.paint(&mut c, Rect::new(24.0, 24.0, s.w, s.h), &mut cx);
    c.finish();
    c.save_png(&shots().join("W3-6-help.png")).expect("guardar png");
    // Intro cierra.
    let ev = plain("return");
    let r = d.event(&ev, Rect::new(0.0, 0.0, s.w, s.h), &mut cx);
    assert_eq!(first_action(&r).0, "win.escape");
    // Los atajos se ven en el contenido: el `Debug` de `Values` no los trae, así que se mira lo
    // pintado en el test del binario; aquí solo que sin atajos no hay secciones.
    assert_eq!(d.values(), Values::default());
}

// ---------------------------------------------------------------- panel de trabajos

fn job(id: u64, kind: JobKind, done: u64, total: Option<u64>, cur: &str, speed: Option<u64>) -> JobView {
    JobView {
        id: JobId(id),
        kind,
        origin: Some(WindowId(1)),
        done_bytes: done,
        total_bytes: total,
        done_items: 3,
        total_items: Some(12),
        current: Some(cur.into()),
        speed,
        waiting: false,
    }
}

#[test]
fn textos_del_panel_de_trabajos() {
    let j = job(1, JobKind::Copy, 450, Some(1000), "/a/b.iso", Some(100));
    assert_eq!(fraction(&j), Some(0.45));
    assert_eq!(title(&j), "Copiando · 3 de 12");
    assert_eq!(stats(&j), "45 % · 100 B/s · faltan 5 s");
    let mut w = job(2, JobKind::Move, 0, None, "x", None);
    w.total_items = None;
    assert_eq!(title(&w), "Moviendo");
    assert_eq!(stats(&w), "Calculando…");
    w.waiting = true;
    assert_eq!(stats(&w), "Esperando tu respuesta");
}

#[test]
fn el_panel_mide_cero_sin_trabajos_y_cancela_con_la_cruz() {
    let mut kit = Kit::new();
    let win = kit.state.windows[0].id;
    let mut p = JobsPanel::new();
    {
        let st = kit.state.clone();
        p.sync(&st, &mut kit.cx())
    };
    let s = p.layout(Constraints::loose(Size::new(800.0, 600.0)), &mut kit.cx());
    assert_eq!(s.h, 0.0, "sin trabajos no ocupa lugar");
    let mut a = job(7, JobKind::Copy, 250_000_000, Some(1_000_000_000), "/mnt/usb/pelicula.mkv", Some(48_000_000));
    a.origin = Some(win);
    let mut b =
        job(8, JobKind::Compress, 9_000_000, Some(60_000_000), "/home/usuario/fotos/2026/verano.jpg", Some(5_200_000));
    b.origin = None;
    let mut otra = job(9, JobKind::Delete, 0, None, "x", None);
    otra.origin = Some(WindowId(999));
    kit.state.jobs = vec![a, b, otra];
    assert!(
        {
            let st = kit.state.clone();
            p.sync(&st, &mut kit.cx())
        },
        "cambió el número de trabajos: hay que medir"
    );
    assert_eq!(p.len(), 2, "el trabajo de otra ventana no se muestra");
    let s = p.layout(Constraints::loose(Size::new(800.0, 600.0)), &mut kit.cx());
    assert!(s.h > 90.0 && s.h < 120.0, "dos filas: {s:?}");
    // Captura con las dos filas.
    let mut c = Canvas::new(Backend::Vello, 1600, ((s.h + 120.0) * 2.0) as u32, 2.0);
    c.begin(&[]);
    c.fill_rect(Rect::new(0.0, 0.0, 800.0, s.h + 120.0), kit.theme.colors.bg);
    let r = Rect::new(0.0, 120.0, 800.0, s.h);
    p.paint(&mut c, r, &mut kit.cx());
    c.finish();
    c.save_png(&shots().join("W3-6-jobs.png")).expect("guardar png");
    // La cruz de la primera fila cancela ese trabajo.
    let x = r.right() - 12.0 - 12.0;
    let y = r.y + 1.0 + 8.0 + 12.0;
    let _ = p.event(&moved(x, y, 1), r, &mut kit.cx());
    let resp = p.event(&down(x, y, 2), r, &mut kit.cx());
    let (id, args) = first_action(&resp);
    assert_eq!((id, args.int("job")), ("ops.cancel_job", Some(7)));
    // Un clic en otro lado no hace nada.
    assert!(p.event(&down(20.0, y, 3), r, &mut kit.cx()).actions.is_empty());
    // Al terminar, vuelve a medir cero.
    kit.state.jobs.clear();
    assert!({
        let st = kit.state.clone();
        p.sync(&st, &mut kit.cx())
    });
    assert_eq!(p.layout(Constraints::loose(Size::new(800.0, 600.0)), &mut kit.cx()).h, 0.0);
}

#[test]
fn fechas_y_permisos() {
    assert_eq!(super::fmt::date_at(1_700_000_000, 0), "14/11/2023 22:13:20");
    assert_eq!(super::fmt::date_at(0, -5 * 3600), "31/12/1969 19:00:00");
    assert_eq!(super::fmt::perms(0o100_755), "rwxr-xr-x (0755)");
    assert_eq!(super::fmt::duration(Duration::from_secs(80)), "1 min 20 s");
}

#[test]
fn cambiar_nombre_de_un_servidor() {
    let (mut kit, _) = kit_with(&[]);
    kit.state.devices.push(Device {
        id: DeviceId(9),
        label: "server en 192.168.2.18".into(),
        kind: DeviceKind::Network,
        mount: None,
        encrypted: false,
        locked: false,
        can_unmount: true,
        can_eject: false,
        size: None,
        free: None,
        icon: None,
        url: Some("sftp://server@192.168.2.18/".into()),
    });
    let modal = Modal::RenameSidebar { place: None, url: Some("sftp://server@192.168.2.18/".into()) };
    let mut d = dialog_for(&mut kit, &modal);
    // Arranca con el nombre de siempre, seleccionado: escribir lo reemplaza.
    for c in "Homelab".chars() {
        send(&mut d, &mut kit, typed(&c.to_string()));
    }
    let r = send(&mut d, &mut kit, plain("return"));
    let (id, args) = first_action(&r);
    assert_eq!(id, "sidebar.set_name");
    assert_eq!(args.str("url"), Some("sftp://server@192.168.2.18/"));
    assert_eq!(args.str("name"), Some("Homelab"));
    snapshot(&mut d, &mut kit, "rename-servidor");
    // Un lugar sin nombre no se puede aceptar.
    let mut d = dialog_for(&mut kit, &Modal::RenameSidebar { place: Some(0), url: None });
    send(&mut d, &mut kit, plain("backspace"));
    assert!(send(&mut d, &mut kit, plain("return")).actions.is_empty());
}

#[test]
fn paleta_filtra_y_ejecuta() {
    let mut kit = Kit::new();
    kit.bind("ctrl+c", "ops.copy");
    kit.bind("f2", "ops.rename");
    let acts = Acts;
    let mut cx = Cx {
        state: &kit.state,
        window: kit.state.windows[0].id,
        theme: &kit.theme,
        layout: &kit.layout,
        menus: &kit.menus,
        keymap: &kit.keymap,
        text: &mut kit.text,
        icons: &mut kit.icons,
        actions: &acts,
        thumbs: &NoThumbs,
        previews: &NoPreviews,
        plugins: &mut kit.plugins,
        now_ms: 0,
    };
    let mut d = build(&Modal::Palette, &mut cx, &Extras::default());
    let s = d.layout(Constraints::loose(Size::new(900.0, 900.0)), &mut cx);
    let b = Rect::new(0.0, 0.0, s.w, s.h);
    for c in ["r", "e", "n"] {
        d.event(&typed(c), b, &mut cx);
    }
    d.refresh(&cx);
    // Solo "Renombrar"; Intro lo ejecuta después de cerrar la paleta.
    let r = d.event(&plain("return"), b, &mut cx);
    assert_eq!(r.actions.len(), 2, "{:?}", r.actions);
    assert_eq!(r.actions[0].0.as_str(), "win.escape");
    assert_eq!(r.actions[1].0.as_str(), "ops.rename");
    // Nada coincide: Intro no hace nada.
    for c in ["z", "z", "z"] {
        d.event(&typed(c), b, &mut cx);
    }
    d.refresh(&cx);
    let r = d.event(&plain("return"), b, &mut cx);
    assert!(r.actions.is_empty());
    let (w, h) = (s.w + 48.0, s.h + 48.0);
    let mut c = Canvas::new(Backend::Vello, w as u32, h as u32, 1.0);
    for _ in 0..3 {
        d.event(&plain("backspace"), b, &mut cx);
    }
    d.refresh(&cx);
    c.begin(&[]);
    c.fill_rect(Rect::new(0.0, 0.0, w, h), cx.theme.colors.surface);
    d.paint(&mut c, Rect::new(24.0, 24.0, s.w, s.h), &mut cx);
    c.finish();
    c.save_png(&shots().join("W3-6-paleta.png")).expect("guardar png");
}

#[test]
fn renombrar_varios_simple_como_dolphin() {
    use super::names::{expand, simple_pattern};
    let x = |p: &str, n| expand(&simple_pattern(p), "foto.png", false, n);
    assert_eq!(x("vacaciones", 1), "vacaciones 1.png");
    assert_eq!(x("viaje-##", 3), "viaje-03.png");
    assert_eq!(x("# de junio", 2), "2 de junio.png");
    assert_eq!(x("{name}-{n}{ext}", 4), "foto-4.png");
}

#[test]
fn boveda_nueva_pide_nombre_y_dos_contrasenas_iguales() {
    let mut kit = Kit::new();
    let m = Modal::VaultNew { dir: "/tmp/x".into(), pane: PaneId(1), cipher: None, error: None };
    let mut d = dialog_for(&mut kit, &m);
    // El nombre viene escrito; falta la contraseña.
    assert!(send(&mut d, &mut kit, plain("return")).actions.is_empty(), "sin contraseña no se crea");
    send(&mut d, &mut kit, plain("tab"));
    for c in "clave-larga".chars() {
        send(&mut d, &mut kit, typed(&c.to_string()));
    }
    send(&mut d, &mut kit, plain("tab"));
    for c in "clave-larg".chars() {
        send(&mut d, &mut kit, typed(&c.to_string()));
    }
    assert!(send(&mut d, &mut kit, plain("return")).actions.is_empty(), "si no coinciden no se crea");
    send(&mut d, &mut kit, typed("a"));
    snapshot(&mut d, &mut kit, "boveda-nueva");
    let r = send(&mut d, &mut kit, plain("return"));
    let (id, args) = first_action(&r);
    assert_eq!(id, "vault.create");
    assert_eq!(args.str("name"), Some("Bóveda"));
    assert_eq!(args.str("passphrase"), Some("clave-larga"));

    let m = Modal::VaultPassword {
        cipher: "/tmp/x/Bóveda".into(),
        pane: PaneId(1),
        error: Some("Contraseña incorrecta".into()),
    };
    let mut d = dialog_for(&mut kit, &m);
    for c in "clave".chars() {
        send(&mut d, &mut kit, typed(&c.to_string()));
    }
    snapshot(&mut d, &mut kit, "boveda-contrasena");
    let r = send(&mut d, &mut kit, plain("return"));
    let (id, args) = first_action(&r);
    assert_eq!(id, "vault.unlock");
    assert_eq!(args.str("passphrase"), Some("clave"));
}
