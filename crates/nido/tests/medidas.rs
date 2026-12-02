//! Medidas del presupuesto (PLAN.md §1) que se pueden tomar sin compositor. Se corren a mano
//! en release:
//!
//! ```text
//! cargo test --release -p nido --test medidas -- --ignored --nocapture
//! ```
//!
//! Escribe solo en una carpeta propia bajo `std::env::temp_dir()`.

use nido::app::Services;
use nido::shot::headless;
use nido_core::ids::SurfaceId;
use nido_core::location::Location;
use nido_core::state::ListStatus;
use std::time::{Duration, Instant};

#[test]
#[ignore = "medida: correr en release con --ignored --nocapture"]
fn diez_mil_entradas() {
    let dir = std::env::temp_dir().join(format!("nido-w31-10k-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..10_000 {
        let ext = ["txt", "png", "rs", "md", "pdf"][i % 5];
        std::fs::write(dir.join(format!("archivo-{i:05}.{ext}")), b"").unwrap();
    }

    let mut mejores = (Duration::MAX, Duration::MAX);
    for _ in 0..3 {
        let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
        let t0 = Instant::now();
        let w = app.open(vec![Location::Local(dir.clone())], None);
        app.flush();
        let mut primero = None;
        let completo;
        loop {
            let m = rx.recv_timeout(Duration::from_secs(10)).expect("el listado no terminó");
            app.on_msg(m);
            app.flush();
            let p = app.state.window(w).unwrap().pane();
            if primero.is_none() && !p.listing.entries.is_empty() && app.canvas(SurfaceId::Window(w)).is_some() {
                primero = Some(t0.elapsed());
            }
            if p.listing.status == ListStatus::Ready {
                completo = t0.elapsed();
                break;
            }
        }
        let n = app.state.window(w).unwrap().pane().listing.entries.len();
        assert_eq!(n, 10_000);
        let primero = primero.unwrap();
        println!(
            "10k entradas: primer cuadro con entradas {:.1} ms, listado completo y pintado {:.1} ms",
            primero.as_secs_f64() * 1000.0,
            completo.as_secs_f64() * 1000.0
        );
        mejores = (mejores.0.min(primero), mejores.1.min(completo));
        app.shutdown();
    }
    println!(
        "mejor de 3: primer cuadro {:.1} ms, completo {:.1} ms",
        mejores.0.as_secs_f64() * 1000.0,
        mejores.1.as_secs_f64() * 1000.0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn rss_mb() -> f64 {
    let st = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let kb: f64 = st
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .unwrap_or(0.0);
    kb / 1024.0
}

/// Una carpeta enorme ya creada (no la crea: un millón de archivos tarda). Se le pasa con
/// `NIDO_MEDIDA_CARPETA=/ruta`. Mide el listado, la memoria, el cambio de orden y cada tecla del
/// filtro, en cuadrícula y en lista.
#[test]
#[ignore = "medida: correr en release con --ignored --nocapture y NIDO_MEDIDA_CARPETA"]
fn carpeta_enorme() {
    use nido_core::action::{ActionArgs, ActionId};
    let Some(dir) = std::env::var_os("NIDO_MEDIDA_CARPETA").map(std::path::PathBuf::from) else {
        println!("sin NIDO_MEDIDA_CARPETA: nada que medir");
        return;
    };
    let rss0 = rss_mb();
    let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
    let t0 = Instant::now();
    let w = app.open(vec![Location::Local(dir)], None);
    app.flush();
    loop {
        let m = rx.recv_timeout(Duration::from_secs(60)).expect("el listado no terminó");
        app.on_msg(m);
        app.flush();
        if app.state.window(w).unwrap().pane().listing.status == ListStatus::Ready {
            break;
        }
    }
    while let Ok(m) = rx.recv_timeout(Duration::from_millis(300)) {
        app.on_msg(m);
    }
    app.flush();
    let n = app.state.window(w).unwrap().pane().listing.entries.len();
    println!("{n} entradas: listado completo y pintado {:.2} s", t0.elapsed().as_secs_f64());
    println!("RSS: {:.0} MB (antes de abrir {:.0} MB)", rss_mb(), rss0);
    for vista in ["view.grid", "view.list"] {
        app.dispatch(w, ActionId::new(vista), ActionArgs::new());
        app.flush();
        let medir = |app: &mut nido::app::App, id: &'static str, args: ActionArgs| {
            let t = Instant::now();
            app.dispatch(w, ActionId::new(id), args);
            app.flush();
            t.elapsed().as_secs_f64() * 1000.0
        };
        let orden = medir(&mut app, "view.sort", ActionArgs::new().with("key", "size"));
        let orden2 = medir(&mut app, "view.sort", ActionArgs::new().with("key", "name"));
        let mut teclas = vec![];
        for t in ["a", "ar", "arc", "arch", "archivo-00", "archivo-001", "archivo-00", "arc", ""] {
            teclas.push(medir(&mut app, "view.filter", ActionArgs::new().with("text", t)));
        }
        let peor = teclas.iter().cloned().fold(0.0, f64::max);
        let media = teclas.iter().sum::<f64>() / teclas.len() as f64;
        println!(
            "{vista}: ordenar por tamaño {orden:.0} ms, por nombre {orden2:.0} ms; filtro por tecla media {media:.0} ms, peor {peor:.0} ms"
        );
    }
    println!("RSS al final: {:.0} MB", rss_mb());
    app.shutdown();
}
