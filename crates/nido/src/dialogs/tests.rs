//! La app entera (sin Wayland) con diálogos: abrir el popup, escribir, aceptar y cancelar, y el
//! panel de trabajos. Solo escribe en carpetas propias bajo `std::env::temp_dir()` y en
//! `docs/shots/ola-3/`.

use super::DIALOG_POPUP_BASE;
use crate::app::{App, Msg, Services};
use crate::plat::Call;
use crate::shot::{headless, settle};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::command::{Command, ConflictAnswer, JobSpec};
use nido_core::event::{AppInfo, Conflict, Event};
use nido_core::geom::{Point, Rect, Size};
use nido_core::ids::{AppId, JobId, SurfaceId, WindowId};
use nido_core::image::Rgba;
use nido_core::input::{Button, KeyName, Mods, PointerKind, UiEvent};
use nido_core::location::Location;
use nido_core::state::{JobKind, JobView, Modal};
use nido_px::Filter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("nido-w36-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        for f in ["foto.png", "copia.tar.gz", ".bashrc", "notas.txt"] {
            std::fs::write(p.join(f), "x").unwrap();
        }
        std::fs::create_dir(p.join("docs")).unwrap();
        Dir(p)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn abrir(dir: &Path) -> (App, Receiver<Msg>, WindowId) {
    let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
    let w = app.open(vec![Location::Local(dir.to_path_buf())], None);
    settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
    app.record_routed(true);
    (app, rx, w)
}

fn dispatch(app: &mut App, w: WindowId, id: &str, args: ActionArgs) {
    app.dispatch(w, ActionId::owned(id), args);
    app.flush();
}

fn entry_id(app: &App, w: WindowId, name: &str) -> u64 {
    app.state.window(w).unwrap().pane().listing.entries.iter().find(|e| e.name == name).expect("existe").id.0
}

fn key(app: &mut App, w: WindowId, k: &str, mods: Mods, text: Option<&str>) {
    for pressed in [true, false] {
        app.input(
            SurfaceId::Window(w),
            UiEvent::Key { key: KeyName(k.into()), mods, text: text.map(String::from), pressed, repeat: false },
        );
    }
}

fn typed(app: &mut App, w: WindowId, s: &str) {
    for c in s.chars() {
        key(app, w, "a", Mods::NONE, Some(&c.to_string()));
    }
}

fn modals(app: &App, w: WindowId) -> Vec<Modal> {
    app.state.window(w).unwrap().modals.clone()
}

/// Las claves de los popups de diálogo que la plataforma tiene abiertos ahora.
fn dialog_popups(app: &App, w: WindowId) -> Vec<u32> {
    app.popups(w).into_iter().map(|p| p.0).filter(|k| k & 0xFFFF_0000 == DIALOG_POPUP_BASE).collect()
}

fn opened(app: &App) -> Vec<(u32, Rect, Size)> {
    app.plat
        .calls()
        .iter()
        .filter_map(|c| match c {
            Call::OpenPopup { key, anchor, size, .. } if key & 0xFFFF_0000 == DIALOG_POPUP_BASE => {
                Some((*key, *anchor, *size))
            }
            _ => None,
        })
        .collect()
}

fn closed(app: &App) -> usize {
    app.plat
        .calls()
        .iter()
        .filter(
            |c| matches!(c, Call::ClosePopup(SurfaceId::Popup { key, .. }) if key & 0xFFFF_0000 == DIALOG_POPUP_BASE),
        )
        .count()
}

fn routed(app: &mut App) -> Vec<Command> {
    app.flush();
    std::mem::take(&mut app.routed)
}

