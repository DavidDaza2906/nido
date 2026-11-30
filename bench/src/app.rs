//! Medidas de la app entera sin compositor (feature `app`): la misma `App` que corre en
//! Wayland, con `NullPlat` (pinta en memoria, no presenta). Las usa `presupuestos.sh`.
//!
//! - `app-10k CARPETA`: abre una carpeta chica, espera a que se calme y navega a `CARPETA`
//!   (la de 10 000 entradas). Mide hasta el primer cuadro pintado con entradas y hasta el
//!   listado completo. Cinco veces; imprime cada una y la mediana.
//! - `app-scroll CARPETA [list|grid]`: con `CARPETA` ya listada, 200 pasos de rueda hacia abajo
//!   y 200 hacia arriba; cada paso es una entrada + un cuadro. Imprime mediana, p95 y máximo.
//! - `app-pintar CARPETA`: el primer cuadro de una ventana nueva (con el sistema de fuentes y
//!   el tema de iconos sin cargar) y un repintado completo después.
//!
//! Solo lee las carpetas que recibe; no escribe nada.

use nido::app::{App, Msg, Services};
use nido::shot::{headless, settle};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::geom::Point;
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::input::{Mods, PointerKind, UiEvent};
use nido_core::location::Location;
use nido_core::state::ListStatus;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
}

fn arg_dir(i: usize) -> PathBuf {
    match std::env::args().nth(i) {
        // `nav.go` pide una ruta absoluta.
        Some(p) => std::fs::canonicalize(&p).unwrap_or_else(|_| PathBuf::from(p)),
        None => {
            eprintln!("falta la carpeta");
            std::process::exit(2);
        }
    }
}

/// Procesa mensajes hasta que `done` se cumple tras un `flush` (o 20 s). Devuelve el instante
/// en que se cumplió `first` por primera vez, si se cumplió.
fn pump(
    app: &mut App,
    rx: &Receiver<Msg>,
    w: WindowId,
    first: impl Fn(&App, WindowId) -> bool,
    done: impl Fn(&App, WindowId) -> bool,
) -> (Option<Instant>, Instant) {
    // Lo que se pidió antes (abrir, navegar) sale hacia los servicios recién en `flush`.
    app.flush();
    let mut hit = None;
    let limit = Instant::now() + Duration::from_secs(20);
    loop {
        if hit.is_none() && first(app, w) {
            hit = Some(Instant::now());
        }
        if done(app, w) || Instant::now() > limit {
            return (hit, Instant::now());
        }
        let Ok(m) = rx.recv_timeout(Duration::from_millis(200)) else { continue };
        app.on_msg(m);
        while let Ok(m) = rx.try_recv() {
            app.on_msg(m);
        }
        app.flush();
    }
}

fn has_entries(app: &App, w: WindowId) -> bool {
    app.state.window(w).is_some_and(|win| !win.pane().listing.entries.is_empty())
        && app.canvas(SurfaceId::Window(w)).is_some()
}

fn ready(app: &App, w: WindowId) -> bool {
    app.state.window(w).is_some_and(|win| win.pane().listing.status == ListStatus::Ready)
}

pub fn diez_mil() {
    let big = arg_dir(2);
    let small = std::env::temp_dir();
    let mut firsts = Vec::new();
    let mut fulls = Vec::new();
    for i in 0..6 {
        let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
        let w = app.open(vec![Location::Local(small.clone())], None);
        settle(&mut app, &rx, Duration::from_millis(80), Duration::from_secs(10));
        let t0 = Instant::now();
        app.dispatch(w, ActionId::new("nav.go"), ActionArgs::new().with("path", big.display().to_string()));
        app.flush();
        let here = |a: &App, w: WindowId| {
            a.state.window(w).is_some_and(|win| win.pane().location == Location::Local(big.clone()))
        };
        let (first, end) = pump(&mut app, &rx, w, |a, w| here(a, w) && has_entries(a, w), |a, w| here(a, w) && ready(a, w));
        let n = app.state.window(w).map_or(0, |win| win.pane().listing.entries.len());
        let f = first.map_or(f64::NAN, |t| ms(t - t0));
        let c = ms(end - t0);
        // La primera vuelta calienta la caché de páginas y no cuenta.
        if i > 0 {
            println!("10k: {n} entradas, primer cuadro con entradas {f:.1} ms, completo {c:.1} ms");
            firsts.push(f);
            fulls.push(c);
        }
        app.shutdown();
    }
    println!("10k mediana: primer cuadro {:.1} ms, completo {:.1} ms", median(&mut firsts), median(&mut fulls));
}

pub fn scroll() {
    let dir = arg_dir(2);
    let view = std::env::args().nth(3).unwrap_or_else(|| "list".into());
    let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
    let w = app.open(vec![Location::Local(dir)], None);
    let action = if view == "grid" { "view.grid" } else { "view.list" };
    app.dispatch(w, ActionId::new(action), ActionArgs::new());
    settle(&mut app, &rx, Duration::from_millis(150), Duration::from_secs(20));
    let pos = Point::new(600.0, 400.0);
    let mut steps = Vec::new();
    for dir in [1.0f32, -1.0] {
        for _ in 0..200 {
            let t = Instant::now();
            let kind = PointerKind::Scroll { dx: 0.0, dy: 48.0 * dir, discrete_x: 0, discrete_y: (120.0 * dir) as i32 };
            app.input(SurfaceId::Window(w), UiEvent::Pointer { kind, pos, mods: Mods::NONE, time_ms: app.now() });
            app.flush();
            // Lo que haya pedido un `WakeIn` (scroll suave) también cuenta como parte del paso.
            app.fire_wakes(u32::MAX);
            app.flush();
            steps.push(ms(t.elapsed()));
        }
    }
    let mut v = steps.clone();
    v.sort_by(f64::total_cmp);
    let p95 = v[(v.len() * 95 / 100).min(v.len() - 1)];
    let max = v.last().copied().unwrap_or(f64::NAN);
    println!("scroll {view}: {} pasos, mediana {:.2} ms, p95 {p95:.2} ms, máx {max:.2} ms", v.len(), median(&mut v));
    app.shutdown();
}

pub fn pintar() {
    let dir = arg_dir(2);
    let t0 = Instant::now();
    let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
    let w = app.open(vec![Location::Local(dir)], None);
    let (first, _) = pump(&mut app, &rx, w, has_entries, |a, w| has_entries(a, w));
    println!("pintar: primer cuadro con entradas {:.1} ms desde App::new", first.map_or(f64::NAN, |t| ms(t - t0)));
    settle(&mut app, &rx, Duration::from_millis(100), Duration::from_secs(10));
    let mut v = Vec::new();
    for _ in 0..20 {
        if let Some(ui) = app.ui_mut(w) {
            ui.damage_all();
        }
        let t = Instant::now();
        app.flush();
        v.push(ms(t.elapsed()));
    }
    println!("pintar: repintado completo, mediana de 20 {:.2} ms", median(&mut v));
    app.shutdown();
}
