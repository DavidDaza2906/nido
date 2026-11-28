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