fn shots() -> PathBuf {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots/ola-3");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// ARGB premultiplicado → RGBA directo.
fn unpremultiply(px: &[u8], size: Size, scale: f32) -> Option<Rgba> {
    let (w, h) = ((size.w * scale).round() as u32, (size.h * scale).round() as u32);
    let mut out = Vec::with_capacity(px.len());
    for p in px.chunks_exact(4) {
        let (b, g, r, a) = (p[0] as u32, p[1] as u32, p[2] as u32, p[3] as u32);
        let un = |c: u32| (c * 255 + a / 2).checked_div(a).map_or(0, |v| v.min(255) as u8);
        out.extend_from_slice(&[un(r), un(g), un(b), a as u8]);
    }
    Rgba::new(w, h, out)
}

/// Guarda la ventana con el diálogo encima, donde lo pondría el compositor.
fn shot_with_popup(app: &mut App, w: WindowId, name: &str) {
    app.flush();
    let pops: Vec<(u32, Rect, Size)> = opened(app);
    let Some((key, anchor, size)) =
        dialog_popups(app, w).last().and_then(|k| pops.iter().rev().find(|p| p.0 == *k)).copied()
    else {
        panic!("no hay diálogo abierto para la captura {name}");
    };
    let pc = app.canvas(SurfaceId::Popup { window: w, key }).expect("se pintó el popup");
    let img = unpremultiply(pc.pixels(), pc.size(), pc.scale()).expect("imagen del popup");
    let at = Rect::new(anchor.x, anchor.y + anchor.h, size.w, size.h);
    let win = app.canvas_mut(SurfaceId::Window(w)).expect("se pintó la ventana");
    win.begin(&[at]);
    let h = win.upload(&Arc::new(img));
    win.image(&h, at, Filter::Nearest, 1.0);
    win.finish();
    win.save_png(&shots().join(format!("W3-6-{name}.png"))).expect("guardar png");
}

fn hash(app: &App, s: SurfaceId) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    app.canvas(s).expect("hay lienzo").pixels().hash(&mut h);
    h.finish()
}

// ------------------------------------------------------------------------------------------

#[test]
fn renombrar_abre_el_popup_centrado_y_intro_renombra() {
    let d = Dir::new("rename");
    let (mut app, _rx, w) = abrir(&d.0);
    let id = entry_id(&app, w, "foto.png");
    dispatch(&mut app, w, "ops.rename", ActionArgs::new().with("entry", id as i64));
    assert!(matches!(&modals(&app, w)[..], [Modal::Rename { .. }]));
    let pops = opened(&app);
    assert_eq!(pops.len(), 1, "{:?}", app.plat.calls());
    let (popup_key, anchor, size) = pops[0];
    assert_eq!(dialog_popups(&app, w), vec![popup_key]);
    // Centrado en la ventana (1000×680 por defecto o lo que haya): el ancla es la esquina.
    let win = app.state.window(w).unwrap().size;
    assert!((anchor.x + size.w / 2.0 - win.w / 2.0).abs() <= 1.0, "{anchor:?} {size:?} {win:?}");
    assert!(anchor.y > 0.0 && anchor.y + size.h < win.h);
    shot_with_popup(&mut app, w, "ventana-rename");

    // Se escribe encima de lo preseleccionado (el nombre sin extensión) y Intro acepta.
    typed(&mut app, w, "viaje");
    key(&mut app, w, "return", Mods::NONE, None);
    let r = routed(&mut app);
    let jobs: Vec<&JobSpec> =
        r.iter().filter_map(|c| if let Command::Job { spec, .. } = c { Some(spec) } else { None }).collect();
    assert_eq!(jobs, [&JobSpec::Rename { from: d.0.join("foto.png"), to: d.0.join("viaje.png") }], "{r:?}");
    assert!(modals(&app, w).is_empty());
    assert!(dialog_popups(&app, w).is_empty(), "el popup se cerró");
    assert_eq!(closed(&app), 1);
}

#[test]
fn escape_cierra_el_dialogo_sin_hacer_nada() {
    let d = Dir::new("esc");
    let (mut app, _rx, w) = abrir(&d.0);
    dispatch(&mut app, w, "win.help", ActionArgs::new());
    assert!(matches!(&modals(&app, w)[..], [Modal::Help]));
    assert_eq!(dialog_popups(&app, w).len(), 1);
    shot_with_popup(&mut app, w, "ventana-ayuda");
    key(&mut app, w, "escape", Mods::NONE, None);
    app.flush();
    assert!(modals(&app, w).is_empty());
    assert!(dialog_popups(&app, w).is_empty());
    assert!(routed(&mut app).iter().all(|c| !matches!(c, Command::Job { .. })));
}

