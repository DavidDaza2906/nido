//! Prueba de fugas (W4-3): una hora de uso **simulada** sin compositor y la memoria tiene que
//! estabilizarse.
//!
//! Cada paso es "un segundo" de alguien usando nido: cambiar de carpeta, desplazar, acercar y
//! alejar, cambiar de vista, abrir y cerrar pestañas, abrir el panel de vista previa y moverse
//! por los archivos. Las miniaturas que la UI pide se contestan con imágenes sintéticas (como
//! las de `nido-thumbs`) y los previews los arma el código de verdad en sus hilos. Cada minuto
//! simulado se anota el RSS del proceso y el tamaño de cada caché; al final se exige que las
//! cachés no pasen de su tope y que el RSS de la segunda mitad no crezca respecto de la primera.
//!
//! Es larga, por eso va `#[ignore]`. Se corre en release:
//!
//! ```text
//! cargo test --release -p nido --test fugas -- --ignored --nocapture
//! NIDO_FUGAS_MIN=10 cargo test --release -p nido --test fugas -- --ignored --nocapture
//! ```
//!
//! `NIDO_FUGAS_MIN` son los minutos simulados (60 por omisión; 60 pasos por minuto). Escribe solo
//! en una carpeta propia bajo `std::env::temp_dir()`, que borra al terminar.

use nido::app::{App, Msg, Services};
use nido::shot::headless;
use nido::sources::THUMB_BUDGET_BYTES;
use nido_core::action::{ActionArgs, ActionId};
use nido_core::command::Command;
use nido_core::event::Event;
use nido_core::geom::Size;
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::image::Rgba;
use nido_core::location::Location;
use nido_core::state::ListStatus;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Generador pseudoaleatorio fijo (la corrida es reproducible).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Un árbol de carpetas de prueba: `n` carpetas con entre 40 y 400 archivos (imágenes,
/// textos y código, que piden miniaturas y previews) y alguna subcarpeta.
fn arbol(raiz: &Path, n: usize) -> Vec<PathBuf> {
    let mut rng = Lcg(7);
    let mut dirs = vec![raiz.to_path_buf()];
    for d in 0..n {
        let dir = raiz.join(format!("carpeta-{d:02}"));
        std::fs::create_dir_all(dir.join("sub")).expect("crear carpeta de prueba");
        let archivos = 40 + rng.below(360);
        for i in 0..archivos {
            let ext = ["png", "jpg", "txt", "rs", "md", "png", "webp"][i % 7];
            let nombre = format!("archivo {i:03} de la carpeta {d}.{ext}");
            let texto = format!("línea de prueba {i}\n").repeat(1 + i % 20);
            std::fs::write(dir.join(nombre), texto).expect("escribir archivo de prueba");
        }
        dirs.push(dir.clone());
        dirs.push(dir.join("sub"));
    }
    dirs
}

fn rss_kb() -> usize {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: usize = statm.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
    // SAFETY: `sysconf` no tiene precondiciones.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as usize;
    pages * page / 1024
}

/// Procesa mensajes hasta que el listado terminó y no llega nada en un momento (o 2 s).
fn bombear(app: &mut App, rx: &mpsc::Receiver<Msg>) {
    let t0 = Instant::now();
    app.flush();
    while t0.elapsed() < Duration::from_secs(2) {
        let listo = app.state.panes().all(|p| p.listing.status != ListStatus::Loading);
        let espera = Duration::from_millis(if listo { 2 } else { 20 });
        match rx.recv_timeout(espera) {
            Ok(m) => {
                app.on_msg(m);
                while let Ok(m) = rx.try_recv() {
                    app.on_msg(m);
                }
                app.flush();
            }
            Err(_) if listo => break,
            Err(_) => {}
        }
    }
    app.flush();
    // Los `WakeIn` (el retardo del panel de vista previa): sin compositor hay que dispararlos.
    let t1 = Instant::now();
    while app.fire_wakes(app.now()) && t1.elapsed() < Duration::from_millis(400) {
        std::thread::sleep(Duration::from_millis(5));
        app.flush();
    }
    // Lo que contestaron los hilos de previews.
    while let Ok(m) = rx.recv_timeout(Duration::from_millis(if t1.elapsed().is_zero() { 0 } else { 3 })) {
        app.on_msg(m);
    }
    app.flush();
}

/// Contesta las miniaturas que pidió la UI con imágenes del tamaño pedido. Devuelve cuántas.
fn contestar_miniaturas(app: &mut App) -> usize {
    let pedidas: Vec<(PathBuf, u32)> = std::mem::take(&mut app.routed)
        .into_iter()
        .filter_map(|c| match c {
            Command::Thumb { path, size, .. } => Some((path, size)),
            _ => None,
        })
        .collect();
    let n = pedidas.len();
    for (path, size) in pedidas {
        let px = size.clamp(1, 512);
        let Some(img) = Rgba::new(px, px, vec![200; (px * px * 4) as usize]) else { continue };
        app.on_event(Event::ThumbReady { path, size, image: Arc::new(img) });
    }
    app.flush();
    n
}

/// Una muestra de la memoria y de las cachés.
#[derive(Clone, Copy, Debug, Default)]
struct Muestra {
    rss_kb: usize,
    miniaturas: (usize, usize),
    texturas: (usize, usize),
    textos_raster: usize,
    layouts: usize,
    previews: (usize, usize, usize),
    pedidas: (usize, usize, usize),
}

fn muestra(app: &App, w: WindowId) -> Muestra {
    let c = app.canvas(SurfaceId::Window(w));
    Muestra {
        rss_kb: rss_kb(),
        miniaturas: app.res.thumbs.stats(),
        texturas: c.map_or((0, 0), |c| (c.images_len(), c.texture_bytes())),
        textos_raster: c.map_or(0, |c| c.text_cache_bytes()),
        layouts: app.res.text.cache_len(),
        previews: app.res.previews.stats(),
        pedidas: app.res.thumbs.claves(),
    }
}

/// Un paso de uso. Devuelve qué hizo (para el registro).
fn paso(app: &mut App, w: WindowId, dirs: &[PathBuf], rng: &mut Lcg) -> &'static str {
    let tabs = app.state.window(w).map_or(1, |x| x.tabs.len());
    let (id, args, que) = match rng.below(100) {
        0..25 => {
            let d = &dirs[rng.below(dirs.len())];
            (ActionId::new("nav.go"), ActionArgs::new().with("path", d.display().to_string()), "carpeta")
        }
        25..45 => {
            let dy = rng.below(2400) as f64 - 800.0;
            (ActionId::new("view.scroll"), ActionArgs::new().with("dy", dy), "scroll")
        }
        45..52 => (ActionId::new("view.zoom_in"), ActionArgs::new(), "zoom"),
        52..59 => (ActionId::new("view.zoom_out"), ActionArgs::new(), "zoom"),
        59..66 => (ActionId::new("view.toggle_mode"), ActionArgs::new(), "vista"),
        66..72 => {
            let d = &dirs[rng.below(dirs.len())];
            (ActionId::new("tab.new"), ActionArgs::new().with("path", d.display().to_string()), "pestaña")
        }
        72..78 if tabs > 1 => (ActionId::new("tab.close"), ActionArgs::new(), "pestaña"),
        72..84 => (ActionId::new("view.toggle_preview"), ActionArgs::new(), "preview"),
        84..87 => (ActionId::new("nav.back"), ActionArgs::new(), "carpeta"),
        _ => (ActionId::new("sel.next"), ActionArgs::new(), "preview"),
    };
    app.dispatch(w, id, args);
    que
}