#[test]
fn la_pila_muestra_solo_el_de_arriba() {
    let d = Dir::new("pila");
    let (mut app, _rx, w) = abrir(&d.0);
    dispatch(&mut app, w, "win.help", ActionArgs::new());
    app.state.window_mut(w).unwrap().modals.push(Modal::Error { text: "algo salió mal".into() });
    app.dispatch(w, ActionId::new("nav.refresh"), ActionArgs::new());
    app.flush();
    assert_eq!(opened(&app).len(), 2, "se abrió el de la ayuda y después el del error");
    assert_eq!(dialog_popups(&app, w).len(), 1, "solo uno a la vez");
    // Intro cierra el error y vuelve la ayuda.
    key(&mut app, w, "return", Mods::NONE, None);
    app.flush();
    assert!(matches!(&modals(&app, w)[..], [Modal::Help]));
    assert_eq!(opened(&app).len(), 3);
    assert_eq!(dialog_popups(&app, w).len(), 1);
}

#[test]
fn conflicto_con_aplicar_a_todos_responde_al_servicio() {
    let d = Dir::new("conflicto");
    let (mut app, _rx, w) = abrir(&d.0);
    let view = JobView {
        id: JobId(77),
        kind: JobKind::Copy,
        origin: Some(w),
        done_bytes: 0,
        total_bytes: Some(1000),
        done_items: 0,
        total_items: Some(3),
        current: None,
        speed: None,
        waiting: false,
    };
    app.on_event(Event::JobStarted(view));
    app.on_event(Event::JobConflict {
        job: JobId(77),
        conflict: Conflict {
            src: "/otra/foto.png".into(),
            dst: d.0.join("foto.png"),
            src_entry: None,
            dst_entry: None,
            both_dirs: false,
        },
    });
    app.flush();
    assert!(matches!(&modals(&app, w)[..], [Modal::Conflict { .. }]));
    assert_eq!(dialog_popups(&app, w).len(), 1);
    shot_with_popup(&mut app, w, "ventana-conflicto");
    // Campo → casilla; espacio la marca; Mayús+Tab de vuelta al campo y Ctrl+Intro no existe:
    // se recorre hasta el botón "Reemplazar" (el primero) con Tab y se pulsa con espacio.
    key(&mut app, w, "tab", Mods::NONE, None);
    key(&mut app, w, "space", Mods::NONE, None);
    key(&mut app, w, "tab", Mods::NONE, None);
    key(&mut app, w, "space", Mods::NONE, None);
    let r = routed(&mut app);
    assert!(
        r.contains(&Command::JobAnswer { job: JobId(77), answer: ConflictAnswer::Replace, apply_to_all: true }),
        "{r:?}"
    );
    assert!(modals(&app, w).is_empty(), "la respuesta cierra el diálogo");
    assert!(dialog_popups(&app, w).is_empty());
}

#[test]
fn un_clic_fuera_cancela_salvo_en_un_conflicto() {
    let d = Dir::new("fuera");
    let (mut app, _rx, w) = abrir(&d.0);
    dispatch(&mut app, w, "win.help", ActionArgs::new());
    let k = dialog_popups(&app, w)[0];
    // Cerrado en el mismo instante en que se abrió: no fue la persona (rechazo del grab), se
    // reabre una vez.
    app.on_wl(nido_wl::WlEvent::PopupClosed(SurfaceId::Popup { window: w, key: k }));
    app.flush();
    assert!(matches!(&modals(&app, w)[..], [Modal::Help]));
    let k = dialog_popups(&app, w)[0];
    std::thread::sleep(Duration::from_millis(450));
    // El compositor cierra el popup por un clic fuera: equivale a Escape.
    app.on_wl(nido_wl::WlEvent::PopupClosed(SurfaceId::Popup { window: w, key: k }));
    app.flush();
    assert!(modals(&app, w).is_empty());
    assert!(dialog_popups(&app, w).is_empty());
    // Un conflicto se vuelve a abrir: un clic perdido no cancela la copia.
    app.on_event(Event::JobConflict {
        job: JobId(5),
        conflict: Conflict {
            src: "/x/a".into(),
            dst: "/y/a".into(),
            src_entry: None,
            dst_entry: None,
            both_dirs: false,
        },
    });
    app.flush();
    let k = dialog_popups(&app, w)[0];
    app.on_wl(nido_wl::WlEvent::PopupClosed(SurfaceId::Popup { window: w, key: k }));
    app.flush();
    assert!(matches!(&modals(&app, w)[..], [Modal::Conflict { .. }]));
    let now = dialog_popups(&app, w);
    assert_eq!(now.len(), 1);
    assert_ne!(now[0], k, "con otra clave");
}

#[test]
fn propiedades_pide_el_tamano_y_lo_muestra_al_llegar() {
    let d = Dir::new("props");
    let (mut app, _rx, w) = abrir(&d.0);
    let id = entry_id(&app, w, "docs");
    dispatch(&mut app, w, "open.properties", ActionArgs::new().with("entry", id as i64));
    let r = routed(&mut app);
    let reply = r
        .iter()
        .find_map(|c| if let Command::DirSize { reply, .. } = c { Some(*reply) } else { None })
        .expect("pide DirSize");
    let k = dialog_popups(&app, w)[0];
    app.flush();
    let before = hash(&app, SurfaceId::Popup { window: w, key: k });
    shot_with_popup(&mut app, w, "ventana-propiedades-calculando");
    app.on_event(Event::DirSize { reply, bytes: 3_100_000, files: 12, dirs: 2, done: true });
    app.flush();
    let after = dialog_popups(&app, w);
    assert_eq!(after.len(), 1);
    let after_hash = hash(&app, SurfaceId::Popup { window: w, key: after[0] });
    assert_ne!(before, after_hash, "el popup muestra el tamaño nuevo");
    shot_with_popup(&mut app, w, "ventana-propiedades");
    // Al cerrar se olvida lo guardado de esa pregunta.
    key(&mut app, w, "return", Mods::NONE, None);
    app.flush();
    assert!(modals(&app, w).is_empty());
}

#[test]
fn abrir_con_muestra_las_apps_que_llegan() {
    let d = Dir::new("openwith");
    let (mut app, _rx, w) = abrir(&d.0);
    let id = entry_id(&app, w, "foto.png");
    dispatch(&mut app, w, "open.with_dialog", ActionArgs::new().with("entry", id as i64).with("mime", "image/png"));
    let r = routed(&mut app);
    let reply = r
        .iter()
        .find_map(|c| if let Command::QueryApps { reply, .. } = c { Some(*reply) } else { None })
        .expect("QueryApps");
    let app_info =
        |i: &str, n: &str| AppInfo { id: AppId(i.into()), name: n.into(), icon: None, exec: format!("{i} %f") };
    app.on_event(Event::Apps {
        reply,
        apps: vec![app_info("gimp", "GIMP"), app_info("imv", "imv")],
        default: Some(AppId("imv".into())),
    });
    app.flush();
    assert_eq!(dialog_popups(&app, w).len(), 1);
    key(&mut app, w, "return", Mods::NONE, None);
    let r = routed(&mut app);
    assert!(
        r.iter().any(|c| matches!(c, Command::Open { with: Some(a), paths, .. } if a.0 == "imv" && paths == &[d.0.join("foto.png")])),
        "{r:?}"
    );
}

#[test]
fn soltar_con_ask_pregunta_y_comprimir_pide_nombre() {
    let d = Dir::new("ask");
    let (mut app, _rx, w) = abrir(&d.0);
    let args = ActionArgs::new().set_paths("paths", &["/otra/a.txt".into()]).with("action", "ask");
    dispatch(&mut app, w, "ops.drop", args);
    assert!(matches!(&modals(&app, w)[..], [Modal::DropAsk { .. }]));
    shot_with_popup(&mut app, w, "ventana-soltar");
    // Intro = Copiar.
    key(&mut app, w, "return", Mods::NONE, None);
    let r = routed(&mut app);
    assert!(
        r.iter().any(|c| matches!(c, Command::Job { spec: JobSpec::Copy { dest, .. }, .. } if dest == &d.0)),
        "{r:?}"
    );
    assert!(modals(&app, w).is_empty());

    let id = entry_id(&app, w, "foto.png");
    dispatch(&mut app, w, "ops.compress", ActionArgs::new().with("entry", id as i64));
    assert!(matches!(&modals(&app, w)[..], [Modal::Compress { .. }]));
    // El nombre llega seleccionado entero; Fin quita la selección y se agrega al final.
    key(&mut app, w, "end", Mods::NONE, None);
    typed(&mut app, w, "!");
    key(&mut app, w, "return", Mods::NONE, None);
    let r = routed(&mut app);
    assert!(
        r.iter().any(
            |c| matches!(c, Command::Job { spec: JobSpec::Compress { dest, .. }, .. } if dest == &d.0.join("foto!.zip"))
        ),
        "{r:?}"
    );
}