#[test]
#[ignore = "larga: correr en release con --ignored --nocapture (ver la doc del archivo)"]
fn una_hora_navegando_sin_fugas() {
    let minutos: usize = std::env::var("NIDO_FUGAS_MIN").ok().and_then(|v| v.parse().ok()).unwrap_or(60).max(4);
    let raiz = std::env::temp_dir().join(format!("nido-w43-fugas-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&raiz);
    std::fs::create_dir_all(&raiz).expect("crear la carpeta de prueba");
    let dirs = arbol(&raiz, 30);

    let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
    // Las miniaturas se piden de verdad (la UI y la caché son las reales); el servicio no está
    // y las contesta este test.
    app.res.thumbs.enabled = true;
    app.record_routed(true);
    let w = app.open(vec![Location::Local(dirs[1].clone())], None);
    if let Some(win) = app.state.window_mut(w) {
        win.size = Size::new(1000.0, 680.0);
    }
    bombear(&mut app, &rx);

    let t0 = Instant::now();
    let mut rng = Lcg(42);
    let mut curva: Vec<Muestra> = Vec::new();
    let mut tope = Muestra::default();
    let mut miniaturas = 0;
    println!(
        "min  RSS(MB)  miniaturas(n/MB)  texturas(n/MB)  textos(MB)  layouts  previews(got/asked/replies)  pedidas/desalojadas/fallidas"
    );
    for min in 1..=minutos {
        for _ in 0..60 {
            paso(&mut app, w, &dirs, &mut rng);
            bombear(&mut app, &rx);
            miniaturas += contestar_miniaturas(&mut app);
            let m = muestra(&app, w);
            // Lo que nunca puede pasar, en ningún paso.
            assert!(m.miniaturas.1 <= THUMB_BUDGET_BYTES * nido_thumbs::DURO, "{m:?}");
            assert!(m.previews.2 <= 4 * 48 + 1 && m.previews.1 <= 64, "previews sin tope: {m:?}");
            tope.miniaturas.1 = tope.miniaturas.1.max(m.miniaturas.1);
            tope.texturas.1 = tope.texturas.1.max(m.texturas.1);
            tope.textos_raster = tope.textos_raster.max(m.textos_raster);
            tope.previews.2 = tope.previews.2.max(m.previews.2);
        }
        // Como la app real después de una ráfaga (`run.rs`): devolver el heap libre.
        // SAFETY: `malloc_trim` no toca memoria en uso.
        unsafe {
            libc::malloc_trim(0);
        }
        let m = muestra(&app, w);
        let mb = |b: usize| b as f64 / 1048576.0;
        println!(
            "{min:>3}  {:>7.1}  {:>5} / {:>5.1}    {:>4} / {:>5.1}    {:>6.1}  {:>7}  {:>4} / {:>3} / {:>3}                {:>4} / {:>4} / {:>4}",
            m.rss_kb as f64 / 1024.0,
            m.miniaturas.0,
            mb(m.miniaturas.1),
            m.texturas.0,
            mb(m.texturas.1),
            mb(m.textos_raster),
            m.layouts,
            m.previews.0,
            m.previews.1,
            m.previews.2,
            m.pedidas.0,
            m.pedidas.1,
            m.pedidas.2,
        );
        curva.push(m);
    }
    println!(
        "{} pasos en {:.1} s; {miniaturas} miniaturas contestadas; topes vistos: miniaturas {:.1} MB, texturas {:.1} MB, textos {:.1} MB, respuestas de preview {}",
        minutos * 60,
        t0.elapsed().as_secs_f64(),
        tope.miniaturas.1 as f64 / 1048576.0,
        tope.texturas.1 as f64 / 1048576.0,
        tope.textos_raster as f64 / 1048576.0,
        tope.previews.2
    );
    app.shutdown();
    let _ = std::fs::remove_dir_all(&raiz);

    // Las cachés del lienzo tienen tope.
    assert!(tope.texturas.1 <= 2 * nido_px::TEXTURE_BUDGET, "texturas: {tope:?}");
    assert!(tope.textos_raster <= 2 * 8 * 1048576, "textos rasterizados: {tope:?}");
    assert!(miniaturas > 100, "la prueba tiene que haber pedido miniaturas");
    // El RSS se estabiliza: se calienta el primer tercio (las cachés de layouts y de claves
    // tardan en llegar a su tope); lo máximo del último tercio no pasa lo máximo del tercio
    // del medio en más de un 10 % o 4 MB.
    let t = (minutos / 3).max(1);
    let primera = curva[t..2 * t].iter().map(|m| m.rss_kb).max().unwrap_or(0);
    let segunda = curva[2 * t..].iter().map(|m| m.rss_kb).max().unwrap_or(0);
    let margen = (primera / 10).max(4 * 1024);
    assert!(segunda <= primera + margen, "el RSS sigue creciendo: {primera} kB → {segunda} kB");
}

/// `Previews` con pedidos que nunca terminan (un plugin que contesta `Pending` y no vuelve, o
/// un hilo cuya respuesta nunca se entrega): lo que guarda tiene tope.
#[test]
fn previews_pendientes_con_tope() {
    use nido::preview::Previews;
    use nido::sources::Plugins;
    use nido_core::command::CommandSink;
    use nido_core::event::EventSink;
    use nido_core::ids::ReplyId;

    let dir = std::env::temp_dir().join(format!("nido-w43-previews-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("crear la carpeta de prueba");
    let (cmd, _) = CommandSink::collecting();
    // Las respuestas de los hilos se juntan acá y nunca se le entregan a `Previews`.
    let (out, perdidas) = EventSink::collecting();
    let mut p = Previews::new(Some(cmd), Some(out));
    let mut plugins = Plugins::default();
    let mut tope = (0, 0, 0);
    for i in 0..600 {
        let path = dir.join(format!("texto-{i}.txt"));
        std::fs::write(&path, format!("hola {i}\n")).expect("escribir");
        let c = Command::Preview {
            reply: ReplyId::fresh(),
            path,
            mime: Some("text/plain".into()),
            width: 300,
            height: 300,
        };
        assert!(p.handle(c, &mut plugins).is_none());
        let s = p.stats();
        tope = (tope.0.max(s.0), tope.1.max(s.1), tope.2.max(s.2));
    }
    println!("previews: {tope:?} (guardados, pedidos sin terminar, respuestas esperadas)");
    assert!(tope.0 <= 48 && tope.1 <= 48 && tope.2 <= 4 * 48 + 1, "{tope:?}");
    // Que los hilos terminen antes de borrar la carpeta.
    let t0 = Instant::now();
    while perdidas.lock().map(|v| v.len()).unwrap_or(600) < 600 && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