#[test]
fn el_panel_de_trabajos_aparece_solo_con_trabajos_y_cancela() {
    let d = Dir::new("jobs");
    let (mut app, _rx, w) = abrir(&d.0);
    let panel = |app: &mut App| {
        let ui = app.ui_mut(w).unwrap();
        let id = ui.tree().find("trabajos").expect("el panel está enchufado");
        ui.tree().bounds(id).unwrap()
    };
    assert_eq!(panel(&mut app).h, 0.0, "sin trabajos no ocupa lugar");
    let mk = |id: u64, kind, done, cur: &str| JobView {
        id: JobId(id),
        kind,
        origin: Some(w),
        done_bytes: done,
        total_bytes: Some(1_000_000_000),
        done_items: 2,
        total_items: Some(9),
        current: Some(cur.into()),
        speed: Some(40_000_000),
        waiting: false,
    };
    app.on_event(Event::JobStarted(mk(1, JobKind::Copy, 300_000_000, "/mnt/usb/pelicula.mkv")));
    app.on_event(Event::JobStarted(mk(2, JobKind::Compress, 120_000_000, "/home/usuario/fotos/verano.jpg")));
    app.flush();
    let b = panel(&mut app);
    assert!(b.h > 90.0, "dos trabajos: {b:?}");
    let _ = std::fs::create_dir_all(shots());
    app.canvas(SurfaceId::Window(w)).unwrap().save_png(&shots().join("W3-6-ventana-trabajos.png")).unwrap();
    // La cruz del primero.
    let p = Point::new(b.right() - 24.0, b.y + 1.0 + 8.0 + 12.0);
    let s = SurfaceId::Window(w);
    app.input(s, UiEvent::Pointer { kind: PointerKind::Move, pos: p, mods: Mods::NONE, time_ms: 10 });
    app.input(s, UiEvent::Pointer { kind: PointerKind::Down(Button::Left), pos: p, mods: Mods::NONE, time_ms: 20 });
    let r = routed(&mut app);
    assert!(r.contains(&Command::CancelJob(JobId(1))), "{r:?}");
    // Termina: el panel vuelve a medir cero.
    for id in [1, 2] {
        app.on_event(Event::JobDone {
            job: JobId(id),
            kind: JobKind::Copy,
            result: nido_core::event::JobResult::Cancelled,
        });
    }
    app.flush();
    assert_eq!(panel(&mut app).h, 0.0);
}

#[test]
fn la_ayuda_trae_los_atajos_reales() {
    let d = Dir::new("ayuda");
    let (mut app, _rx, w) = abrir(&d.0);
    dispatch(&mut app, w, "win.help", ActionArgs::new());
    let (_, _, size) = opened(&app)[0];
    assert!(size.h > 300.0, "la ayuda con todos los atajos es alta: {size:?}");
}

#[test]
fn f2_con_varios_renombra_todos() {
    let d = Dir::new("rename-many");
    let (mut app, _rx, w) = abrir(&d.0);
    let a = entry_id(&app, w, "foto.png");
    let b = entry_id(&app, w, "notas.txt");
    dispatch(&mut app, w, "sel.set", ActionArgs::new().with("entry", a as i64));
    dispatch(&mut app, w, "sel.toggle", ActionArgs::new().with("entry", b as i64));
    key(&mut app, w, "f2", Mods::NONE, None);
    app.flush();
    assert!(matches!(&modals(&app, w)[..], [Modal::RenameMany { .. }]), "{:?}", modals(&app, w));
    shot_with_popup(&mut app, w, "ventana-rename-many");
    typed(&mut app, w, "viaje");
    app.flush();
    key(&mut app, w, "return", Mods::NONE, None);
    let r = routed(&mut app);
    let jobs: Vec<&JobSpec> =
        r.iter().filter_map(|c| if let Command::Job { spec, .. } = c { Some(spec) } else { None }).collect();
    assert_eq!(jobs.len(), 1, "{r:?} modales {:?}", modals(&app, w));
}
